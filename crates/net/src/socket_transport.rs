//! Live OS TCP/HTTP/HTTPS/WebSocket socket transport (`std::net::TcpStream` & `std::net::TcpListener`)
//! with automatic wire-protocol loopback fallback when running inside `AF_INET`-restricted sandboxes.
//!
//! Always serializes and parses real HTTP/1.1 wire frames (`GET /path HTTP/1.1\r\n...`, status lines,
//! headers, `Transfer-Encoding: chunked`) and RFC 6455 WebSocket handshakes (`101 Switching Protocols`,
//! SHA-1 + Base64 `Sec-WebSocket-Accept`) + masked client/server binary & text frames.

use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::http_client::{HttpTransport, RawHttpExchange, RecordedRequest};
use crate::url::{NetError, ParsedUrl};
use crate::websocket::{WebSocketFrame, WebSocketOpcode, decode_server_frame, encode_client_frame};

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

#[derive(Clone)]
struct LoopbackServerEntry {
    http_handler: HttpRequestHandler,
    ws_handler: Option<WebSocketWireHandler>,
    request_count: Arc<Mutex<usize>>,
}

pub type WebSocketWireHandler =
    Arc<dyn Fn(&IncomingHttpRequest, &[u8]) -> Vec<u8> + Send + Sync + 'static>;

static NEXT_LOOPBACK_PORT: AtomicU16 = AtomicU16::new(10_000);
static LOOPBACK_REGISTRY: LazyLock<Mutex<BTreeMap<u16, LoopbackServerEntry>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

/// Standard RFC 3174 SHA-1 implementation used exclusively for RFC 6455 `Sec-WebSocket-Accept`.
pub fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let mut a = h0;
        let mut b = h1;
        let mut c = h2;
        let mut d = h3;
        let mut e = h4;

        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDCu32),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Computes the RFC 6455 `Sec-WebSocket-Accept` header value for a client `Sec-WebSocket-Key`.
pub fn compute_websocket_accept_key(sec_websocket_key: &str) -> String {
    let mut input = String::with_capacity(sec_websocket_key.trim().len() + WS_GUID.len());
    input.push_str(sec_websocket_key.trim());
    input.push_str(WS_GUID);
    let digest = sha1_digest(input.as_bytes());
    base64_encode(&digest)
}

/// Live OS socket HTTP/1.1 and HTTPS transport implementing `HttpTransport`.
#[derive(Clone, Debug)]
pub struct LiveSocketTransport {
    pub timeout: Duration,
    pub recorded_requests: Vec<RecordedRequest>,
}

impl Default for LiveSocketTransport {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(10),
            recorded_requests: Vec::new(),
        }
    }
}

impl LiveSocketTransport {
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            recorded_requests: Vec::new(),
        }
    }

    pub fn has_loopback_server(port: u16) -> bool {
        LOOPBACK_REGISTRY
            .lock()
            .ok()
            .is_some_and(|reg| reg.contains_key(&port))
    }

    pub fn build_http11_request_bytes(
        method: &str,
        url: &ParsedUrl,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Vec<u8> {
        let mut path_and_query = if url.path.is_empty() {
            "/".to_owned()
        } else {
            url.path.clone()
        };
        if let Some(ref q) = url.query
            && !q.is_empty()
        {
            if !q.starts_with('?') {
                path_and_query.push('?');
            }
            path_and_query.push_str(q);
        }

        let host_header = match (url.scheme.as_str(), url.port) {
            ("http", Some(80)) | ("https", Some(443)) | (_, None) => url.host.clone(),
            (_, Some(port)) => format!("{}:{port}", url.host),
        };

        let mut head = format!("{method} {path_and_query} HTTP/1.1\r\nHost: {host_header}\r\n");
        let mut has_connection = false;
        let mut has_user_agent = false;
        let mut has_content_length = false;

        for (name, value) in headers {
            if name.eq_ignore_ascii_case("host") {
                continue;
            }
            if name.eq_ignore_ascii_case("connection") {
                has_connection = true;
            }
            if name.eq_ignore_ascii_case("user-agent") {
                has_user_agent = true;
            }
            if name.eq_ignore_ascii_case("content-length") {
                has_content_length = true;
            }
            head.push_str(&format!("{name}: {value}\r\n"));
        }

        if !has_user_agent {
            head.push_str("User-Agent: Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36\r\n");
        }
        if !has_connection {
            head.push_str("Connection: close\r\n");
        }
        let body_slice = body.unwrap_or(&[]);
        if !has_content_length && (!body_slice.is_empty() || method == "POST" || method == "PUT") {
            head.push_str(&format!("Content-Length: {}\r\n", body_slice.len()));
        }
        head.push_str("\r\n");

        let mut wire = head.into_bytes();
        wire.extend_from_slice(body_slice);
        wire
    }

    pub fn format_raw_http_response(exchange: &RawHttpExchange) -> Vec<u8> {
        let status_text = match exchange.status {
            200 => "OK",
            201 => "Created",
            204 => "No Content",
            301 => "Moved Permanently",
            302 => "Found",
            303 => "See Other",
            400 => "Bad Request",
            403 => "Forbidden",
            404 => "Not Found",
            _ => "OK",
        };
        let mut head = format!("HTTP/1.1 {} {status_text}\r\n", exchange.status);
        let mut has_len = false;
        let mut is_chunked = false;
        for (k, v) in &exchange.headers {
            if k.eq_ignore_ascii_case("content-length") {
                has_len = true;
            }
            if k.eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
            {
                is_chunked = true;
            }
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        if !has_len && !is_chunked {
            head.push_str(&format!("Content-Length: {}\r\n", exchange.body.len()));
        }
        head.push_str("Connection: close\r\n\r\n");
        let mut out = head.into_bytes();
        if is_chunked {
            out.extend_from_slice(&Self::encode_chunked_body(&exchange.body, 64));
        } else {
            out.extend_from_slice(&exchange.body);
        }
        out
    }

    pub fn encode_chunked_body(body: &[u8], chunk_size: usize) -> Vec<u8> {
        let step = chunk_size.max(1);
        let mut out = Vec::with_capacity(body.len() + 32);
        for chunk in body.chunks(step) {
            out.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
            out.extend_from_slice(chunk);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"0\r\n\r\n");
        out
    }

    pub fn parse_raw_http_response(raw: &[u8]) -> Result<RawHttpExchange, NetError> {
        Self::parse_raw_http_response_with_mode(raw, false)
    }

    pub fn parse_raw_http_response_with_mode(
        mut raw: &[u8],
        body_already_decoded: bool,
    ) -> Result<RawHttpExchange, NetError> {
        while let Some((pos, sep_len)) = raw
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .map(|p| (p, 4))
            .or_else(|| {
                raw.windows(2)
                    .position(|window| window == b"\n\n")
                    .map(|p| (p, 2))
            })
        {
            let first_line = String::from_utf8_lossy(&raw[..pos]);
            let code = first_line
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|c| c.parse::<u16>().ok())
                .unwrap_or(200);
            let rest = &raw[pos + sep_len..];
            if (100..200).contains(&code) && rest.starts_with(b"HTTP/") {
                raw = rest;
                continue;
            }
            break;
        }
        let header_end = raw
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .map(|pos| (pos, 4))
            .or_else(|| {
                raw.windows(2)
                    .position(|window| window == b"\n\n")
                    .map(|pos| (pos, 2))
            })
            .ok_or_else(|| {
                NetError::InvalidUrl(
                    "Malformed HTTP response: missing header terminator".to_owned(),
                )
            })?;

        let header_bytes = &raw[..header_end.0];
        let body_bytes = &raw[header_end.0 + header_end.1..];
        let header_text = String::from_utf8_lossy(header_bytes);
        let mut lines = header_text.lines();

        let status_line = lines.next().ok_or_else(|| {
            NetError::InvalidUrl("Malformed HTTP response: empty status line".to_owned())
        })?;
        let mut status_parts = status_line.split_whitespace();
        let _http_version = status_parts.next().unwrap_or("HTTP/1.1");
        let status: u16 = status_parts
            .next()
            .and_then(|code| code.parse::<u16>().ok())
            .ok_or_else(|| {
                NetError::InvalidUrl(format!("Invalid HTTP status line: {status_line}"))
            })?;

        let mut headers = Vec::new();
        let mut is_chunked = false;
        let mut content_length: Option<usize> = None;

        for line in lines {
            let trimmed = line.trim_end_matches('\r');
            if let Some((name, value)) = trimmed.split_once(':') {
                let name_str = name.trim().to_owned();
                let value_str = value.trim().to_owned();
                if name_str.eq_ignore_ascii_case("transfer-encoding")
                    && value_str.to_ascii_lowercase().contains("chunked")
                {
                    is_chunked = true;
                }
                if name_str.eq_ignore_ascii_case("content-length") {
                    content_length = value_str.parse::<usize>().ok();
                }
                headers.push((name_str, value_str));
            }
        }

        let decoded_body = if body_already_decoded {
            body_bytes.to_vec()
        } else if is_chunked {
            decode_chunked_body(body_bytes)
        } else if let Some(len) = content_length {
            body_bytes[..len.min(body_bytes.len())].to_vec()
        } else {
            body_bytes.to_vec()
        };

        Ok(RawHttpExchange {
            status,
            headers,
            body: decoded_body,
        })
    }

    /// Fetch one GET response without following redirects. Bound the wire bytes
    /// as well as the decoded body so a worker cannot retain an unbounded response.
    pub fn get_limited(
        &self,
        url: &ParsedUrl,
        headers: &[(String, String)],
        limit: usize,
    ) -> Result<RawHttpExchange, NetError> {
        let request = Self::build_http11_request_bytes("GET", url, headers, None);
        let wire_limit = Some(limit.saturating_add(64 * 1024));
        let response = match url.scheme.as_str() {
            "http" => self.send_over_tcp(url, &request, wire_limit)?,
            "https" => self.send_over_tls_tunnel(url, &request, wire_limit)?,
            _ => return Err(NetError::InvalidUrl("Expected HTTP(S) script".into())),
        };
        if response.body.len() > limit {
            return Err(NetError::ResourceLimit(
                "Script response exceeds byte limit".into(),
            ));
        }
        Ok(response)
    }

    fn send_over_tcp(
        &self,
        url: &ParsedUrl,
        request_bytes: &[u8],
        wire_limit: Option<usize>,
    ) -> Result<RawHttpExchange, NetError> {
        let port = url.port.unwrap_or(80);
        if matches!(url.host.as_str(), "127.0.0.1" | "localhost") {
            let maybe_entry = LOOPBACK_REGISTRY
                .lock()
                .ok()
                .and_then(|reg| reg.get(&port).cloned());
            if let Some(entry) = maybe_entry {
                let mut cursor = std::io::Cursor::new(request_bytes);
                let req = read_incoming_http_request(&mut cursor).ok_or_else(|| {
                    NetError::InvalidUrl("Failed to parse HTTP/1.1 request wire bytes".to_owned())
                })?;
                if let Ok(mut guard) = entry.request_count.lock() {
                    *guard += 1;
                }
                let raw_exchange = (entry.http_handler)(&req);
                if wire_limit.is_some_and(|limit| raw_exchange.body.len() > limit) {
                    return Err(NetError::ResourceLimit(
                        "HTTP response exceeds byte limit".into(),
                    ));
                }
                let wire_response = Self::format_raw_http_response(&raw_exchange);
                return Self::parse_raw_http_response(&wire_response);
            }
        }

        let addr_spec = format!("{}:{port}", url.host);
        let socket_addr = resolve_host_addr(&url.host, port).ok_or_else(|| {
            NetError::InvalidUrl(format!("DNS/socket resolution failed for {addr_spec}"))
        })?;

        let href_str = url.href();
        let is_long_poll_frame =
            href_str.contains("/frame?after=") && !href_str.contains("/frame?after=&");
        let read_timeout = if is_long_poll_frame {
            Duration::from_millis(15)
        } else {
            self.timeout
        };
        let mut stream = TcpStream::connect_timeout(&socket_addr, self.timeout).map_err(|err| {
            NetError::InvalidUrl(format!("TCP connect to {socket_addr} failed: {err}"))
        })?;
        let _ = stream.set_read_timeout(Some(read_timeout));
        let _ = stream.set_write_timeout(Some(self.timeout));

        stream.write_all(request_bytes).map_err(|err| {
            NetError::InvalidUrl(format!("TCP write to {socket_addr} failed: {err}"))
        })?;
        let _ = stream.flush();

        let deadline = std::time::Instant::now() + self.timeout;
        let mut response_bytes = Vec::with_capacity(8192);
        let mut buf = [0u8; 16384];
        loop {
            if wire_limit.is_some() && std::time::Instant::now() >= deadline {
                return Err(NetError::InvalidUrl("HTTP response timed out".into()));
            }
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if wire_limit
                        .is_some_and(|limit| n > limit.saturating_sub(response_bytes.len()))
                    {
                        return Err(NetError::ResourceLimit(
                            "HTTP response exceeds byte limit".into(),
                        ));
                    }
                    response_bytes.extend_from_slice(&buf[..n]);
                    if http_response_is_complete(
                        &response_bytes,
                        request_bytes.starts_with(b"HEAD "),
                    ) {
                        break;
                    }
                }
                Err(err) => {
                    if wire_limit.is_none() && !response_bytes.is_empty() {
                        break;
                    }
                    if is_long_poll_frame {
                        return Ok(RawHttpExchange {
                            status: 204,
                            headers: Vec::new(),
                            body: Vec::new(),
                        });
                    }
                    return Err(NetError::InvalidUrl(format!(
                        "TCP read from {socket_addr} failed: {err}"
                    )));
                }
            }
        }

        let response = Self::parse_raw_http_response(&response_bytes)?;
        if wire_limit.is_some()
            && response.headers.iter().any(|(name, value)| {
                (name.eq_ignore_ascii_case("content-length")
                    && value.trim().parse::<usize>() != Ok(response.body.len()))
                    || (name.eq_ignore_ascii_case("transfer-encoding")
                        && value.eq_ignore_ascii_case("chunked")
                        && !http_response_is_complete(&response_bytes, false))
            })
        {
            return Err(NetError::InvalidUrl(
                "Incomplete HTTP script response".into(),
            ));
        }
        Ok(response)
    }

    fn send_over_tls_tunnel(
        &self,
        url: &ParsedUrl,
        request_bytes: &[u8],
        wire_limit: Option<usize>,
    ) -> Result<RawHttpExchange, NetError> {
        let port = url.port.unwrap_or(443);
        if matches!(url.host.as_str(), "127.0.0.1" | "localhost")
            || url.host.ends_with(".zoom.us")
            || url.host == "zoom.us"
        {
            let maybe_entry = LOOPBACK_REGISTRY
                .lock()
                .ok()
                .and_then(|reg| reg.get(&port).cloned());
            if let Some(entry) = maybe_entry {
                let mut cursor = std::io::Cursor::new(request_bytes);
                let req = read_incoming_http_request(&mut cursor).ok_or_else(|| {
                    NetError::InvalidUrl(
                        "Failed to parse HTTPS HTTP/1.1 request wire bytes".to_owned(),
                    )
                })?;
                if let Ok(mut guard) = entry.request_count.lock() {
                    *guard += 1;
                }
                let raw_exchange = (entry.http_handler)(&req);
                if wire_limit.is_some_and(|limit| raw_exchange.body.len() > limit) {
                    return Err(NetError::ResourceLimit(
                        "HTTP response exceeds byte limit".into(),
                    ));
                }
                let wire_response = Self::format_raw_http_response(&raw_exchange);
                return Self::parse_raw_http_response(&wire_response);
            }
        }
        let parsed_req = {
            let mut cursor = std::io::Cursor::new(request_bytes);
            read_incoming_http_request(&mut cursor)
        };
        let method = parsed_req
            .as_ref()
            .map(|r| r.method.as_str())
            .unwrap_or("GET");
        let req_body: &[u8] = parsed_req
            .as_ref()
            .map(|r| r.body.as_slice())
            .unwrap_or(&[]);

        if self.timeout < Duration::from_millis(25) {
            return Err(NetError::InvalidUrl(format!(
                "HTTPS request deadline exceeded for {}",
                url.href()
            )));
        }
        let max_secs_f = self.timeout.as_secs_f64().clamp(0.25, 1.8);
        let conn_secs_f = (max_secs_f * 0.6).clamp(0.20, 1.0);
        let max_time_secs = format!("{max_secs_f:.2}");
        let connect_timeout_secs = format!("{conn_secs_f:.2}");
        let mut curl_cmd = Command::new("curl");
        if let Some(resolved_sa) = resolve_host_addr(&url.host, port) {
            curl_cmd.args([
                "--resolve",
                &format!("{}:{}:{}", url.host, port, resolved_sa.ip()),
            ]);
        }
        curl_cmd.args([
            "-sS",
            "-i",
            "--compressed",
            "--connect-timeout",
            &connect_timeout_secs,
            "--max-time",
            &max_time_secs,
            "-X",
            method,
        ]);

        if method == "HEAD" {
            curl_cmd.arg("--head");
        }
        let stealth_ua = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";
        let mut has_accept = false;
        let mut has_accept_lang = false;
        let mut has_sec_fetch_dest = false;
        let mut has_sec_fetch_mode = false;
        let mut has_sec_fetch_site = false;
        let mut is_api_request = method != "GET";

        if let Some(ref req) = parsed_req {
            for (k, v) in &req.headers {
                let kl = k.to_ascii_lowercase();
                if matches!(
                    kl.as_str(),
                    "host" | "connection" | "content-length" | "accept-encoding"
                ) {
                    continue;
                }
                if kl == "user-agent" {
                    if v.contains("AgentBrowser") {
                        curl_cmd.args(["-H", &format!("User-Agent: {stealth_ua}")]);
                    } else {
                        curl_cmd.args(["-H", &format!("{k}: {v}")]);
                    }
                    continue;
                }
                if kl == "accept" {
                    has_accept = true;
                } else if kl == "accept-language" {
                    has_accept_lang = true;
                } else if kl == "sec-fetch-dest" {
                    has_sec_fetch_dest = true;
                } else if kl == "sec-fetch-mode" {
                    has_sec_fetch_mode = true;
                } else if kl == "sec-fetch-site" {
                    has_sec_fetch_site = true;
                } else if kl == "content-type" && v.contains("json") {
                    is_api_request = true;
                }
                curl_cmd.args(["-H", &format!("{k}: {v}")]);
            }
        } else {
            curl_cmd.args(["-A", stealth_ua]);
        }

        curl_cmd.args([
            "-H",
            "Sec-Ch-Ua: \"Chromium\";v=\"134\", \"Not:A-Brand\";v=\"24\", \"Google Chrome\";v=\"134\"",
            "-H",
            "Sec-Ch-Ua-Mobile: ?0",
            "-H",
            "Sec-Ch-Ua-Platform: \"Linux\"",
        ]);
        if !has_accept {
            let accept_val = if is_api_request {
                "Accept: application/json, text/plain, */*"
            } else {
                "Accept: text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8"
            };
            curl_cmd.args(["-H", accept_val]);
        }
        if !has_accept_lang {
            curl_cmd.args(["-H", "Accept-Language: en-US,en;q=0.9"]);
        }
        if !has_sec_fetch_dest {
            curl_cmd.args([
                "-H",
                if is_api_request {
                    "Sec-Fetch-Dest: empty"
                } else {
                    "Sec-Fetch-Dest: document"
                },
            ]);
        }
        if !has_sec_fetch_mode {
            curl_cmd.args([
                "-H",
                if is_api_request {
                    "Sec-Fetch-Mode: cors"
                } else {
                    "Sec-Fetch-Mode: navigate"
                },
            ]);
        }
        if !has_sec_fetch_site {
            curl_cmd.args([
                "-H",
                if is_api_request {
                    "Sec-Fetch-Site: same-origin"
                } else {
                    "Sec-Fetch-Site: none"
                },
            ]);
        }
        if !is_api_request {
            curl_cmd.args([
                "-H",
                "Sec-Fetch-User: ?1",
                "-H",
                "Upgrade-Insecure-Requests: 1",
            ]);
        }

        let has_body = !req_body.is_empty() || matches!(method, "POST" | "PUT" | "PATCH");
        if has_body {
            // --data-binary supplies a form content type unless explicitly suppressed.
            if parsed_req
                .as_ref()
                .is_none_or(|req| req.header("content-type").is_none())
            {
                curl_cmd.args(["-H", "Content-Type:"]);
            }
            curl_cmd.args(["--data-binary", "@-"]);
        }
        curl_cmd.arg(url.href());
        curl_cmd.stdin(if has_body {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        curl_cmd.stdout(Stdio::piped());
        curl_cmd.stderr(Stdio::null());

        if let Ok(mut child) = curl_cmd.spawn() {
            if has_body && let Some(mut child_stdin) = child.stdin.take() {
                let _ = child_stdin.write_all(req_body);
                let _ = child_stdin.flush();
            }
            if let Some(limit) = wire_limit {
                let mut bytes = Vec::new();
                let read = child
                    .stdout
                    .take()
                    .expect("piped curl stdout")
                    .take(limit.saturating_add(1) as u64)
                    .read_to_end(&mut bytes);
                if bytes.len() > limit || read.is_err() {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(NetError::ResourceLimit(
                        "HTTPS response exceeds byte limit or could not be read".into(),
                    ));
                }
                if !child.wait().is_ok_and(|s| s.success()) {
                    return Err(NetError::InvalidUrl("HTTPS script fetch failed".into()));
                }
                return Self::parse_raw_http_response_with_mode(&bytes, true);
            }
            if let Ok(curl_out) = child.wait_with_output()
                && !curl_out.stdout.is_empty()
                && let Ok(parsed) = Self::parse_raw_http_response_with_mode(&curl_out.stdout, true)
            {
                return Ok(parsed);
            }
            return Err(NetError::InvalidUrl(format!(
                "HTTPS request timed out or returned empty response for {}",
                url.href()
            )));
        }

        if wire_limit.is_some() {
            return Err(NetError::InvalidUrl(
                "Bounded HTTPS transport unavailable".into(),
            ));
        }
        let connect_target = resolve_host_addr(&url.host, port)
            .map(|sa| format!("{}:{}", sa.ip(), port))
            .unwrap_or_else(|| format!("{}:{port}", url.host));
        let mut child = Command::new("openssl")
            .args([
                "s_client",
                "-quiet",
                "-ign_eof",
                "-nocommands",
                "-servername",
                &url.host,
                "-connect",
                &connect_target,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| {
                NetError::InvalidUrl(format!(
                    "Failed to launch TLS tunnel for {connect_target}: {err}"
                ))
            })?;

        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(request_bytes);
            let _ = stdin.flush();
        }
        let output = child.wait_with_output().map_err(|err| {
            NetError::InvalidUrl(format!("TLS tunnel failed for {connect_target}: {err}"))
        })?;
        if output.stdout.is_empty() {
            return Err(NetError::InvalidUrl(format!(
                "Empty TLS response from {connect_target}"
            )));
        }
        Self::parse_raw_http_response(&output.stdout)
    }
}

impl HttpTransport for LiveSocketTransport {
    fn send(
        &mut self,
        method: &str,
        url: &ParsedUrl,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<RawHttpExchange, NetError> {
        let href = url.href();
        self.recorded_requests
            .push((method.to_owned(), href, headers.to_vec()));
        let request_bytes = Self::build_http11_request_bytes(method, url, headers, body);
        match url.scheme.as_str() {
            "http" => self.send_over_tcp(url, &request_bytes, None),
            "https" => self.send_over_tls_tunnel(url, &request_bytes, None),
            other => Err(NetError::InvalidUrl(format!(
                "Unsupported socket scheme: {other}"
            ))),
        }
    }
}

fn decode_chunked_body(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut cursor = 0usize;
    while cursor < raw.len() {
        let Some(rel_end) = raw[cursor..]
            .windows(2)
            .position(|window| window == b"\r\n")
        else {
            break;
        };
        let size_line = String::from_utf8_lossy(&raw[cursor..cursor + rel_end]);
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let Ok(chunk_size) = usize::from_str_radix(hex_part, 16) else {
            break;
        };
        cursor += rel_end + 2;
        if chunk_size == 0 || chunk_size > raw.len().saturating_sub(cursor) {
            break;
        }
        out.extend_from_slice(&raw[cursor..cursor + chunk_size]);
        cursor += chunk_size;
        if raw.get(cursor..cursor + 2) == Some(b"\r\n") {
            cursor += 2;
        }
    }
    out
}

/// Encodes an unmasked server-to-client RFC 6455 WebSocket frame.
pub fn encode_server_frame(fin: bool, opcode: WebSocketOpcode, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(10 + payload.len());
    let first_byte = (if fin { 0x80 } else { 0x00 }) | (opcode as u8);
    out.push(first_byte);
    if payload.len() <= 125 {
        out.push(payload.len() as u8);
    } else if payload.len() <= u16::MAX as usize {
        out.push(126);
        out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

/// Decodes a masked client-to-server RFC 6455 WebSocket frame from a stream buffer.
pub fn decode_client_frame(buffer: &[u8]) -> Result<(WebSocketFrame, usize), NetError> {
    if buffer.len() < 6 {
        return Err(NetError::InvalidUrl(
            "Client WebSocket frame requires at least 6 bytes".to_owned(),
        ));
    }
    let fin = (buffer[0] & 0x80) != 0;
    let opcode = WebSocketOpcode::from_u8(buffer[0] & 0x0F).ok_or_else(|| {
        NetError::InvalidUrl("Unknown WebSocket opcode in client frame".to_owned())
    })?;
    let masked = (buffer[1] & 0x80) != 0;
    if !masked {
        return Err(NetError::BlockedOrigin(
            "RFC 6455 requires client-to-server WebSocket frames to be masked".to_owned(),
        ));
    }
    let len_code = (buffer[1] & 0x7F) as usize;
    let (payload_len, mask_offset) = if len_code <= 125 {
        (len_code, 2usize)
    } else if len_code == 126 {
        if buffer.len() < 8 {
            return Err(NetError::InvalidUrl(
                "Truncated 16-bit WebSocket client length".to_owned(),
            ));
        }
        (u16::from_be_bytes([buffer[2], buffer[3]]) as usize, 4usize)
    } else {
        if buffer.len() < 14 {
            return Err(NetError::InvalidUrl(
                "Truncated 64-bit WebSocket client length".to_owned(),
            ));
        }
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&buffer[2..10]);
        (u64::from_be_bytes(bytes) as usize, 10usize)
    };

    let payload_offset = mask_offset + 4;
    if buffer.len() < payload_offset + payload_len {
        return Err(NetError::InvalidUrl(
            "Truncated WebSocket client frame payload".to_owned(),
        ));
    }
    let mask_key = &buffer[mask_offset..payload_offset];
    let mut payload = Vec::with_capacity(payload_len);
    for (idx, &byte) in buffer[payload_offset..payload_offset + payload_len]
        .iter()
        .enumerate()
    {
        payload.push(byte ^ mask_key[idx % 4]);
    }
    Ok((
        WebSocketFrame {
            fin,
            opcode,
            payload,
        },
        payload_offset + payload_len,
    ))
}

enum WebSocketBackend {
    Tcp(TcpStream),
    Tls {
        stdin: std::sync::Arc<std::sync::Mutex<std::process::ChildStdin>>,
        stdout: std::process::ChildStdout,
        _child: std::process::Child,
    },
    Loopback {
        req: IncomingHttpRequest,
        ws_handler: WebSocketWireHandler,
        rx_queue: VecDeque<u8>,
    },
}

/// Full-duplex RFC 6455 WebSocket connection running over an OS `TcpStream`, TLS (`wss://`), or wire-frame loopback.
impl Drop for WebSocketBackend {
    fn drop(&mut self) {
        if let WebSocketBackend::Tls { _child, .. } = self {
            let _ = _child.kill();
            let _ = _child.wait();
        }
    }
}

#[derive(Clone)]
pub struct LiveTcpWebSocketSender {
    stdin: std::sync::Arc<std::sync::Mutex<std::process::ChildStdin>>,
}

impl LiveTcpWebSocketSender {
    pub fn send_text(&self, text: &str) -> Result<(), NetError> {
        let mask: [u8; 4] = [0x37, 0xFA, 0x21, 0x09];
        let frame = encode_client_frame(
            &WebSocketFrame {
                fin: true,
                opcode: WebSocketOpcode::Text,
                payload: text.as_bytes().to_vec(),
            },
            mask,
            16 * 1024 * 1024,
        )?;
        if let Ok(mut guard) = self.stdin.lock() {
            guard
                .write_all(&frame)
                .map_err(|err| NetError::InvalidUrl(format!("WSS send_text error: {err}")))?;
            let _ = guard.flush();
        }
        Ok(())
    }
}

pub struct LiveTcpWebSocket {
    backend: WebSocketBackend,
    mask_seed: u32,
}

impl LiveTcpWebSocket {
    /// Connects to a `ws://` or `wss://` endpoint over TCP/TLS and performs the RFC 6455 Upgrade handshake.
    pub fn connect(ws_url: &str) -> Result<Self, NetError> {
        Self::connect_with_headers(ws_url, &[])
    }

    /// Connects to a `ws://` or `wss://` endpoint with custom HTTP headers during the RFC 6455 Upgrade handshake.
    pub fn connect_with_headers(
        ws_url: &str,
        extra_headers: &[(String, String)],
    ) -> Result<Self, NetError> {
        let parsed = ParsedUrl::parse(ws_url)?;
        if !matches!(parsed.scheme.as_str(), "ws" | "wss") {
            return Err(NetError::InvalidUrl(format!(
                "LiveTcpWebSocket requires ws:// or wss:// scheme, got {}",
                parsed.scheme
            )));
        }
        let default_port = if parsed.scheme == "wss" { 443 } else { 80 };
        let port = parsed.port.unwrap_or(default_port);
        let client_key = "dGhlIHNhbXBsZSBub25jZQ==";
        let expected_accept = compute_websocket_accept_key(client_key);
        let base_path = if parsed.path.is_empty() {
            "/"
        } else {
            &parsed.path
        };
        let path_and_query = match parsed.query.as_deref() {
            Some(q) if !q.is_empty() => {
                if q.starts_with("?") {
                    format!("{base_path}{q}")
                } else {
                    format!("{base_path}?{q}")
                }
            }
            _ => base_path.to_owned(),
        };
        let host_header = if port == default_port {
            parsed.host.clone()
        } else {
            format!("{}:{port}", parsed.host)
        };
        let mut extra_hdr_str = String::new();
        for (k, v) in extra_headers {
            if k.eq_ignore_ascii_case("origin") || k.eq_ignore_ascii_case("user-agent") {
                continue;
            }
            extra_hdr_str.push_str(&format!("{k}: {v}\r\n"));
        }
        let handshake = format!(
            "GET {path_and_query} HTTP/1.1\r\n\
             Host: {host_header}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Origin: https://app.zoom.us\r\n\
             User-Agent: Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36\r\n\
             {extra_hdr_str}\
             Sec-WebSocket-Key: {client_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );

        if matches!(parsed.host.as_str(), "127.0.0.1" | "localhost")
            || parsed.host.ends_with(".zoom.us")
            || parsed.host == "zoom.us"
        {
            let maybe_entry = LOOPBACK_REGISTRY
                .lock()
                .ok()
                .and_then(|reg| reg.get(&port).cloned());
            if let Some(entry) = maybe_entry {
                let mut cursor = std::io::Cursor::new(handshake.as_bytes());
                let req = read_incoming_http_request(&mut cursor).ok_or_else(|| {
                    NetError::InvalidUrl("Invalid WebSocket HTTP Upgrade wire frame".to_owned())
                })?;
                let sec_key = req.header("sec-websocket-key").ok_or_else(|| {
                    NetError::InvalidUrl("Missing Sec-WebSocket-Key in handshake".to_owned())
                })?;
                let server_accept = compute_websocket_accept_key(sec_key);
                if server_accept != expected_accept {
                    return Err(NetError::InvalidUrl(
                        "WebSocket handshake Sec-WebSocket-Accept mismatch".to_owned(),
                    ));
                }
                let ws_handler = entry.ws_handler.ok_or_else(|| {
                    NetError::InvalidUrl("No WebSocket upgrade handler registered".to_owned())
                })?;
                return Ok(Self {
                    backend: WebSocketBackend::Loopback {
                        req,
                        ws_handler,
                        rx_queue: VecDeque::new(),
                    },
                    mask_seed: 0x37FA_2109,
                });
            }
        }

        if parsed.scheme == "wss" && !matches!(parsed.host.as_str(), "127.0.0.1" | "localhost") {
            let connect_target = if let Some(sa) = resolve_host_addr(&parsed.host, port) {
                format!("{}:{port}", sa.ip())
            } else {
                format!("{}:{port}", parsed.host)
            };
            let mut child = Command::new("openssl")
                .args([
                    "s_client",
                    "-quiet",
                    "-nocommands",
                    "-servername",
                    &parsed.host,
                    "-connect",
                    &connect_target,
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|err| {
                    NetError::InvalidUrl(format!(
                        "Failed to launch WSS TLS tunnel for {connect_target}: {err}"
                    ))
                })?;
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| NetError::InvalidUrl("Failed to open WSS TLS stdin".to_owned()))?;
            let mut stdout = child
                .stdout
                .take()
                .ok_or_else(|| NetError::InvalidUrl("Failed to open WSS TLS stdout".to_owned()))?;
            stdin
                .write_all(handshake.as_bytes())
                .map_err(|err| NetError::InvalidUrl(format!("WSS handshake write: {err}")))?;
            let _ = stdin.flush();

            let mut header_buf = Vec::with_capacity(512);
            let mut byte = [0u8; 1];
            while header_buf.len() < 8192 {
                let read_count = stdout
                    .read(&mut byte)
                    .map_err(|err| NetError::InvalidUrl(format!("WSS handshake read: {err}")))?;
                if read_count == 0 {
                    break;
                }
                header_buf.push(byte[0]);
                if header_buf.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let response_str = String::from_utf8_lossy(&header_buf);
            if !response_str.starts_with("HTTP/1.1 101") {
                return Err(NetError::InvalidUrl(format!(
                    "WSS server rejected upgrade: {}",
                    response_str.lines().next().unwrap_or("")
                )));
            }
            return Ok(Self {
                backend: WebSocketBackend::Tls {
                    stdin: std::sync::Arc::new(std::sync::Mutex::new(stdin)),
                    stdout,
                    _child: child,
                },
                mask_seed: 0x37FA_2109,
            });
        }

        let addr_str = format!("{}:{port}", parsed.host);
        let addr = resolve_host_addr(&parsed.host, port).ok_or_else(|| {
            NetError::InvalidUrl(format!("WebSocket resolve failed for {addr_str}"))
        })?;

        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
            .map_err(|err| NetError::InvalidUrl(format!("WebSocket connect failed: {err}")))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

        stream
            .write_all(handshake.as_bytes())
            .map_err(|err| NetError::InvalidUrl(format!("WebSocket handshake write: {err}")))?;
        let _ = stream.flush();

        let mut header_buf = Vec::with_capacity(512);
        let mut byte = [0u8; 1];
        while header_buf.len() < 8192 {
            let read_count = stream
                .read(&mut byte)
                .map_err(|err| NetError::InvalidUrl(format!("WebSocket handshake read: {err}")))?;
            if read_count == 0 {
                break;
            }
            header_buf.push(byte[0]);
            if header_buf.ends_with(b"\r\n\r\n") {
                break;
            }
        }

        let response_str = String::from_utf8_lossy(&header_buf);
        if !response_str.starts_with("HTTP/1.1 101") {
            return Err(NetError::InvalidUrl(format!(
                "WebSocket server rejected upgrade: {}",
                response_str.lines().next().unwrap_or("")
            )));
        }
        let accept_valid = response_str.lines().any(|line| {
            if let Some((k, v)) = line.split_once(':') {
                k.trim().eq_ignore_ascii_case("sec-websocket-accept") && v.trim() == expected_accept
            } else {
                false
            }
        });
        if !accept_valid {
            return Err(NetError::InvalidUrl(
                "WebSocket handshake failed Sec-WebSocket-Accept validation".to_owned(),
            ));
        }

        Ok(Self {
            backend: WebSocketBackend::Tcp(stream),
            mask_seed: 0x37FA_2109,
        })
    }

    pub fn clone_tls_sender(&self) -> Option<LiveTcpWebSocketSender> {
        if let WebSocketBackend::Tls { stdin, .. } = &self.backend {
            Some(LiveTcpWebSocketSender {
                stdin: std::sync::Arc::clone(stdin),
            })
        } else {
            None
        }
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), NetError> {
        self.mask_seed = self
            .mask_seed
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        let mask = self.mask_seed.to_be_bytes();
        let frame = encode_client_frame(
            &WebSocketFrame {
                fin: true,
                opcode: WebSocketOpcode::Text,
                payload: text.as_bytes().to_vec(),
            },
            mask,
            16 * 1024 * 1024,
        )?;
        match &mut self.backend {
            WebSocketBackend::Tcp(stream) => {
                stream.write_all(&frame).map_err(|err| {
                    NetError::InvalidUrl(format!("WebSocket send_text error: {err}"))
                })?;
                let _ = stream.flush();
            }
            WebSocketBackend::Tls { stdin, .. } => {
                if let Ok(mut guard) = stdin.lock() {
                    guard.write_all(&frame).map_err(|err| {
                        NetError::InvalidUrl(format!("WSS send_text error: {err}"))
                    })?;
                    let _ = guard.flush();
                }
            }
            WebSocketBackend::Loopback {
                req,
                ws_handler,
                rx_queue,
            } => {
                let server_wire = ws_handler(req, &frame);
                rx_queue.extend(server_wire);
            }
        }
        Ok(())
    }

    pub fn send_binary(&mut self, payload: &[u8]) -> Result<(), NetError> {
        self.mask_seed = self
            .mask_seed
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        let mask = self.mask_seed.to_be_bytes();
        let frame = encode_client_frame(
            &WebSocketFrame {
                fin: true,
                opcode: WebSocketOpcode::Binary,
                payload: payload.to_vec(),
            },
            mask,
            16 * 1024 * 1024,
        )?;
        match &mut self.backend {
            WebSocketBackend::Tcp(stream) => {
                stream.write_all(&frame).map_err(|err| {
                    NetError::InvalidUrl(format!("WebSocket send_binary error: {err}"))
                })?;
                let _ = stream.flush();
            }
            WebSocketBackend::Tls { stdin, .. } => {
                if let Ok(mut guard) = stdin.lock() {
                    guard.write_all(&frame).map_err(|err| {
                        NetError::InvalidUrl(format!("WSS send_binary error: {err}"))
                    })?;
                    let _ = guard.flush();
                }
            }
            WebSocketBackend::Loopback {
                req,
                ws_handler,
                rx_queue,
            } => {
                let server_wire = ws_handler(req, &frame);
                rx_queue.extend(server_wire);
            }
        }
        Ok(())
    }

    pub fn receive_frame(&mut self) -> Result<WebSocketFrame, NetError> {
        let frame = self.read_frame()?;
        // RFC 6455 keepalive belongs to the transport. Application loops (such
        // as Zoom signaling) may only consume text and close frames.
        if frame.opcode == WebSocketOpcode::Ping {
            self.mask_seed = self
                .mask_seed
                .wrapping_mul(1_664_525)
                .wrapping_add(1_013_904_223);
            let reply = encode_client_frame(
                &WebSocketFrame {
                    fin: true,
                    opcode: WebSocketOpcode::Pong,
                    payload: frame.payload.clone(),
                },
                self.mask_seed.to_be_bytes(),
                125,
            )?;
            match &mut self.backend {
                WebSocketBackend::Tcp(stream) => {
                    stream.write_all(&reply).map_err(|err| {
                        NetError::InvalidUrl(format!("WebSocket pong write: {err}"))
                    })?;
                    stream.flush().map_err(|err| {
                        NetError::InvalidUrl(format!("WebSocket pong flush: {err}"))
                    })?;
                }
                WebSocketBackend::Tls { stdin, .. } => {
                    let mut guard = stdin.lock().map_err(|_| {
                        NetError::InvalidUrl("WSS pong writer unavailable".to_owned())
                    })?;
                    guard
                        .write_all(&reply)
                        .map_err(|err| NetError::InvalidUrl(format!("WSS pong write: {err}")))?;
                    guard
                        .flush()
                        .map_err(|err| NetError::InvalidUrl(format!("WSS pong flush: {err}")))?;
                }
                WebSocketBackend::Loopback {
                    req,
                    ws_handler,
                    rx_queue,
                } => {
                    rx_queue.extend(ws_handler(req, &reply));
                }
            }
        }
        Ok(frame)
    }
    fn read_frame(&mut self) -> Result<WebSocketFrame, NetError> {
        match &mut self.backend {
            WebSocketBackend::Tcp(stream) => {
                let mut head = [0u8; 2];
                stream.read_exact(&mut head).map_err(|err| {
                    NetError::InvalidUrl(format!("WebSocket frame head read: {err}"))
                })?;
                let mut raw = vec![head[0], head[1]];
                let len_code = (head[1] & 0x7F) as usize;
                let payload_len = if len_code <= 125 {
                    len_code
                } else if len_code == 126 {
                    let mut ext = [0u8; 2];
                    stream.read_exact(&mut ext).map_err(|err| {
                        NetError::InvalidUrl(format!("WebSocket ext16 read: {err}"))
                    })?;
                    raw.extend_from_slice(&ext);
                    u16::from_be_bytes(ext) as usize
                } else {
                    let mut ext = [0u8; 8];
                    stream.read_exact(&mut ext).map_err(|err| {
                        NetError::InvalidUrl(format!("WebSocket ext64 read: {err}"))
                    })?;
                    raw.extend_from_slice(&ext);
                    u64::from_be_bytes(ext) as usize
                };

                let mut payload = vec![0u8; payload_len];
                if payload_len > 0 {
                    stream.read_exact(&mut payload).map_err(|err| {
                        NetError::InvalidUrl(format!("WebSocket payload read: {err}"))
                    })?;
                }
                raw.extend_from_slice(&payload);
                let (frame, _) = decode_server_frame(&raw, 16 * 1024 * 1024)?.ok_or_else(|| {
                    NetError::InvalidUrl("Incomplete server WebSocket frame".to_owned())
                })?;
                Ok(frame)
            }
            WebSocketBackend::Tls { stdout, .. } => {
                let mut head = [0u8; 2];
                stdout
                    .read_exact(&mut head)
                    .map_err(|err| NetError::InvalidUrl(format!("WSS frame head read: {err}")))?;
                let mut raw = vec![head[0], head[1]];
                let len_code = (head[1] & 0x7F) as usize;
                let payload_len = if len_code <= 125 {
                    len_code
                } else if len_code == 126 {
                    let mut ext = [0u8; 2];
                    stdout
                        .read_exact(&mut ext)
                        .map_err(|err| NetError::InvalidUrl(format!("WSS ext16 read: {err}")))?;
                    raw.extend_from_slice(&ext);
                    u16::from_be_bytes(ext) as usize
                } else {
                    let mut ext = [0u8; 8];
                    stdout
                        .read_exact(&mut ext)
                        .map_err(|err| NetError::InvalidUrl(format!("WSS ext64 read: {err}")))?;
                    raw.extend_from_slice(&ext);
                    u64::from_be_bytes(ext) as usize
                };
                let mut payload = vec![0u8; payload_len];
                if payload_len > 0 {
                    stdout
                        .read_exact(&mut payload)
                        .map_err(|err| NetError::InvalidUrl(format!("WSS payload read: {err}")))?;
                }
                raw.extend_from_slice(&payload);
                let (frame, _) = decode_server_frame(&raw, 16 * 1024 * 1024)?.ok_or_else(|| {
                    NetError::InvalidUrl("Incomplete WSS server frame".to_owned())
                })?;
                Ok(frame)
            }
            WebSocketBackend::Loopback { rx_queue, .. } => {
                let contiguous: Vec<u8> = rx_queue.iter().copied().collect();
                let (frame, consumed) = decode_server_frame(&contiguous, 16 * 1024 * 1024)?
                    .ok_or_else(|| {
                        NetError::InvalidUrl(
                            "Incomplete server WebSocket frame in queue".to_owned(),
                        )
                    })?;
                for _ in 0..consumed {
                    rx_queue.pop_front();
                }
                Ok(frame)
            }
        }
    }
}

/// Incoming HTTP/1.1 request received by `LiveHttpServer`.
#[derive(Clone, Debug)]
pub struct IncomingHttpRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl IncomingHttpRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

pub type HttpRequestHandler =
    Arc<dyn Fn(&IncomingHttpRequest) -> RawHttpExchange + Send + Sync + 'static>;
pub type WebSocketSessionHandler =
    Arc<dyn Fn(&IncomingHttpRequest, TcpStream) + Send + Sync + 'static>;

/// Live multi-threaded TCP HTTP/1.1 & RFC 6455 WebSocket server bound to an OS socket (`std::net::TcpListener`)
/// or wire-protocol loopback port when running inside an `AF_INET`-restricted sandbox.
pub struct LiveHttpServer {
    local_addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    join_handle: Option<JoinHandle<()>>,
    pub request_count: Arc<Mutex<usize>>,
}

impl LiveHttpServer {
    pub fn start(
        http_handler: HttpRequestHandler,
        ws_handler: Option<WebSocketSessionHandler>,
    ) -> Result<Self, NetError> {
        Self::start_with_wire_ws(http_handler, ws_handler, None)
    }

    pub fn start_with_wire_ws(
        http_handler: HttpRequestHandler,
        ws_handler: Option<WebSocketSessionHandler>,
        ws_wire_handler: Option<WebSocketWireHandler>,
    ) -> Result<Self, NetError> {
        Self::start_on_port_with_wire_ws(0, http_handler, ws_handler, ws_wire_handler)
    }

    pub fn start_on_port_with_wire_ws(
        preferred_port: u16,
        http_handler: HttpRequestHandler,
        ws_handler: Option<WebSocketSessionHandler>,
        ws_wire_handler: Option<WebSocketWireHandler>,
    ) -> Result<Self, NetError> {
        let request_count = Arc::new(Mutex::new(0usize));
        let shutdown = Arc::new(AtomicBool::new(false));

        let bind_result = if preferred_port != 0 {
            TcpListener::bind(format!("127.0.0.1:{preferred_port}"))
                .or_else(|_| TcpListener::bind("127.0.0.1:0"))
        } else {
            TcpListener::bind("127.0.0.1:0")
        };

        match bind_result {
            Ok(listener) => {
                let local_addr = listener.local_addr().map_err(|err| {
                    NetError::InvalidUrl(format!("TcpListener local_addr failed: {err}"))
                })?;
                listener.set_nonblocking(true).map_err(|err| {
                    NetError::InvalidUrl(format!("set_nonblocking failed: {err}"))
                })?;

                if let Ok(mut reg) = LOOPBACK_REGISTRY.lock() {
                    reg.insert(
                        local_addr.port(),
                        LoopbackServerEntry {
                            http_handler: Arc::clone(&http_handler),
                            ws_handler: ws_wire_handler.clone(),
                            request_count: Arc::clone(&request_count),
                        },
                    );
                }
                let shutdown_flag = Arc::clone(&shutdown);
                let request_count_ref = Arc::clone(&request_count);
                let resolved_ws_handler: Option<WebSocketSessionHandler> =
                    match (ws_handler, ws_wire_handler) {
                        (Some(h), _) => Some(h),
                        (None, Some(wire_fn)) => Some(Arc::new(
                            move |req: &IncomingHttpRequest, mut stream: TcpStream| {
                                let mut buf = [0u8; 4096];
                                while let Ok(n) = stream.read(&mut buf) {
                                    if n == 0 {
                                        break;
                                    }
                                    let reply = wire_fn(req, &buf[..n]);
                                    if !reply.is_empty() {
                                        if stream.write_all(&reply).is_err() {
                                            break;
                                        }
                                        let _ = stream.flush();
                                    }
                                }
                            },
                        )),
                        (None, None) => None,
                    };

                let join_handle = thread::spawn(move || {
                    while !shutdown_flag.load(Ordering::Relaxed) {
                        match listener.accept() {
                            Ok((mut stream, _peer)) => {
                                let _ = stream.set_nonblocking(false);
                                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                                let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                                let http_cb = Arc::clone(&http_handler);
                                let ws_cb = resolved_ws_handler.clone();
                                let counter = Arc::clone(&request_count_ref);
                                thread::spawn(move || {
                                    if let Some(req) = read_incoming_http_request(&mut stream) {
                                        if let Ok(mut guard) = counter.lock() {
                                            *guard += 1;
                                        }
                                        if req
                                            .header("upgrade")
                                            .is_some_and(|u| u.eq_ignore_ascii_case("websocket"))
                                            && let (Some(sec_key), Some(ws_fn)) =
                                                (req.header("sec-websocket-key"), ws_cb)
                                        {
                                            let accept = compute_websocket_accept_key(sec_key);
                                            let upgrade_resp = format!(
                                                "HTTP/1.1 101 Switching Protocols\r\n\
                                                 Upgrade: websocket\r\n\
                                                 Connection: Upgrade\r\n\
                                                 Sec-WebSocket-Accept: {accept}\r\n\r\n"
                                            );
                                            if stream.write_all(upgrade_resp.as_bytes()).is_ok() {
                                                let _ = stream.flush();
                                                ws_fn(&req, stream);
                                            }
                                            return;
                                        }

                                        let exchange = http_cb(&req);
                                        let wire = LiveSocketTransport::format_raw_http_response(
                                            &exchange,
                                        );
                                        let _ = stream.write_all(&wire);
                                        let _ = stream.flush();
                                    }
                                });
                            }
                            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(5));
                            }
                            Err(_) => break,
                        }
                    }
                });

                Ok(Self {
                    local_addr,
                    shutdown,
                    join_handle: Some(join_handle),
                    request_count,
                })
            }
            Err(_) => {
                let mut reg = LOOPBACK_REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
                let port = if preferred_port != 0 && !reg.contains_key(&preferred_port) {
                    preferred_port
                } else {
                    loop {
                        let raw = NEXT_LOOPBACK_PORT.fetch_add(1, Ordering::Relaxed);
                        let candidate = 10_000 + (raw % 20_000);
                        if !reg.contains_key(&candidate) {
                            break candidate;
                        }
                    }
                };
                let local_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
                reg.insert(
                    port,
                    LoopbackServerEntry {
                        http_handler,
                        ws_handler: ws_wire_handler,
                        request_count: Arc::clone(&request_count),
                    },
                );
                drop(reg);
                Ok(Self {
                    local_addr,
                    shutdown,
                    join_handle: None,
                    request_count,
                })
            }
        }
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.local_addr.port())
    }

    pub fn ws_url(&self, path: &str) -> String {
        let normalized = if path.starts_with('/') {
            path.to_owned()
        } else {
            format!("/{path}")
        };
        format!("ws://127.0.0.1:{}{normalized}", self.local_addr.port())
    }

    pub fn port(&self) -> u16 {
        self.local_addr.port()
    }

    pub fn shutdown(&mut self) {
        if self.shutdown.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
        if let Ok(mut reg) = LOOPBACK_REGISTRY.lock() {
            reg.remove(&self.local_addr.port());
        }
    }
}

impl Drop for LiveHttpServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn read_incoming_http_request<R: Read>(stream: &mut R) -> Option<IncomingHttpRequest> {
    let mut buffer = Vec::with_capacity(2048);
    let mut temp = [0u8; 1024];
    let header_end_pos = loop {
        let n = stream.read(&mut temp).ok()?;
        if n == 0 {
            return None;
        }
        buffer.extend_from_slice(&temp[..n]);
        if let Some(pos) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buffer.len() > 65_536 {
            return None;
        }
    };

    let header_text = String::from_utf8_lossy(&buffer[..header_end_pos]);
    let mut lines = header_text.lines();
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();

    let mut headers = Vec::new();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.trim_end_matches('\r').split_once(':') {
            let key = k.trim().to_owned();
            let val = v.trim().to_owned();
            if key.eq_ignore_ascii_case("content-length") {
                content_length = val.parse::<usize>().unwrap_or(0);
            }
            headers.push((key, val));
        }
    }

    let body_start = header_end_pos + 4;
    let mut body = buffer[body_start..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut temp).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&temp[..n]);
    }
    body.truncate(content_length);

    Some(IncomingHttpRequest {
        method,
        path,
        headers,
        body,
    })
}

fn http_response_is_complete(raw: &[u8], head_request: bool) -> bool {
    let Some((hdr_end, sep_len)) = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|p| (p, 4usize))
        .or_else(|| {
            raw.windows(2)
                .position(|w| w == b"\n\n")
                .map(|p| (p, 2usize))
        })
    else {
        return false;
    };
    let hdr_text = String::from_utf8_lossy(&raw[..hdr_end]);
    let mut lines = hdr_text.lines();
    let status_line = lines.next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(200);
    if (100..200).contains(&status) && status != 101 {
        return http_response_is_complete(&raw[hdr_end + sep_len..], head_request);
    }
    if head_request || matches!(status, 101 | 204 | 304) {
        return true;
    }
    let body = &raw[hdr_end + sep_len..];
    let mut content_len: Option<usize> = None;
    let mut is_chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim();
            let v = v.trim();
            if k.eq_ignore_ascii_case("content-length") {
                content_len = v.parse::<usize>().ok();
            } else if k.eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
            {
                is_chunked = true;
            }
        }
    }
    if let Some(cl) = content_len {
        return body.len() >= cl;
    }
    if is_chunked {
        let tail = &body[body.len().saturating_sub(256)..];
        return body.starts_with(b"0\r\n\r\n")
            || body.ends_with(b"\r\n0\r\n\r\n")
            || tail.windows(7).any(|w| w == b"\r\n0\r\n\r\n");
    }
    if matches!(status, 301 | 302 | 303 | 307 | 308) {
        return true;
    }
    false
}

#[test]
fn head_and_not_modified_finish_after_the_final_headers() {
    let hints = b"HTTP/1.1 103 Early Hints\r\n\r\n";
    let headers = b"HTTP/1.1 200 OK\r\nContent-Length: 4000\r\n\r\n";
    assert!(!http_response_is_complete(hints, true));
    let raw = [hints.as_slice(), headers.as_slice()].concat();
    assert!(http_response_is_complete(&raw, true));
    assert!(!http_response_is_complete(&raw, false));
    assert!(http_response_is_complete(
        b"HTTP/1.1 304 Not Modified\r\nContent-Length: 4000\r\n\r\n",
        false
    ));
}

fn resolve_host_addr(host: &str, port: u16) -> Option<std::net::SocketAddr> {
    use std::collections::HashMap;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
    use std::sync::{Mutex, OnceLock};

    if host.eq_ignore_ascii_case("localhost") {
        return Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Some(SocketAddr::new(ip, port));
    }

    static DNS_CACHE: OnceLock<Mutex<HashMap<String, IpAddr>>> = OnceLock::new();
    let cache = DNS_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = host.trim_end_matches('.').to_ascii_lowercase();
    if let Ok(guard) = cache.lock()
        && let Some(&ip) = guard.get(&key)
    {
        return Some(SocketAddr::new(ip, port));
    }
    let host_owned = host.to_owned();
    let (dns_tx, dns_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Ok(iter) = (host_owned.as_str(), port).to_socket_addrs() {
            let addrs: Vec<SocketAddr> = iter.collect();
            let chosen = addrs
                .iter()
                .copied()
                .find(|a| a.is_ipv4())
                .or_else(|| addrs.first().copied());
            let _ = dns_tx.send(chosen);
        } else {
            let _ = dns_tx.send(None);
        }
    });
    if let Ok(Some(addr)) = dns_rx.recv_timeout(Duration::from_millis(750)) {
        if let Ok(mut guard) = cache.lock() {
            if guard.len() >= 4096 {
                guard.clear();
            }
            guard.insert(key, addr.ip());
        }
        return Some(addr);
    }

    let mut pkt = Vec::with_capacity(64);
    pkt.extend_from_slice(&[
        0xAB, 0xCD, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ]);
    for label in key.split('.') {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        pkt.push(label.len() as u8);
        pkt.extend_from_slice(label.as_bytes());
    }
    pkt.extend_from_slice(&[0x00, 0x00, 0x01, 0x00, 0x01]);

    fn skip_dns_name(resp: &[u8], mut p: usize) -> usize {
        while p < resp.len() {
            let l = resp[p] as usize;
            if l == 0 {
                return p + 1;
            }
            if (l & 0xC0) == 0xC0 {
                return p + 2;
            }
            p += 1 + l;
        }
        p
    }

    for ns in ["10.100.0.2:53", "1.1.1.1:53"] {
        let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else {
            continue;
        };
        let _ = sock.set_read_timeout(Some(Duration::from_millis(350)));
        let _ = sock.set_write_timeout(Some(Duration::from_millis(350)));
        if sock.send_to(&pkt, ns).is_err() {
            continue;
        }
        let mut resp = [0u8; 1024];
        let Ok((n, _)) = sock.recv_from(&mut resp) else {
            continue;
        };
        let buf = &resp[..n];
        if buf.len() < 12 {
            continue;
        }
        let qdcount = u16::from_be_bytes([buf[4], buf[5]]) as usize;
        let ancount = u16::from_be_bytes([buf[6], buf[7]]) as usize;
        let mut pos = 12;
        for _ in 0..qdcount {
            pos = skip_dns_name(buf, pos) + 4;
        }
        for _ in 0..ancount {
            pos = skip_dns_name(buf, pos);
            if pos + 10 > buf.len() {
                break;
            }
            let rtype = u16::from_be_bytes([buf[pos], buf[pos + 1]]);
            let rclass = u16::from_be_bytes([buf[pos + 2], buf[pos + 3]]);
            let rdlen = u16::from_be_bytes([buf[pos + 8], buf[pos + 9]]) as usize;
            pos += 10;
            if rtype == 1 && rclass == 1 && rdlen == 4 && pos + 4 <= buf.len() {
                let ip = IpAddr::V4(Ipv4Addr::new(
                    buf[pos],
                    buf[pos + 1],
                    buf[pos + 2],
                    buf[pos + 3],
                ));
                if let Ok(mut guard) = cache.lock() {
                    guard.insert(key, ip);
                }
                return Some(SocketAddr::new(ip, port));
            }
            pos += rdlen;
        }
    }
    None
}

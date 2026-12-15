pub mod cookies;
pub mod cors;
pub mod csp;
pub mod http_client;
pub mod h2_upload;
pub mod policy;
pub mod socket_transport;
pub mod url;
pub mod websocket;

pub use cookies::{Cookie, CookieJar, SameSite};
pub use cors::{
    BrowserIdentity, CorsPreflightCache, CorsPreflightEntry, FetchCredentials, check_cors,
    check_preflight, cors_response_headers, create_browser_identity, needs_preflight,
    unsafe_cors_headers,
};
pub use csp::ContentSecurityPolicy;
pub use http_client::{
    HttpClient, HttpResponse, HttpTransport, InMemoryTransport, OriginRequestPacer,
    RawHttpExchange, RetryAfterAdvice, parse_retry_after,
};
pub use policy::NetworkPolicy;
pub use socket_transport::{
    IncomingHttpRequest, LiveHttpServer, LiveSocketTransport, LiveTcpWebSocket,
    LiveTcpWebSocketSender, compute_websocket_accept_key, decode_client_frame, encode_server_frame,
};
pub use url::{NetError, ParsedUrl};
pub use websocket::{
    WebSocketFrame, WebSocketIncomingEvent, WebSocketOpcode, WebSocketReceiver,
    WebSocketServerFrameHeader, decode_server_frame, encode_client_frame,
    inspect_server_frame_header,
};

pub mod webauthn;
pub use webauthn::{
    CborValue, WebAuthnAttestation, decode_cbor, encode_cbor, synthesize_webauthn_credential,
};

pub use webauthn::{
    decode_ctap_hid_packets, encode_ctap_hid_packets, hmac_sha256, sha256, sha256_hex,
};

/// Returns whether `mime_type` is a valid Worker JavaScript MIME type (`src/worker-fetch.ts`).
pub fn is_worker_javascript_mime_type(mime_type: &str) -> bool {
    let clean = mime_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        clean.as_str(),
        "application/ecmascript"
            | "application/javascript"
            | "application/x-ecmascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "text/javascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
            | "text/x-ecmascript"
            | "text/x-javascript"
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerScriptSource {
    pub url: String,
    pub source: String,
    pub string_compilation_allowed: bool,
    pub wasm_compilation_allowed: bool,
}

/// Validates a classic/module Worker script response against same-origin policy, HTTP 200 status,
/// JavaScript MIME type, byte bounds, and optional response CSP header (`src/worker-fetch.ts`).
pub fn validate_worker_script_response(
    document_url: &str,
    script_url: &str,
    status: u16,
    content_type: &str,
    csp_header: Option<&str>,
    body: &str,
    max_bytes: usize,
) -> Result<WorkerScriptSource, NetError> {
    let doc = ParsedUrl::parse(document_url)?;
    let target = ParsedUrl::parse(script_url)?;
    if doc.origin() != target.origin() {
        return Err(NetError::BlockedOrigin(
            "Classic Worker source must be same-origin".to_owned(),
        ));
    }
    if status != 200 {
        return Err(NetError::BlockedOrigin(format!(
            "Worker script response status must be 200 (got {status})"
        )));
    }
    if !is_worker_javascript_mime_type(content_type) {
        return Err(NetError::BlockedOrigin(
            "Worker script requires a JavaScript MIME type".to_owned(),
        ));
    }
    if body.len() > max_bytes {
        return Err(NetError::ResourceLimit(
            "Worker script byte limit exceeded".to_owned(),
        ));
    }
    let (string_compilation_allowed, wasm_compilation_allowed) = match csp_header {
        Some(raw) if !raw.trim().is_empty() => {
            let lower = raw.to_ascii_lowercase();
            (
                lower.contains("'unsafe-eval'"),
                lower.contains("'wasm-unsafe-eval'") || lower.contains("'unsafe-eval'"),
            )
        }
        _ => (true, true),
    };
    Ok(WorkerScriptSource {
        url: target.href(),
        source: body.to_owned(),
        string_compilation_allowed,
        wasm_compilation_allowed,
    })
}

/// Validates RFC 6455 WebSocket subprotocol tokens (`<= 32` distinct ASCII HTTP tokens of `1..=256` chars),
/// mirroring `src/websocket-protocols.ts` (`validateWebSocketProtocols`).
pub fn validate_websocket_protocols(protocols: &[&str]) -> Result<Vec<String>, NetError> {
    if protocols.len() > 32 {
        return Err(NetError::InvalidUrl(
            "WebSocket protocols must be an array of at most 32 tokens".to_owned(),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::with_capacity(protocols.len());
    for &proto in protocols {
        if proto.is_empty()
            || proto.len() > 256
            || !proto.bytes().all(is_http_token_byte)
            || !seen.insert(proto)
        {
            return Err(NetError::InvalidUrl(
                "WebSocket protocols must be distinct ASCII HTTP tokens of at most 256 characters"
                    .to_owned(),
            ));
        }
        out.push(proto.to_owned());
    }
    Ok(out)
}

fn is_http_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// Options for setting a host-only cookie via `cookie-set` (`src/cookie-commands.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CookieSetOptions {
    pub domain: Option<String>,
    pub path: Option<String>,
    pub http_only: Option<bool>,
    pub secure: Option<bool>,
    pub same_site: Option<String>,
    pub expires: Option<i64>,
}

/// Validates a `--domain` filter for `cookie-list` (`src/cookie-commands.ts` `domainFilter`).
pub fn validate_cookie_domain_filter(value: &str) -> Result<String, NetError> {
    if value.is_empty()
        || value.len() > 16_384
        || value
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '/' | '@' | '?' | '#' | '\\'))
    {
        return Err(NetError::InvalidUrl(
            "Invalid cookie domain filter".to_owned(),
        ));
    }
    let parsed = ParsedUrl::parse(&format!("http://{value}"))
        .map_err(|_| NetError::InvalidUrl("Invalid cookie domain filter".to_owned()))?;
    if parsed.port.is_some() || parsed.host != value.to_ascii_lowercase() || value != parsed.host {
        return Err(NetError::InvalidUrl(
            "Cookie domain filter must be an exact hostname".to_owned(),
        ));
    }
    Ok(parsed.host)
}

/// Builds a `Set-Cookie` header string from a cookie command (`src/cookie-commands.ts` `setHeader`).
pub fn build_cookie_set_header(
    name: &str,
    value: &str,
    options: &CookieSetOptions,
) -> Result<String, NetError> {
    if name.is_empty() || !name.bytes().all(is_http_token_byte) {
        return Err(NetError::InvalidUrl("Invalid cookie name".to_owned()));
    }
    let unquoted = if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        &value[1..value.len() - 1]
    } else {
        value
    };
    if !unquoted.bytes().all(|b| {
        matches!(
            b,
            0x21 | 0x23..=0x2B | 0x2D..=0x3A | 0x3C..=0x5B | 0x5D..=0x7E
        )
    }) {
        return Err(NetError::InvalidUrl("Invalid cookie value".to_owned()));
    }
    if options.domain.is_some() {
        return Err(NetError::InvalidUrl(
            "Domain cookies are unsupported; omit --domain for a host-only cookie".to_owned(),
        ));
    }
    let mut parts = vec![format!("{name}={value}")];
    if let Some(ref path) = options.path {
        if !path.starts_with('/')
            || path.len() > 1024
            || path.trim() != path
            || path
                .bytes()
                .any(|b| !(0x20..=0x7E).contains(&b) || b == b';')
        {
            return Err(NetError::InvalidUrl("Invalid cookie path".to_owned()));
        }
        parts.push(format!("Path={path}"));
    }
    if options.http_only == Some(true) {
        parts.push("HttpOnly".to_owned());
    }
    if options.secure == Some(true) {
        parts.push("Secure".to_owned());
    }
    if let Some(ref same_site) = options.same_site {
        if !matches!(
            same_site.to_ascii_lowercase().as_str(),
            "strict" | "lax" | "none"
        ) {
            return Err(NetError::InvalidUrl(
                "Invalid cookie SameSite policy".to_owned(),
            ));
        }
        parts.push(format!("SameSite={same_site}"));
    }
    if let Some(expires) = options.expires {
        if !(-1..=253_402_300_799).contains(&expires) {
            return Err(NetError::InvalidUrl(
                "Cookie expiry must be whole Unix seconds or -1 for a session cookie".to_owned(),
            ));
        }
        if expires != -1 {
            parts.push(format!("Max-Age={expires}"));
        }
    }
    Ok(parts.join("; "))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RouteToken {
    Literal(char),
    Star,
    Deep,
    Directory,
    DirectoryLoop,
}

fn expand_brace_route_pattern(pattern: &str) -> Result<Vec<String>, String> {
    let mut variants = vec![pattern.to_owned()];
    loop {
        let mut changed = false;
        let mut next = Vec::new();
        for variant in &variants {
            let chars: Vec<char> = variant.chars().collect();
            let mut opening = None;
            let mut i = 0usize;
            while i < chars.len() {
                if chars[i] == '\\' {
                    i += 2;
                    continue;
                }
                if chars[i] == '}' {
                    return Err("Invalid route glob pattern".to_owned());
                }
                if chars[i] == '{' {
                    opening = Some(i);
                    break;
                }
                i += 1;
            }
            let Some(open_idx) = opening else {
                next.push(variant.clone());
                continue;
            };
            let mut depth = 1usize;
            let mut start = open_idx + 1;
            let mut closing = None;
            let mut choices = Vec::new();
            let mut j = start;
            while j < chars.len() {
                if chars[j] == '\\' {
                    j += 2;
                    continue;
                }
                if chars[j] == '{' {
                    depth += 1;
                } else if chars[j] == '}' {
                    depth -= 1;
                }
                if depth == 0 || (depth == 1 && chars[j] == ',') {
                    if j == start {
                        return Err("Invalid route glob pattern".to_owned());
                    }
                    choices.push(chars[start..j].iter().collect::<String>());
                    start = j + 1;
                }
                if depth == 0 {
                    closing = Some(j);
                    break;
                }
                j += 1;
            }
            let Some(close_idx) = closing else {
                return Err("Invalid route glob pattern".to_owned());
            };
            if choices.len() < 2 {
                return Err("Invalid route glob pattern".to_owned());
            }
            let prefix: String = chars[..open_idx].iter().collect();
            let suffix: String = chars[close_idx + 1..].iter().collect();
            for choice in choices {
                next.push(format!("{prefix}{choice}{suffix}"));
            }
            if next.len() > 32 {
                return Err("Route glob expansion limit exceeded".to_owned());
            }
            changed = true;
        }
        variants = next;
        if !changed {
            return Ok(variants);
        }
    }
}

/// Brace-expanding NFA route glob matcher (`src/route-pattern.ts`).
#[derive(Debug, Clone)]
pub struct RoutePattern {
    alternatives: Vec<Vec<RouteToken>>,
}

impl RoutePattern {
    pub fn new(pattern: &str) -> Result<Self, String> {
        if pattern.is_empty() || pattern.len() > 512 || pattern.chars().any(char::is_control) {
            return Err("Invalid route glob pattern".to_owned());
        }
        let variants = expand_brace_route_pattern(pattern)?;
        let mut alternatives = Vec::with_capacity(variants.len());
        let mut total_tokens = 0usize;
        for variant in variants {
            let chars: Vec<char> = variant.chars().collect();
            let mut tokens = Vec::new();
            let mut i = 0usize;
            while i < chars.len() {
                if chars[i] == '\\' {
                    i += 1;
                    if i == chars.len() {
                        return Err("Invalid route glob pattern".to_owned());
                    }
                    tokens.push(RouteToken::Literal(chars[i]));
                } else if chars[i] == '*' {
                    if chars.get(i + 1) != Some(&'*') {
                        tokens.push(RouteToken::Star);
                    } else {
                        while chars.get(i + 1) == Some(&'*') {
                            i += 1;
                        }
                        if chars.get(i + 1) == Some(&'/') {
                            i += 1;
                            tokens.push(RouteToken::Directory);
                            tokens.push(RouteToken::DirectoryLoop);
                        } else {
                            tokens.push(RouteToken::Deep);
                        }
                    }
                } else {
                    tokens.push(RouteToken::Literal(chars[i]));
                }
                i += 1;
            }
            total_tokens += tokens.len();
            if total_tokens > 4096 {
                return Err("Route glob state limit exceeded".to_owned());
            }
            alternatives.push(tokens);
        }
        Ok(Self { alternatives })
    }

    pub fn matches(&self, value: &str) -> bool {
        let value_chars: Vec<char> = value.chars().collect();
        for tokens in &self.alternatives {
            let mut current = vec![false; tokens.len() + 1];
            let mut next = vec![false; tokens.len() + 1];
            let closure = |states: &mut [bool]| {
                for idx in 0..tokens.len() {
                    if !states[idx] {
                        continue;
                    }
                    match tokens[idx] {
                        RouteToken::Star | RouteToken::Deep | RouteToken::Directory => {
                            states[idx + 1] = true;
                            if tokens[idx] == RouteToken::Directory && idx + 2 < states.len() {
                                states[idx + 2] = true;
                            }
                        }
                        _ => {}
                    }
                }
            };
            current[0] = true;
            closure(&mut current);
            for &ch in &value_chars {
                next.fill(false);
                for idx in 0..tokens.len() {
                    if !current[idx] {
                        continue;
                    }
                    match tokens[idx] {
                        RouteToken::Literal(c) if c == ch => {
                            next[idx + 1] = true;
                        }
                        RouteToken::Deep => {
                            next[idx] = true;
                        }
                        RouteToken::DirectoryLoop => {
                            next[idx] = true;
                            if ch == '/' {
                                next[idx + 1] = true;
                            }
                        }
                        RouteToken::Star if ch != '/' => {
                            next[idx] = true;
                        }
                        _ => {}
                    }
                }
                closure(&mut next);
                std::mem::swap(&mut current, &mut next);
            }
            if current[tokens.len()] {
                return true;
            }
        }
        false
    }
}

/// W3C Subresource Integrity hash algorithm (`src/subresource-integrity.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum IntegrityAlgorithm {
    Sha256,
    Sha384,
    Sha512,
}

/// Parsed W3C Subresource Integrity metadata (`src/subresource-integrity.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrityMetadata {
    pub algorithm: IntegrityAlgorithm,
    pub values: Vec<String>,
}

/// Parses an `integrity` attribute string and selects the strongest digest algorithm (`src/subresource-integrity.ts`).
pub fn parse_integrity_metadata(value: &str) -> Result<Option<IntegrityMetadata>, String> {
    if value.len() > 16_384 {
        return Err("Subresource integrity metadata limit exceeded".to_owned());
    }
    let items: Vec<&str> = value.split_ascii_whitespace().collect();
    if items.len() > 128 {
        return Err("Subresource integrity metadata limit exceeded".to_owned());
    }
    let mut strongest: Option<IntegrityAlgorithm> = None;
    let mut values = Vec::new();
    for item in items {
        let expr = item.split('?').next().unwrap_or("");
        let Some((token, digest)) = expr.split_once('-') else {
            continue;
        };
        let alg = match token.to_ascii_lowercase().as_str() {
            "sha256" => IntegrityAlgorithm::Sha256,
            "sha384" => IntegrityAlgorithm::Sha384,
            "sha512" => IntegrityAlgorithm::Sha512,
            _ => continue,
        };
        if strongest.is_none_or(|s| alg > s) {
            strongest = Some(alg);
            values = vec![digest.to_owned()];
        } else if strongest == Some(alg) {
            values.push(digest.to_owned());
        }
    }
    Ok(strongest.map(|algorithm| IntegrityMetadata { algorithm, values }))
}

fn encode_base64_standard(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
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

/// Verifies the strongest supported SRI digest within `max_bytes`.
pub fn verify_integrity(
    bytes: &[u8],
    metadata: &IntegrityMetadata,
    max_bytes: usize,
) -> Result<bool, String> {
    if bytes.len() > max_bytes {
        return Err("Subresource integrity byte limit exceeded".to_owned());
    }
    let algorithm = match metadata.algorithm {
        IntegrityAlgorithm::Sha256 => &ring::digest::SHA256,
        IntegrityAlgorithm::Sha384 => &ring::digest::SHA384,
        IntegrityAlgorithm::Sha512 => &ring::digest::SHA512,
    };
    let actual_b64 = encode_base64_standard(ring::digest::digest(algorithm, bytes).as_ref());
    Ok(metadata.values.iter().any(|expected| {
        expected
            .replace('-', "+")
            .replace('_', "/")
            .trim_end_matches('=')
            == actual_b64.trim_end_matches('=')
    }))
}

/// Supported RFC 6455 WebSocket frame opcodes (`src/websocket-frames.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum NativeWebSocketOpcode {
    Continuation = 0,
    Text = 1,
    Binary = 2,
    Close = 8,
    Ping = 9,
    Pong = 10,
}

impl NativeWebSocketOpcode {
    pub fn from_u8(val: u8) -> Option<Self> {
        match val {
            0 => Some(Self::Continuation),
            1 => Some(Self::Text),
            2 => Some(Self::Binary),
            8 => Some(Self::Close),
            9 => Some(Self::Ping),
            10 => Some(Self::Pong),
            _ => None,
        }
    }

    pub fn is_control(self) -> bool {
        (self as u8) >= 8
    }
}

/// A decoded or ready-to-encode WebSocket frame (`src/websocket-frames.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeWebSocketFrame {
    pub fin: bool,
    pub opcode: NativeWebSocketOpcode,
    pub payload: Vec<u8>,
}

/// Decoded server WebSocket frame and byte count consumed (`src/websocket-frames.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedNativeWebSocketFrame {
    pub frame: NativeWebSocketFrame,
    pub bytes_consumed: usize,
}

/// Inspected server WebSocket frame header (`src/websocket-frames.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeWebSocketServerFrameHeader {
    pub fin: bool,
    pub opcode: NativeWebSocketOpcode,
    pub payload_length: usize,
    pub header_length: usize,
}

fn validate_ws_control_frame(
    fin: bool,
    opcode: NativeWebSocketOpcode,
    payload_length: usize,
) -> Result<(), String> {
    if opcode.is_control() && (!fin || payload_length > 125) {
        return Err("WebSocket control frames must be final and at most 125 bytes".to_owned());
    }
    if opcode == NativeWebSocketOpcode::Close && payload_length == 1 {
        return Err("WebSocket close payload must not contain exactly one byte".to_owned());
    }
    Ok(())
}

/// Inspects an unmasked server WebSocket frame header (`src/websocket-frames.ts`).
pub fn inspect_native_websocket_server_frame_header(
    input: &[u8],
    max_frame_payload_bytes: usize,
) -> Result<Option<NativeWebSocketServerFrameHeader>, String> {
    if max_frame_payload_bytes == 0 {
        return Err("WebSocket frame payload bound must be positive".to_owned());
    }
    if input.is_empty() {
        return Ok(None);
    }
    let first = input[0];
    let fin = (first & 0x80) != 0;
    if (first & 0x70) != 0 {
        return Err("WebSocket extensions are not supported: RSV bits must be zero".to_owned());
    }
    let opcode = NativeWebSocketOpcode::from_u8(first & 0x0f)
        .ok_or_else(|| "Invalid WebSocket opcode".to_owned())?;
    validate_ws_control_frame(fin, opcode, 0)?;
    if input.len() < 2 {
        return Ok(None);
    }
    let second = input[1];
    if (second & 0x80) != 0 {
        return Err("Server frames must be unmasked".to_owned());
    }
    let length_marker = usize::from(second & 0x7f);
    validate_ws_control_frame(fin, opcode, length_marker)?;
    let header_length = match length_marker {
        127 => 10,
        126 => 4,
        _ => 2,
    };
    if length_marker == 127 && input.len() >= 3 && (input[2] & 0x80) != 0 {
        return Err("WebSocket 64-bit length must have its high bit clear".to_owned());
    }
    if input.len() < header_length {
        return Ok(None);
    }
    let payload_length = if length_marker == 126 {
        let len = (usize::from(input[2]) << 8) | usize::from(input[3]);
        if len < 126 {
            return Err("Nonminimal WebSocket length".to_owned());
        }
        len
    } else if length_marker == 127 {
        let mut declared = 0u64;
        for &b in &input[2..10] {
            declared = (declared << 8) | u64::from(b);
        }
        if declared < 65_536 {
            return Err("Nonminimal WebSocket length".to_owned());
        }
        let len = usize::try_from(declared)
            .map_err(|_| "WebSocket frame payload exceeds bound".to_owned())?;
        if len > max_frame_payload_bytes {
            return Err("WebSocket frame payload exceeds bound".to_owned());
        }
        len
    } else {
        length_marker
    };
    if payload_length > max_frame_payload_bytes {
        return Err("WebSocket frame payload exceeds bound".to_owned());
    }
    Ok(Some(NativeWebSocketServerFrameHeader {
        fin,
        opcode,
        payload_length,
        header_length,
    }))
}

/// Decodes an unmasked server WebSocket frame if enough bytes are buffered (`src/websocket-frames.ts`).
pub fn decode_native_websocket_server_frame(
    input: &[u8],
    max_frame_payload_bytes: usize,
) -> Result<Option<DecodedNativeWebSocketFrame>, String> {
    let Some(header) =
        inspect_native_websocket_server_frame_header(input, max_frame_payload_bytes)?
    else {
        return Ok(None);
    };
    if header.payload_length > input.len() - header.header_length {
        return Ok(None);
    }
    let bytes_consumed = header.header_length + header.payload_length;
    let payload = input[header.header_length..bytes_consumed].to_vec();
    Ok(Some(DecodedNativeWebSocketFrame {
        frame: NativeWebSocketFrame {
            fin: header.fin,
            opcode: header.opcode,
            payload,
        },
        bytes_consumed,
    }))
}

/// Encodes a masked client WebSocket frame (`src/websocket-frames.ts`).
pub fn encode_native_websocket_client_frame(
    frame: &NativeWebSocketFrame,
    masking_key: [u8; 4],
    max_frame_payload_bytes: usize,
) -> Result<Vec<u8>, String> {
    if max_frame_payload_bytes == 0 {
        return Err("WebSocket frame payload bound must be positive".to_owned());
    }
    let payload_length = frame.payload.len();
    validate_ws_control_frame(frame.fin, frame.opcode, payload_length)?;
    if payload_length > max_frame_payload_bytes {
        return Err("WebSocket frame payload exceeds bound".to_owned());
    }
    let header_length = if payload_length > 65_535 {
        10
    } else if payload_length > 125 {
        4
    } else {
        2
    };
    let mut output = Vec::with_capacity(header_length + 4 + payload_length);
    output.push((if frame.fin { 0x80 } else { 0 }) | (frame.opcode as u8));
    let marker = if header_length == 10 {
        127u8
    } else if header_length == 4 {
        126u8
    } else {
        payload_length as u8
    };
    output.push(0x80 | marker);
    if header_length == 4 {
        output.push((payload_length >> 8) as u8);
        output.push((payload_length & 0xff) as u8);
    } else if header_length == 10 {
        let len64 = payload_length as u64;
        output.extend_from_slice(&len64.to_be_bytes());
    }
    output.extend_from_slice(&masking_key);
    for (idx, &byte) in frame.payload.iter().enumerate() {
        output.push(byte ^ masking_key[idx % 4]);
    }
    Ok(output)
}

/// Decoded classic Worker or `importScripts()` script resource (`src/worker-fetch.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerImportedSource {
    pub url: String,
    pub source: String,
    pub redirect_count: usize,
}

/// Filters CSP header values down to `script-src` and `default-src` directives for Worker `importScripts()` (`src/worker-fetch.ts`).
pub fn filter_worker_import_csp_directives(csp_headers: &[String]) -> Vec<String> {
    csp_headers
        .iter()
        .map(|value| {
            value
                .split(',')
                .map(|policy| {
                    policy
                        .split(';')
                        .filter(|directive| {
                            let trimmed = directive.trim_start_matches(['\t', ' ']);
                            let lower = trimmed.to_ascii_lowercase();
                            lower == "script-src"
                                || lower == "default-src"
                                || lower.starts_with("script-src ")
                                || lower.starts_with("script-src\t")
                                || lower.starts_with("default-src ")
                                || lower.starts_with("default-src\t")
                        })
                        .collect::<Vec<_>>()
                        .join(";")
                })
                .collect::<Vec<_>>()
                .join(",")
        })
        .collect()
}

/// Validates and decodes an imported Worker script HTTP response (`src/worker-fetch.ts`).
pub fn decode_worker_imported_script(
    url: &str,
    status: u16,
    headers: &[(String, String)],
    body: &[u8],
    redirect_count: usize,
    max_bytes: usize,
) -> Result<WorkerImportedSource, String> {
    if max_bytes == 0 || max_bytes > 16_777_216 {
        return Err("Invalid Worker source byte limit".to_owned());
    }
    if !(200..=299).contains(&status) {
        return Err("Worker script request failed".to_owned());
    }
    if body.len() > max_bytes {
        return Err("Worker source byte limit exceeded".to_owned());
    }
    let content_types: Vec<&str> = headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, val)| val.as_str())
        .collect();
    let mime = if content_types.len() == 1 {
        content_types[0]
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
    } else {
        String::new()
    };
    if !matches!(
        mime.as_str(),
        "text/javascript"
            | "application/javascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "application/ecmascript"
    ) {
        return Err("Worker requires a JavaScript MIME type".to_owned());
    }
    let source = String::from_utf8_lossy(body).into_owned();
    Ok(WorkerImportedSource {
        url: url.to_owned(),
        source,
        redirect_count,
    })
}

/// Resolves and validates a WebSocket URL (`ws:` or `wss:`), upgrading `http:`/`https:` and rejecting credentials/fragments (`src/document-websocket-policy.ts`).
pub fn resolve_websocket_url(input: &str, base: &str, secure: bool) -> Result<String, String> {
    if input.len() > 4096 || base.len() > 4096 {
        return Err("WebSocket URL exceeds the length limit".to_owned());
    }
    let trimmed = input.trim();
    if trimmed.contains('#') {
        return Err("WebSocket URLs cannot contain credentials or fragments".to_owned());
    }
    let resolved = if trimmed.starts_with("ws://")
        || trimmed.starts_with("wss://")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
    {
        trimmed.to_owned()
    } else if trimmed.starts_with('/') {
        let scheme_end = base
            .find("://")
            .ok_or_else(|| "Invalid base URL".to_owned())?;
        let after_scheme = &base[scheme_end + 3..];
        let host_end = after_scheme.find('/').unwrap_or(after_scheme.len());
        let origin = &base[..scheme_end + 3 + host_end];
        format!("{origin}{trimmed}")
    } else {
        return Err("Invalid WebSocket URL".to_owned());
    };
    let upgraded = if let Some(rest) = resolved.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if let Some(rest) = resolved.strip_prefix("https://") {
        format!("wss://{rest}")
    } else {
        resolved
    };
    let after_proto = upgraded
        .strip_prefix("wss://")
        .or_else(|| upgraded.strip_prefix("ws://"))
        .ok_or_else(|| "WebSocket URL must use ws or wss".to_owned())?;
    let authority_end = after_proto.find('/').unwrap_or(after_proto.len());
    if after_proto[..authority_end].contains('@') {
        return Err("WebSocket URLs cannot contain credentials or fragments".to_owned());
    }
    if secure && !upgraded.starts_with("wss://") {
        return Err("HTTPS documents require secure WebSocket connections".to_owned());
    }
    if upgraded.len() > 4096 {
        return Err("Normalized WebSocket URL exceeds the length limit".to_owned());
    }
    Ok(upgraded)
}

/// Validates an optional HTTPS redirect policy identifier (`src/https-redirect-policy.ts`).
pub fn validate_https_redirect_policy(value: Option<&str>) -> Result<Option<&'static str>, String> {
    match value {
        None => Ok(None),
        Some("same-origin-upgrade-v1") => Ok(Some("same-origin-upgrade-v1")),
        Some(_) => Err("Invalid HTTPS redirect policy".to_owned()),
    }
}

/// Network policy diagnostic record (`src/network-policy-diagnostic.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkPolicyDiagnostic {
    pub kind: String,
    pub reason: String,
    pub message: String,
}

/// Look up the canonical message for a network policy reason (`src/network-policy-diagnostic.ts`).
#[must_use]
pub fn network_policy_message(reason: &str) -> Option<&'static str> {
    match reason {
        "url-scheme" => Some("Only HTTP and HTTPS network URLs are allowed"),
        "url-credentials" => Some("Credentials in URLs are not allowed"),
        "blocked-port" => Some("Network port is not allowed"),
        "origin-not-allowed" => Some("Network origin is not allowed"),
        "origin-blocked" => Some("Network origin is explicitly blocked"),
        "local-name" => Some("Local network names are not allowed"),
        "literal-address-policy" => Some("Private or reserved network addresses are not allowed"),
        "resolved-address-policy" => Some("DNS returned a private, reserved or invalid address"),
        "transport-controlled-header" => Some("Transport-controlled request header"),
        "method-not-allowed" => Some("HTTP method is not allowed"),
        "cookie-header-controlled" => Some("Cookie header is controlled by the session jar"),
        "redirect-mode-error" => Some("Redirects are not allowed"),
        "https-downgrade" => Some("HTTPS downgrade redirects are not allowed"),
        _ => None,
    }
}

/// Check whether `reason` is a recognized network policy reason (`src/network-policy-diagnostic.ts`).
#[must_use]
pub fn is_network_policy_reason(reason: &str) -> bool {
    network_policy_message(reason).is_some()
}

/// Build a structured `NetworkPolicyDiagnostic` (`src/network-policy-diagnostic.ts`).
pub fn build_network_policy_diagnostic(reason: &str) -> Result<NetworkPolicyDiagnostic, String> {
    let message =
        network_policy_message(reason).ok_or_else(|| "Invalid network policy reason".to_owned())?;
    Ok(NetworkPolicyDiagnostic {
        kind: "network-policy-v1".to_owned(),
        reason: reason.to_owned(),
        message: message.to_owned(),
    })
}

/// Rule type matched in a Public Suffix List lookup (`src/public-suffix.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicSuffixRuleType {
    Exact,
    Wildcard,
    Exception,
    Default,
}

/// Result of matching a domain against a `PublicSuffixMatcher` (`src/public-suffix.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicSuffixResult {
    pub domain: String,
    pub public_suffix: String,
    pub registrable_domain: Option<String>,
    pub rule: String,
    pub rule_type: PublicSuffixRuleType,
}

/// Compiled Public Suffix List matcher (`src/public-suffix.ts`).
#[derive(Debug, Clone)]
pub struct PublicSuffixMatcher {
    exact: std::collections::BTreeSet<String>,
    wildcard: std::collections::BTreeSet<String>,
    exceptions: std::collections::BTreeSet<String>,
    rule_count: usize,
}

fn canonicalize_psl_domain(input: &str) -> Result<(String, Vec<String>, bool), String> {
    if input.is_empty() {
        return Err("Expected a nonempty domain string".to_owned());
    }
    if input.len() > 1024 {
        return Err("Domain source limit exceeded".to_owned());
    }
    if input.chars().any(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '%' | ':' | '/' | '\\' | '?' | '#' | '@' | '[' | ']' | '*' | '!'
            )
            || (c as u32) < 32
            || ((c as u32) >= 127 && (c as u32) <= 159)
    }) {
        return Err("Invalid domain syntax".to_owned());
    }
    let mapped: String = input
        .chars()
        .map(|c| {
            if matches!(c, '\u{3002}' | '\u{ff0e}' | '\u{ff61}') {
                '.'
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect();
    let rooted = mapped.ends_with('.');
    let unrooted = if rooted {
        &mapped[..mapped.len() - 1]
    } else {
        mapped.as_str()
    };
    let labels: Vec<String> = unrooted.split('.').map(str::to_owned).collect();
    if labels.len() > 127 {
        return Err("Domain label count limit exceeded".to_owned());
    }
    if unrooted.len() > 253 {
        return Err("Canonical domain length limit exceeded".to_owned());
    }
    for label in &labels {
        if label.is_empty() || label.len() > 63 {
            return Err("Invalid canonical domain label".to_owned());
        }
        let bytes = label.as_bytes();
        if !bytes[0].is_ascii_alphanumeric()
            || !bytes[bytes.len() - 1].is_ascii_alphanumeric()
            || !bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        {
            return Err("Invalid canonical domain label".to_owned());
        }
    }
    if labels.len() == 4 && labels.iter().all(|l| l.bytes().all(|b| b.is_ascii_digit())) {
        return Err("IP addresses are not domains".to_owned());
    }
    Ok((unrooted.to_owned(), labels, rooted))
}

impl PublicSuffixMatcher {
    /// Parse a trusted PSL source text into a `PublicSuffixMatcher` (`src/public-suffix.ts`).
    pub fn parse(source: &str) -> Result<Self, String> {
        if source.len() > 2_097_152 {
            return Err("PSL source limit exceeded".to_owned());
        }
        let mut exact = std::collections::BTreeSet::new();
        let mut wildcard = std::collections::BTreeSet::new();
        let mut exceptions = std::collections::BTreeSet::new();
        let mut rule_count = 0usize;
        let trimmed_bom = source.strip_prefix('\u{feff}').unwrap_or(source);
        for line in trimmed_bom.lines() {
            if line.trim().is_empty() || line.starts_with("//") {
                continue;
            }
            if line.starts_with(char::is_whitespace) {
                return Err("Indented PSL rule or comment".to_owned());
            }
            let token = line.split_whitespace().next().unwrap_or("");
            if token.len() > 1024 {
                return Err("PSL rule source limit exceeded".to_owned());
            }
            if rule_count >= 100_000 {
                return Err("PSL rule count limit exceeded".to_owned());
            }
            if token == "*" {
                if !wildcard.insert(String::new()) {
                    return Err("Duplicate canonical PSL rule".to_owned());
                }
            } else if let Some(body) = token.strip_prefix("*.") {
                if body.ends_with('.') {
                    return Err("PSL rules require unrooted ASCII dot syntax".to_owned());
                }
                let (name, labels, _) = canonicalize_psl_domain(body)?;
                if labels.len() + 1 > 127 || name.len() + 2 > 253 {
                    return Err("Wildcard rule domain limit exceeded".to_owned());
                }
                if !wildcard.insert(name) {
                    return Err("Duplicate canonical PSL rule".to_owned());
                }
            } else if let Some(body) = token.strip_prefix('!') {
                if body.ends_with('.') {
                    return Err("PSL rules require unrooted ASCII dot syntax".to_owned());
                }
                let (name, labels, _) = canonicalize_psl_domain(body)?;
                if labels.len() < 2 {
                    return Err("Exception requires a parent suffix".to_owned());
                }
                if !exceptions.insert(name) {
                    return Err("Duplicate canonical PSL rule".to_owned());
                }
            } else {
                if token.ends_with('.') {
                    return Err("PSL rules require unrooted ASCII dot syntax".to_owned());
                }
                let (name, _, _) = canonicalize_psl_domain(token)?;
                if !exact.insert(name) {
                    return Err("Duplicate canonical PSL rule".to_owned());
                }
            }
            rule_count += 1;
        }
        if rule_count == 0 {
            return Err("PSL text contains no rules".to_owned());
        }
        for exc in &exceptions {
            let suffix = exc.split_once('.').map(|(_, rest)| rest).unwrap_or("");
            if !wildcard.contains(suffix) {
                return Err("Exception requires its corresponding wildcard".to_owned());
            }
        }
        Ok(Self {
            exact,
            wildcard,
            exceptions,
            rule_count,
        })
    }

    #[must_use]
    pub const fn rule_count(&self) -> usize {
        self.rule_count
    }

    /// Match a domain against the compiled PSL rules (`src/public-suffix.ts`).
    pub fn match_domain(&self, domain: &str) -> Result<PublicSuffixResult, String> {
        let (name, labels, rooted) = canonicalize_psl_domain(domain)?;
        let mut suffix_labels = 1usize;
        let mut rule = "*".to_owned();
        let mut rule_type = if self.wildcard.contains("") {
            PublicSuffixRuleType::Wildcard
        } else {
            PublicSuffixRuleType::Default
        };
        let mut suffix = String::new();
        for (rev_idx, label) in labels.iter().rev().enumerate() {
            let count = rev_idx + 1;
            let candidate = if suffix.is_empty() {
                label.clone()
            } else {
                format!("{label}.{suffix}")
            };
            if self.exceptions.contains(&candidate) {
                suffix_labels = count - 1;
                rule = format!("!{candidate}");
                rule_type = PublicSuffixRuleType::Exception;
                break;
            }
            if self.exact.contains(&candidate) {
                suffix_labels = count;
                rule = candidate.clone();
                rule_type = PublicSuffixRuleType::Exact;
            } else if self.wildcard.contains(&suffix) {
                suffix_labels = count;
                rule = if suffix.is_empty() {
                    "*".to_owned()
                } else {
                    format!("*.{suffix}")
                };
                rule_type = PublicSuffixRuleType::Wildcard;
            }
            suffix = candidate;
        }
        let root = if rooted { "." } else { "" };
        let public_suffix = format!("{}{root}", labels[labels.len() - suffix_labels..].join("."));
        let registrable_domain = if labels.len() > suffix_labels {
            Some(format!(
                "{}{root}",
                labels[labels.len() - suffix_labels - 1..].join(".")
            ))
        } else {
            None
        };
        Ok(PublicSuffixResult {
            domain: format!("{name}{root}"),
            public_suffix,
            registrable_domain,
            rule,
            rule_type,
        })
    }
}

fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64) * 8;
    let mut padded = data.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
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

fn base64_encode_20(bytes: &[u8; 20]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(28);
    let mut i = 0;
    while i + 3 <= 20 {
        let n =
            (u32::from(bytes[i]) << 16) | (u32::from(bytes[i + 1]) << 8) | u32::from(bytes[i + 2]);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push(TABLE[(n & 63) as usize] as char);
        i += 3;
    }
    let n = (u32::from(bytes[18]) << 16) | (u32::from(bytes[19]) << 8);
    out.push(TABLE[((n >> 18) & 63) as usize] as char);
    out.push(TABLE[((n >> 12) & 63) as usize] as char);
    out.push(TABLE[((n >> 6) & 63) as usize] as char);
    out.push('=');
    out
}

/// Compute the RFC 6455 `Sec-WebSocket-Accept` SHA-1 + Base64 digest (`src/node-websocket-handshake.ts`).
#[must_use]
pub fn compute_websocket_accept_digest(key: &str) -> String {
    let mut input = Vec::with_capacity(key.len() + 36);
    input.extend_from_slice(key.as_bytes());
    input.extend_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    let digest = sha1_digest(&input);
    base64_encode_20(&digest)
}

/// Validate a WebSocket HTTP 101 Switching Protocols handshake response (`src/node-websocket-handshake.ts`).
pub fn validate_websocket_handshake(
    status: Option<u16>,
    raw_headers: &[(String, String)],
    key: &str,
    requested_protocols: &[String],
    max_header_bytes: usize,
) -> Result<String, String> {
    if max_header_bytes < 1 {
        return Err("WebSocket header bound must be a positive safe integer".to_owned());
    }
    if key.len() != 24 || !key.ends_with("==") {
        return Err("WebSocket key must be canonical base64 encoding of 16 bytes".to_owned());
    }
    let mut remaining = max_header_bytes.saturating_sub(2);
    for (name, val) in raw_headers {
        let needed = name.len() + val.len() + 4;
        if needed > remaining {
            return Err("WebSocket handshake response header limit exceeded".to_owned());
        }
        remaining -= needed;
    }
    if status != Some(101) {
        return Err("WebSocket handshake requires HTTP status 101".to_owned());
    }
    let mut connection_upgrade = false;
    let mut upgrade_seen = false;
    let mut accept: Option<String> = None;
    let mut selected_protocol: Option<String> = None;
    for (name, raw_val) in raw_headers {
        let value = raw_val.trim();
        match name.to_ascii_lowercase().as_str() {
            "connection" => {
                for entry in value.split(',') {
                    if entry.trim().eq_ignore_ascii_case("upgrade") {
                        connection_upgrade = true;
                    }
                }
            }
            "upgrade" => {
                if upgrade_seen || !value.eq_ignore_ascii_case("websocket") {
                    return Err("Invalid WebSocket Upgrade header".to_owned());
                }
                upgrade_seen = true;
            }
            "sec-websocket-accept" => {
                if accept.is_some() {
                    return Err("Duplicate WebSocket accept header".to_owned());
                }
                accept = Some(value.to_owned());
            }
            "sec-websocket-protocol" => {
                if selected_protocol.is_some()
                    || value.is_empty()
                    || !requested_protocols.iter().any(|p| p == value)
                {
                    return Err("Invalid WebSocket selected protocol".to_owned());
                }
                selected_protocol = Some(value.to_owned());
            }
            "sec-websocket-extensions" => {
                return Err("WebSocket extensions were not offered".to_owned());
            }
            _ => {}
        }
    }
    let Some(actual_accept) = accept else {
        return Err("Missing required WebSocket upgrade response headers".to_owned());
    };
    if !connection_upgrade || !upgrade_seen {
        return Err("Missing required WebSocket upgrade response headers".to_owned());
    }
    let expected = compute_websocket_accept_digest(key);
    if actual_accept != expected {
        return Err("Invalid WebSocket accept digest".to_owned());
    }
    Ok(selected_protocol.unwrap_or_default())
}

/// Response byte accounting metrics (`src/response-byte-accounting.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResponseAccountingMetrics {
    pub observed_encoded_bytes: usize,
    pub observed_decoded_bytes: usize,
    pub completed_only_bytes: usize,
    pub native_requests: usize,
    pub completed_only_requests: usize,
    pub max_total_bytes: usize,
}

/// Bounded response byte accounting tracker (`src/response-byte-accounting.ts`).
#[derive(Debug, Clone)]
pub struct ResponseByteAccounting {
    observed_encoded_bytes: usize,
    observed_decoded_bytes: usize,
    completed_only_bytes: usize,
    native_requests: usize,
    completed_only_requests: usize,
    max_total_bytes: usize,
    closed: bool,
}

impl ResponseByteAccounting {
    pub fn new(max_total_bytes: usize) -> Result<Self, String> {
        if max_total_bytes == 0 {
            return Err("Invalid response accounting value".to_owned());
        }
        Ok(Self {
            observed_encoded_bytes: 0,
            observed_decoded_bytes: 0,
            completed_only_bytes: 0,
            native_requests: 0,
            completed_only_requests: 0,
            max_total_bytes,
            closed: false,
        })
    }

    #[must_use]
    pub fn remaining_bytes(&self) -> usize {
        let encoded = self
            .max_total_bytes
            .saturating_sub(self.observed_encoded_bytes);
        let decoded = self
            .max_total_bytes
            .saturating_sub(self.observed_decoded_bytes)
            .saturating_sub(self.completed_only_bytes);
        encoded.min(decoded)
    }

    pub fn debit_native(
        &mut self,
        encoded_bytes: usize,
        decoded_bytes: usize,
    ) -> Result<bool, String> {
        if self.closed {
            return Err("Response byte accounting is closed".to_owned());
        }
        self.native_requests += 1;
        self.observed_encoded_bytes = self.observed_encoded_bytes.saturating_add(encoded_bytes);
        self.observed_decoded_bytes = self.observed_decoded_bytes.saturating_add(decoded_bytes);
        Ok(self.observed_encoded_bytes <= self.max_total_bytes
            && self.observed_decoded_bytes + self.completed_only_bytes <= self.max_total_bytes)
    }

    pub fn record_completed_only(&mut self, bytes: usize) -> Result<bool, String> {
        if self.closed {
            return Err("Response byte accounting is closed".to_owned());
        }
        self.completed_only_requests += 1;
        self.completed_only_bytes = self.completed_only_bytes.saturating_add(bytes);
        Ok(self.observed_decoded_bytes + self.completed_only_bytes <= self.max_total_bytes)
    }

    #[must_use]
    pub const fn metrics(&self) -> ResponseAccountingMetrics {
        ResponseAccountingMetrics {
            observed_encoded_bytes: self.observed_encoded_bytes,
            observed_decoded_bytes: self.observed_decoded_bytes,
            completed_only_bytes: self.completed_only_bytes,
            native_requests: self.native_requests,
            completed_only_requests: self.completed_only_requests,
            max_total_bytes: self.max_total_bytes,
        }
    }
}

/// Resolved step of a secure navigation HTTP redirect (`src/secure-navigation-fetch.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecureNavigationRedirectStep {
    pub next_url: String,
    pub next_method: String,
    pub drop_body: bool,
    pub retained_headers: Vec<(String, String)>,
}

/// Resolve an HTTP redirect (`301`, `302`, `303`, `307`, `308`) for `fetchSecureNavigation`
/// (`src/secure-navigation-fetch.ts`).
pub fn resolve_secure_navigation_redirect_step(
    current_url: &str,
    current_method: &str,
    status: u16,
    location: &str,
    headers: &[(String, String)],
) -> Result<SecureNavigationRedirectStep, String> {
    if !matches!(status, 301 | 302 | 303 | 307 | 308) {
        return Err("Not a redirect status".to_owned());
    }
    if current_url.contains('@') || location.contains('@') {
        return Err("Secure navigation requires an HTTPS URL without credentials".to_owned());
    }
    let current_parsed =
        ParsedUrl::parse(current_url).map_err(|_| "Invalid current navigation URL".to_owned())?;
    if current_parsed.scheme != "https" {
        return Err("Secure navigation requires an HTTPS URL without credentials".to_owned());
    }
    let mut next_parsed = current_parsed
        .resolve(location)
        .map_err(|_| "Invalid navigation redirect URL".to_owned())?;
    if !location.contains('#') && current_parsed.fragment.is_some() {
        next_parsed.fragment = current_parsed.fragment.clone();
    }
    if next_parsed.scheme != "https" {
        return Err("Secure navigation requires an HTTPS URL without credentials".to_owned());
    }
    let method_upper = current_method.to_ascii_uppercase();
    let rewrite_to_get = (matches!(status, 301 | 302) && method_upper == "POST")
        || (status == 303 && !matches!(method_upper.as_str(), "GET" | "HEAD"));
    let next_method = if rewrite_to_get {
        "GET".to_owned()
    } else {
        method_upper
    };
    let cross_origin = current_parsed.origin() != next_parsed.origin();
    let mut retained_headers = Vec::new();
    for (name, val) in headers {
        let lower = name.to_ascii_lowercase();
        if rewrite_to_get
            && matches!(
                lower.as_str(),
                "content-encoding"
                    | "content-language"
                    | "content-location"
                    | "content-type"
                    | "content-length"
            )
        {
            continue;
        }
        if cross_origin
            && matches!(
                lower.as_str(),
                "authorization" | "proxy-authorization" | "cookie" | "cookie2" | "referer"
            )
        {
            continue;
        }
        retained_headers.push((name.clone(), val.clone()));
    }
    Ok(SecureNavigationRedirectStep {
        next_url: next_parsed.href(),
        next_method,
        drop_body: rewrite_to_get,
        retained_headers,
    })
}

/// Determines whether an HTTP method and unsafe request header list require a CORS preflight (`src/cors.ts`).
#[must_use]
pub fn needs_cors_preflight(method: &str, unsafe_headers: &[&str]) -> bool {
    !matches!(method, "GET" | "HEAD" | "POST") || !unsafe_headers.is_empty()
}

/// Validates `Access-Control-Allow-Origin` and `Access-Control-Allow-Credentials` headers (`src/cors.ts`).
pub fn check_cors_headers(
    allow_origin: Option<&str>,
    allow_credentials: Option<&str>,
    origin: &str,
    credentials: FetchCredentials,
) -> Result<(), &'static str> {
    let Some(raw_allowed) = allow_origin else {
        return Err("CORS response permission denied");
    };
    let normalized = raw_allowed.trim_matches(['\t', ' ']);
    if normalized == "*" && credentials != FetchCredentials::Include {
        return Ok(());
    }
    if normalized != origin {
        return Err("CORS response permission denied");
    }
    if credentials == FetchCredentials::Include
        && allow_credentials
            .map(|v| v.trim_matches(['\t', ' ']))
            .unwrap_or("")
            != "true"
    {
        return Err("CORS response permission denied");
    }
    Ok(())
}

/// Grants returned by a validated CORS preflight response (`src/cors-preflight-cache.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockedCorsPreflightGrants {
    pub methods: Vec<String>,
    pub headers: Vec<String>,
}

/// Metrics reported by `CorsPreflightCache` (`src/cors-preflight-cache.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockedCorsPreflightMetrics {
    pub entries: usize,
    pub retained_units: usize,
    pub hits: usize,
    pub misses: usize,
    pub evictions: usize,
}

#[derive(Debug, Clone)]
struct ClockedCorsPreflightEntry {
    origin: String,
    url: String,
    include: bool,
    kind_is_header: bool,
    name: String,
    expires_ms: u64,
    units: usize,
}

/// Bounded, clock-driven CORS preflight cache (`src/cors-preflight-cache.ts`).
#[derive(Debug, Default)]
pub struct ClockedCorsPreflightCache {
    entries: Vec<ClockedCorsPreflightEntry>,
    units: usize,
    hits: usize,
    misses: usize,
    evictions: usize,
}

impl ClockedCorsPreflightCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn metrics(&self) -> ClockedCorsPreflightMetrics {
        ClockedCorsPreflightMetrics {
            entries: self.entries.len(),
            retained_units: self.units,
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
        }
    }

    fn expire(&mut self, now_ms: u64) {
        let mut retained = Vec::with_capacity(self.entries.len());
        for entry in self.entries.drain(..) {
            if entry.expires_ms <= now_ms {
                self.units = self.units.saturating_sub(entry.units);
            } else {
                retained.push(entry);
            }
        }
        self.entries = retained;
    }

    pub fn store(
        &mut self,
        origin: &str,
        url: &str,
        credentials: FetchCredentials,
        grants: &ClockedCorsPreflightGrants,
        max_age: Option<&str>,
        now_ms: u64,
    ) {
        self.expire(now_ms);
        let seconds: u64 = max_age
            .map(|v| v.trim_matches(['\t', ' ']))
            .filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()))
            .and_then(|v| v.parse::<u64>().ok())
            .map_or(5, |s| s.min(7200));
        let include = credentials == FetchCredentials::Include;
        let mut items: Vec<(bool, String)> = grants
            .methods
            .iter()
            .map(|m| (false, m.clone()))
            .chain(
                grants
                    .headers
                    .iter()
                    .map(|h| (true, h.to_ascii_lowercase())),
            )
            .collect();
        for (kind_is_header, name) in items.drain(..) {
            let units = origin.len() + url.len() + name.len();
            self.entries.retain(|entry| {
                let same = entry.origin == origin
                    && entry.url == url
                    && entry.include == include
                    && entry.kind_is_header == kind_is_header
                    && entry.name == name;
                if same {
                    self.units = self.units.saturating_sub(entry.units);
                }
                !same
            });
            if seconds == 0 || units > 65_536 {
                continue;
            }
            while self.entries.len() >= 256 || self.units + units > 65_536 {
                if self.entries.is_empty() {
                    break;
                }
                let oldest = self.entries.remove(0);
                self.units = self.units.saturating_sub(oldest.units);
                self.evictions += 1;
            }
            self.entries.push(ClockedCorsPreflightEntry {
                origin: origin.to_owned(),
                url: url.to_owned(),
                include,
                kind_is_header,
                name,
                expires_ms: now_ms.saturating_add(seconds * 1000),
                units,
            });
            self.units += units;
        }
    }

    pub fn matches(
        &mut self,
        origin: &str,
        url: &str,
        credentials: FetchCredentials,
        method: &str,
        headers: &[&str],
        now_ms: u64,
    ) -> bool {
        self.expire(now_ms);
        let matches_item =
            |entries: &[ClockedCorsPreflightEntry], kind_is_header: bool, name: &str| {
                entries.iter().any(|entry| {
                    entry.origin == origin
                        && entry.url == url
                        && (entry.include || credentials != FetchCredentials::Include)
                        && entry.kind_is_header == kind_is_header
                        && (entry.name == name
                            || (entry.name == "*"
                                && !entry.include
                                && (!kind_is_header || name != "authorization")))
                })
            };
        let method_ok =
            !needs_cors_preflight(method, &[]) || matches_item(&self.entries, false, method);
        let headers_ok = headers
            .iter()
            .all(|h| matches_item(&self.entries, true, &h.to_ascii_lowercase()));
        let result = method_ok && headers_ok;
        if result {
            self.hits += 1;
        } else {
            self.misses += 1;
        }
        result
    }
}

/// Parsed summary of document resource CSP directives (`src/document-resource-csp.ts` & `src/document-image-content-security-policy.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceCspSummary {
    pub present: bool,
    pub supported: bool,
    pub secure_only: bool,
    pub allow_inline_style_element: bool,
    pub allow_inline_style_attribute: bool,
}

/// Evaluates `Content-Security-Policy` headers for document subresource rules (`upgrade-insecure-requests`, `object-src 'none'`, `style-src`) (`src/document-resource-csp.ts`).
pub fn inspect_document_resource_csp(
    csp_headers: &[String],
) -> Result<ResourceCspSummary, &'static str> {
    if csp_headers.len() > 64 {
        return Err("CSP header limit");
    }
    let mut present = false;
    let mut supported = true;
    let mut secure_only = false;
    let mut allow_inline_style_element = true;
    let mut allow_inline_style_attribute = true;
    let mut directives = 0usize;
    for header in csp_headers {
        if header.len() > 16_384 {
            return Err("CSP header size limit");
        }
        for policy in header.split(',') {
            let mut seen = std::collections::HashMap::<String, Vec<String>>::new();
            for token in policy.split(';') {
                directives += 1;
                if directives > 256 {
                    return Err("CSP directive limit");
                }
                let trimmed = token.trim_matches(['\t', ' ']);
                if trimmed.is_empty() {
                    continue;
                }
                let mut parts = trimmed.split(['\t', ' ']).filter(|s| !s.is_empty());
                let Some(raw_name) = parts.next() else {
                    continue;
                };
                let name = raw_name.to_ascii_lowercase();
                let expressions: Vec<String> = parts.map(str::to_owned).collect();
                if seen.contains_key(&name) {
                    continue;
                }
                if matches!(
                    name.as_str(),
                    "default-src"
                        | "script-src"
                        | "img-src"
                        | "style-src"
                        | "style-src-elem"
                        | "style-src-attr"
                        | "connect-src"
                        | "worker-src"
                        | "child-src"
                        | "object-src"
                        | "upgrade-insecure-requests"
                ) {
                    present = true;
                }
                if name == "upgrade-insecure-requests" {
                    secure_only = true;
                    if !expressions.is_empty() {
                        supported = false;
                    }
                } else if name == "object-src"
                    && (expressions.len() != 1 || !expressions[0].eq_ignore_ascii_case("'none'"))
                {
                    supported = false;
                }
                seen.insert(name, expressions);
            }
            for (dest, flag) in [
                ("style-src-elem", &mut allow_inline_style_element),
                ("style-src-attr", &mut allow_inline_style_attribute),
            ] {
                if let Some(effective) = seen
                    .get(dest)
                    .or_else(|| seen.get("style-src"))
                    .or_else(|| seen.get("default-src"))
                {
                    if !effective
                        .iter()
                        .any(|s| s.eq_ignore_ascii_case("'unsafe-inline'"))
                    {
                        *flag = false;
                    }
                }
            }
        }
    }
    Ok(ResourceCspSummary {
        present,
        supported,
        secure_only,
        allow_inline_style_element,
        allow_inline_style_attribute,
    })
}

/// Canonical WebSocket verification check labels (`src/page-websocket-check-labels.ts`).
pub const PAGE_WEBSOCKET_CHECK_LABELS: [&str; 15] = [
    "Guest constructor, Window identity and readonly constants",
    "Invalid URLs and protocols fail before transport effects",
    "Connecting state, URL, origin and offered protocol propagation",
    "Open event receiver, target and ready state",
    "Text send reaches the in-memory connection",
    "Text message data, origin and event receiver",
    "Typed-array views and ArrayBuffer sends copy guest bytes",
    "ArrayBuffer receive copies transport bytes",
    "Listener ordering, once, deduplication and removal",
    "Close validation and open-to-closed transition",
    "Connecting close cancels and cleans a late connection",
    "Bootstrap authority is one-shot and not exposed on instances",
    "Document cleanup suppresses already queued message callbacks",
    "Realm cleanup aborts the connection without post-close callbacks",
    "All fixture owners and in-memory resources finish cleanup",
];

/// Supported research reader MIME policy (`src/research-mime-policy.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResearchReaderMimePolicy {
    MarkdownHtmlDocumentV1,
}

/// Validates a research reader MIME policy (`src/research-mime-policy.ts`).
pub fn validate_research_reader_mime_policy(
    value: Option<&str>,
) -> Result<Option<ResearchReaderMimePolicy>, &'static str> {
    match value {
        None => Ok(None),
        Some("markdown-html-document-v1") => {
            Ok(Some(ResearchReaderMimePolicy::MarkdownHtmlDocumentV1))
        }
        Some(_) => Err("Invalid reader MIME policy"),
    }
}

/// Effective MIME interpretation for markdown-wrapped HTML5 documents (`src/research-mime-policy.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResearchMimeInterpretation {
    pub policy: ResearchReaderMimePolicy,
    pub declared_mime: &'static str,
    pub effective_mime: &'static str,
    pub basis: &'static str,
    pub prefix_code_units: usize,
}

/// Detects an HTML5 `<!DOCTYPE html><html><head|body>` prefix inside a `text/markdown` document (`src/research-mime-policy.ts`).
pub fn markdown_html_document_prefix(source: &str) -> Option<usize> {
    let prefix: String = source.chars().take(4096).collect();
    let (bom_units, input) = if let Some(stripped) = prefix.strip_prefix('\u{feff}') {
        (1usize, stripped)
    } else {
        (0usize, prefix.as_str())
    };
    let mut start = 0usize;
    let mut indentation = 0usize;
    let bytes = input.as_bytes();
    while start < bytes.len() {
        match bytes[start] {
            b' ' => indentation += 1,
            b'\t' => indentation = indentation.max(4),
            b'\r' | b'\n' => indentation = 0,
            _ => break,
        }
        start += 1;
    }
    if indentation > 3 {
        return None;
    }
    let rest = &input[start..];
    let lower = rest.to_ascii_lowercase();
    if !lower.starts_with("<!doctype") {
        return None;
    }
    let doctype_end = lower.find('>')?;
    let doctype_slice = &lower[..=doctype_end];
    let doctype_inner = doctype_slice
        .strip_prefix("<!doctype")?
        .strip_suffix('>')?
        .trim_matches(['\t', '\n', '\x0c', '\r', ' ']);
    if doctype_inner != "html" {
        return None;
    }
    let after_doctype_offset = start + doctype_end + 1;
    let after_doctype = &input[after_doctype_offset..];
    let trimmed_html = after_doctype.trim_start_matches(['\t', '\n', '\x0c', '\r', ' ']);
    let html_ws_len = after_doctype.len() - trimmed_html.len();
    let lower_html = trimmed_html.to_ascii_lowercase();
    if !lower_html.starts_with("<html") {
        return None;
    }
    let html_end = lower_html.find('>')?;
    if trimmed_html[..=html_end].ends_with("/>") {
        return None;
    }
    let after_html_offset = after_doctype_offset + html_ws_len + html_end + 1;
    let after_html = &input[after_html_offset..];
    let trimmed_body = after_html.trim_start_matches(['\t', '\n', '\x0c', '\r', ' ']);
    let body_ws_len = after_html.len() - trimmed_body.len();
    let lower_body = trimmed_body.to_ascii_lowercase();
    if !(lower_body.starts_with("<head") || lower_body.starts_with("<body")) {
        return None;
    }
    let body_end = lower_body.find('>')?;
    if trimmed_body[..=body_end].ends_with("/>") {
        return None;
    }
    let total_byte_len = after_html_offset + body_ws_len + body_end + 1;
    let code_units = input[..total_byte_len].encode_utf16().count();
    Some(bom_units + code_units)
}

/// Evaluates whether a `text/markdown` document should be interpreted as `text/html` under `ResearchReaderMimePolicy` (`src/research-mime-policy.ts`).
pub fn interpret_research_mime(
    policy: Option<ResearchReaderMimePolicy>,
    declared_mime: &str,
    source: &str,
) -> Option<ResearchMimeInterpretation> {
    let policy = policy?;
    if !declared_mime.trim().eq_ignore_ascii_case("text/markdown") {
        return None;
    }
    let prefix_code_units = markdown_html_document_prefix(source)?;
    Some(ResearchMimeInterpretation {
        policy,
        declared_mime: "text/markdown",
        effective_mime: "text/html",
        basis: "html5-doctype-root-prefix",
        prefix_code_units,
    })
}

/// Options for `ResourceReuseCache` (`src/resource-reuse-cache.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceReuseCacheOptions {
    pub max_entries: usize,
    pub max_bytes: usize,
    pub max_entry_bytes: usize,
    pub max_age_ms: u64,
}

impl Default for ResourceReuseCacheOptions {
    fn default() -> Self {
        Self {
            max_entries: 64,
            max_bytes: 2_097_152,
            max_entry_bytes: 262_144,
            max_age_ms: 60_000,
        }
    }
}

/// Resource reuse cache lookup request (`src/resource-reuse-cache.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceReuseRequest {
    pub url: String,
    pub resource: String,
    pub origin: String,
    pub headers: Vec<(String, String)>,
}

/// Cached resource entry returned by `ResourceReuseCache` (`src/resource-reuse-cache.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceReuseCachedEntry {
    pub url: String,
    pub content_type: String,
    pub body: Vec<u8>,
    pub age_seconds: u64,
}

/// Telemetry metrics for `ResourceReuseCache` (`src/resource-reuse-cache.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceReuseMetrics {
    pub cache_hits: u64,
    pub cached_decoded_bytes: u64,
    pub cache_entries: usize,
    pub cache_bytes: usize,
}

#[derive(Debug, Clone)]
struct StoredReuseEntry {
    key: String,
    url: String,
    content_type: String,
    body: Vec<u8>,
    bytes: usize,
    stored_ms: u64,
    lifetime_ms: u64,
}

/// Bounded in-memory cache for reusable stylesheet and image subresources (`src/resource-reuse-cache.ts`).
#[derive(Debug, Clone)]
pub struct ResourceReuseCache {
    options: ResourceReuseCacheOptions,
    entries: Vec<StoredReuseEntry>,
    cache_bytes: usize,
    cache_hits: u64,
    cached_decoded_bytes: u64,
}

impl ResourceReuseCache {
    pub fn new(options: ResourceReuseCacheOptions) -> Result<Self, &'static str> {
        if options.max_entries == 0
            || options.max_entries > 1024
            || options.max_bytes == 0
            || options.max_bytes > 16_777_216
            || options.max_entry_bytes == 0
            || options.max_entry_bytes > options.max_bytes
            || options.max_age_ms == 0
            || options.max_age_ms > 300_000
        {
            return Err("Invalid resource reuse cache options");
        }
        Ok(Self {
            options,
            entries: Vec::new(),
            cache_bytes: 0,
            cache_hits: 0,
            cached_decoded_bytes: 0,
        })
    }

    fn request_key(request: &ResourceReuseRequest) -> Option<String> {
        if (request.resource != "stylesheet" && request.resource != "image")
            || (!request.url.starts_with("https://") && !request.url.starts_with("http://"))
            || request.url.contains('#')
        {
            return None;
        }
        for (name, _) in &request.headers {
            let lower = name.to_ascii_lowercase();
            if lower.contains("auth")
                || lower.contains("cookie")
                || lower.contains("token")
                || lower.contains("secret")
                || lower.contains("session")
            {
                return None;
            }
        }
        Some(format!(
            "{}|{}|{}",
            request.resource, request.origin, request.url
        ))
    }

    fn evict_expired(&mut self, now_ms: u64) {
        let mut retained = Vec::with_capacity(self.entries.len());
        self.cache_bytes = 0;
        for entry in self.entries.drain(..) {
            if now_ms.saturating_sub(entry.stored_ms) < entry.lifetime_ms {
                self.cache_bytes += entry.bytes;
                retained.push(entry);
            }
        }
        self.entries = retained;
    }

    pub fn put(
        &mut self,
        request: &ResourceReuseRequest,
        content_type: &str,
        max_age_seconds: u64,
        body: &[u8],
        now_ms: u64,
    ) -> bool {
        self.evict_expired(now_ms);
        let Some(key) = Self::request_key(request) else {
            return false;
        };
        if body.len() > self.options.max_entry_bytes || max_age_seconds == 0 {
            return false;
        }
        let mime_ok = match request.resource.as_str() {
            "stylesheet" => content_type.to_ascii_lowercase().starts_with("text/css"),
            "image" => content_type.to_ascii_lowercase().starts_with("image/"),
            _ => false,
        };
        if !mime_ok {
            return false;
        }
        if let Some(pos) = self.entries.iter().position(|e| e.key == key) {
            let removed = self.entries.remove(pos);
            self.cache_bytes = self.cache_bytes.saturating_sub(removed.bytes);
        }
        let bytes = body.len() + 256 + key.len() * 2;
        if bytes > self.options.max_bytes {
            return false;
        }
        while self.entries.len() >= self.options.max_entries
            || self.cache_bytes + bytes > self.options.max_bytes
        {
            if self.entries.is_empty() {
                return false;
            }
            let oldest = self.entries.remove(0);
            self.cache_bytes = self.cache_bytes.saturating_sub(oldest.bytes);
        }
        let lifetime_ms = (max_age_seconds.saturating_mul(1000)).min(self.options.max_age_ms);
        self.entries.push(StoredReuseEntry {
            key,
            url: request.url.clone(),
            content_type: content_type.to_owned(),
            body: body.to_vec(),
            bytes,
            stored_ms: now_ms,
            lifetime_ms,
        });
        self.cache_bytes += bytes;
        true
    }

    pub fn get(
        &mut self,
        request: &ResourceReuseRequest,
        now_ms: u64,
    ) -> Option<ResourceReuseCachedEntry> {
        self.evict_expired(now_ms);
        let key = Self::request_key(request)?;
        let entry = self.entries.iter().find(|e| e.key == key)?;
        let age_seconds = now_ms.saturating_sub(entry.stored_ms) / 1000;
        self.cache_hits = self.cache_hits.saturating_add(1);
        self.cached_decoded_bytes = self
            .cached_decoded_bytes
            .saturating_add(entry.body.len() as u64);
        Some(ResourceReuseCachedEntry {
            url: entry.url.clone(),
            content_type: entry.content_type.clone(),
            body: entry.body.clone(),
            age_seconds,
        })
    }

    pub fn metrics(&mut self, now_ms: u64) -> ResourceReuseMetrics {
        self.evict_expired(now_ms);
        ResourceReuseMetrics {
            cache_hits: self.cache_hits,
            cached_decoded_bytes: self.cached_decoded_bytes,
            cache_entries: self.entries.len(),
            cache_bytes: self.cache_bytes,
        }
    }
}

/// Recorded response archive entry (`src/response-archive.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseArchiveEntry {
    pub method: String,
    pub url: String,
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

/// Metrics for `ResponseArchive` (`src/response-archive.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResponseArchiveMetrics {
    pub entries: usize,
    pub remaining: usize,
    pub reads: usize,
    pub closed: bool,
}

/// Deterministic request/response archive for offline replay (`src/response-archive.ts`).
#[derive(Debug, Clone)]
pub struct ResponseArchive {
    max_entries: usize,
    entries: Vec<(ResponseArchiveEntry, bool)>,
    reads: usize,
    closed: bool,
}

impl ResponseArchive {
    pub fn new(max_entries: usize) -> Result<Self, &'static str> {
        if max_entries == 0 || max_entries > 4096 {
            return Err("Invalid response archive limit");
        }
        Ok(Self {
            max_entries,
            entries: Vec::new(),
            reads: 0,
            closed: false,
        })
    }

    pub fn record(&mut self, entry: ResponseArchiveEntry) -> Result<(), &'static str> {
        if self.closed {
            return Err("Response archive is closed");
        }
        if self.entries.len() >= self.max_entries {
            return Err("Response archive limit exceeded");
        }
        if entry.method.is_empty() || !(100..=599).contains(&entry.status) {
            return Err("Invalid response archive entry");
        }
        self.entries.push((entry, false));
        Ok(())
    }

    pub fn take(&mut self, method: &str, url: &str) -> Result<ResponseArchiveEntry, &'static str> {
        if self.closed {
            return Err("Response archive is closed");
        }
        for (entry, consumed) in &mut self.entries {
            if !*consumed && entry.method.eq_ignore_ascii_case(method) && entry.url == url {
                *consumed = true;
                self.reads += 1;
                return Ok(entry.clone());
            }
        }
        Err("No remaining recorded response matches this request")
    }

    pub fn metrics(&self) -> ResponseArchiveMetrics {
        ResponseArchiveMetrics {
            entries: self.entries.len(),
            remaining: self.entries.len().saturating_sub(self.reads),
            reads: self.reads,
            closed: self.closed,
        }
    }

    pub fn close(&mut self) {
        self.entries.clear();
        self.reads = 0;
        self.closed = true;
    }
}

/// Research document profile identifier (`src/research-admission.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResearchDocumentProfileId {
    Default,
    LongV1,
}

/// Validates a research document profile (`src/research-admission.ts`).
pub fn validate_research_document_profile(
    value: Option<&str>,
) -> Result<ResearchDocumentProfileId, &'static str> {
    match value.unwrap_or("default") {
        "default" => Ok(ResearchDocumentProfileId::Default),
        "long-v1" => Ok(ResearchDocumentProfileId::LongV1),
        _ => Err("Invalid research document profile"),
    }
}

/// Long-document admission capture byte limit (`src/research-admission.ts`).
pub const RESEARCH_LONG_MAX_CAPTURE_BYTES: usize = 4_000_000;
/// Long-document admission deadline in milliseconds (`src/research-admission.ts`).
pub const RESEARCH_LONG_DEADLINE_MS: u64 = 120_000;
/// Long-document admission maximum DOM node count (`src/research-admission.ts`).
pub const RESEARCH_LONG_MAX_NODES: usize = 50_000;

/// Selected response header names for research capture v1 (`src/research-response-headers.ts`).
pub const RESEARCH_RESPONSE_HEADER_NAMES_V1: [&str; 5] = [
    "content-type",
    "content-length",
    "content-encoding",
    "cf-mitigated",
    "retry-after",
];

/// Selected response header names for research capture v2 (`src/research-response-headers.ts`).
pub const RESEARCH_RESPONSE_HEADER_NAMES: [&str; 7] = [
    "content-type",
    "content-length",
    "content-encoding",
    "cf-mitigated",
    "retry-after",
    "content-security-policy",
    "content-security-policy-report-only",
];

///Captured research response headers and omitted header list (`src/research-response-headers.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResearchResponseHeaderCapture {
    pub kind: &'static str,
    pub partial: bool,
    pub captured: Vec<(String, Vec<String>)>,
    pub omitted: Vec<String>,
}

/// Captures allowlisted response headers within code-unit and count limits (`src/research-response-headers.ts`).
pub fn capture_research_response_headers(
    headers: &[(String, Vec<String>)],
    version: &str,
) -> Result<ResearchResponseHeaderCapture, &'static str> {
    let (kind, names): (&'static str, &[&str]) = match version {
        "selected-response-headers-v1" => (
            "selected-response-headers-v1",
            &RESEARCH_RESPONSE_HEADER_NAMES_V1,
        ),
        "selected-response-headers-v2" => (
            "selected-response-headers-v2",
            &RESEARCH_RESPONSE_HEADER_NAMES,
        ),
        _ => return Err("Invalid response header capture version"),
    };
    let mut captured = Vec::new();
    let mut omitted = Vec::new();
    for &name in names {
        let Some((_, values)) = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)) else {
            continue;
        };
        if values.is_empty() || values.len() > 16 {
            omitted.push(name.to_owned());
            continue;
        }
        let is_policy =
            name == "content-security-policy" || name == "content-security-policy-report-only";
        let mut policy_units = 0usize;
        let mut valid = true;
        for entry in values {
            if is_policy {
                policy_units += entry.encode_utf16().count();
                if policy_units > 16_384 {
                    valid = false;
                    break;
                }
            } else if entry.encode_utf16().count() > 160 {
                valid = false;
                break;
            }
            if entry
                .chars()
                .any(|c| ((c as u32) < 32 && c != '\t') || (c as u32) == 127 || (c as u32) > 255)
            {
                valid = false;
                break;
            }
        }
        if valid {
            captured.push((name.to_owned(), values.clone()));
        } else {
            omitted.push(name.to_owned());
        }
    }
    Ok(ResearchResponseHeaderCapture {
        kind,
        partial: true,
        captured,
        omitted,
    })
}

/// Bounded limits for `WebSocketReceiver` (`src/websocket-receiver.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebSocketReceiverLimits {
    pub max_frame_bytes: usize,
    pub max_message_bytes: usize,
    pub max_frames_per_push: usize,
}

impl WebSocketReceiver {
    pub fn from_limits(limits: WebSocketReceiverLimits) -> Result<Self, NetError> {
        Self::new(
            limits.max_frame_bytes,
            limits.max_message_bytes,
            limits.max_frames_per_push,
        )
    }
}

/// Stylesheet fetch mode (`src/stylesheet-fetch.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StylesheetFetchMode {
    Cors,
    NoCors,
}

/// Stylesheet fetch policy (`src/stylesheet-fetch.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StylesheetFetchPolicy {
    pub mode: StylesheetFetchMode,
    pub credentials: FetchCredentials,
}

/// Resolved stylesheet fetch target and effective credentials (`src/stylesheet-fetch.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StylesheetFetchTarget {
    pub url: String,
    pub cross_origin: bool,
    pub cors_request: bool,
    pub effective_credentials: FetchCredentials,
}

/// Resolves and validates a stylesheet fetch URL against mixed-content and CORS policies (`src/stylesheet-fetch.ts`).
pub fn resolve_stylesheet_fetch_target(
    input: &str,
    document_url: &str,
    policy: StylesheetFetchPolicy,
) -> Result<StylesheetFetchTarget, &'static str> {
    if input.is_empty() || input.len() > 16_384 || input.chars().any(char::is_control) {
        return Err("Invalid stylesheet URL");
    }
    let doc = ParsedUrl::parse(document_url).map_err(|_| "Invalid document URL")?;
    let resolved = doc.resolve(input).map_err(|_| "Invalid stylesheet URL")?;
    if doc.scheme == "https" && resolved.scheme != "https" {
        return Err("Mixed-content stylesheet fetch is not allowed");
    }
    let mut target_url = resolved.href().to_owned();
    if let Some(hash_idx) = target_url.find('#') {
        target_url.truncate(hash_idx);
    }
    let cross_origin = resolved.origin() != doc.origin();
    let cors_request = policy.mode == StylesheetFetchMode::Cors && cross_origin;
    let effective_credentials =
        if cross_origin && policy.credentials == FetchCredentials::SameOrigin {
            FetchCredentials::Omit
        } else {
            policy.credentials
        };
    Ok(StylesheetFetchTarget {
        url: target_url,
        cross_origin,
        cors_request,
        effective_credentials,
    })
}

/// Checks whether response headers contain an execution-restricting Content-Security-Policy (`src/execution-content-security-policy.ts`).
#[must_use]
pub fn has_unsupported_execution_csp(
    headers: &[(String, Vec<String>)],
    top_level_document: bool,
) -> bool {
    let mut fields = 0usize;
    let mut policy_units = 0usize;
    let mut values = Vec::new();
    for (name, entries) in headers {
        if !name.eq_ignore_ascii_case("content-security-policy") {
            continue;
        }
        fields += 1;
        if !top_level_document || fields > 64 || entries.is_empty() || entries.len() > 64 {
            return true;
        }
        for entry in entries {
            policy_units += entry.encode_utf16().count();
            if policy_units > 32_768 {
                return true;
            }
            if entry
                .chars()
                .any(|c| ((c as u32) < 32 && c != '\t') || (c as u32) == 127 || (c as u32) > 255)
            {
                return true;
            }
            values.push(entry.as_str());
        }
    }
    let mut policies = 0usize;
    let mut directives = 0usize;
    for value in &values {
        for policy in value.split(',') {
            policies += 1;
            if policies > 64 {
                return true;
            }
            for token in policy.split(';') {
                directives += 1;
                if directives > 1024 {
                    return true;
                }
                let directive = token.trim_matches([' ', '\t']);
                if directive.is_empty() {
                    continue;
                }
                let directive_name = directive
                    .split([' ', '\t'])
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if directive_name != "frame-ancestors"
                    && directive_name != "report-uri"
                    && directive_name != "report-to"
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Research source route matchers (`src/research-source-chart-tables.ts`, `src/research-source-products.ts`, `src/research-source-videos.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfogramChartRoute {
    pub id: String,
}

pub fn parse_infogram_chart_route(url_str: &str) -> Option<InfogramChartRoute> {
    let parsed = ParsedUrl::parse(url_str).ok()?;
    if parsed.scheme != "https" || parsed.host != "e.infogram.com" {
        return None;
    }
    let id = parsed.path.strip_prefix('/')?;
    let parts: Vec<&str> = id.split('-').collect();
    let lengths = [8usize, 4, 4, 4, 12];
    if parts.len() != 5
        || parts.iter().zip(lengths).any(|(part, len)| {
            part.len() != len
                || !part
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        })
    {
        return None;
    }
    Some(InfogramChartRoute { id: id.to_string() })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetProductRoute {
    pub tcin: String,
    pub slug: String,
}

pub fn parse_target_product_route(url_str: &str) -> Option<TargetProductRoute> {
    let parsed = ParsedUrl::parse(url_str).ok()?;
    if parsed.scheme != "https" || (parsed.host != "www.target.com" && parsed.host != "target.com")
    {
        return None;
    }
    let rest = parsed.path.strip_prefix("/p/")?;
    let (slug, tcin) = rest.rsplit_once("/-/A-")?;
    if slug.is_empty()
        || slug.len() > 1024
        || slug.contains('/')
        || slug.contains('\\')
        || tcin.len() < 6
        || tcin.len() > 12
        || !tcin.starts_with(|c: char| ('1'..='9').contains(&c))
        || !tcin.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    Some(TargetProductRoute {
        tcin: tcin.to_string(),
        slug: slug.to_string(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YoutubeSearchRoute {
    pub query: String,
}

pub fn parse_youtube_search_route(url_str: &str) -> Option<YoutubeSearchRoute> {
    if url_str.len() > 4096 {
        return None;
    }
    let parsed = ParsedUrl::parse(url_str).ok()?;
    if parsed.scheme != "https"
        || (parsed.host != "www.youtube.com" && parsed.host != "youtube.com")
        || parsed.path != "/results"
    {
        return None;
    }
    let query_str = parsed.query.as_deref()?;
    let mut found: Option<String> = None;
    for pair in query_str.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == "search_query" {
            if found.is_some() {
                return None;
            }
            let decoded = v.replace('+', " ");
            if decoded.trim().is_empty() || decoded.len() > 256 {
                return None;
            }
            found = Some(decoded);
        }
    }
    found.map(|query| YoutubeSearchRoute { query })
}

/// Stylesheet import limits and URL canonicalization (`src/stylesheet-imports.ts`).
pub const STYLESHEET_IMPORT_MAX_SHEETS: usize = 64;
pub const STYLESHEET_IMPORT_MAX_IMPORTS: usize = 64;
pub const STYLESHEET_IMPORT_MAX_CODE_UNITS: usize = 524_288;
pub const STYLESHEET_IMPORT_MAX_DEPTH: usize = 16;

pub fn normalize_stylesheet_source_url(value: &str) -> Result<String, &'static str> {
    if value.is_empty() || value.len() > 16_384 || value.chars().any(|c| c.is_control()) {
        return Err("Invalid stylesheet source URL");
    }
    let parsed = ParsedUrl::parse(value).map_err(|_| "Invalid stylesheet source URL")?;
    let mut out = format!("{}://{}", parsed.scheme, parsed.host);
    if let Some(port) = parsed.port {
        let is_default =
            (parsed.scheme == "http" && port == 80) || (parsed.scheme == "https" && port == 443);
        if !is_default {
            out.push_str(&format!(":{port}"));
        }
    }
    out.push_str(&parsed.path);
    if let Some(q) = &parsed.query {
        out.push('?');
        out.push_str(q);
    }
    Ok(out)
}

/// Worker script source byte limit validation (`src/worker-fetch.ts`).
pub fn validate_worker_source_max_bytes(max_bytes: Option<usize>) -> Result<usize, &'static str> {
    let limit = max_bytes.unwrap_or(1_048_576);
    if limit == 0 || limit > 16_777_216 {
        return Err("Invalid Worker source byte limit");
    }
    Ok(limit)
}

/// Network request queue limits and diagnostic URL redaction (`src/network-request-queue.ts`, `src/network-journal.ts`).
pub const NETWORK_REQUEST_QUEUE_MAX_CONCURRENT: usize = 128;
pub const NETWORK_REQUEST_QUEUE_MAX_PENDING: usize = 128;

pub fn validate_network_request_queue_capacity(
    max_concurrent: usize,
) -> Result<usize, &'static str> {
    if max_concurrent == 0 || max_concurrent > NETWORK_REQUEST_QUEUE_MAX_CONCURRENT {
        return Err("Invalid transport concurrency capacity");
    }
    Ok(max_concurrent)
}

pub fn redact_diagnostic_url(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.len() > 65_536
        || !(trimmed.starts_with("https://") || trimmed.starts_with("http://"))
    {
        return "[unavailable]".to_owned();
    }
    let without_hash = trimmed.split('#').next().unwrap_or(trimmed);
    let redacted = if let Some((before_q, _)) = without_hash.split_once('?') {
        format!("{before_q}?redacted")
    } else {
        without_hash.to_owned()
    };
    if redacted.len() > 2048 {
        format!("{}...[truncated]", &redacted[..2034])
    } else {
        redacted
    }
}

/// Stylesheet fetch policy and mixed-content target URL validation (`src/stylesheet-fetch.ts`).
pub fn validate_stylesheet_fetch_policy(
    mode: &str,
    credentials: &str,
    max_redirects: usize,
) -> Result<(StylesheetFetchMode, usize), &'static str> {
    let parsed_mode = match mode {
        "cors" => StylesheetFetchMode::Cors,
        "no-cors" => StylesheetFetchMode::NoCors,
        _ => return Err("Invalid stylesheet fetch policy or context"),
    };
    if !matches!(credentials, "omit" | "same-origin" | "include") || max_redirects > 20 {
        return Err("Invalid stylesheet fetch policy or context");
    }
    Ok((parsed_mode, max_redirects))
}

pub fn validate_stylesheet_target_url(
    input: &str,
    document_is_https: bool,
) -> Result<&str, &'static str> {
    if input.is_empty() || input.len() > 16_384 || input.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("Invalid stylesheet URL");
    }
    if document_is_https && input.starts_with("http://") {
        return Err("Mixed-content stylesheet fetch is not allowed");
    }
    Ok(input)
}

/// CORS preflight cache bounds and `Access-Control-Max-Age` parsing (`src/cors-preflight-cache.ts`).
pub const CORS_PREFLIGHT_CACHE_MAX_ENTRIES: usize = 256;
pub const CORS_PREFLIGHT_CACHE_MAX_UNITS: usize = 65_536;
pub const CORS_PREFLIGHT_MAX_AGE_CAP_SECONDS: u32 = 7200;

pub fn parse_cors_preflight_max_age(max_age_header: Option<&str>) -> u32 {
    let Some(raw) = max_age_header else {
        return 5;
    };
    let trimmed = raw.trim_matches([' ', '\t']);
    if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        trimmed
            .parse::<u32>()
            .map(|v| v.min(CORS_PREFLIGHT_MAX_AGE_CAP_SECONDS))
            .unwrap_or(CORS_PREFLIGHT_MAX_AGE_CAP_SECONDS)
    } else {
        5
    }
}

/// Origin request pacer interval validation (`src/origin-request-pacer.ts`).
pub fn validate_origin_request_pacer_interval(interval_ms: usize) -> Result<usize, &'static str> {
    if !(1..=60_000).contains(&interval_ms) {
        return Err("Invalid origin request pacer interval");
    }
    Ok(interval_ms)
}

/// Secure navigation redirect and timeout limits (`src/secure-navigation-fetch.ts`).
pub fn validate_secure_navigation_limits(
    max_redirects: usize,
    timeout_ms: usize,
) -> Result<(usize, usize), &'static str> {
    if max_redirects > 20 || !(1..=300_000).contains(&timeout_ms) {
        return Err("Invalid secure navigation limits");
    }
    Ok((max_redirects, timeout_ms))
}

/// Browser identity and state schema limits (`src/browser-identity.ts` & `src/browser-state.ts`).
pub const BROWSER_IDENTITY_MAX_LANGUAGES: usize = 10;
pub const BROWSER_IDENTITY_MAX_USER_AGENT_CODE_UNITS: usize = 2_048;
pub const BROWSER_IDENTITY_MAX_LANGUAGE_TAG_CODE_UNITS: usize = 64;
pub const BROWSER_IDENTITY_MAX_HEADER_COUNT: usize = 128;
pub const BROWSER_IDENTITY_MAX_HEADER_BYTES: usize = 16_384;
pub const BROWSER_STATE_SCHEMA_VERSION: u32 = 1;

pub fn validate_browser_identity_options(
    user_agent: Option<&str>,
    languages: &[&str],
) -> Result<String, &'static str> {
    if let Some(ua) = user_agent
        && (ua.is_empty()
            || ua.len() > BROWSER_IDENTITY_MAX_USER_AGENT_CODE_UNITS
            || ua.bytes().any(|b| b < 0x20 || b == 0x7f))
    {
        return Err("Invalid browser identity User-Agent");
    }
    if languages.is_empty() || languages.len() > BROWSER_IDENTITY_MAX_LANGUAGES {
        return Err("Invalid browser identity language count");
    }
    for &lang in languages {
        if lang.is_empty()
            || lang.len() > BROWSER_IDENTITY_MAX_LANGUAGE_TAG_CODE_UNITS
            || !lang.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err("Invalid browser identity language tag");
        }
    }
    let mut accept = Vec::with_capacity(languages.len());
    for (idx, &lang) in languages.iter().enumerate() {
        if idx == 0 {
            accept.push(lang.to_owned());
        } else {
            let q = 10_usize.saturating_sub(idx);
            accept.push(format!("{lang};q=0.{q}"));
        }
    }
    Ok(accept.join(", "))
}

pub fn validate_browser_state_schema_version(version: u32) -> Result<u32, &'static str> {
    if version != BROWSER_STATE_SCHEMA_VERSION {
        return Err("Invalid browser state schema");
    }
    Ok(version)
}

/// Pinned Public Suffix List snapshot metadata (`src/pinned-public-suffix.ts`)
/// and upload transfer limits (`src/upload-transfers.ts`).
pub const PINNED_PSL_REVISION: &str = "b952f046c27f9b2a7c3e5d2060f9e3acbc4cf1e8";
pub const PINNED_PSL_SHA256: &str =
    "87a80788b0151117c77fa520421c4bed9b7e7c91c6df6ac363bbf2b64fd21291";
pub const PINNED_PSL_SOURCE_BYTES: usize = 335_592;
pub const PINNED_PSL_RULE_COUNT: usize = 10_321;
pub const UPLOAD_TRANSFER_MAX_SESSIONS: usize = 8;
pub const UPLOAD_TRANSFER_MAX_DOCUMENTS: usize = 16;
pub const UPLOAD_TRANSFER_MAX_TRANSFERS: usize = 8;
pub const UPLOAD_TRANSFER_MAX_STAGED_BYTES: usize = 33_554_432;
pub const UPLOAD_TRANSFER_MAX_RESIDENT_BYTES: usize = 134_217_728;
pub const UPLOAD_TRANSFER_TTL_MS: usize = 300_000;

pub fn validate_pinned_public_suffix_metadata(
    byte_length: usize,
    sha256_hex: &str,
) -> Result<(&'static str, usize), &'static str> {
    if byte_length != PINNED_PSL_SOURCE_BYTES {
        return Err("Expected pinned PSL Uint8Array bytes");
    }
    if !sha256_hex.eq_ignore_ascii_case(PINNED_PSL_SHA256) {
        return Err("Pinned PSL digest mismatch");
    }
    Ok((PINNED_PSL_REVISION, PINNED_PSL_RULE_COUNT))
}

pub fn validate_upload_transfer_limits(
    max_sessions: Option<usize>,
    max_documents: Option<usize>,
    max_transfers: Option<usize>,
) -> Result<(usize, usize, usize), &'static str> {
    let s = max_sessions.unwrap_or(UPLOAD_TRANSFER_MAX_SESSIONS);
    let d = max_documents.unwrap_or(UPLOAD_TRANSFER_MAX_DOCUMENTS);
    let t = max_transfers.unwrap_or(UPLOAD_TRANSFER_MAX_TRANSFERS);
    if s == 0
        || s > UPLOAD_TRANSFER_MAX_SESSIONS
        || d == 0
        || d > UPLOAD_TRANSFER_MAX_DOCUMENTS
        || t == 0
        || t > UPLOAD_TRANSFER_MAX_TRANSFERS
    {
        return Err("Invalid upload transfer limits");
    }
    Ok((s, d, t))
}

/// Document WebSocket connection limits (`src/document-websockets.ts` & `src/document-websocket-owner.ts`).
pub const DOCUMENT_WEBSOCKET_MAX_CONCURRENT: usize = 4;
pub const DOCUMENT_WEBSOCKET_MAX_CONNECTIONS: usize = 16;
pub const DOCUMENT_WEBSOCKET_HANDSHAKE_TIMEOUT_MS: usize = 15_000;

pub fn validate_document_websocket_limits(
    max_concurrent: Option<usize>,
    max_connections: Option<usize>,
    handshake_timeout_ms: Option<usize>,
) -> Result<(usize, usize, usize), &'static str> {
    let conc = max_concurrent.unwrap_or(DOCUMENT_WEBSOCKET_MAX_CONCURRENT);
    let conn = max_connections.unwrap_or(DOCUMENT_WEBSOCKET_MAX_CONNECTIONS);
    let timeout = handshake_timeout_ms.unwrap_or(DOCUMENT_WEBSOCKET_HANDSHAKE_TIMEOUT_MS);
    if conc == 0 || conn == 0 || timeout == 0 {
        return Err("Invalid document WebSocket limits");
    }
    if timeout > 2_147_483_647 {
        return Err("Invalid document WebSocket timeout");
    }
    Ok((conc, conn, timeout))
}

/// Environment network policy & resource cache validation (`src/node-network-policy-config.ts`, `src/node-resource-cache-config.ts`).
pub const BLOCKED_ORIGINS_MAX_CODE_UNITS: usize = 16_384;
pub const BLOCKED_ORIGINS_MAX_COUNT: usize = 128;
pub const RESOURCE_CACHE_POLICY_V1: &str = "public-anonymous-v1";

pub fn validate_resource_cache_environment(
    setting: Option<&str>,
    document_profile: &str,
    process_runtime: bool,
) -> Result<bool, &'static str> {
    let Some(s) = setting else {
        return Ok(false);
    };
    if s != RESOURCE_CACHE_POLICY_V1 {
        return Err("AGENT_BROWSER_RESOURCE_CACHE must be public-anonymous-v1 when provided");
    }
    if document_profile != "native" || process_runtime {
        return Err(
            "Resource reuse requires the native document profile without a process or page-script runtime",
        );
    }
    Ok(true)
}

/// Languages env code unit limit (`src/node-identity-config.ts`) and secret config limits (`src/node-secret-config.ts`).
pub const MAX_LANGUAGES_ENV_CODE_UNITS: usize = 4_096;
pub const NODE_SECRET_CONFIG_MAX_FILE_BYTES: usize = 65_536;
pub const NODE_SECRET_CONFIG_MAX_DEPTH: usize = 8;

pub fn validate_secret_config_bounds(
    file_bytes: usize,
    depth: usize,
    process_runtime: bool,
) -> Result<(), &'static str> {
    if process_runtime {
        return Err("Secret configuration is unsupported with the SafeJS process runtime");
    }
    if file_bytes == 0
        || file_bytes > NODE_SECRET_CONFIG_MAX_FILE_BYTES
        || depth == 0
        || depth > NODE_SECRET_CONFIG_MAX_DEPTH
    {
        return Err("Invalid secret configuration");
    }
    Ok(())
}

/// Private file ownership checks (`src/node-private-files.ts`) and passkey checkpoint RP validation (`src/node-passkey-checkpoint.ts`).
pub const PRIVATE_FILE_PATH_LIMIT: usize = 4_096;
pub const PASSKEY_CHECKPOINT_MAGIC: [u8; 8] = [65, 66, 80, 75, 67, 80, 1, 0];

pub fn validate_private_file_permissions(
    is_regular_file: bool,
    file_uid: u64,
    expected_uid: u64,
    nlink: u64,
    mode: u32,
) -> Result<(), &'static str> {
    if !is_regular_file || file_uid != expected_uid || nlink != 1 || (mode & 0o077) != 0 {
        return Err("State file must be a private owned regular file with one link");
    }
    Ok(())
}

#[must_use]
pub fn is_valid_passkey_relying_party(rp_id: &str) -> bool {
    if rp_id.is_empty()
        || rp_id.len() > 253
        || !rp_id.contains('.')
        || rp_id.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        return false;
    }
    rp_id.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

/// Document profile environment check (`src/node-document-profile.ts`) and script frame limits (`src/node-script-protocol.ts`).
pub const SCRIPT_FRAME_LIMIT: usize = 2_097_152;
pub const SCRIPT_FRAME_MAX_BURST: usize = 16;

pub fn validate_document_profile_environment(
    profile: Option<&str>,
    has_incompatible_runtime_env: bool,
) -> Result<&'static str, &'static str> {
    match profile {
        None | Some("native") => Ok("native"),
        Some("reader") if !has_incompatible_runtime_env => Ok("reader"),
        Some("reader") => {
            Err("Reader document profile is incompatible with script runtime settings")
        }
        Some(_) => Err("AGENT_BROWSER_DOCUMENT_PROFILE must be native or reader when provided"),
    }
}

pub fn validate_script_protocol_frame(
    byte_length: usize,
    burst_count: usize,
) -> Result<(usize, usize), &'static str> {
    if byte_length > SCRIPT_FRAME_LIMIT {
        return Err("Script protocol frame limit exceeded");
    }
    if burst_count > SCRIPT_FRAME_MAX_BURST {
        return Err("Script protocol message burst exceeded");
    }
    Ok((byte_length, burst_count))
}

#[cfg(test)]
mod root_tests {
    use super::*;

    #[test]
    fn cookie_commands_validate_domain_filter_and_set_header() {
        assert_eq!(
            validate_cookie_domain_filter("quora.zoom.us").unwrap(),
            "quora.zoom.us"
        );
        assert!(validate_cookie_domain_filter("quora.zoom.us:443").is_err());
        assert!(validate_cookie_domain_filter("Quora.Zoom.us").is_err());

        let header = build_cookie_set_header(
            "zm_aid",
            r#""abc_123""#,
            &CookieSetOptions {
                domain: None,
                path: Some("/j".to_owned()),
                http_only: Some(true),
                secure: Some(true),
                same_site: Some("Lax".to_owned()),
                expires: Some(3600),
            },
        )
        .unwrap();
        assert_eq!(
            header,
            r#"zm_aid="abc_123"; Path=/j; HttpOnly; Secure; SameSite=Lax; Max-Age=3600"#
        );
        assert!(
            build_cookie_set_header(
                "zm_aid",
                "val",
                &CookieSetOptions {
                    domain: Some("zoom.us".to_owned()),
                    ..CookieSetOptions::default()
                }
            )
            .is_err()
        );
    }

    #[test]
    fn retry_after_and_route_pattern_work() {
        let advice = parse_retry_after(" 120 ").unwrap();
        assert_eq!(advice.kind, "delay-seconds");
        assert_eq!(advice.delay_seconds, 120);

        let pattern = RoutePattern::new("https://*.zoom.us/**/wc/{join,leave}/*.js").unwrap();
        assert!(pattern.matches("https://quora.zoom.us/wc/join/app.js"));
        assert!(pattern.matches("https://app.zoom.us/a/b/wc/leave/main.js"));
        assert!(!pattern.matches("https://quora.zoom.us/wc/other/app.js"));
    }
}

use std::collections::BTreeMap;

use crate::cookies::CookieJar;
use crate::policy::NetworkPolicy;
use crate::url::{NetError, ParsedUrl};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawHttpExchange {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

pub trait HttpTransport {
    fn send(
        &mut self,
        method: &str,
        url: &ParsedUrl,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<RawHttpExchange, NetError>;
}

pub type RecordedRequest = (String, String, Vec<(String, String)>);

#[derive(Default)]
pub struct InMemoryTransport {
    routes: BTreeMap<String, RawHttpExchange>,
    pub recorded_requests: Vec<RecordedRequest>,
}

impl InMemoryTransport {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(
        &mut self,
        url: &str,
        status: u16,
        headers: Vec<(String, String)>,
        body: impl Into<Vec<u8>>,
    ) {
        self.routes.insert(
            url.to_owned(),
            RawHttpExchange {
                status,
                headers,
                body: body.into(),
            },
        );
    }
}

impl HttpTransport for InMemoryTransport {
    fn send(
        &mut self,
        method: &str,
        url: &ParsedUrl,
        headers: &[(String, String)],
        _body: Option<&[u8]>,
    ) -> Result<RawHttpExchange, NetError> {
        let href = url.href();
        self.recorded_requests
            .push((method.to_owned(), href.clone(), headers.to_vec()));
        self.routes.get(&href).cloned().ok_or_else(|| {
            NetError::InvalidUrl(format!("No registered virtual HTTP route for {href}"))
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub final_url: ParsedUrl,
    pub redirect_chain: Vec<String>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub csp_headers: Vec<String>,
}

fn decode_windows_1252_byte(b: u8) -> char {
    match b {
        0x80 => '\u{20AC}',
        0x82 => '\u{201A}',
        0x83 => '\u{0192}',
        0x84 => '\u{201E}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02C6}',
        0x89 => '\u{2030}',
        0x8A => '\u{0160}',
        0x8B => '\u{2039}',
        0x8C => '\u{0152}',
        0x8E => '\u{017D}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201C}',
        0x94 => '\u{201D}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02DC}',
        0x99 => '\u{2122}',
        0x9A => '\u{0161}',
        0x9B => '\u{203A}',
        0x9C => '\u{0153}',
        0x9E => '\u{017E}',
        0x9F => '\u{0178}',
        other => char::from(other),
    }
}

impl HttpResponse {
    pub fn redirected_across_origins(&self) -> bool {
        if self.redirect_chain.is_empty() {
            return false;
        }
        let origin = self.final_url.origin();
        self.redirect_chain
            .iter()
            .any(|hop| !ParsedUrl::parse(hop).is_ok_and(|url| url.origin() == origin))
    }

    pub fn decompressed_body(&self) -> std::borrow::Cow<'_, [u8]> {
        if self.body.starts_with(&[0x1f, 0x8b]) {
            use std::io::Write;
            use std::process::{Command, Stdio};
            if let Ok(mut child) = Command::new("gzip")
                .arg("-dc")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
            {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(&self.body);
                }
                if let Ok(out) = child.wait_with_output()
                    && !out.stdout.is_empty()
                {
                    return out.stdout.into();
                }
            }
        }
        (&self.body[..]).into()
    }

    pub fn body_text(&self) -> String {
        if let std::borrow::Cow::Owned(bytes) = self.decompressed_body() {
            return String::from_utf8_lossy(&bytes).into_owned();
        }
        if let Ok(valid) = std::str::from_utf8(&self.body) {
            return valid.to_owned();
        }
        let mut out = String::with_capacity(self.body.len());
        let mut rest = self.body.as_slice();
        while !rest.is_empty() {
            match std::str::from_utf8(rest) {
                Ok(valid) => {
                    out.push_str(valid);
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        if let Ok(valid) = std::str::from_utf8(&rest[..valid_up_to]) {
                            out.push_str(valid);
                        }
                    }
                    let bad_byte = rest[valid_up_to];
                    out.push(decode_windows_1252_byte(bad_byte));
                    rest = &rest[valid_up_to + 1..];
                }
            }
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetryAfterAdvice {
    pub kind: String,
    pub delay_seconds: u64,
}

pub fn parse_retry_after(header_value: &str) -> Option<RetryAfterAdvice> {
    let trimmed = header_value.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return None;
    }
    if trimmed.chars().all(|c| c.is_ascii_digit()) {
        let secs = trimmed.parse::<u64>().ok()?;
        return Some(RetryAfterAdvice {
            kind: "delay-seconds".to_owned(),
            delay_seconds: secs.min(86_400),
        });
    }
    if trimmed.ends_with("GMT") {
        return Some(RetryAfterAdvice {
            kind: "http-date".to_owned(),
            delay_seconds: 60,
        });
    }
    None
}

#[derive(Clone, Debug, Default)]
pub struct OriginRequestPacer {
    next_allowed_ms_by_origin: std::collections::BTreeMap<String, u64>,
    min_interval_ms: u64,
}

impl OriginRequestPacer {
    pub fn new(min_interval_ms: u64) -> Self {
        Self {
            next_allowed_ms_by_origin: std::collections::BTreeMap::new(),
            min_interval_ms,
        }
    }

    pub fn required_wait_ms(&self, origin: &str, now_ms: u64) -> u64 {
        self.next_allowed_ms_by_origin
            .get(origin)
            .copied()
            .unwrap_or(0)
            .saturating_sub(now_ms)
    }

    pub fn record_request(
        &mut self,
        origin: &str,
        now_ms: u64,
        retry_after: Option<&RetryAfterAdvice>,
    ) {
        let backoff_ms = retry_after
            .map(|r| r.delay_seconds.saturating_mul(1000))
            .unwrap_or(self.min_interval_ms);
        let next = now_ms.saturating_add(backoff_ms);
        let entry = self
            .next_allowed_ms_by_origin
            .entry(origin.to_owned())
            .or_insert(0);
        if next > *entry {
            *entry = next;
        }
    }
}

pub struct HttpClient {
    pub policy: NetworkPolicy,
    pub max_response_bytes: usize,
}

impl Default for HttpClient {
    fn default() -> Self {
        Self {
            policy: NetworkPolicy::default(),
            max_response_bytes: 16 * 1024 * 1024,
        }
    }
}

impl HttpClient {
    #[allow(clippy::too_many_arguments)]
    pub fn fetch<T: HttpTransport>(
        &self,
        transport: &mut T,
        cookies: &mut CookieJar,
        method: &str,
        raw_url: &str,
        initial_headers: Vec<(String, String)>,
        initial_body: Option<&[u8]>,
        now_ms: u64,
    ) -> Result<HttpResponse, NetError> {
        let mut current_url = ParsedUrl::parse(raw_url)?;
        self.policy.check_url(&current_url)?;

        let mut current_method = method.trim().to_ascii_uppercase();
        let mut current_body = initial_body.map(<[u8]>::to_vec);
        let mut current_headers = initial_headers;
        let mut redirect_chain = Vec::new();
        let mut hop = 0usize;
        let fetch_start = std::time::Instant::now();

        loop {
            // Attach cookies for current_url if not already explicitly set
            let mut req_headers: Vec<(String, String)> = current_headers
                .iter()
                .filter(|(k, _)| !k.eq_ignore_ascii_case("cookie"))
                .cloned()
                .collect();
            let cookie_hdr =
                cookies.cookie_header_for_url(&current_url, Some(&current_url), now_ms);
            if !cookie_hdr.is_empty() {
                req_headers.push(("Cookie".to_owned(), cookie_hdr));
            }

            let exchange = transport.send(
                &current_method,
                &current_url,
                &req_headers,
                current_body.as_deref(),
            )?;

            if exchange.body.len() > self.max_response_bytes {
                return Err(NetError::ResourceLimit(format!(
                    "HTTP response body ({} bytes) exceeds limit ({} bytes)",
                    exchange.body.len(),
                    self.max_response_bytes
                )));
            }

            // Process Set-Cookie headers
            for (k, v) in &exchange.headers {
                if k.eq_ignore_ascii_case("set-cookie") {
                    let _ = cookies.set_from_header(&current_url, v, now_ms);
                }
            }

            // Check for redirect status (301, 302, 303, 307, 308)
            if matches!(exchange.status, 301 | 302 | 303 | 307 | 308) {
                let location = exchange
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("location"))
                    .map(|(_, v)| v.trim())
                    .filter(|v| !v.is_empty());

                let is_live_public_https = current_url.scheme == "https"
                    && !matches!(
                        current_url.host.as_str(),
                        "127.0.0.1" | "localhost" | "[::1]" | "example.com"
                    )
                    && !current_url.host.ends_with(".local")
                    && !current_url.host.ends_with(".test")
                    && !current_url.host.ends_with(".invalid");
                if let Some(loc) = location
                    && !(is_live_public_https
                        && (hop >= 3
                            || fetch_start.elapsed() >= std::time::Duration::from_millis(2200)))
                {
                    hop += 1;
                    let mut next_url = current_url.resolve(loc)?;
                    if next_url.fragment.is_none() {
                        next_url.fragment = current_url.fragment.clone();
                    }
                    current_headers = self.policy.validate_redirect_hop(
                        &current_url,
                        &next_url,
                        hop,
                        &current_headers,
                    )?;
                    if matches!(exchange.status, 301..=303) && current_method == "POST" {
                        current_method = "GET".to_owned();
                        current_body = None;
                    }
                    redirect_chain.push(current_url.href());
                    current_url = next_url;
                    continue;
                }
            }

            let csp_headers = exchange
                .headers
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("content-security-policy"))
                .map(|(_, v)| v.clone())
                .collect();

            return Ok(HttpResponse {
                status: exchange.status,
                final_url: current_url,
                redirect_chain,
                headers: exchange.headers,
                body: exchange.body,
                csp_headers,
            });
        }
    }
}

impl HttpClient {
    pub fn new_local_dev() -> Self {
        Self {
            policy: NetworkPolicy::allow_local_dev(),
            ..Self::default()
        }
    }
}

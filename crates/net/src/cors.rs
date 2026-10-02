use std::collections::{BTreeMap, BTreeSet};

use crate::url::NetError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchCredentials {
    Omit,
    SameOrigin,
    Include,
}

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '!' | '#'
                | '$'
                | '%'
                | '&'
                | '\''
                | '*'
                | '+'
                | '.'
                | '^'
                | '_'
                | '`'
                | '|'
                | '~'
                | '-'
        )
}

fn is_valid_token(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_token_char)
}

fn trim_ows(s: &str) -> &str {
    s.trim_matches([' ', '\t'])
}

fn is_safe_header(name: &str, value: &str) -> bool {
    if value.len() > 128 {
        return false;
    }
    match name {
        "accept-language" | "content-language" => value.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, ' ' | '*' | ',' | '.' | ';' | '=' | '-')
        }),
        "accept" | "content-type" => {
            for c in value.chars() {
                let code = c as u32;
                if (code < 32 && code != 9) || code == 127 || "\"():<>?@[\\]{}".contains(c) {
                    return false;
                }
            }
            if name == "accept" {
                return true;
            }
            let media_type = trim_ows(value.split(';').next().unwrap_or("")).to_ascii_lowercase();
            matches!(
                media_type.as_str(),
                "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"
            )
        }
        "range" => {
            let Some(rest) = value.strip_prefix("bytes=") else {
                return false;
            };
            let Some((start_str, end_str)) = rest.split_once('-') else {
                return false;
            };
            let Ok(start) = start_str.parse::<u128>() else {
                return false;
            };
            if end_str.is_empty() {
                true
            } else if let Ok(end) = end_str.parse::<u128>() {
                end >= start
            } else {
                false
            }
        }
        _ => false,
    }
}

pub fn unsafe_cors_headers(headers: &BTreeMap<String, String>) -> Vec<String> {
    let mut unsafe_set = BTreeSet::new();
    let mut potential = Vec::new();
    let mut safe_bytes = 0usize;

    for (name, value) in headers {
        let lower = name.to_ascii_lowercase();
        if !is_safe_header(&lower, value) {
            unsafe_set.insert(lower);
        } else {
            potential.push(lower);
            safe_bytes += value.len();
        }
    }
    if safe_bytes > 1024 {
        for name in potential {
            unsafe_set.insert(name);
        }
    }
    unsafe_set.into_iter().collect()
}

pub fn needs_preflight(method: &str, unsafe_header_names: &[String]) -> bool {
    !matches!(method, "GET" | "HEAD" | "POST") || !unsafe_header_names.is_empty()
}

fn parse_token_list(raw: Option<&String>) -> Result<Vec<String>, NetError> {
    let Some(val) = raw else {
        return Ok(Vec::new());
    };
    let entries: Vec<String> = val
        .split(',')
        .map(trim_ows)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if entries.iter().any(|e| !is_valid_token(e)) {
        return Err(NetError::BlockedOrigin(
            "CORS response permission denied".to_owned(),
        ));
    }
    Ok(entries)
}

pub fn check_cors(
    headers: &BTreeMap<String, String>,
    origin: &str,
    credentials: FetchCredentials,
) -> Result<(), NetError> {
    let Some(allowed_raw) = headers.get("access-control-allow-origin") else {
        return Err(NetError::BlockedOrigin(
            "CORS response permission denied".to_owned(),
        ));
    };
    let normalized = trim_ows(allowed_raw);
    if normalized == "*" && credentials != FetchCredentials::Include {
        return Ok(());
    }
    if normalized != origin {
        return Err(NetError::BlockedOrigin(
            "CORS response permission denied".to_owned(),
        ));
    }
    if credentials == FetchCredentials::Include {
        let cred_hdr = headers
            .get("access-control-allow-credentials")
            .map(|s| trim_ows(s))
            .unwrap_or("");
        if cred_hdr != "true" {
            return Err(NetError::BlockedOrigin(
                "CORS response permission denied".to_owned(),
            ));
        }
    }
    Ok(())
}

pub fn check_preflight(
    status: u16,
    headers: &BTreeMap<String, String>,
    origin: &str,
    credentials: FetchCredentials,
    method: &str,
    unsafe_header_names: &[String],
) -> Result<(Vec<String>, Vec<String>), NetError> {
    if !(200..300).contains(&status) {
        return Err(NetError::BlockedOrigin(
            "CORS response permission denied".to_owned(),
        ));
    }
    check_cors(headers, origin, credentials)?;
    let methods = parse_token_list(headers.get("access-control-allow-methods"))?;
    let allowed_headers: Vec<String> =
        parse_token_list(headers.get("access-control-allow-headers"))?
            .into_iter()
            .map(|h| h.to_ascii_lowercase())
            .collect();
    let wildcard = credentials != FetchCredentials::Include;

    if !matches!(method, "GET" | "HEAD" | "POST")
        && !methods.iter().any(|m| m == method)
        && !(wildcard && methods.iter().any(|m| m == "*"))
    {
        return Err(NetError::BlockedOrigin(
            "CORS response permission denied".to_owned(),
        ));
    }

    for name in unsafe_header_names {
        let lower = name.to_ascii_lowercase();
        if !allowed_headers.contains(&lower)
            && !(lower != "authorization" && wildcard && allowed_headers.iter().any(|h| h == "*"))
        {
            return Err(NetError::BlockedOrigin(
                "CORS response permission denied".to_owned(),
            ));
        }
    }

    Ok((methods, allowed_headers))
}

pub fn cors_response_headers(
    headers: &BTreeMap<String, String>,
    credentials: FetchCredentials,
) -> BTreeMap<String, String> {
    let exposed: Vec<String> = parse_token_list(headers.get("access-control-expose-headers"))
        .unwrap_or_default()
        .into_iter()
        .map(|h| h.to_ascii_lowercase())
        .collect();
    let wildcard = credentials != FetchCredentials::Include && exposed.iter().any(|h| h == "*");
    let mut result = BTreeMap::new();
    for (name, value) in headers {
        let lower = name.to_ascii_lowercase();
        if matches!(lower.as_str(), "set-cookie" | "set-cookie2") {
            continue;
        }
        let is_safe_resp = matches!(
            lower.as_str(),
            "cache-control"
                | "content-language"
                | "content-length"
                | "content-type"
                | "expires"
                | "last-modified"
                | "pragma"
        );
        if wildcard || is_safe_resp || exposed.contains(&lower) {
            result.insert(name.clone(), value.clone());
        }
    }
    result
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserIdentity {
    pub user_agent: String,
    pub language: String,
    pub languages: Vec<String>,
    pub accept_language: String,
}

impl Default for BrowserIdentity {
    fn default() -> Self {
        create_browser_identity(None, None).expect("default browser identity")
    }
}

fn canonicalize_language_tag(tag: &str) -> Result<String, NetError> {
    if tag.is_empty()
        || tag.len() > 64
        || !tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err(NetError::InvalidUrl(
            "Invalid or oversized language tag".to_owned(),
        ));
    }
    let parts: Vec<&str> = tag.split('-').collect();
    if parts.iter().any(|p| p.is_empty()) {
        return Err(NetError::InvalidUrl(
            "Invalid language tag subtag".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity(parts.len());
    for (idx, part) in parts.iter().enumerate() {
        if idx == 0 {
            out.push(part.to_ascii_lowercase());
        } else if part.len() == 2 && part.chars().all(|c| c.is_ascii_alphabetic()) {
            out.push(part.to_ascii_uppercase());
        } else if part.len() == 4 && part.chars().all(|c| c.is_ascii_alphabetic()) {
            let mut chars = part.chars();
            let first = chars.next().unwrap().to_ascii_uppercase();
            let rest: String = chars.map(|c| c.to_ascii_lowercase()).collect();
            out.push(format!("{first}{rest}"));
        } else {
            out.push(part.to_ascii_lowercase());
        }
    }
    Ok(out.join("-"))
}

pub fn create_browser_identity(
    user_agent: Option<&str>,
    languages: Option<&[String]>,
) -> Result<BrowserIdentity, NetError> {
    let ua = user_agent.unwrap_or(
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36",
    );
    if ua.is_empty()
        || ua.len() > 2048
        || ua.trim() != ua
        || !ua.chars().all(|c| (' '..='~').contains(&c))
    {
        return Err(NetError::InvalidUrl(
            "Invalid or oversized user agent".to_owned(),
        ));
    }
    let raw_langs: Vec<String> = match languages {
        Some(list) => {
            if list.is_empty() || list.len() > 10 {
                return Err(NetError::InvalidUrl(
                    "Language count is out of bounds".to_owned(),
                ));
            }
            list.to_vec()
        }
        None => vec!["en-US".to_owned()],
    };
    let mut canonical = Vec::with_capacity(raw_langs.len());
    for lang in &raw_langs {
        let c = canonicalize_language_tag(lang)?;
        if canonical.contains(&c) {
            return Err(NetError::InvalidUrl(
                "Duplicate canonical language tag".to_owned(),
            ));
        }
        canonical.push(c);
    }
    let accept_language = canonical
        .iter()
        .enumerate()
        .map(|(idx, lang)| {
            if idx == 0 {
                lang.clone()
            } else {
                format!("{lang};q=0.{}", 10 - idx)
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    Ok(BrowserIdentity {
        user_agent: ua.to_owned(),
        language: canonical[0].clone(),
        languages: canonical,
        accept_language,
    })
}

impl BrowserIdentity {
    pub fn request_headers(
        &self,
        extra: &BTreeMap<String, String>,
    ) -> Result<BTreeMap<String, String>, NetError> {
        let mut out = BTreeMap::new();
        let mut seen_lower = BTreeSet::new();
        let mut total_bytes = 0usize;

        for (name, value) in extra {
            if name.is_empty()
                || name.chars().any(|c| matches!(c, '\r' | '\n' | '\0'))
                || value.chars().any(|c| matches!(c, '\r' | '\n' | '\0'))
            {
                return Err(NetError::InvalidUrl(
                    "Invalid or oversized identity request header".to_owned(),
                ));
            }
            let lower = name.to_ascii_lowercase();
            if !seen_lower.insert(lower.clone()) {
                return Err(NetError::InvalidUrl(
                    "Duplicate case-insensitive request header".to_owned(),
                ));
            }
            total_bytes += name.len() + value.len() + 4;
            if seen_lower.len() > 128 || total_bytes > 16 * 1024 {
                return Err(NetError::InvalidUrl(
                    "Identity header limit exceeded".to_owned(),
                ));
            }
            out.insert(lower, value.clone());
        }
        out.entry("user-agent".to_owned())
            .or_insert_with(|| self.user_agent.clone());
        out.entry("accept-language".to_owned())
            .or_insert_with(|| self.accept_language.clone());
        Ok(out)
    }
}

#[derive(Clone, Debug)]
pub struct CorsPreflightEntry {
    pub origin: String,
    pub url: String,
    pub credentials: FetchCredentials,
    pub allowed_methods: Vec<String>,
    pub allowed_headers: Vec<String>,
    pub expires_at_ms: u64,
}

#[derive(Clone, Debug, Default)]
pub struct CorsPreflightCache {
    entries: BTreeMap<(String, String, u8), CorsPreflightEntry>,
}

impl CorsPreflightCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn cred_key(c: FetchCredentials) -> u8 {
        match c {
            FetchCredentials::Omit => 0,
            FetchCredentials::SameOrigin => 1,
            FetchCredentials::Include => 2,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn store(
        &mut self,
        origin: &str,
        url: &str,
        credentials: FetchCredentials,
        allowed_methods: Vec<String>,
        allowed_headers: Vec<String>,
        max_age_seconds: Option<u64>,
        now_ms: u64,
    ) {
        let ttl_secs = max_age_seconds.unwrap_or(5).min(86_400);
        let expires_at_ms = now_ms.saturating_add(ttl_secs * 1000);
        let key = (
            origin.to_owned(),
            url.to_owned(),
            Self::cred_key(credentials),
        );
        self.entries.insert(
            key,
            CorsPreflightEntry {
                origin: origin.to_owned(),
                url: url.to_owned(),
                credentials,
                allowed_methods,
                allowed_headers: allowed_headers
                    .into_iter()
                    .map(|h| h.to_ascii_lowercase())
                    .collect(),
                expires_at_ms,
            },
        );
    }

    pub fn is_permitted(
        &self,
        origin: &str,
        url: &str,
        credentials: FetchCredentials,
        method: &str,
        unsafe_headers: &[String],
        now_ms: u64,
    ) -> bool {
        let key = (
            origin.to_owned(),
            url.to_owned(),
            Self::cred_key(credentials),
        );
        let Some(entry) = self.entries.get(&key) else {
            return false;
        };
        if now_ms >= entry.expires_at_ms {
            return false;
        }
        let wildcard = credentials != FetchCredentials::Include;
        let method_ok = matches!(method, "GET" | "HEAD" | "POST")
            || entry.allowed_methods.iter().any(|m| m == method)
            || (wildcard && entry.allowed_methods.iter().any(|m| m == "*"));
        if !method_ok {
            return false;
        }
        unsafe_headers.iter().all(|hdr| {
            let lower = hdr.to_ascii_lowercase();
            entry.allowed_headers.contains(&lower)
                || (lower != "authorization"
                    && wildcard
                    && entry.allowed_headers.iter().any(|h| h == "*"))
        })
    }
}

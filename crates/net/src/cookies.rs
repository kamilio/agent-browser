//! Origin/domain-isolated HTTP and `document.cookie` store.

use crate::url::{NetError, ParsedUrl};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SameSite {
    Strict,
    Lax,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub host_only: bool,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: SameSite,
    pub expires_at_unix_ms: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct CookieJar {
    cookies: Vec<Cookie>,
    max_cookies: usize,
    max_cookie_bytes: usize,
}

impl Default for CookieJar {
    fn default() -> Self {
        Self::new(512, 4096)
    }
}

impl CookieJar {
    pub fn new(max_cookies: usize, max_cookie_bytes: usize) -> Self {
        Self {
            cookies: Vec::new(),
            max_cookies: max_cookies.max(1),
            max_cookie_bytes: max_cookie_bytes.max(64),
        }
    }

    pub fn len(&self) -> usize {
        self.cookies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cookies.is_empty()
    }

    pub fn entries(&self) -> &[Cookie] {
        &self.cookies
    }

    pub fn clear(&mut self) {
        self.cookies.clear();
    }

    pub fn delete_by_name(&mut self, name: &str) -> usize {
        let before = self.cookies.len();
        self.cookies.retain(|c| c.name != name);
        before - self.cookies.len()
    }

    pub fn set_from_header(
        &mut self,
        request_url: &ParsedUrl,
        raw_set_cookie: &str,
        now_unix_ms: u64,
    ) -> Result<(), NetError> {
        self.store_cookie(request_url, raw_set_cookie, false, now_unix_ms)
    }

    pub fn set_from_script(
        &mut self,
        document_url: &ParsedUrl,
        raw_cookie: &str,
        now_unix_ms: u64,
    ) -> Result<(), NetError> {
        self.store_cookie(document_url, raw_cookie, true, now_unix_ms)
    }

    fn store_cookie(
        &mut self,
        url: &ParsedUrl,
        raw: &str,
        from_script: bool,
        now_unix_ms: u64,
    ) -> Result<(), NetError> {
        if raw.len() > self.max_cookie_bytes {
            return Err(NetError::ResourceLimit(
                "Cookie exceeds maximum byte size".to_owned(),
            ));
        }
        let mut parts = raw.split(';');
        let name_val = parts
            .next()
            .ok_or_else(|| NetError::CookieRejected("Empty cookie".to_owned()))?;
        let Some((raw_name, raw_value)) = name_val.split_once('=') else {
            return Err(NetError::CookieRejected(
                "Cookie missing '=' separator".to_owned(),
            ));
        };
        let name = raw_name.trim().to_owned();
        let value = raw_value.trim().to_owned();
        if name.is_empty() {
            return Err(NetError::CookieRejected(
                "Cookie name cannot be empty".to_owned(),
            ));
        }

        let mut domain_attr: Option<String> = None;
        let mut path_attr: Option<String> = None;
        let mut secure = false;
        let mut http_only = false;
        let mut same_site = SameSite::Lax;
        let mut max_age_secs: Option<i64> = None;

        for attr in parts {
            let trimmed = attr.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=') {
                let key = k.trim().to_ascii_lowercase();
                let val = v.trim();
                match key.as_str() {
                    "domain" => {
                        let d = val.trim_start_matches('.').to_ascii_lowercase();
                        if !d.is_empty() {
                            domain_attr = Some(d);
                        }
                    }
                    "path" => {
                        if val.starts_with('/') {
                            path_attr = Some(val.to_owned());
                        }
                    }
                    "samesite" => {
                        same_site = match val.to_ascii_lowercase().as_str() {
                            "strict" => SameSite::Strict,
                            "none" => SameSite::None,
                            _ => SameSite::Lax,
                        };
                    }
                    "max-age" => {
                        if let Ok(secs) = val.parse::<i64>() {
                            max_age_secs = Some(secs);
                        }
                    }
                    _ => {}
                }
            } else {
                match trimmed.to_ascii_lowercase().as_str() {
                    "secure" => secure = true,
                    "httponly" => http_only = true,
                    _ => {}
                }
            }
        }

        if from_script && http_only {
            return Err(NetError::CookieRejected(
                "Scripts cannot set HttpOnly cookies".to_owned(),
            ));
        }
        if secure && !url.is_secure_scheme() {
            return Err(NetError::CookieRejected(
                "Insecure origin cannot set a Secure cookie".to_owned(),
            ));
        }
        if same_site == SameSite::None && !secure {
            return Err(NetError::CookieRejected(
                "SameSite=None cookies must also specify Secure".to_owned(),
            ));
        }
        if name.starts_with("__Secure-") && (!secure || !url.is_secure_scheme()) {
            return Err(NetError::CookieRejected(
                "__Secure- prefix requires Secure attribute over HTTPS".to_owned(),
            ));
        }
        if name.starts_with("__Host-")
            && (!secure
                || !url.is_secure_scheme()
                || domain_attr.is_some()
                || path_attr.as_deref().unwrap_or("/") != "/")
        {
            return Err(NetError::CookieRejected(
                "__Host- prefix requires Secure, no Domain, and Path=/".to_owned(),
            ));
        }

        let (domain, host_only) = if let Some(d) = domain_attr {
            if !domain_matches(&url.host, &d) || is_public_suffix(&d) {
                return Err(NetError::CookieRejected(format!(
                    "Cookie Domain {d} does not match request host {}",
                    url.host
                )));
            }
            (d, false)
        } else {
            (url.host.clone(), true)
        };

        let path = path_attr.unwrap_or_else(|| default_cookie_path(&url.path));

        // Check existing cookie with same (name, domain, path)
        if let Some(existing) = self
            .cookies
            .iter()
            .find(|c| c.name == name && c.domain == domain && c.path == path)
            && from_script
            && existing.http_only
        {
            return Err(NetError::CookieRejected(
                "Scripts cannot overwrite an existing HttpOnly cookie".to_owned(),
            ));
        }

        self.cookies
            .retain(|c| !(c.name == name && c.domain == domain && c.path == path));

        let expires_at_unix_ms = match max_age_secs {
            Some(secs) if secs <= 0 => return Ok(()),
            Some(secs) => Some(now_unix_ms.saturating_add((secs as u64) * 1000)),
            None => None,
        };

        if self.cookies.len() + 1 > self.max_cookies {
            return Err(NetError::ResourceLimit(
                "Cookie jar capacity limit exceeded".to_owned(),
            ));
        }

        self.cookies.push(Cookie {
            name,
            value,
            domain,
            host_only,
            path,
            secure,
            http_only,
            same_site,
            expires_at_unix_ms,
        });
        Ok(())
    }

    pub fn cookie_header_for_url(
        &self,
        target_url: &ParsedUrl,
        site_url: Option<&ParsedUrl>,
        now_unix_ms: u64,
    ) -> String {
        self.matching_cookies(target_url, site_url, false, now_unix_ms)
    }

    pub fn document_cookie_string(&self, document_url: &ParsedUrl, now_unix_ms: u64) -> String {
        self.matching_cookies(document_url, Some(document_url), true, now_unix_ms)
    }

    fn matching_cookies(
        &self,
        target_url: &ParsedUrl,
        site_url: Option<&ParsedUrl>,
        for_script: bool,
        now_unix_ms: u64,
    ) -> String {
        if self.cookies.is_empty() {
            return String::new();
        }
        let is_same_site = site_url.is_none_or(|site| {
            site.host == target_url.host
                || registrable_domain(&site.host) == registrable_domain(&target_url.host)
        });
        let mut matched: Vec<&Cookie> = self
            .cookies
            .iter()
            .filter(|c| {
                if let Some(exp) = c.expires_at_unix_ms
                    && now_unix_ms >= exp
                {
                    return false;
                }
                if for_script && c.http_only {
                    return false;
                }
                if c.secure && !target_url.is_secure_scheme() {
                    return false;
                }
                if !is_same_site && c.same_site != SameSite::None {
                    return false;
                }
                if c.host_only {
                    if c.domain != target_url.host {
                        return false;
                    }
                } else if !domain_matches(&target_url.host, &c.domain) {
                    return false;
                }
                path_matches(&target_url.path, &c.path)
            })
            .collect();

        // Longer paths come first per RFC 6265
        matched.sort_by_key(|b| std::cmp::Reverse(b.path.len()));
        matched
            .into_iter()
            .map(|c| format!("{}={}", c.name, c.value))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

pub fn domain_matches(host: &str, domain: &str) -> bool {
    if host == domain {
        return true;
    }
    host.len() > domain.len()
        && host.ends_with(&format!(".{domain}"))
        && host.parse::<std::net::IpAddr>().is_err()
}

pub fn path_matches(request_path: &str, cookie_path: &str) -> bool {
    if request_path == cookie_path {
        return true;
    }
    if request_path.starts_with(cookie_path) {
        return cookie_path.ends_with('/')
            || request_path.as_bytes().get(cookie_path.len()) == Some(&b'/');
    }
    false
}

fn default_cookie_path(request_path: &str) -> String {
    if !request_path.starts_with('/') {
        return "/".to_owned();
    }
    match request_path.rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(idx) => request_path[..idx].to_owned(),
    }
}

pub fn is_public_suffix(domain: &str) -> bool {
    let normalized = domain.trim_start_matches('.').to_ascii_lowercase();
    if !normalized.contains('.') {
        return true;
    }
    matches!(
        normalized.as_str(),
        "co.uk"
            | "org.uk"
            | "ac.uk"
            | "gov.uk"
            | "com.au"
            | "org.au"
            | "co.jp"
            | "ne.jp"
            | "github.io"
            | "workers.dev"
            | "pages.dev"
            | "vercel.app"
            | "netlify.app"
            | "herokuapp.com"
    )
}

pub fn registrable_domain(host: &str) -> &str {
    if host.parse::<std::net::IpAddr>().is_ok() {
        return host;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() <= 2 {
        return host;
    }
    let last_two = format!("{}.{}", parts[parts.len() - 2], parts[parts.len() - 1]);
    if is_public_suffix(&last_two) && parts.len() >= 3 {
        let tail_len = parts[parts.len() - 3].len()
            + 1
            + parts[parts.len() - 2].len()
            + 1
            + parts[parts.len() - 1].len();
        return &host[host.len() - tail_len..];
    }
    let tail_len = parts[parts.len() - 2].len() + 1 + parts[parts.len() - 1].len();
    &host[host.len() - tail_len..]
}

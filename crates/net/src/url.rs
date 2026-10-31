//! URL parsing, normalization, origin calculation, and relative URL resolution.

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetError {
    InvalidUrl(String),
    BlockedOrigin(String),
    InsecureRequest(String),
    TooManyRedirects(usize),
    CspViolation(String),
    CookieRejected(String),
    ResourceLimit(String),
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(msg)
            | Self::BlockedOrigin(msg)
            | Self::InsecureRequest(msg)
            | Self::CspViolation(msg)
            | Self::CookieRejected(msg)
            | Self::ResourceLimit(msg) => f.write_str(msg),
            Self::TooManyRedirects(max) => write!(f, "Exceeded maximum redirect limit ({max})"),
        }
    }
}

impl std::error::Error for NetError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUrl {
    pub scheme: String,
    pub host: String,
    pub port: Option<u16>,
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

impl ParsedUrl {
    pub fn parse(raw: &str) -> Result<Self, NetError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(NetError::InvalidUrl("Empty URL".to_owned()));
        }
        let (scheme_raw, rest) = trimmed
            .split_once(':')
            .ok_or_else(|| NetError::InvalidUrl(format!("Invalid URL: {raw:?}")))?;
        let scheme = scheme_raw.to_ascii_lowercase();
        if let Some(rest) = rest.strip_prefix("//") {
            if scheme.is_empty()
                || !scheme
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
            {
                return Err(NetError::InvalidUrl(format!("Invalid URL scheme: {raw:?}")));
            }
            let (before_frag, fragment) = match rest.split_once('#') {
                Some((b, f)) => (b, Some(f.to_owned())),
                None => (rest, None),
            };
            let (before_query, query) = match before_frag.split_once('?') {
                Some((b, q)) => (b, Some(q.to_owned())),
                None => (before_frag, None),
            };
            let (authority, raw_path) = match before_query.find('/') {
                Some(idx) => (&before_query[..idx], &before_query[idx..]),
                None => (before_query, "/"),
            };
            let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
            if host_port.is_empty() {
                return Err(NetError::InvalidUrl(format!(
                    "Missing host in URL: {raw:?}"
                )));
            }
            let (host, port) = parse_host_port(&scheme, host_port)?;
            let path = normalize_path(raw_path);
            Ok(Self {
                scheme,
                host,
                port,
                path,
                query,
                fragment,
            })
        } else if matches!(scheme.as_str(), "about" | "data" | "blob" | "javascript") {
            Ok(Self {
                scheme,
                host: String::new(),
                port: None,
                path: rest.to_owned(),
                query: None,
                fragment: None,
            })
        } else {
            Err(NetError::InvalidUrl(format!("Unsupported URL: {raw:?}")))
        }
    }

    pub fn resolve(&self, reference: &str) -> Result<Self, NetError> {
        let trimmed = reference.trim();
        if trimmed.is_empty() {
            return Ok(self.clone());
        }
        if trimmed.starts_with("//") {
            return Self::parse(&format!("{}:{trimmed}", self.scheme));
        }
        if let Some((scheme_part, _)) = trimmed.split_once(':')
            && !scheme_part.is_empty()
            && scheme_part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        {
            return Self::parse(trimmed);
        }
        if self.host.is_empty() {
            return Err(NetError::InvalidUrl(
                "Cannot resolve relative URL against an opaque base URL".to_owned(),
            ));
        }
        if let Some(frag) = trimmed.strip_prefix('#') {
            let mut out = self.clone();
            out.fragment = Some(frag.to_owned());
            return Ok(out);
        }
        if let Some(q) = trimmed.strip_prefix('?') {
            let mut out = self.clone();
            let (q_part, f_part) = match q.split_once('#') {
                Some((qp, fp)) => (qp, Some(fp.to_owned())),
                None => (q, None),
            };
            out.query = Some(q_part.to_owned());
            out.fragment = f_part;
            return Ok(out);
        }
        let (before_frag, fragment) = match trimmed.split_once('#') {
            Some((b, f)) => (b, Some(f.to_owned())),
            None => (trimmed, None),
        };
        let (rel_path, query) = match before_frag.split_once('?') {
            Some((p, q)) => (p, Some(q.to_owned())),
            None => (before_frag, None),
        };
        let merged_path = if rel_path.starts_with('/') {
            normalize_path(rel_path)
        } else {
            let base_dir = match self.path.rfind('/') {
                Some(idx) => &self.path[..=idx],
                None => "/",
            };
            normalize_path(&format!("{base_dir}{rel_path}"))
        };
        Ok(Self {
            scheme: self.scheme.clone(),
            host: self.host.clone(),
            port: self.port,
            path: merged_path,
            query,
            fragment,
        })
    }

    pub fn effective_port(&self) -> Option<u16> {
        self.port.or_else(|| default_port(&self.scheme))
    }

    pub fn is_secure_scheme(&self) -> bool {
        matches!(self.scheme.as_str(), "https" | "wss")
    }

    pub fn origin(&self) -> String {
        if !matches!(self.scheme.as_str(), "http" | "https" | "ws" | "wss") {
            return "null".to_owned();
        }
        match self.port {
            Some(p) if Some(p) != default_port(&self.scheme) => {
                format!("{}://{}:{p}", self.scheme, self.host)
            }
            _ => format!("{}://{}", self.scheme, self.host),
        }
    }

    pub fn href(&self) -> String {
        if self.host.is_empty() {
            return format!("{}:{}", self.scheme, self.path);
        }
        let port_str = match self.port {
            Some(p) if Some(p) != default_port(&self.scheme) => format!(":{p}"),
            _ => String::new(),
        };
        let mut s = format!("{}://{}{port_str}{}", self.scheme, self.host, self.path);
        if let Some(ref q) = self.query {
            s.push('?');
            s.push_str(q);
        }
        if let Some(ref f) = self.fragment {
            s.push('#');
            s.push_str(f);
        }
        s
    }
}

pub fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        _ => None,
    }
}

fn parse_host_port(scheme: &str, raw: &str) -> Result<(String, Option<u16>), NetError> {
    if raw.starts_with('[') {
        let Some(close) = raw.find(']') else {
            return Err(NetError::InvalidUrl(format!("Unclosed IPv6 host: {raw:?}")));
        };
        let host = raw[..=close].to_ascii_lowercase();
        let after = &raw[close + 1..];
        if after.is_empty() {
            return Ok((host, None));
        }
        if let Some(port_str) = after.strip_prefix(':') {
            let p: u16 = port_str
                .parse()
                .map_err(|_| NetError::InvalidUrl(format!("Invalid port: {port_str:?}")))?;
            let normalized_port = if Some(p) == default_port(scheme) {
                None
            } else {
                Some(p)
            };
            return Ok((host, normalized_port));
        }
        return Err(NetError::InvalidUrl(format!("Invalid authority: {raw:?}")));
    }
    if let Some((h, p_str)) = raw.rsplit_once(':') {
        if p_str.is_empty() {
            return Ok((h.to_ascii_lowercase(), None));
        }
        let p: u16 = p_str
            .parse()
            .map_err(|_| NetError::InvalidUrl(format!("Invalid port: {p_str:?}")))?;
        let normalized_port = if Some(p) == default_port(scheme) {
            None
        } else {
            Some(p)
        };
        Ok((h.to_ascii_lowercase(), normalized_port))
    } else {
        Ok((raw.to_ascii_lowercase(), None))
    }
}

pub fn normalize_path(path: &str) -> String {
    // Resolved request URLs usually already have an absolute path with no dot segments.
    if path.starts_with('/') && !path.contains("/.") && !path.contains("/%") {
        return path.to_owned();
    }
    let mut out = String::with_capacity(path.len() + 1);
    let mut parts = path.strip_prefix('/').unwrap_or(path).split('/').peekable();
    while let Some(part) = parts.next() {
        if part == ".."
            || part.eq_ignore_ascii_case(".%2e")
            || part.eq_ignore_ascii_case("%2e.")
            || part.eq_ignore_ascii_case("%2e%2e")
        {
            out.truncate(out.rfind('/').unwrap_or(0));
        } else if part != "." && !part.eq_ignore_ascii_case("%2e") {
            out.push('/');
            out.push_str(part);
            continue;
        }
        if parts.peek().is_none() {
            out.push('/');
        }
    }
    out
}

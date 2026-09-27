//! Network origin policy, SSRF/private-address protection, mixed-content checks, and redirect rules.

use crate::url::{NetError, ParsedUrl};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

#[derive(Clone, Debug)]
pub struct NetworkPolicy {
    pub block_private_hosts: bool,
    pub require_secure_subresources_on_https: bool,
    pub max_redirects: usize,
    pub allowed_hosts: Vec<String>,
    pub blocked_hosts: Vec<String>,
}

impl Default for NetworkPolicy {
    fn default() -> Self {
        Self {
            block_private_hosts: true,
            require_secure_subresources_on_https: true,
            max_redirects: 10,
            allowed_hosts: Vec::new(),
            blocked_hosts: Vec::new(),
        }
    }
}

impl NetworkPolicy {
    pub fn check_url(&self, url: &ParsedUrl) -> Result<(), NetError> {
        if !matches!(url.scheme.as_str(), "http" | "https" | "ws" | "wss") {
            return Err(NetError::InvalidUrl(format!(
                "Disallowed network scheme: {}",
                url.scheme
            )));
        }
        let host = url.host.as_str();
        if self
            .blocked_hosts
            .iter()
            .any(|pattern| host_matches_pattern(host, pattern))
        {
            return Err(NetError::BlockedOrigin(format!(
                "Blocked origin host: {host}"
            )));
        }
        let explicitly_allowed = self
            .allowed_hosts
            .iter()
            .any(|pattern| host_matches_pattern(host, pattern));
        if !self.allowed_hosts.is_empty() && !explicitly_allowed {
            return Err(NetError::BlockedOrigin(format!(
                "Host {host} is not in the network allowlist"
            )));
        }
        if self.block_private_hosts && !explicitly_allowed && is_private_or_loopback_host(host) {
            return Err(NetError::BlockedOrigin(format!(
                "Private or loopback host is blocked by policy: {host}"
            )));
        }
        Ok(())
    }

    pub fn check_subresource(
        &self,
        document_url: &ParsedUrl,
        target_url: &ParsedUrl,
    ) -> Result<(), NetError> {
        self.check_url(target_url)?;
        if self.require_secure_subresources_on_https
            && document_url.is_secure_scheme()
            && !target_url.is_secure_scheme()
        {
            return Err(NetError::InsecureRequest(format!(
                "Mixed content blocked: secure document {} cannot request {}",
                document_url.origin(),
                target_url.href()
            )));
        }
        Ok(())
    }

    /// Validate a redirect hop (`redirect_index` is 1-based), returning sanitized request headers
    /// (stripping `Authorization`, `Cookie`, and `Proxy-Authorization` across origins).
    pub fn validate_redirect_hop(
        &self,
        previous_url: &ParsedUrl,
        next_url: &ParsedUrl,
        redirect_index: usize,
        headers: &[(String, String)],
    ) -> Result<Vec<(String, String)>, NetError> {
        if redirect_index > self.max_redirects {
            return Err(NetError::TooManyRedirects(self.max_redirects));
        }
        self.check_url(next_url)?;
        if self.require_secure_subresources_on_https
            && previous_url.is_secure_scheme()
            && !next_url.is_secure_scheme()
        {
            return Err(NetError::InsecureRequest(format!(
                "Insecure redirect downgrade from {} to {}",
                previous_url.origin(),
                next_url.origin()
            )));
        }
        let same_origin = previous_url.origin() == next_url.origin();
        let filtered = headers
            .iter()
            .filter(|(name, _)| {
                if same_origin {
                    return true;
                }
                !matches!(
                    name.to_ascii_lowercase().as_str(),
                    "authorization" | "proxy-authorization" | "cookie"
                )
            })
            .cloned()
            .collect();
        Ok(filtered)
    }
}

pub fn host_matches_pattern(host: &str, pattern: &str) -> bool {
    let h = host.to_ascii_lowercase();
    let p = pattern.to_ascii_lowercase();
    if p == "*" {
        return true;
    }
    if let Some(suffix) = p.strip_prefix("*.") {
        h == suffix || (h.len() > suffix.len() && h.ends_with(&format!(".{suffix}")))
    } else {
        h == p
    }
}

pub fn is_private_or_loopback_host(host: &str) -> bool {
    let clean = host.trim_start_matches('[').trim_end_matches(']');
    if clean.eq_ignore_ascii_case("localhost")
        || clean.ends_with(".localhost")
        || clean.ends_with(".local")
        || clean.ends_with(".internal")
    {
        return true;
    }
    if let Ok(ip) = clean.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => is_private_ipv4(v4),
            IpAddr::V6(v6) => is_private_ipv6(v6),
        };
    }
    false
}

fn is_private_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_unspecified()
        || (o[0] == 100 && (o[1] & 0b1100_0000) == 64) // CGNAT 100.64.0.0/10
        || (o[0] == 169 && o[1] == 254) // Cloud metadata 169.254.169.254
}

fn is_private_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() {
        return true;
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_private_ipv4(v4);
    }
    let seg0 = ip.segments()[0];
    (seg0 & 0xfe00) == 0xfc00 // Unique local fc00::/7
        || (seg0 & 0xffc0) == 0xfe80 // Link-local fe80::/10
}

impl NetworkPolicy {
    /// Returns a policy permitting loopback (`127.0.0.1` / `localhost`) for local live TCP servers.
    pub fn allow_local_dev() -> Self {
        Self {
            block_private_hosts: false,
            require_secure_subresources_on_https: false,
            max_redirects: 10,
            allowed_hosts: Vec::new(),
            blocked_hosts: Vec::new(),
        }
    }
}

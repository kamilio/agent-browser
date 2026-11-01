//! Content Security Policy (CSP) parser and enforcement for scripts, modules, workers, and connections.

use crate::url::{NetError, ParsedUrl};
use std::collections::HashMap;

#[derive(Clone, Debug, Default)]
pub struct ContentSecurityPolicy {
    policies: Vec<std::sync::Arc<SinglePolicy>>,
}

#[derive(Clone, Debug, Default)]
struct SinglePolicy {
    directives: HashMap<String, Vec<String>>,
}

impl ContentSecurityPolicy {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_policy_header(&mut self, header_value: &str) {
        for policy in header_value.split(',') {
            self.add_policy(policy);
        }
    }

    /// A meta element delivers one serialized policy, not an HTTP policy list.
    pub fn add_policy(&mut self, value: &str) {
        let policy = parse_single_policy(value);
        if !policy.directives.is_empty() {
            self.policies.push(policy.into());
        }
    }

    pub fn is_empty(&self) -> bool {
        self.policies.is_empty()
    }

    pub fn allows_inline_script(&self, nonce: Option<&str>) -> bool {
        self.policies
            .iter()
            .all(|p| p.allows_inline("script-src-elem", nonce))
    }

    pub fn allows_inline_handler(&self) -> bool {
        self.policies
            .iter()
            .all(|p| p.allows_inline("script-src-attr", None))
    }

    pub fn allows_eval(&self) -> bool {
        self.policies
            .iter()
            .all(|p| p.has_keyword("script-src", "'unsafe-eval'"))
    }

    pub fn allows_wasm_eval(&self) -> bool {
        self.policies.iter().all(|p| {
            p.has_keyword("script-src", "'wasm-unsafe-eval'")
                || p.has_keyword("script-src", "'unsafe-eval'")
        })
    }

    pub fn allows_base_url(&self, document: &str, base: &str) -> bool {
        // Unlike fetch directives, base-uri never falls back to default-src.
        self.policies.iter().all(|policy| {
            policy.directives.get("base-uri").is_none_or(|sources| {
                let (Ok(document), Ok(base)) = (ParsedUrl::parse(document), ParsedUrl::parse(base))
                else {
                    return false;
                };
                matches_source_list(sources, &document, &base, None)
            })
        })
    }

    pub fn allows_script_url(
        &self,
        document_url: &ParsedUrl,
        target_url: &ParsedUrl,
        nonce: Option<&str>,
    ) -> Result<(), NetError> {
        for p in &self.policies {
            if !p.allows_url("script-src-elem", document_url, target_url, nonce) {
                return Err(NetError::CspViolation(format!(
                    "CSP blocked script {}",
                    target_url.href()
                )));
            }
        }
        Ok(())
    }

    pub fn allows_connect_url(
        &self,
        document_url: &ParsedUrl,
        target_url: &ParsedUrl,
    ) -> Result<(), NetError> {
        for p in &self.policies {
            if !p.allows_url("connect-src", document_url, target_url, None) {
                return Err(NetError::CspViolation(format!(
                    "CSP connect-src blocked connection to {}",
                    target_url.href()
                )));
            }
        }
        Ok(())
    }

    pub fn allows_worker_url(
        &self,
        document_url: &ParsedUrl,
        target_url: &ParsedUrl,
    ) -> Result<(), NetError> {
        for p in &self.policies {
            let sources = p
                .directives
                .get("worker-src")
                .or_else(|| p.directives.get("child-src"))
                .or_else(|| p.directives.get("script-src"))
                .or_else(|| p.directives.get("default-src"));
            if let Some(list) = sources
                && !matches_source_list(list, document_url, target_url, None)
            {
                return Err(NetError::CspViolation(format!(
                    "CSP worker-src blocked worker {}",
                    target_url.href()
                )));
            }
        }
        Ok(())
    }
}

fn parse_single_policy(raw: &str) -> SinglePolicy {
    let mut directives = HashMap::new();
    for segment in raw.split(';') {
        let mut tokens = segment.split_ascii_whitespace();
        let Some(name) = tokens.next() else {
            continue;
        };
        let directive_name = name.to_ascii_lowercase();
        // First occurrence of a directive name wins per CSP spec.
        if directives.contains_key(&directive_name) {
            continue;
        }
        let values: Vec<String> = tokens.map(str::to_owned).collect();
        directives.insert(directive_name, values);
    }
    SinglePolicy { directives }
}

impl SinglePolicy {
    fn effective_sources(&self, directive: &str) -> Option<&[String]> {
        self.directives
            .get(directive)
            .or_else(|| match directive {
                "script-src-elem" | "script-src-attr" => self.directives.get("script-src"),
                _ => None,
            })
            .or_else(|| self.directives.get("default-src"))
            .map(Vec::as_slice)
    }

    fn has_keyword(&self, directive: &str, keyword: &str) -> bool {
        let Some(sources) = self.effective_sources(directive) else {
            return true;
        };
        sources.iter().any(|s| s.eq_ignore_ascii_case(keyword))
    }

    fn allows_inline(&self, directive: &str, nonce: Option<&str>) -> bool {
        let Some(sources) = self.effective_sources(directive) else {
            return true;
        };
        if sources.iter().any(|s| s.eq_ignore_ascii_case("'none'")) {
            return false;
        }
        let has_strict_dynamic = sources
            .iter()
            .any(|s| s.eq_ignore_ascii_case("'strict-dynamic'"));
        let has_any_nonce_or_hash = sources.iter().any(|s| {
            let lower = s.to_ascii_lowercase();
            lower.starts_with("'nonce-")
                || lower.starts_with("'sha256-")
                || lower.starts_with("'sha384-")
                || lower.starts_with("'sha512-")
        });
        if matches_nonce(sources, nonce) {
            return true;
        }
        if has_strict_dynamic || has_any_nonce_or_hash {
            return false;
        }
        sources
            .iter()
            .any(|s| s.eq_ignore_ascii_case("'unsafe-inline'"))
    }

    fn allows_url(
        &self,
        directive: &str,
        document_url: &ParsedUrl,
        target_url: &ParsedUrl,
        nonce: Option<&str>,
    ) -> bool {
        let Some(sources) = self.effective_sources(directive) else {
            return true;
        };
        matches_source_list(sources, document_url, target_url, nonce)
    }
}

fn matches_nonce(sources: &[String], nonce: Option<&str>) -> bool {
    nonce.is_some_and(|nonce| {
        !nonce.is_empty()
            && sources.iter().any(|source| {
                source
                    .get(..7)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("'nonce-"))
                    && source[7..].strip_suffix('\'') == Some(nonce)
            })
    })
}

fn matches_source_list(
    sources: &[String],
    document_url: &ParsedUrl,
    target_url: &ParsedUrl,
    nonce: Option<&str>,
) -> bool {
    if sources.iter().any(|s| s.eq_ignore_ascii_case("'none'")) {
        return false;
    }
    if matches_nonce(sources, nonce) {
        return true;
    }
    if sources
        .iter()
        .any(|s| s.eq_ignore_ascii_case("'strict-dynamic'"))
    {
        return false;
    }
    sources
        .iter()
        .any(|expr| matches_single_source(expr, document_url, target_url))
}

fn matches_single_source(expr: &str, document_url: &ParsedUrl, target_url: &ParsedUrl) -> bool {
    if expr.starts_with('\'') {
        return expr.eq_ignore_ascii_case("'self'") && matches_self(document_url, target_url);
    }
    if expr == "*" {
        return matches!(target_url.scheme.as_str(), "http" | "https" | "ws" | "wss");
    }
    let lower = expr.to_ascii_lowercase();
    if let Some(scheme_only) = lower.strip_suffix(':') {
        return scheme_matches(scheme_only, &target_url.scheme);
    }

    let (scheme_part, rest) = if let Some((s, r)) = expr.split_once("://") {
        (Some(s.to_ascii_lowercase()), r)
    } else {
        (None, expr)
    };
    if let Some(s) = scheme_part {
        if !scheme_matches(&s, &target_url.scheme) {
            return false;
        }
    } else if !scheme_matches(&document_url.scheme, &target_url.scheme) {
        return false;
    }

    let (authority, path_prefix) = match rest.find('/') {
        Some(idx) => (&rest[..idx], Some(&rest[idx..])),
        None => (rest, None),
    };
    let (host_pattern, port_pattern) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if !crate::policy::host_matches_pattern(&target_url.host, host_pattern) {
        return false;
    }
    if port_pattern.is_none() && target_url.port.is_some() {
        return false;
    }
    if let Some(port_pat) = port_pattern
        && port_pat != "*"
    {
        let Ok(expected_port) = port_pat.parse::<u16>() else {
            return false;
        };
        if target_url.effective_port() != Some(expected_port) {
            return false;
        }
    }
    if let Some(prefix) = path_prefix
        && prefix != "/"
        && !(if prefix.ends_with('/') {
            target_url.path.starts_with(prefix)
        } else {
            target_url.path == prefix
        })
    {
        return false;
    }
    true
}

fn matches_self(document_url: &ParsedUrl, target_url: &ParsedUrl) -> bool {
    if document_url.host.is_empty() || document_url.host != target_url.host {
        return false;
    }
    if !scheme_matches(&document_url.scheme, &target_url.scheme) {
        return false;
    }
    (document_url.port.is_none() && target_url.port.is_none())
        || document_url.effective_port() == target_url.effective_port()
}

fn scheme_matches(source_scheme: &str, target_scheme: &str) -> bool {
    if source_scheme == target_scheme {
        return true;
    }
    matches!(
        (source_scheme, target_scheme),
        ("http", "https" | "ws" | "wss") | ("https", "wss") | ("ws", "wss")
    )
}

/// Computes FIPS 180-4 SHA-256 digest and returns RFC 4648 standard Base64 string.
pub fn sha256_base64(bytes: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (bytes.len() as u64) * 8;
    let mut msg = bytes.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0x00);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut a = state[0];
        let mut b = state[1];
        let mut c = state[2];
        let mut d = state[3];
        let mut e = state[4];
        let mut f = state[5];
        let mut g = state[6];
        let mut h = state[7];
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }
    let mut digest = [0u8; 32];
    for (i, word) in state.iter().enumerate() {
        digest[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(44);
    for triple in digest.chunks(3) {
        let b0 = triple[0];
        let b1 = if triple.len() > 1 { triple[1] } else { 0 };
        let b2 = if triple.len() > 2 { triple[2] } else { 0 };
        out.push(ALPHABET[(b0 >> 2) as usize] as char);
        out.push(ALPHABET[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if triple.len() > 1 {
            out.push(ALPHABET[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if triple.len() > 2 {
            out.push(ALPHABET[(b2 & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Verifies W3C Subresource Integrity (`integrity="sha256-..."`) against resource bytes.
pub fn verify_subresource_integrity(bytes: &[u8], integrity_attr: &str) -> bool {
    let trimmed = integrity_attr.trim();
    if trimmed.is_empty() {
        return true;
    }
    let mut expected_sha256 = Vec::new();
    for token in trimmed.split_ascii_whitespace() {
        let metadata_stripped = token.split('?').next().unwrap_or(token);
        if let Some(digest_b64) = metadata_stripped.strip_prefix("sha256-") {
            if !digest_b64.is_empty() {
                expected_sha256.push(digest_b64);
            }
        }
    }
    if expected_sha256.is_empty() {
        return true;
    }
    let actual = sha256_base64(bytes);
    expected_sha256.into_iter().any(|exp| exp == actual)
}

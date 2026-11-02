//! Content Security Policy (CSP) parser and enforcement for scripts, modules, workers, and connections.

use crate::url::{NetError, ParsedUrl};
use ring::digest::{self, SHA256, SHA384, SHA512};
use std::collections::HashMap;

#[derive(Clone, Debug, Default)]
pub struct ContentSecurityPolicy {
    policies: Vec<std::sync::Arc<SinglePolicy>>,
    blocks_eval: bool,
}

#[derive(Clone, Debug, Default)]
struct SinglePolicy {
    serialized: std::sync::Arc<str>,
    directives: HashMap<String, Vec<String>>,
}

impl ContentSecurityPolicy {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_policy_header(&mut self, header_value: &str) {
        for policy in header_value.split(',') {
            self.insert_policy(parse_single_policy(policy));
        }
    }

    /// A meta element delivers one serialized policy, not an HTTP policy list.
    pub fn add_policy(&mut self, value: &str) {
        let mut policy = parse_single_policy(value);
        policy.directives.remove("sandbox"); // Only response headers can sandbox the document.
        self.insert_policy(policy);
    }

    fn insert_policy(&mut self, policy: SinglePolicy) {
        if !policy.directives.is_empty() {
            self.blocks_eval |= !policy.has_keyword("script-src", "'unsafe-eval'");
            self.policies.push(policy.into());
        }
    }

    pub fn is_empty(&self) -> bool {
        self.policies.is_empty()
    }

    pub fn allows_inline_script(&self, nonce: Option<&str>) -> bool {
        self.policies
            .iter()
            .all(|p| p.allows_inline("script-src-elem", nonce, |_, _| false))
    }

    pub fn allows_inline_script_source(&self, nonce: Option<&str>, source: &str) -> bool {
        self.check_inline_script_source(nonce, source, |_, _| {})
    }

    /// Check every enforcing policy: each one that rejects the source generates its own event.
    pub fn check_inline_script_source(
        &self,
        nonce: Option<&str>,
        source: &str,
        report: impl FnMut(&std::sync::Arc<str>, bool),
    ) -> bool {
        self.check_script_element_sources(nonce, source, false, report)
    }

    pub fn requires_trusted_types_for_script(&self) -> bool {
        self.policies.iter().any(|p| p.directives.get("require-trusted-types-for")
            .is_some_and(|tokens| tokens.iter().any(|t| t == "'script'")))
    }

    /// Sandbox flags and Trusted Types are independent of script-src. Until a
    /// default Trusted Types policy is available, a required script sink fails closed.
    pub fn permits_javascript_url_sink(&self) -> bool {
        !self.requires_trusted_types_for_script() && self.policies.iter().all(|p| {
            p.directives.get("sandbox").is_none_or(|tokens| {
                tokens.iter().any(|t| t.eq_ignore_ascii_case("allow-scripts"))
            })
        })
    }

    pub fn check_javascript_url(
        &self,
        url: &str,
        report: impl FnMut(&std::sync::Arc<str>, bool),
    ) -> bool {
        self.check_script_element_sources(None, url, true, report)
    }

    fn check_script_element_sources(
        &self,
        nonce: Option<&str>,
        source: &str,
        navigation: bool,
        mut report: impl FnMut(&std::sync::Arc<str>, bool),
    ) -> bool {
        if self.policies.is_empty() {
            return true;
        }
        // Each algorithm hashes the original UTF-8 source at most once, even
        // when multiple policies or hash expressions use it.
        let mut digests = [None, None, None];
        let mut allowed = true;
        for policy in &self.policies {
            let allow_hashes =
                !navigation || policy.has_keyword("script-src-elem", "'unsafe-hashes'");
            if !policy.allows_inline("script-src-elem", nonce, |index, expected| {
                if !allow_hashes {
                    return false;
                }
                let actual = digests[index].get_or_insert_with(|| {
                    let algorithm = [&SHA256, &SHA384, &SHA512][index];
                    crate::encode_base64_standard(
                        digest::digest(algorithm, source.as_bytes()).as_ref(),
                    )
                });
                expected
                    .bytes()
                    .map(|b| match b {
                        b'-' => b'+',
                        b'_' => b'/',
                        b => b,
                    })
                    .eq(actual.bytes())
            }) {
                let sample = policy
                    .effective_sources("script-src-elem")
                    .is_some_and(|sources| {
                        sources
                            .iter()
                            .any(|s| s.eq_ignore_ascii_case("'report-sample'"))
                    });
                report(&policy.serialized, sample);
                allowed = false;
            }
        }
        allowed
    }

    pub fn allows_inline_handler(&self) -> bool {
        self.policies
            .iter()
            .all(|p| p.allows_inline("script-src-attr", None, |_, _| false))
    }

    pub fn report_inline_handler(&self, mut report: impl FnMut(&std::sync::Arc<str>, bool)) {
        for policy in &self.policies {
            if !policy.allows_inline("script-src-attr", None, |_, _| false) {
                report(
                    &policy.serialized,
                    policy.has_keyword("script-src-attr", "'report-sample'"),
                );
            }
        }
    }

    pub fn allows_eval(&self) -> bool {
        !self.blocks_eval
    }

    pub fn report_eval(&self, mut report: impl FnMut(&std::sync::Arc<str>, bool)) {
        for policy in &self.policies {
            if !policy.has_keyword("script-src", "'unsafe-eval'") {
                report(&policy.serialized, policy.has_keyword("script-src", "'report-sample'"));
            }
        }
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

    pub fn allows_stylesheet(
        &self,
        document: &ParsedUrl,
        target: &ParsedUrl,
        nonce: Option<&str>,
    ) -> bool {
        self.policies.iter().all(|p| {
            p.effective_sources("style-src-elem").is_none_or(|sources| {
                matches_nonce(sources, nonce)
                    || sources
                        .iter()
                        .any(|expr| matches_single_source(expr, document, target))
            })
        })
    }

    pub fn allows_media_resource(
        &self,
        document: &ParsedUrl,
        target: &ParsedUrl,
        video: bool,
    ) -> bool {
        self.policies.iter().all(|p| {
            p.allows_url(
                if video { "media-src" } else { "img-src" },
                document,
                target,
                None,
            )
        })
    }

    pub fn allows_font(&self, document: &ParsedUrl, target: &ParsedUrl) -> bool {
        self.policies.iter().all(|p| p.allows_url("font-src", document, target, None))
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
    SinglePolicy {
        serialized: raw.trim().into(),
        directives,
    }
}

impl SinglePolicy {
    fn effective_sources(&self, directive: &str) -> Option<&[String]> {
        self.directives
            .get(directive)
            .or_else(|| match directive {
                "script-src-elem" | "script-src-attr" => self.directives.get("script-src"),
                "style-src-elem" => self.directives.get("style-src"),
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

    fn allows_inline(
        &self,
        directive: &str,
        nonce: Option<&str>,
        mut hash_matches: impl FnMut(usize, &str) -> bool,
    ) -> bool {
        let Some(sources) = self.effective_sources(directive) else {
            return true;
        };
        if matches_nonce(sources, nonce) {
            return true;
        }
        let mut unsafe_inline = false;
        let mut suppress_unsafe_inline = false;
        for expr in sources {
            if expr.eq_ignore_ascii_case("'unsafe-inline'") {
                unsafe_inline = true;
            } else if expr.eq_ignore_ascii_case("'strict-dynamic'")
                || expr
                    .get(..7)
                    .is_some_and(|s| s.eq_ignore_ascii_case("'nonce-"))
            {
                suppress_unsafe_inline = true;
            } else if let Some(index) = expr.get(..8).and_then(|prefix| {
                ["'sha256-", "'sha384-", "'sha512-"]
                    .iter()
                    .position(|alg| prefix.eq_ignore_ascii_case(alg))
            }) {
                suppress_unsafe_inline = true;
                if let Some(expected) = expr[8..].strip_suffix('\'')
                    && hash_matches(index, expected)
                {
                    return true;
                }
            }
        }
        unsafe_inline && !suppress_unsafe_inline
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
    crate::encode_base64_standard(digest::digest(&SHA256, bytes).as_ref())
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

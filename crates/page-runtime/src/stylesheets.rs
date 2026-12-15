//! Load parser-discovered link stylesheets before scripts inspect computed styles.
use crate::dom_bridge::DomState;
use agent_browser_dom::{DocumentQueries, DomError, NodeId};
use agent_browser_net::{
    ContentSecurityPolicy, FetchCredentials, LiveSocketTransport, NetError, ParsedUrl,
    RawHttpExchange, check_cors, parse_integrity_metadata, verify_integrity,
};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

impl DomState {
    pub(crate) fn load_linked_stylesheets(
        &mut self,
        limit: usize,
        timeout: Duration,
    ) -> Result<Vec<(NodeId, bool)>, DomError> {
        let nodes =
            DocumentQueries::query_selector_all(&self.tree, self.tree.root(), "meta, link")?;
        let mut policy = self.csp.clone();
        let deadline = Instant::now() + timeout;
        let mut events = Vec::new();
        let mut total = 0;
        for id in nodes {
            let node = self.tree.get(id)?;
            if node.tag_name == "meta" {
                if node
                    .get_attribute("http-equiv")
                    .is_some_and(|v| v.eq_ignore_ascii_case("content-security-policy"))
                {
                    policy.add_policy_header(node.get_attribute("content").unwrap_or(""));
                }
                continue;
            }
            if !node
                .get_attribute("rel")
                .unwrap_or("")
                .split_ascii_whitespace()
                .any(|v| v.eq_ignore_ascii_case("stylesheet"))
                || node.get_attribute("disabled").is_some()
            {
                continue;
            }
            let Some(href) = node
                .get_attribute("href")
                .filter(|href| !href.is_empty())
                .map(str::to_owned)
            else {
                continue;
            };
            if events.len() >= 64 {
                return Err(DomError::ResourceLimit(
                    "Stylesheet count limit exceeded".into(),
                ));
            }
            let loaded = self.fetch_link_stylesheet(
                id,
                &href,
                &policy,
                limit.saturating_sub(total),
                deadline,
            );
            let ok = if let Ok(css) = loaded {
                total += css.len();
                self.tree.set_link_stylesheet(id, href, css)?;
                true
            } else {
                false
            };
            events.push((id, ok));
        }
        Ok(events)
    }

    fn fetch_link_stylesheet(
        &mut self,
        id: NodeId,
        href: &str,
        policy: &ContentSecurityPolicy,
        limit: usize,
        deadline: Instant,
    ) -> Result<String, NetError> {
        let node = self
            .tree
            .get(id)
            .map_err(|e| NetError::InvalidUrl(e.to_string()))?;
        let nonce = node.get_attribute("nonce").map(str::to_owned);
        let integrity = parse_integrity_metadata(node.get_attribute("integrity").unwrap_or(""))
            .map_err(NetError::ResourceLimit)?;
        let cors = node.get_attribute("crossorigin").map(|v| {
            if v.eq_ignore_ascii_case("use-credentials") {
                FetchCredentials::Include
            } else {
                FetchCredentials::SameOrigin
            }
        });
        let document = self.document_parsed_url()?;
        let base = self
            .document_base()
            .map_err(|e| NetError::InvalidUrl(e.to_string()))?;
        let resolved = ada_url::Url::parse(href, Some(&base))
            .map_err(|e| NetError::InvalidUrl(e.to_string()))?;
        let mut url = ParsedUrl::parse(resolved.href())?;
        let mut origin = document.origin();
        for hop in 0..=10 {
            if !matches!(url.scheme.as_str(), "http" | "https")
                || (document.scheme == "https" && url.scheme != "https")
            {
                return Err(NetError::InsecureRequest(
                    "Unsupported stylesheet URL".into(),
                ));
            }
            self.network_policy.check_subresource(&document, &url)?;
            policy.allows_style_url(&document, &url, nonce.as_deref())?;
            let mut headers = vec![
                ("Accept".into(), "text/css,*/*;q=0.1".into()),
                ("Sec-Fetch-Dest".into(), "style".into()),
            ];
            let cross = origin != url.origin();
            if cors.is_some() {
                headers.push(("Origin".into(), origin.clone()));
            }
            let credentials = cors != Some(FetchCredentials::SameOrigin) || !cross;
            if credentials {
                let cookies =
                    self.cookies
                        .cookie_header_for_url(&url, Some(&document), self.now_ms);
                if !cookies.is_empty() {
                    headers.push(("Cookie".into(), cookies));
                }
            }
            let key = url.href().split('#').next().unwrap().to_owned();
            let response = if let Some(response) = self.virtual_responses.get(&key) {
                RawHttpExchange {
                    status: response.status,
                    headers: response.headers.clone(),
                    body: response.body.clone(),
                }
            } else if self.live_socket_enabled {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(NetError::ResourceLimit("Stylesheet load timed out".into()));
                }
                LiveSocketTransport::new(remaining).get_limited(&url, &headers, limit)?
            } else {
                return Err(NetError::InvalidUrl(
                    "Stylesheet resource is unavailable offline".into(),
                ));
            };
            if response.body.len() > limit {
                return Err(NetError::ResourceLimit(
                    "Stylesheet byte limit exceeded".into(),
                ));
            }
            let mut fields = BTreeMap::<String, String>::new();
            for (name, value) in &response.headers {
                if credentials && name.eq_ignore_ascii_case("set-cookie") {
                    let _ = self.cookies.set_from_header(&url, value, self.now_ms);
                }
                fields
                    .entry(name.to_ascii_lowercase())
                    .and_modify(|old| {
                        old.push(',');
                        old.push_str(value);
                    })
                    .or_insert_with(|| value.clone());
            }
            if cross && let Some(credentials) = cors {
                check_cors(&fields, &origin, credentials)?;
            }
            if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
                let location = fields.get("location").ok_or_else(|| {
                    NetError::InvalidUrl("Stylesheet redirect without location".into())
                })?;
                let next = url.resolve(location)?;
                self.network_policy
                    .validate_redirect_hop(&url, &next, hop + 1, &[])?;
                if cross && url.origin() != next.origin() {
                    origin = "null".into();
                }
                url = next;
                continue;
            }
            if !(200..300).contains(&response.status)
                || !fields.get("content-type").is_some_and(|v| {
                    v.split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .eq_ignore_ascii_case("text/css")
                })
            {
                return Err(NetError::InvalidUrl("Invalid stylesheet response".into()));
            }
            if let Some(metadata) = &integrity {
                if (cross && cors.is_none())
                    || !verify_integrity(&response.body, metadata, limit).unwrap_or(false)
                {
                    return Err(NetError::InvalidUrl("Stylesheet integrity mismatch".into()));
                }
            }
            return Ok(encoding_rs::UTF_8
                .decode_with_bom_removal(&response.body)
                .0
                .into_owned());
        }
        Err(NetError::TooManyRedirects(10))
    }
}

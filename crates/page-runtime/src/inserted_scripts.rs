//! Classic and module scripts prepared by DOM insertion. Only HTTP I/O leaves
//! the page thread; QuickJS, cookies, redirects and events stay on that thread.
use super::DomState;
use agent_browser_dom::NodeId;
use agent_browser_net::{
    FetchCredentials, IntegrityMetadata, LiveSocketTransport, ParsedUrl, RawHttpExchange,
    check_cors, parse_integrity_metadata, verify_sha256_integrity,
};
use std::{
    sync::mpsc::{Receiver, TryRecvError, sync_channel},
    time::{Duration, Instant},
};

pub(crate) struct Loaded {
    pub url: String,
    pub code: String,
    pub muted: bool,
    pub fetch_options: super::ScriptFetchOptions,
}

enum State {
    Waiting,
    Reading(Receiver<(Instant, ParsedUrl, Option<RawHttpExchange>)>),
    Ready(Instant, Option<Loaded>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreparedKind {
    Classic,
    ExternalModule,
    InlineModule,
}

pub(crate) struct PendingScript {
    kind: PreparedKind,
    id: NodeId,
    ordered: bool,
    request: ScriptRequest,
}

struct ScriptRequest {
    module: bool,
    url: String,
    document: ParsedUrl,
    document_id: NodeId,
    origin: String,
    cors: Option<FetchCredentials>,
    nonce: Option<String>,
    integrity: Option<IntegrityMetadata>,
    charset: &'static encoding_rs::Encoding,
    opaque: bool,
    redirects: usize,
    requested_module_url: Option<String>,
    state: State,
}

pub(super) fn script_attribute<'a>(
    node: &'a agent_browser_dom::DocumentNode,
    name: &str,
) -> Option<&'a str> {
    node.attribute_index_ns(None, name)
        .map(|i| node.attributes[i].1.as_str())
}

impl DomState {
    pub(crate) fn fetch_http_module(
        &mut self,
        href: &str,
        nonce: Option<&str>,
        credentials: FetchCredentials,
        limit: usize,
        timeout: Duration,
        dependency: bool,
    ) -> Result<String, agent_browser_net::NetError> {
        let fetch_url = href.split('#').next().unwrap_or(href);
        if !self.virtual_responses.contains_key(fetch_url)
            && let Some(code) = self
                .modules
                .get(href)
                .or_else(|| self.modules.get(fetch_url))
        {
            return Ok(code.clone());
        }
        let document = self.document_parsed_url()?;
        let request = ScriptRequest {
            module: true,
            url: href.to_owned(),
            document_id: self.tree.root(),
            origin: document.origin(),
            document,
            cors: Some(credentials),
            nonce: nonce.map(str::to_owned),
            integrity: None,
            charset: encoding_rs::UTF_8,
            opaque: false,
            redirects: 0,
            requested_module_url: None,
            state: State::Waiting,
        };
        self.fetch_script_sync(request, limit, timeout, dependency)
            .map(|loaded| loaded.code)
    }

    pub(crate) fn fetch_registered_classic(
        &mut self,
        id: NodeId,
        document: ParsedUrl,
        url: String,
        limit: usize,
        timeout: Duration,
    ) -> Result<Loaded, agent_browser_net::NetError> {
        use agent_browser_net::NetError;
        let node = self
            .tree
            .get(id)
            .map_err(|e| NetError::InvalidUrl(e.to_string()))?;
        let request = ScriptRequest::for_element(node, self.tree.node_document(id), document, url, false);
        self.fetch_script_sync(request, limit, timeout, false)
    }

    fn fetch_script_sync(
        &mut self,
        mut request: ScriptRequest,
        limit: usize,
        timeout: Duration,
        dependency: bool,
    ) -> Result<Loaded, agent_browser_net::NetError> {
        use agent_browser_net::NetError;
        let deadline = Instant::now() + timeout;
        loop {
            if matches!(request.state, State::Waiting)
                && let Some((url, headers)) = request.prepare(self, limit, true)
            {
                if dependency && self.module_http_requests >= 6
                    || crate::is_non_essential_tracker_script(&request.url)
                {
                    return Err(NetError::InvalidUrl(
                        "Script request limit or tracker policy".into(),
                    ));
                }
                if dependency {
                    self.module_http_requests += 1;
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(NetError::InvalidUrl(
                        "Script fetch deadline exceeded".into(),
                    ));
                }
                let response = LiveSocketTransport::new(remaining)
                    .get_limited(&url, &headers, limit)
                    .ok();
                request.finish(self, &url, limit, response, Instant::now());
            }
            match request.state {
                State::Waiting => continue, // redirect
                State::Ready(_, Some(loaded)) => return Ok(loaded),
                _ => {
                    return Err(NetError::InvalidUrl(format!(
                        "Failed to fetch script: {}",
                        request.url
                    )));
                }
            }
        }
    }

    pub(super) fn queue_script(
        &mut self,
        id: NodeId,
        module: bool,
        inline_code: Option<String>,
        limit: usize,
    ) -> Result<(), agent_browser_dom::DomError> {
        if self.pending_scripts.len() >= crate::PAGE_NETWORK_MODULE_MAX_FETCHES {
            return Err(agent_browser_dom::DomError::ResourceLimit(
                "Pending script limit exceeded".into(),
            ));
        }
        let node = self.tree.get(id)?;
        let attr = |name| script_attribute(node, name);
        let src = node.script_src().unwrap_or("");
        let document = self
            .document_parsed_url()
            .map_err(|e| agent_browser_dom::DomError::InvalidInput(e.to_string()))?;
        let url = (!src.is_empty())
            .then(|| ada_url::Url::parse(src, Some(&self.document_base().ok()?)).ok())
            .flatten();
        let kind = if !module {
            PreparedKind::Classic
        } else if inline_code.is_some() {
            PreparedKind::InlineModule
        } else {
            PreparedKind::ExternalModule
        };
        let ordered = !node.force_async && attr("async").is_none();
        let mut script = ScriptRequest::for_element(
            node,
            self.tree.node_document(id),
            document,
            url.as_ref()
                .map_or_else(String::new, |url| url.href().to_owned()),
            module,
        );
        if let Some(code) = inline_code {
            script.url = format!("<inserted-module-{}>", id.0);
            let base = self.document_base()?.into_owned();
            self.module_bases.insert(script.url.clone(), base);
            script.ready(code, Instant::now());
        } else if url.is_none() {
            script.state = State::Ready(Instant::now(), None);
        } else if matches!(script.state, State::Waiting) {
            let capacity = self
                .pending_scripts
                .iter()
                .filter(|s| matches!(s.request.state, State::Reading(_)))
                .count()
                < crate::PAGE_NETWORK_MODULE_MAX_ACTIVE_FETCHES;
            script.start(self, limit, capacity);
        }
        self.pending_scripts.push(PendingScript {
            id,
            ordered,
            kind,
            request: script,
        });
        Ok(())
    }

    pub(crate) fn next_script(
        &mut self,
        limit: usize,
    ) -> Option<(NodeId, PreparedKind, Option<Loaded>)> {
        let mut scripts = std::mem::take(&mut self.pending_scripts);
        let mut active = scripts
            .iter()
            .filter(|s| matches!(s.request.state, State::Reading(_)))
            .count();
        let mut first_ordered = true;
        let mut earliest = None;
        for (i, s) in scripts.iter_mut().enumerate() {
            if let State::Reading(rx) = &s.request.state {
                match rx.try_recv() {
                    Ok((when, url, response)) => {
                        active -= 1;
                        s.request.finish(self, &url, limit, response, when);
                    }
                    Err(TryRecvError::Disconnected) => {
                        active -= 1;
                        s.request.state = State::Ready(Instant::now(), None);
                    }
                    Err(TryRecvError::Empty) => {}
                }
            }
            if matches!(s.request.state, State::Waiting)
                && active < crate::PAGE_NETWORK_MODULE_MAX_ACTIVE_FETCHES
            {
                s.request.start(self, limit, true);
                active += usize::from(matches!(s.request.state, State::Reading(_)));
            }
            if (!s.ordered || first_ordered)
                && let State::Ready(when, _) = s.request.state
                && earliest.is_none_or(|(_, min)| when < min)
            {
                earliest = Some((i, when));
            }
            first_ordered &= !s.ordered;
        }
        let result = earliest.map(|(i, _)| {
            let s = scripts.remove(i);
            let State::Ready(_, result) = s.request.state else {
                unreachable!()
            };
            (s.id, s.kind, result)
        });
        self.pending_scripts = scripts;
        result
    }
}

impl ScriptRequest {
    fn for_element(
        node: &agent_browser_dom::DocumentNode,
        document_id: NodeId,
        document: ParsedUrl,
        url: String,
        module: bool,
    ) -> Self {
        let attr = |name| script_attribute(node, name);
        let integrity = parse_integrity_metadata(attr("integrity").unwrap_or(""));
        let state = if integrity.is_err() {
            State::Ready(Instant::now(), None)
        } else {
            State::Waiting
        };
        Self {
            module,
            url,
            document_id,
            origin: document.origin(),
            document,
            cors: attr("crossorigin")
                .map(|v| {
                    if v.eq_ignore_ascii_case("use-credentials") {
                        FetchCredentials::Include
                    } else {
                        FetchCredentials::SameOrigin
                    }
                })
                .or(module.then_some(FetchCredentials::SameOrigin)),
            nonce: attr("nonce").map(str::to_owned),
            charset: attr("charset")
                .and_then(|s| encoding_rs::Encoding::for_label(s.as_bytes()))
                .unwrap_or(encoding_rs::UTF_8),
            integrity: integrity.ok().flatten(),
            opaque: false,
            redirects: 0,
            requested_module_url: None,
            state,
        }
    }

    fn prepare(
        &mut self,
        dom: &mut DomState,
        limit: usize,
        capacity: bool,
    ) -> Option<(ParsedUrl, Vec<(String, String)>)> {
        self.state = State::Ready(Instant::now(), None);
        let Ok(url) = ParsedUrl::parse(&self.url) else {
            return None;
        };
        if dom.script_policy(self.document_id).is_some_and(|policy|
            policy.allows_script_url(&self.document, &url, self.nonce.as_deref()).is_err())
        {
            return None;
        }
        let local = matches!(url.scheme.as_str(), "data" | "blob");
        if !local
            && dom
                .network_policy
                .check_subresource(&self.document, &url)
                .is_err()
        {
            return None;
        }
        if url.scheme == "data" {
            if let Ok(code) = crate::data_script_source(
                &self.url,
                self.module,
                limit,
                self.integrity.as_ref(),
                self.charset,
            ) {
                self.ready(code, Instant::now());
            }
            return None;
        }
        if url.scheme == "blob" {
            if let Some(blob) = dom.blob_urls.get(self.url.split('#').next().unwrap())
                && let Some(code) = self.decode(&blob.bytes, &blob.mime, false, limit)
            {
                self.ready(code, Instant::now());
            }
            return None;
        }
        self.opaque |= self.cors.is_none() && self.document.origin() != url.origin();
        let fetch_url = self.url.split('#').next().unwrap_or(&self.url);
        if let Some(r) = dom.virtual_responses.get(fetch_url) {
            let response = (r.body.len() <= limit).then(|| RawHttpExchange {
                status: r.status,
                headers: r.headers.clone(),
                body: r.body.clone(),
            });
            self.finish(dom, &url, limit, response, Instant::now());
            return None;
        }
        if !dom.live_socket_enabled
            && !dom.cross_origin_redirects.contains(fetch_url)
            && let Some(code) = dom.modules.get(fetch_url).or_else(|| {
                if self.module {
                    None
                } else {
                    dom.classic_sources.get(fetch_url)
                }
            })
        {
            let response = (code.len() <= limit).then(|| RawHttpExchange {
                status: 200,
                headers: vec![("content-type".into(), "text/javascript".into())],
                body: code.as_bytes().to_vec(),
            });
            self.finish(dom, &url, limit, response, Instant::now());
            return None;
        }
        if !dom.live_socket_enabled {
            dom.first_missing_offline_resource
                .get_or_insert_with(|| self.url.clone());
            return None;
        }
        if !capacity {
            self.state = State::Waiting;
            return None;
        }
        let mut headers = vec![
            ("Accept".into(), "*/*".into()),
            ("Sec-Fetch-Dest".into(), "script".into()),
            (
                "Sec-Fetch-Mode".into(),
                if self.cors.is_some() {
                    "cors"
                } else {
                    "no-cors"
                }
                .into(),
            ),
        ];
        if self.cors.is_some() && self.origin != url.origin() {
            headers.push(("Origin".into(), self.origin.clone()));
        }
        if self.credentials(&url) {
            let cookie = dom
                .cookies
                .cookie_header_for_url(&url, Some(&self.document), dom.now_ms);
            if !cookie.is_empty() {
                headers.push(("Cookie".into(), cookie));
            }
        }
        Some((url, headers))
    }

    fn start(&mut self, dom: &mut DomState, limit: usize, capacity: bool) {
        let Some((url, headers)) = self.prepare(dom, limit, capacity) else {
            return;
        };
        let (tx, rx) = sync_channel(1);
        if std::thread::Builder::new()
            .name("script-fetch".into())
            .spawn(move || {
                let response = LiveSocketTransport::new(Duration::from_secs(2))
                    .get_limited(&url, &headers, limit)
                    .ok();
                let _ = tx.send((Instant::now(), url, response));
            })
            .is_ok()
        {
            self.state = State::Reading(rx);
        }
    }

    fn credentials(&self, url: &ParsedUrl) -> bool {
        self.cors != Some(FetchCredentials::SameOrigin) || self.origin == url.origin()
    }

    fn finish(
        &mut self,
        dom: &mut DomState,
        url: &ParsedUrl,
        limit: usize,
        response: Option<RawHttpExchange>,
        when: Instant,
    ) {
        self.state = State::Ready(when, None);
        let Some(r) = response else { return };
        let response_origin = url.origin();
        let header = |name: &str| {
            r.headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        };
        if self.cors != Some(FetchCredentials::SameOrigin) || self.origin == response_origin {
            for (_, cookie) in r
                .headers
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
            {
                let _ = dom.cookies.set_from_header(url, cookie, dom.now_ms);
            }
        }
        if let Some(cors) = self.cors
            && self.origin != response_origin
        {
            let mut fields = std::collections::BTreeMap::new();
            for (name, value) in &r.headers {
                let key = name.to_ascii_lowercase();
                fields
                    .entry(key)
                    .and_modify(|s: &mut String| {
                        s.push(',');
                        s.push_str(value);
                    })
                    .or_insert_with(|| value.clone());
            }
            if check_cors(&fields, &self.origin, cors).is_err() {
                return;
            }
        }
        if matches!(r.status, 301 | 302 | 303 | 307 | 308) {
            let Some(loc) = header("location") else {
                return;
            };
            let Ok(next) = ada_url::Url::parse(loc, Some(&self.url)) else {
                return;
            };
            let Ok(target) = ParsedUrl::parse(next.href()) else {
                return;
            };
            self.redirects += 1;
            if !matches!(target.scheme.as_str(), "http" | "https")
                || dom
                    .network_policy
                    .validate_redirect_hop(url, &target, self.redirects, &[])
                    .is_err()
            {
                return;
            }
            if response_origin != target.origin() && self.origin != response_origin {
                self.origin = "null".into();
            }
            let previous = std::mem::replace(&mut self.url, next.href().to_owned());
            if self.module && self.redirects == 1 {
                self.requested_module_url = Some(previous);
            }
            self.state = State::Waiting;
            return;
        }
        if !(200..300).contains(&r.status) {
            return;
        }
        if let Some(code) = self.decode(
            &r.body,
            header("content-type").unwrap_or(""),
            header("x-content-type-options")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("nosniff")),
            limit,
        ) {
            if let Some(requested) = self.requested_module_url.take() {
                let final_url = std::mem::replace(&mut self.url, requested.clone());
                dom.module_bases.insert(requested, final_url);
            }
            self.ready(code, when);
        }
    }

    fn decode(&self, bytes: &[u8], mime: &str, nosniff: bool, limit: usize) -> Option<String> {
        if bytes.len() > limit {
            return None;
        }
        if let Some(hash) = &self.integrity
            && (self.opaque || !verify_sha256_integrity(bytes, hash, limit).unwrap_or(false))
        {
            return None;
        }
        let code = if self.module {
            if !crate::javascript_mime_essence(mime) {
                let parsed = mime.parse::<data_url::mime::Mime>().ok()?;
                if !crate::javascript_mime_essence(&format!("{}/{}", parsed.type_, parsed.subtype)) {
                    return None;
                }
            }
            encoding_rs::UTF_8.decode_with_bom_removal(bytes).0
        } else {
            let mime = mime.parse::<data_url::mime::Mime>().ok();
            if mime.as_ref().is_some_and(|m| {
                matches!(m.type_.as_str(), "audio" | "image" | "video") || m.matches("text", "csv")
            }) || nosniff && !mime.as_ref().is_some_and(|m| {
                crate::javascript_mime_essence(&format!("{}/{}", m.type_, m.subtype))
            }) {
                return None;
            }
            let encoding = mime.as_ref().and_then(|m| m.get_parameter("charset"))
                .and_then(|s| encoding_rs::Encoding::for_label(s.as_bytes())).unwrap_or(self.charset);
            encoding.decode(bytes).0
        };
        (code.len() <= limit).then(|| code.into_owned())
    }

    fn ready(&mut self, code: String, when: Instant) {
        self.state = State::Ready(
            when,
            Some(Loaded {
                url: std::mem::take(&mut self.url),
                code,
                muted: self.opaque,
                fetch_options: (
                    self.cors.unwrap_or(FetchCredentials::SameOrigin),
                    self.nonce.take(),
                ),
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Limits, PageRuntime};

    #[test]
    fn pending_read_blocks_only_later_ordered_scripts() {
        let timeout = Duration::from_secs(2);
        for ordered in [false, true] {
            let mut page = PageRuntime::from_html(
                Limits {
                    memory_bytes: 16 << 20,
                    stack_bytes: 512 << 10,
                    source_bytes: 1 << 20,
                },
                "<body></body>",
                "https://page.test/",
                None,
            )
            .unwrap();
            page.register_virtual_response("/first.js", 200, "")
                .unwrap();
            page.evaluate(&format!(r#"
                var events = [], range = document.createRange();
                const f = range.createContextualFragment('<script src="/first.js"><\/script><script src="data:,events.push(2)"><\/script><script>events.push(0)<\/script>');
                const parent = document.createElement('div');
                for (const s of f.querySelectorAll('script')) {{
                    if ({ordered}) s.async = false;
                    s.onload = () => events.push(document.currentScript === null ? 'load' : 'bad');
                }}
                parent.appendChild(f);
                if(events.length) throw Error('ran detached');
                document.body.appendChild(parent);
                parent.remove();
                if(events.join() !== '0') throw Error('external script ran synchronously');
                document.body.appendChild(parent);
                "#),"connect.js",timeout).unwrap();
            // Control exactly when the first response is available at the same
            // channel boundary used by the socket worker. No clock or server needed.
            let (tx, rx) = sync_channel(1);
            page.with_dom_mut(|dom| {
                assert_eq!(dom.pending_scripts.len(), 2);
                let first = &mut dom.pending_scripts[0];
                let State::Ready(_, Some(loaded)) =
                    std::mem::replace(&mut first.request.state, State::Reading(rx))
                else {
                    panic!("expected registered script")
                };
                first.request.url = loaded.url;
            })
            .unwrap();
            page.advance_timers(Duration::ZERO, timeout).unwrap();
            let events = |p: &mut PageRuntime| {
                p.evaluate_to_string("events.join()", "read.js", timeout)
                    .unwrap()
            };
            assert_eq!(events(&mut page), if ordered { "0" } else { "0,2,load" });
            tx.send((
                Instant::now(),
                ParsedUrl::parse("https://page.test/first.js").unwrap(),
                Some(RawHttpExchange {
                    status: 200,
                    headers: vec![],
                    body:
                        b"events.push(document.currentScript.src.endsWith('/first.js') ? 1 : 'bad')"
                            .to_vec(),
                }),
            ))
            .unwrap();
            page.advance_timers(Duration::ZERO, timeout).unwrap();
            assert_eq!(
                events(&mut page),
                if ordered {
                    "0,1,load,2,load"
                } else {
                    "0,2,load,1,load"
                }
            );
        }
    }

    #[test]
    fn foreign_namespace_nonce_does_not_authorize_inserted_script() {
        let timeout = Duration::from_secs(2);
        let mut page = PageRuntime::from_html(
            Limits {
                memory_bytes: 16 << 20,
                stack_bytes: 512 << 10,
                source_bytes: 1 << 20,
            },
            "<body></body>",
            "https://page.test/",
            None,
        )
        .unwrap();
        page.set_csp_header("script-src 'nonce-real'").unwrap();
        page.evaluate(
            r#"var count=0;
            for (const ns of ['urn:foreign', null]) {
                for (const namespace of ['http://www.w3.org/1999/xhtml', 'http://www.w3.org/2000/svg']) {
                    const s=document.createElementNS(namespace, 'script');
                    s.setAttributeNS(ns, 'nonce','real');
                    s.textContent='count++';
                    document.body.appendChild(s);
                }
            }"#,
            "nonce.js",
            timeout,
        )
        .unwrap();
        assert_eq!(
            page.evaluate_to_string("count", "read.js", timeout)
                .unwrap(),
            "2"
        );
    }

    #[test]
    fn checks_redirect_policy_cors_nosniff_and_integrity_before_execution() {
        let timeout = Duration::from_secs(2);
        let mut page=PageRuntime::load_html_with_setup(
            Limits{memory_bytes:16<<20,stack_bytes:512<<10,source_bytes:1<<20},
            r#"<script>var events = [];
            function add(src,attrs={}) {
              const s=document.createElement('script');
              for (const [k,v] of Object.entries(attrs)) s.setAttribute(k,v);
              s.src=src;
              s.onload=()=>events.push('load');
              s.onerror=e=>events.push(e.isTrusted ? 'error' : 'bad');
              document.head.append(s);
            }
            add('/redirect'); add('/csv'); add('/plain'); add('/ok',{integrity:'sha256-wrong'});
            add('https://cdn.test/cors',{crossorigin:'anonymous'}); add('https://cdn.test/no',{crossorigin:'anonymous'});
            add('data:,events.push(9)',{integrity:'sha256-wrong'});
            window.onload=()=>events.push('window');
            </script>"#,
            "https://page.test/",None,timeout,|p|{
                p.set_csp_header("script-src-elem 'unsafe-inline' 'self' https://cdn.test data:; connect-src 'none'")?;
                p.with_dom_mut(|dom|{
                    for (url,code,headers) in [
                        ("https://page.test/redirect",302,vec![("location","https://denied.test/body")]),
                        ("https://page.test/csv",200,vec![("content-type","text/csv")]),
                        ("https://page.test/plain",200,vec![("content-type","text/plain"),("x-content-type-options","nosniff")]),
                        ("https://page.test/ok",200,vec![]),
                        ("https://cdn.test/cors",200,vec![("access-control-allow-origin","*")]),
                        ("https://cdn.test/no",200,vec![]),
                    ] {
                        dom.virtual_responses.insert(url.into(),super::super::VirtualResponse{status:code,headers:headers.into_iter().map(|(k,v)|(k.into(),v.into())).collect(),body:b"events.push('ran')".to_vec()});
                    }
                })?;
                Ok(())
            }
        ).unwrap();
        let out=page.evaluate_to_string("JSON.stringify([events.filter(x=>x==='error').length,events.filter(x=>x==='ran').length,events.filter(x=>x==='load').length,events.at(-1)])","report.js",timeout).unwrap();
        assert_eq!(out, r#"[6,1,1,"window"]"#);
        assert_eq!(page.first_missing_offline_resource().unwrap(), None);
    }
}

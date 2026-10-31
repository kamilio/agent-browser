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
}

enum State {
    Waiting,
    Reading(Receiver<(Instant, Option<RawHttpExchange>)>),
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
    url: String,
    document: ParsedUrl,
    origin: String,
    cors: Option<FetchCredentials>,
    nonce: Option<String>,
    integrity: Option<IntegrityMetadata>,
    charset: &'static encoding_rs::Encoding,
    opaque: bool,
    redirects: usize,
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
        let integrity = parse_integrity_metadata(attr("integrity").unwrap_or(""));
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
        let mut script = PendingScript {
            kind,
            id,
            ordered: !node.force_async && attr("async").is_none(),
            url: url
                .as_ref()
                .map_or_else(String::new, |url| url.href().to_owned()),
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
            integrity: integrity.as_ref().ok().cloned().flatten(),
            opaque: false,
            redirects: 0,
            state: State::Waiting,
        };
        if let Some(code) = inline_code {
            script.url = format!("<inserted-module-{}>", id.0);
            let base = self.document_base()?.into_owned();
            self.inline_module_bases.insert(script.url.clone(), base);
            script.ready(code, Instant::now());
        } else if url.is_none() || integrity.is_err() {
            script.state = State::Ready(Instant::now(), None);
        } else {
            let capacity = self
                .pending_scripts
                .iter()
                .filter(|s| matches!(s.state, State::Reading(_)))
                .count()
                < crate::PAGE_NETWORK_MODULE_MAX_ACTIVE_FETCHES;
            script.start(self, limit, capacity);
        }
        self.pending_scripts.push(script);
        Ok(())
    }

    pub(crate) fn next_script(
        &mut self,
        limit: usize,
    ) -> Option<(NodeId, PreparedKind, Option<Loaded>)> {
        let mut scripts = std::mem::take(&mut self.pending_scripts);
        let mut active = scripts
            .iter()
            .filter(|s| matches!(s.state, State::Reading(_)))
            .count();
        let mut first_ordered = true;
        let mut earliest = None;
        for (i, s) in scripts.iter_mut().enumerate() {
            if let State::Reading(rx) = &s.state {
                match rx.try_recv() {
                    Ok((when, response)) => {
                        active -= 1;
                        s.finish(self, limit, response, when);
                    }
                    Err(TryRecvError::Disconnected) => {
                        active -= 1;
                        s.state = State::Ready(Instant::now(), None);
                    }
                    Err(TryRecvError::Empty) => {}
                }
            }
            if matches!(s.state, State::Waiting)
                && active < crate::PAGE_NETWORK_MODULE_MAX_ACTIVE_FETCHES
            {
                s.start(self, limit, true);
                active += usize::from(matches!(s.state, State::Reading(_)));
            }
            if (!s.ordered || first_ordered)
                && let State::Ready(when, _) = s.state
                && earliest.is_none_or(|(_, min)| when < min)
            {
                earliest = Some((i, when));
            }
            first_ordered &= !s.ordered;
        }
        let result = earliest.map(|(i, _)| {
            let s = scripts.remove(i);
            let State::Ready(_, result) = s.state else {
                unreachable!()
            };
            (s.id, s.kind, result)
        });
        self.pending_scripts = scripts;
        result
    }
}

impl PendingScript {
    fn start(&mut self, dom: &mut DomState, limit: usize, capacity: bool) {
        self.state = State::Ready(Instant::now(), None);
        let Ok(url) = ParsedUrl::parse(&self.url) else {
            return;
        };
        if dom
            .csp
            .allows_script_url(&self.document, &url, self.nonce.as_deref())
            .is_err()
        {
            return;
        }
        let local = matches!(url.scheme.as_str(), "data" | "blob");
        if !local
            && dom
                .network_policy
                .check_subresource(&self.document, &url)
                .is_err()
        {
            return;
        }
        if url.scheme == "data" {
            if let Ok(code) = crate::data_script_source(
                &self.url,
                self.kind == PreparedKind::ExternalModule,
                limit,
                self.integrity.as_ref(),
                self.charset,
            ) {
                self.ready(code, Instant::now());
            }
            return;
        }
        if url.scheme == "blob" {
            if let Some(blob) = dom.blob_urls.get(self.url.split('#').next().unwrap())
                && let Some(code) = self.decode(&blob.bytes, &blob.mime, false, limit)
            {
                self.ready(code, Instant::now());
            }
            return;
        }
        self.opaque |= self.cors.is_none() && self.document.origin() != url.origin();
        let fetch_url = self.url.split('#').next().unwrap_or(&self.url);
        if let Some(r) = dom.virtual_responses.get(fetch_url) {
            let response = (r.body.len() <= limit).then(|| RawHttpExchange {
                status: r.status,
                headers: r.headers.clone(),
                body: r.body.clone(),
            });
            self.finish(dom, limit, response, Instant::now());
            return;
        }
        if !dom.live_socket_enabled
            && !dom.cross_origin_redirects.contains(fetch_url)
            && let Some(code) = dom.modules.get(fetch_url)
        {
            let response = (code.len() <= limit).then(|| RawHttpExchange {
                status: 200,
                headers: vec![("content-type".into(), "text/javascript".into())],
                body: code.as_bytes().to_vec(),
            });
            self.finish(dom, limit, response, Instant::now());
            return;
        }
        if !dom.live_socket_enabled {
            dom.first_missing_offline_resource
                .get_or_insert_with(|| self.url.clone());
            return;
        }
        if !capacity {
            self.state = State::Waiting;
            return;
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
        let (tx, rx) = sync_channel(1);
        if std::thread::Builder::new()
            .name("script-fetch".into())
            .spawn(move || {
                let response = LiveSocketTransport::new(Duration::from_secs(2))
                    .get_limited(&url, &headers, limit)
                    .ok();
                let _ = tx.send((Instant::now(), response));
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
        limit: usize,
        response: Option<RawHttpExchange>,
        when: Instant,
    ) {
        self.state = State::Ready(when, None);
        let Some(r) = response else { return };
        let Ok(url) = ParsedUrl::parse(&self.url) else {
            return;
        };
        let header = |name: &str| {
            r.headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        };
        if self.credentials(&url) {
            for (_, cookie) in r
                .headers
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
            {
                let _ = dom.cookies.set_from_header(&url, cookie, dom.now_ms);
            }
        }
        if let Some(cors) = self.cors
            && self.origin != url.origin()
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
                    .validate_redirect_hop(&url, &target, self.redirects, &[])
                    .is_err()
            {
                return;
            }
            if url.origin() != target.origin() && self.origin != url.origin() {
                self.origin = "null".into();
            }
            self.url = next.href().to_owned();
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
        let mime = mime.parse::<data_url::mime::Mime>().ok();
        if mime.as_ref().is_some_and(|m| {
            matches!(m.type_.as_str(), "audio" | "image" | "video") || m.matches("text", "csv")
        }) || (nosniff || self.kind == PreparedKind::ExternalModule)
            && !mime.as_ref().is_some_and(|m| {
                crate::is_javascript_module_mime_type(&format!("{}/{}", m.type_, m.subtype))
            })
        {
            return None;
        }
        let encoding = mime
            .as_ref()
            .and_then(|m| m.get_parameter("charset"))
            .and_then(|s| encoding_rs::Encoding::for_label(s.as_bytes()))
            .unwrap_or(self.charset);
        let code = if self.kind == PreparedKind::ExternalModule {
            encoding_rs::UTF_8.decode_with_bom_removal(bytes).0
        } else {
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
                    std::mem::replace(&mut first.state, State::Reading(rx))
                else {
                    panic!("expected registered script")
                };
                first.url = loaded.url;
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

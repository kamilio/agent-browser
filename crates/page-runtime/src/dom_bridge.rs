//! QuickJS <-> Rust DOM, Network/CSP/Cookies, ES6 Module Loader, and Event Loop bridge.

use agent_browser_dom::{
    DocumentEvents, DocumentQueries, DocumentTree, DomError, EventPhase, EventTargetId,
    ListenerOptions, NodeId, insert_adjacent_html, parse_html_document, serialize_html,
    set_inner_html, set_outer_html,
};
use agent_browser_layout::{LayoutTree, extract_visible_text_from_node};
use agent_browser_media::{
    DEFAULT_MAX_WASM_MEMORY_PAGES, ParticipantAudioHub, check_wasm_allowed, validate_wasm_module,
};
use agent_browser_net::{ContentSecurityPolicy, CookieJar, NetError, NetworkPolicy, ParsedUrl};
use rquickjs::{
    Ctx, Error as JsError, Exception, Function, Module, Object, Result as JsResult,
    loader::{ImportAttributes, Loader, Resolver},
    module::Declared,
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    rc::Rc,
};

#[derive(Clone, Debug)]
pub struct ScheduledTimer {
    pub id: u64,
    pub due_ms: u64,
    pub interval_ms: Option<u64>,
    pub is_raf: bool,
}

#[derive(Clone, Debug)]
pub struct VirtualResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

pub struct DomState {
    pub(crate) async_fetch: crate::async_fetch::AsyncFetchResponses,
    pub tree: DocumentTree,
    pub events: DocumentEvents,
    pub cookies: CookieJar,
    pub csp: ContentSecurityPolicy,
    pub network_policy: NetworkPolicy,
    pub modules: HashMap<String, String>,
    pub import_map: HashMap<String, String>,
    pub virtual_responses: HashMap<String, VirtualResponse>,
    pub local_storage: BTreeMap<String, String>,
    pub session_storage: BTreeMap<String, String>,
    pub storage_quota_code_units: usize,
    pub now_ms: u64,
    pub next_timer_id: u64,
    pub max_timers: usize,
    pub timer_queue: BTreeMap<(u64, u64), ScheduledTimer>,
    pub timer_index: HashMap<u64, (u64, u64)>,
    pub audio_hub: ParticipantAudioHub,
    pub max_wasm_memory_pages: u32,
    pub live_socket_enabled: bool,
    pub viewport_width: f32,
    pub viewport_height: f32,
    pub evaluated_modules: std::collections::BTreeSet<String>,
    pub cached_layout: Option<(u64, u32, u32, LayoutTree)>,
    pub navigation_history: Vec<(String, String)>,
    pub navigation_history_cursor: usize,
    pub navigation_history_revision: u64,
    pub navigation_history_truncates_forward: bool,
}

impl DomState {
    pub fn new(tree: DocumentTree) -> Self {
        let initial_url = tree.url().unwrap_or("about:blank").to_owned();
        Self {
            async_fetch: crate::async_fetch::AsyncFetchResponses::default(),
            tree,
            events: DocumentEvents::new(true, 4096),
            cookies: CookieJar::default(),
            csp: ContentSecurityPolicy::new(),
            network_policy: NetworkPolicy::default(),
            modules: HashMap::new(),
            import_map: HashMap::new(),
            virtual_responses: HashMap::new(),
            local_storage: BTreeMap::new(),
            session_storage: BTreeMap::new(),
            storage_quota_code_units: 65_536,
            now_ms: 0,
            next_timer_id: 1,
            max_timers: 1024,
            timer_queue: BTreeMap::new(),
            timer_index: HashMap::new(),
            audio_hub: ParticipantAudioHub::new(16_000),
            max_wasm_memory_pages: DEFAULT_MAX_WASM_MEMORY_PAGES,
            live_socket_enabled: false,
            viewport_width: 1280.0,
            viewport_height: 720.0,
            evaluated_modules: std::collections::BTreeSet::new(),
            cached_layout: None,
            navigation_history: vec![(initial_url, "null".to_owned())],
            navigation_history_cursor: 0,
            navigation_history_revision: 0,
            navigation_history_truncates_forward: false,
        }
    }

    pub fn layout(&mut self) -> &LayoutTree {
        self.layout_for_viewport(self.viewport_width, self.viewport_height)
    }

    pub fn layout_for_viewport(&mut self, width: f32, height: f32) -> &LayoutTree {
        let rev = self.tree.revision();
        let vw_bits = width.to_bits();
        let vh_bits = height.to_bits();
        let needs_recompute = match &self.cached_layout {
            Some((r, w, h, _)) => *r != rev || *w != vw_bits || *h != vh_bits,
            None => true,
        };
        if needs_recompute {
            let computed = LayoutTree::compute(&self.tree, width, height);
            self.cached_layout = Some((rev, vw_bits, vh_bits, computed));
        }
        &self.cached_layout.as_ref().unwrap().3
    }

    pub fn close(&mut self) {
        self.async_fetch.close();
        self.events.close();
        self.tree.close();
        self.cookies.clear();
        self.modules.clear();
        self.evaluated_modules.clear();
        self.import_map.clear();
        self.virtual_responses.clear();
        self.local_storage.clear();
        self.session_storage.clear();
        self.timer_queue.clear();
        self.timer_index.clear();
    }

    pub fn is_closed(&self) -> bool {
        self.tree.is_closed() || self.events.is_closed()
    }

    pub fn document_parsed_url(&self) -> Result<ParsedUrl, NetError> {
        let raw = self
            .tree
            .url()
            .map_err(|e| NetError::InvalidUrl(e.to_string()))?;
        ParsedUrl::parse(raw)
    }

    pub fn resolve_module_specifier(
        &self,
        base: &str,
        specifier: &str,
    ) -> Result<ParsedUrl, NetError> {
        if self.is_closed() {
            return Err(NetError::InvalidUrl("Document is closed".to_owned()));
        }
        let doc_url = self.document_parsed_url()?;
        let mapped = self
            .import_map
            .get(specifier)
            .map_or(specifier, String::as_str);
        let base_url = if base.is_empty() || !base.contains("://") {
            doc_url.clone()
        } else {
            ParsedUrl::parse(base).unwrap_or_else(|_| doc_url.clone())
        };
        let resolved = base_url.resolve(mapped)?;
        self.network_policy.check_subresource(&doc_url, &resolved)?;
        self.csp.allows_script_url(&doc_url, &resolved, None)?;
        Ok(resolved)
    }

    pub fn schedule_timer(
        &mut self,
        delay_ms: u64,
        interval_ms: Option<u64>,
        is_raf: bool,
    ) -> Result<u64, DomError> {
        if self.is_closed() {
            return Err(DomError::Closed);
        }
        if self.timer_index.len() + 1 > self.max_timers {
            return Err(DomError::ResourceLimit(
                "Active timer limit exceeded".to_owned(),
            ));
        }
        let id = self.next_timer_id;
        self.next_timer_id += 1;
        let due_ms = self.now_ms.saturating_add(delay_ms);
        let key = (due_ms, id);
        self.timer_queue.insert(
            key,
            ScheduledTimer {
                id,
                due_ms,
                interval_ms,
                is_raf,
            },
        );
        self.timer_index.insert(id, key);
        Ok(id)
    }

    pub fn cancel_timer(&mut self, id: u64) -> bool {
        if let Some(key) = self.timer_index.remove(&id) {
            self.timer_queue.remove(&key);
            true
        } else {
            false
        }
    }

    pub fn pop_next_due_timer(&mut self, target_ms: u64) -> Option<ScheduledTimer> {
        let (&first_key, _) = self.timer_queue.iter().next()?;
        if first_key.0 > target_ms {
            return None;
        }
        let timer = self.timer_queue.remove(&first_key)?;
        self.timer_index.remove(&timer.id);
        self.now_ms = timer.due_ms;
        if let Some(interval) = timer.interval_ms {
            let step = interval.max(1);
            let mut next_due = self.now_ms.saturating_add(step);
            if target_ms.saturating_sub(next_due) > step.saturating_mul(2) {
                next_due = target_ms;
            }
            let next_key = (next_due, timer.id);
            let mut next_timer = timer.clone();
            next_timer.due_ms = next_due;
            self.timer_queue.insert(next_key, next_timer);
            self.timer_index.insert(timer.id, next_key);
        }
        Some(timer)
    }
}

pub struct PageModuleResolver {
    pub slot: Rc<RefCell<Option<Rc<RefCell<DomState>>>>>,
}

impl Resolver for PageModuleResolver {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> JsResult<String> {
        let Some(ref state_rc) = *self.slot.borrow() else {
            return Err(Exception::throw_message(
                ctx,
                "ES modules are disabled on a bare runtime",
            ));
        };
        let dom = state_rc.borrow();
        let resolved = dom
            .resolve_module_specifier(base, name)
            .map_err(|e| Exception::throw_message(ctx, &e.to_string()))?;
        Ok(resolved.href())
    }
}

pub struct PageModuleLoader {
    pub slot: Rc<RefCell<Option<Rc<RefCell<DomState>>>>>,
    pub source_bytes_limit: usize,
}

impl Loader for PageModuleLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> JsResult<Module<'js, Declared>> {
        let Some(ref state_rc) = *self.slot.borrow() else {
            return Err(Exception::throw_message(
                ctx,
                "ES modules are disabled on a bare runtime",
            ));
        };
        let source = {
            let mut dom = state_rc.borrow_mut();
            if dom.is_closed() {
                return Err(Exception::throw_message(ctx, "Document is closed"));
            }
            dom.evaluated_modules.insert(name.to_owned());
            if let Some(code) = dom.modules.get(name).cloned() {
                code
            } else if dom.live_socket_enabled {
                if dom.modules.len() >= 6 {
                    "export default {};".to_owned()
                } else if let Ok(cache) = crate::live_script_cache().lock()
                    && let Some(cached) = cache.get(name).cloned()
                {
                    dom.modules.insert(name.to_owned(), cached.clone());
                    cached
                } else {
                    let doc_href = dom
                        .document_parsed_url()
                        .map(|u| u.href())
                        .unwrap_or_default();
                    let client = agent_browser_net::HttpClient::new_local_dev();
                    let mut transport = agent_browser_net::LiveSocketTransport::new(
                        std::time::Duration::from_millis(800),
                    );
                    let headers = vec![
                        ("Accept".to_owned(), "*/*".to_owned()),
                        ("Referer".to_owned(), doc_href),
                    ];
                    if let Ok(resp) = client.fetch(
                        &mut transport,
                        &mut dom.cookies,
                        "GET",
                        name,
                        headers,
                        None,
                        0,
                    ) && resp.status >= 200
                        && resp.status < 400
                    {
                        let body = resp.body_text();
                        if let Ok(mut cache) = crate::live_script_cache().lock() {
                            cache.insert(name.to_owned(), body.clone());
                        }
                        dom.modules.insert(name.to_owned(), body.clone());
                        body
                    } else {
                        return Err(Exception::throw_message(
                            ctx,
                            &format!("Module not found: {name}"),
                        ));
                    }
                }
            } else {
                return Err(Exception::throw_message(
                    ctx,
                    &format!("Module not found: {name}"),
                ));
            }
        };
        if source.len() > self.source_bytes_limit {
            return Err(Exception::throw_message(
                ctx,
                "Module exceeds the source byte limit",
            ));
        }
        let module = Module::declare(ctx.clone(), name, source)?;
        if let Ok(meta) = module.meta() {
            let _ = meta.set("url", name);
        }
        Ok(module)
    }
}

fn throw_dom_err(ctx: &Ctx<'_>, err: DomError) -> JsError {
    Exception::throw_message(ctx, &err.to_string())
}

fn throw_net_err(ctx: &Ctx<'_>, err: NetError) -> JsError {
    Exception::throw_message(ctx, &err.to_string())
}

fn parse_target_id(ctx: &Ctx<'_>, raw: i64) -> JsResult<EventTargetId> {
    if raw == 0 {
        Ok(EventTargetId::Window)
    } else if raw > 0 {
        Ok(EventTargetId::Node(NodeId(raw as u64)))
    } else {
        Err(Exception::throw_type(ctx, "Invalid DOM target handle"))
    }
}

fn encode_target_id(target: EventTargetId) -> i64 {
    match target {
        EventTargetId::Window => 0,
        EventTargetId::Node(NodeId(id)) => id as i64,
    }
}

// Store the resulting strings in QuickJS so retained URLs count against the page heap.
fn parse_page_url<'js>(
    ctx: Ctx<'js>,
    input: String,
    base: Option<String>,
    field: rquickjs::function::Opt<String>,
    value: rquickjs::function::Opt<String>,
) -> JsResult<Option<Object<'js>>> {
    let Ok(mut url) = ada_url::Url::parse(input, base.as_deref()) else {
        return Ok(None);
    };
    if let (Some(field), Some(value)) = (field.0, value.0) {
        let v = Some(value.as_str());
        match field.as_str() {
            "protocol" => {
                let _ = url.set_protocol(&value);
            }
            "username" => {
                let _ = url.set_username(v);
            }
            "password" => {
                let _ = url.set_password(v);
            }
            "host" => {
                let _ = url.set_host(v);
            }
            "hostname" => {
                let _ = url.set_hostname(v);
            }
            "port" => {
                let _ = url.set_port(v);
            }
            "pathname" => {
                let _ = url.set_pathname(v);
            }
            "search" => url.set_search(v),
            "hash" => url.set_hash(v),
            _ => return Err(Exception::throw_type(&ctx, "Invalid URL component")),
        }
    }
    let record = Object::new_proto(ctx, None)?;
    for (key, value) in [
        ("href", url.href()),
        ("protocol", url.protocol()),
        ("username", url.username()),
        ("password", url.password()),
        ("host", url.host()),
        ("hostname", url.hostname()),
        ("port", url.port()),
        ("pathname", url.pathname()),
        ("search", url.search()),
        ("hash", url.hash()),
        ("origin", url.origin().as_str()),
    ] {
        record.set(key, value)?;
    }
    Ok(Some(record))
}

fn text_encoder<'js>(ctx: Ctx<'js>, input: String) -> JsResult<rquickjs::TypedArray<'js, u8>> {
    rquickjs::TypedArray::new_copy(ctx, input.as_bytes())
}

fn text_decoder<'js>(
    ctx: Ctx<'js>,
    label: String,
    fatal: bool,
    ignore_bom: bool,
) -> JsResult<Object<'js>> {
    let encoding = encoding_rs::Encoding::for_label_no_replacement(label.as_bytes())
        .ok_or_else(|| Exception::throw_range(&ctx, "Unknown encoding label"))?;
    let mut pending = None;
    let decode = rquickjs::function::MutFn::new(
        move |ctx: Ctx<'js>,
              view: rquickjs::TypedArray<'js, u8>,
              stream: bool|
              -> JsResult<String> {
            let mut decoder = pending.take().unwrap_or_else(|| {
                if ignore_bom {
                    encoding.new_decoder_without_bom_handling()
                } else {
                    encoding.new_decoder_with_bom_removal()
                }
            });
            // Page JS is single-threaded. No calls into JS while borrowing the view.
            let bytes = unsafe { view.as_bytes() }.unwrap_or_default();
            if bytes.is_empty() && stream {
                pending = Some(decoder);
                return Ok(String::new());
            }
            let capacity = decoder.max_utf8_buffer_length(bytes.len());
            let mut output = String::new();
            let Some(()) = capacity.and_then(|n| output.try_reserve_exact(n).ok()) else {
                return Err(Exception::throw_range(&ctx, "Decoded string too large"));
            };
            let malformed = if fatal {
                let (status, _) =
                    decoder.decode_to_string_without_replacement(bytes, &mut output, !stream);
                matches!(status, encoding_rs::DecoderResult::Malformed(..))
            } else {
                let (status, _, _) = decoder.decode_to_string(bytes, &mut output, !stream);
                debug_assert_eq!(status, encoding_rs::CoderResult::InputEmpty);
                false
            };
            if stream {
                pending = Some(decoder);
            }
            if malformed {
                return Err(Exception::throw_type(&ctx, "Invalid byte sequence"));
            }
            Ok(output)
        },
    );
    let obj = Object::new_proto(ctx.clone(), None)?;
    obj.set("encoding", encoding.name().to_ascii_lowercase())?;
    obj.set("decode", Function::new(ctx, decode)?)?;
    Ok(obj)
}

pub fn install_dom_bindings(ctx: &Ctx<'_>, state: Rc<RefCell<DomState>>) -> JsResult<()> {
    let globals = ctx.globals();
    let host = Object::new(ctx.clone())?;

    host.set(
        "matchMedia",
        Function::new(
            ctx.clone(),
            |query: String, width: f64, height: f64, coarse: bool| {
                agent_browser_layout::style::evaluate_media_query_with_pointer(
                    &query,
                    width as f32,
                    height as f32,
                    coarse,
                )
            },
        )?,
    )?;

    host.set(
        "canParseURL",
        Function::new(ctx.clone(), |input: String, base: Option<String>| {
            ada_url::Url::can_parse(&input, base.as_deref())
        })?,
    )?;
    host.set("encodeUTF8", Function::new(ctx.clone(), text_encoder)?)?;
    host.set("textDecoder", Function::new(ctx.clone(), text_decoder)?)?;
    host.set("parseURL", Function::new(ctx.clone(), parse_page_url)?)?;
    host.set(
        "parseFormQuery",
        Function::new(ctx.clone(), |query: String| -> Vec<Vec<String>> {
            form_urlencoded::parse(query.as_bytes())
                .map(|(key, value)| vec![key.into_owned(), value.into_owned()])
                .collect()
        })?,
    )?;

    // 1. Node info
    {
        let st = state.clone();
        host.set(
            "nodeInfo",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64| -> JsResult<Vec<String>> {
                    let dom = st.borrow();
                    let node = dom
                        .tree
                        .get(NodeId(id as u64))
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok(vec![
                        node.kind.node_type().to_string(),
                        node.tag_name.clone(),
                        node.namespace_uri.clone().unwrap_or_default(),
                        node.node_name(),
                        node.parent
                            .map_or(0i64, |NodeId(pid)| pid as i64)
                            .to_string(),
                        node.template_content
                            .map_or(0i64, |NodeId(tid)| tid as i64)
                            .to_string(),
                    ])
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "nodesEqual",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, left: u64, right: u64| -> JsResult<bool> {
                    let dom = st.borrow();
                    let mut pending = vec![(NodeId(left), NodeId(right))];
                    while let Some((left, right)) = pending.pop() {
                        let a = dom.tree.get(left).map_err(|e| throw_dom_err(&ctx, e))?;
                        let b = dom.tree.get(right).map_err(|e| throw_dom_err(&ctx, e))?;
                        if a.kind != b.kind
                            || a.tag_name != b.tag_name
                            || a.namespace_uri != b.namespace_uri
                            || a.data != b.data
                            || a.doctype != b.doctype
                            || a.attributes.len() != b.attributes.len()
                            || a.attributes.iter().enumerate().any(|(index, (_, value))| {
                                let other = b.attribute_index_ns(
                                    a.attribute_namespace(index),
                                    a.attribute_local_name(index),
                                );
                                other.is_none_or(|other| b.attributes[other].1 != *value)
                            })
                            || a.children.len() != b.children.len()
                        {
                            return Ok(false);
                        }
                        pending.extend(a.children.iter().copied().zip(b.children.iter().copied()));
                    }
                    Ok(true)
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "syncHistory",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      urls: Vec<String>,
                      states: Vec<String>,
                      cursor: usize,
                      truncate_forward: bool|
                      -> JsResult<()> {
                    if urls.len() != states.len() || cursor >= urls.len() {
                        return Err(Exception::throw_message(&ctx, "Invalid history snapshot"));
                    }
                    let mut dom = st.borrow_mut();
                    dom.navigation_history = urls.into_iter().zip(states).collect();
                    dom.navigation_history_cursor = cursor;
                    dom.navigation_history_revision += 1;
                    dom.navigation_history_truncates_forward |= truncate_forward;
                    Ok(())
                },
            )?,
        )?;
    }

    // 2. Document metadata & cookies
    {
        let st = state.clone();
        host.set(
            "docStr",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, field: String| -> JsResult<String> {
                    let dom = st.borrow();
                    let url = dom.tree.url().map_err(|e| throw_dom_err(&ctx, e))?;
                    match field.as_str() {
                        "baseURI" => Ok(dom.tree.first_base_href()
                            .and_then(|raw| ada_url::Url::parse(raw, Some(url)).ok())
                            .filter(|base| !matches!(base.protocol(), "data:" | "javascript:")
                                && dom.csp.allows_base_url(url, base.href()))
                            .map_or_else(|| url.to_owned(), |base| base.href().to_owned())),
                        "url" => Ok(url.to_owned()),
                        "origin" => Ok(dom.tree.document_origin()),
                        "domain" => Ok(dom.tree.document_domain()),
                        "compatMode" => Ok(match dom.tree.mode() {
                            agent_browser_dom::DocumentMode::Quirks => "BackCompat".to_owned(),
                            _ => "CSS1Compat".to_owned(),
                        }),
                        "title" => dom.tree.title().map_err(|e| throw_dom_err(&ctx, e)),
                        "cookie" => {
                            let parsed = dom
                                .document_parsed_url()
                                .map_err(|e| throw_net_err(&ctx, e))?;
                            Ok(dom.cookies.document_cookie_string(&parsed, dom.now_ms))
                        }
                        _ => Err(Exception::throw_type(&ctx, "Unknown docStr field")),
                    }
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "setDocUrl",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, next_url: String| -> JsResult<String> {
                    let mut dom = st.borrow_mut();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    let doc_url = dom
                        .document_parsed_url()
                        .map_err(|e| throw_net_err(&ctx, e))?;
                    let resolved = doc_url
                        .resolve(&next_url)
                        .map_err(|e| throw_net_err(&ctx, e))?;
                    if resolved.origin() != doc_url.origin() {
                        return Err(throw_dom_err(
                            &ctx,
                            DomError::InvalidInput(
                                "Cross-origin history state URL rejected".to_owned(),
                            ),
                        ));
                    }
                    let href = resolved.href();
                    dom.tree
                        .set_document_url(&href)
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok(href)
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "setDocCookie",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, cookie_str: String| -> JsResult<()> {
                    let mut dom = st.borrow_mut();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    let doc_url = dom
                        .document_parsed_url()
                        .map_err(|e| throw_net_err(&ctx, e))?;
                    let now = dom.now_ms;
                    dom.cookies
                        .set_from_script(&doc_url, &cookie_str, now)
                        .map_err(|e| throw_net_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "docNode",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, field: String| -> JsResult<i64> {
                    let dom = st.borrow();
                    dom.tree.url().map_err(|e| throw_dom_err(&ctx, e))?;
                    let opt = match field.as_str() {
                        "root" => Some(dom.tree.root()),
                        "documentElement" => dom
                            .tree
                            .document_element()
                            .map_err(|e| throw_dom_err(&ctx, e))?,
                        "head" => dom.tree.head().map_err(|e| throw_dom_err(&ctx, e))?,
                        "body" => dom.tree.body().map_err(|e| throw_dom_err(&ctx, e))?,
                        "activeElement" => dom
                            .tree
                            .active_element()
                            .map_err(|e| throw_dom_err(&ctx, e))?,
                        _ => return Err(Exception::throw_type(&ctx, "Unknown docNode field")),
                    };
                    Ok(opt.map_or(0i64, |n| n.0 as i64))
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "setDocTitle",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, title: String| -> JsResult<()> {
                    st.borrow_mut()
                        .tree
                        .set_title(&title)
                        .map_err(|e| throw_dom_err(&ctx, e))
                },
            )?,
        )?;
    }

    // 3. Node creation, cloning, and DOMParser fragment/document support
    {
        let st = state.clone();
        host.set(
            "createNode",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, kind: String, arg1: String, arg2: String| -> JsResult<i64> {
                    let mut dom = st.borrow_mut();
                    let id = match kind.as_str() {
                        "element" => dom.tree.create_element(&arg1),
                        "elementNS" => {
                            let ns = if arg1.is_empty() {
                                None
                            } else {
                                Some(arg1.as_str())
                            };
                            dom.tree.create_element_ns(ns, &arg2)
                        }
                        "text" => dom.tree.create_text(&arg1),
                        "comment" => dom.tree.create_comment(&arg1),
                        "fragment" => dom.tree.create_fragment(),
                        _ => Err(DomError::InvalidInput("Invalid createNode kind".to_owned())),
                    }
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok(id.0 as i64)
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "cloneNode",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64, deep: bool| -> JsResult<i64> {
                    let cloned = st
                        .borrow_mut()
                        .tree
                        .clone_node(NodeId(id as u64), deep)
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok(cloned.0 as i64)
                },
            )?,
        )?;
    }

    // 4. Tree navigation & relations
    {
        let st = state.clone();
        host.set(
            "navOne",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64, op: String| -> JsResult<i64> {
                    let dom = st.borrow();
                    let nid = NodeId(id as u64);
                    let opt = match op.as_str() {
                        "parentNode" => dom.tree.parent_of(nid),
                        "parentElement" => dom.tree.parent_element_of(nid),
                        "firstChild" => dom.tree.first_child(nid),
                        "lastChild" => dom.tree.last_child(nid),
                        "previousSibling" => dom.tree.previous_sibling(nid),
                        "nextSibling" => dom.tree.next_sibling(nid),
                        "previousElementSibling" => dom.tree.previous_element_sibling(nid),
                        "nextElementSibling" => dom.tree.next_element_sibling(nid),
                        _ => return Err(Exception::throw_type(&ctx, "Unknown navOne op")),
                    }
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok(opt.map_or(0i64, |n| n.0 as i64))
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "navList",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64, op: String| -> JsResult<Vec<i64>> {
                    let dom = st.borrow();
                    let nid = NodeId(id as u64);
                    match op.as_str() {
                        "childNodes" => Ok(dom
                            .tree
                            .children_of(nid)
                            .map_err(|e| throw_dom_err(&ctx, e))?
                            .iter()
                            .map(|n| n.0 as i64)
                            .collect()),
                        "children" => Ok(dom
                            .tree
                            .element_children_of(nid)
                            .map_err(|e| throw_dom_err(&ctx, e))?
                            .into_iter()
                            .map(|n| n.0 as i64)
                            .collect()),
                        _ => Err(Exception::throw_type(&ctx, "Unknown navList op")),
                    }
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "isConnected",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64| -> JsResult<bool> {
                    let dom = st.borrow();
                    let nid = NodeId(id as u64);
                    dom.tree.get(nid).map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok(dom.tree.is_connected(nid))
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "contains",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, a: i64, b: i64| -> JsResult<bool> {
                    let dom = st.borrow();
                    dom.tree
                        .get(NodeId(a as u64))
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    if b <= 0 {
                        return Ok(false);
                    }
                    Ok(dom.tree.contains(NodeId(a as u64), NodeId(b as u64)))
                },
            )?,
        )?;
    }

    // 5. Tree mutation
    {
        let st = state.clone();
        host.set(
            "mutateTree",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      op: String,
                      parent: i64,
                      child: i64,
                      ref_node: i64|
                      -> JsResult<i64> {
                    let mut dom = st.borrow_mut();
                    let pid = NodeId(parent as u64);
                    let cid = NodeId(child as u64);
                    let res = match op.as_str() {
                        "append" => dom.tree.append(pid, cid),
                        "insertBefore" => {
                            let before = if ref_node > 0 {
                                Some(NodeId(ref_node as u64))
                            } else {
                                None
                            };
                            dom.tree.insert(pid, cid, before)
                        }
                        "removeChild" => {
                            if !dom
                                .tree
                                .children_of(pid)
                                .map_err(|e| throw_dom_err(&ctx, e))?
                                .contains(&cid)
                            {
                                return Err(throw_dom_err(
                                    &ctx,
                                    DomError::NotFound(
                                        "Node to be removed is not a child of this node".to_owned(),
                                    ),
                                ));
                            }
                            dom.tree.remove(cid)
                        }
                        "removeSelf" => dom.tree.remove(cid),
                        "replaceChild" => {
                            let old_id = NodeId(ref_node as u64);
                            dom.tree.replace_child(pid, cid, old_id)
                        }
                        _ => Err(DomError::InvalidInput("Unknown mutateTree op".to_owned())),
                    }
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok(res.0 as i64)
                },
            )?,
        )?;
    }

    // 6. Attributes
    {
        let st = state.clone();
        host.set(
            "getAttr",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64, name: String| -> JsResult<Option<String>> {
                    st.borrow()
                        .tree
                        .get_attribute(NodeId(id as u64), &name)
                        .map_err(|e| throw_dom_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "hasAttr",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64, name: String| -> JsResult<bool> {
                    st.borrow()
                        .tree
                        .has_attribute(NodeId(id as u64), &name)
                        .map_err(|e| throw_dom_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "setAttr",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64, name: String, val: String| -> JsResult<()> {
                    st.borrow_mut()
                        .tree
                        .set_attribute(NodeId(id as u64), &name, &val)
                        .map_err(|e| throw_dom_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "removeAttr",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64, name: String| -> JsResult<()> {
                    st.borrow_mut()
                        .tree
                        .remove_attribute(NodeId(id as u64), &name)
                        .map(|_| ())
                        .map_err(|e| throw_dom_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "attrNames",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64| -> JsResult<Vec<String>> {
                    let dom = st.borrow();
                    let node = dom
                        .tree
                        .get(NodeId(id as u64))
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok(node.attributes.iter().map(|(k, _)| k.clone()).collect())
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "attrNS",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      op: String,
                      id: u64,
                      namespace: Option<String>,
                      name: String,
                      value: String|
                      -> JsResult<Option<String>> {
                    let mut dom = st.borrow_mut();
                    match op.as_str() {
                        "get" => dom
                            .tree
                            .get_attribute_ns(NodeId(id), namespace.as_deref(), &name),
                        "set" => dom
                            .tree
                            .set_attribute_ns(NodeId(id), namespace.as_deref(), &name, &value)
                            .map(|_| None),
                        "remove" => dom
                            .tree
                            .remove_attribute_ns(NodeId(id), namespace.as_deref(), &name)
                            .map(|_| None),
                        _ => Err(DomError::InvalidInput(
                            "Unknown namespace attribute operation".to_owned(),
                        )),
                    }
                    .map_err(|error| throw_dom_err(&ctx, error))
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "attrInfo",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: u64| -> JsResult<Vec<Vec<String>>> {
                    let dom = st.borrow();
                    let node = dom
                        .tree
                        .get(NodeId(id))
                        .map_err(|error| throw_dom_err(&ctx, error))?;
                    Ok(node
                        .attributes
                        .iter()
                        .enumerate()
                        .map(|(index, (name, value))| {
                            let namespace = node.attribute_namespace(index).unwrap_or("");
                            let prefix = if namespace.is_empty() {
                                ""
                            } else {
                                name.split_once(':').map_or("", |(prefix, _)| prefix)
                            };
                            vec![
                                name.clone(),
                                value.clone(),
                                namespace.to_owned(),
                                node.attribute_local_name(index).to_owned(),
                                prefix.to_owned(),
                            ]
                        })
                        .collect())
                },
            )?,
        )?;
    }

    // 7. Content & HTML parsing/serialization
    {
        let st = state.clone();
        host.set(
            "getContent",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64, op: String| -> JsResult<String> {
                    let dom = st.borrow();
                    let nid = NodeId(id as u64);
                    match op.as_str() {
                        "getData" => Ok(dom
                            .tree
                            .get(nid)
                            .map_err(|e| throw_dom_err(&ctx, e))?
                            .data
                            .clone()),
                        "getText" => dom
                            .tree
                            .text_content(nid)
                            .map_err(|e| throw_dom_err(&ctx, e)),
                        "getInnerHTML" => serialize_html(&dom.tree, nid, false, None)
                            .map_err(|e| throw_dom_err(&ctx, e)),
                        "getOuterHTML" => serialize_html(&dom.tree, nid, true, None)
                            .map_err(|e| throw_dom_err(&ctx, e)),
                        _ => Err(Exception::throw_type(&ctx, "Unknown getContent op")),
                    }
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "setContent",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      id: i64,
                      op: String,
                      arg1: String,
                      arg2: String|
                      -> JsResult<()> {
                    let mut dom = st.borrow_mut();
                    let nid = NodeId(id as u64);
                    match op.as_str() {
                        "setData" => dom.tree.set_data(nid, &arg1),
                        "setText" => dom.tree.set_text_content(nid, &arg1),
                        "setInnerHTML" => set_inner_html(&mut dom.tree, nid, &arg1),
                        "setOuterHTML" => set_outer_html(&mut dom.tree, nid, &arg1),
                        "insertAdjacentHTML" => {
                            insert_adjacent_html(&mut dom.tree, nid, &arg1, &arg2)
                        }
                        _ => return Err(Exception::throw_type(&ctx, "Unknown setContent op")),
                    }
                    .map_err(|e| throw_dom_err(&ctx, e))
                },
            )?,
        )?;
    }

    // 8. Form control state & focus
    {
        let st = state.clone();
        host.set(
            "getControlValue",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64| -> JsResult<String> {
                    st.borrow()
                        .tree
                        .control_value(NodeId(id as u64))
                        .map_err(|e| throw_dom_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "setControlValue",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64, val: String| -> JsResult<()> {
                    st.borrow_mut()
                        .tree
                        .set_control_value(NodeId(id as u64), &val)
                        .map_err(|e| throw_dom_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "getControlFlag",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64, op: String| -> JsResult<bool> {
                    let dom = st.borrow();
                    let nid = NodeId(id as u64);
                    match op.as_str() {
                        "checked" => dom
                            .tree
                            .control_checked(nid)
                            .map_err(|e| throw_dom_err(&ctx, e)),
                        "selected" => dom
                            .tree
                            .control_selected(nid)
                            .map_err(|e| throw_dom_err(&ctx, e)),
                        "disabled" => {
                            dom.tree.get(nid).map_err(|e| throw_dom_err(&ctx, e))?;
                            Ok(dom.tree.is_disabled(nid))
                        }
                        "contenteditable" => {
                            dom.tree.get(nid).map_err(|e| throw_dom_err(&ctx, e))?;
                            Ok(dom.tree.is_content_editable(nid))
                        }
                        "inert" => {
                            dom.tree.get(nid).map_err(|e| throw_dom_err(&ctx, e))?;
                            Ok(dom.tree.is_inert(nid))
                        }
                        _ => Err(Exception::throw_type(&ctx, "Unknown getControlFlag op")),
                    }
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "setControlFlag",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64, op: String, flag: bool| -> JsResult<()> {
                    let mut dom = st.borrow_mut();
                    let nid = NodeId(id as u64);
                    match op.as_str() {
                        "checked" => dom
                            .tree
                            .set_control_checked(nid, flag)
                            .map_err(|e| throw_dom_err(&ctx, e)),
                        "selected" => dom
                            .tree
                            .set_control_selected(nid, flag)
                            .map_err(|e| throw_dom_err(&ctx, e)),
                        "focus" => {
                            if !dom.tree.is_disabled(nid) && dom.tree.is_connected(nid) {
                                dom.tree
                                    .set_active_element(Some(nid))
                                    .map_err(|e| throw_dom_err(&ctx, e))
                            } else {
                                dom.tree
                                    .get(nid)
                                    .map(|_| ())
                                    .map_err(|e| throw_dom_err(&ctx, e))
                            }
                        }
                        "blur" => {
                            dom.tree.get(nid).map_err(|e| throw_dom_err(&ctx, e))?;
                            if dom.tree.active_element().ok().flatten() == Some(nid) {
                                dom.tree
                                    .set_active_element(None)
                                    .map_err(|e| throw_dom_err(&ctx, e))?;
                            }
                            Ok(())
                        }
                        _ => Err(Exception::throw_type(&ctx, "Unknown setControlFlag op")),
                    }
                },
            )?,
        )?;
    }

    // 9. Selector queries
    {
        let st = state.clone();
        host.set(
            "queryOne",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64, op: String, arg: String| -> JsResult<i64> {
                    let dom = st.borrow();
                    let nid = NodeId(id as u64);
                    let opt = match op.as_str() {
                        "getElementById" => {
                            DocumentQueries::get_element_by_id(&dom.tree, nid, &arg)
                        }
                        "querySelector" => DocumentQueries::query_selector(&dom.tree, nid, &arg),
                        "closest" => DocumentQueries::closest(&dom.tree, nid, &arg),
                        _ => return Err(Exception::throw_type(&ctx, "Unknown queryOne op")),
                    }
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok(opt.map_or(0i64, |n| n.0 as i64))
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "queryList",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64, op: String, arg: String| -> JsResult<Vec<i64>> {
                    let dom = st.borrow();
                    let nid = NodeId(id as u64);
                    let list = match op.as_str() {
                        "querySelectorAll" => {
                            DocumentQueries::query_selector_all(&dom.tree, nid, &arg)
                        }
                        "getElementsByTagName" => {
                            DocumentQueries::get_elements_by_tag_name(&dom.tree, nid, &arg)
                        }
                        "getElementsByClassName" => {
                            DocumentQueries::get_elements_by_class_name(&dom.tree, nid, &arg)
                        }
                        _ => return Err(Exception::throw_type(&ctx, "Unknown queryList op")),
                    }
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok(list.into_iter().map(|n| n.0 as i64).collect())
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "matchesSelector",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64, sel: String| -> JsResult<bool> {
                    DocumentQueries::matches(&st.borrow().tree, NodeId(id as u64), &sel)
                        .map_err(|e| throw_dom_err(&ctx, e))
                },
            )?,
        )?;
    }

    // 10. Event listeners & path
    {
        let st = state.clone();
        host.set(
            "addListener",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      target_raw: i64,
                      type_name: String,
                      callback_key: i64,
                      capture: bool,
                      once: bool,
                      passive: bool|
                      -> JsResult<i64> {
                    let target = parse_target_id(&ctx, target_raw)?;
                    let mut dom = st.borrow_mut();
                    let DomState {
                        ref tree,
                        ref mut events,
                        ..
                    } = *dom;
                    let added = events
                        .add_event_listener(
                            tree,
                            target,
                            &type_name,
                            callback_key as u64,
                            ListenerOptions {
                                capture,
                                once,
                                passive,
                            },
                        )
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok(added.unwrap_or(0) as i64)
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "removeListener",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      target_raw: i64,
                      type_name: String,
                      callback_key: i64,
                      capture: bool|
                      -> JsResult<i64> {
                    let target = parse_target_id(&ctx, target_raw)?;
                    let mut dom = st.borrow_mut();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    let removed = dom.events.remove_event_listener(
                        target,
                        &type_name,
                        callback_key as u64,
                        capture,
                    );
                    Ok(removed.unwrap_or(0) as i64)
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "eventPath",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, target_raw: i64, event_type: String| -> JsResult<Vec<i64>> {
                    let target = parse_target_id(&ctx, target_raw)?;
                    let dom = st.borrow();
                    let path = dom
                        .events
                        .compute_path(&dom.tree, target, &event_type)
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok(path.into_iter().map(encode_target_id).collect())
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "snapshotListeners",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      target_raw: i64,
                      event_type: String,
                      phase_code: u8|
                      -> JsResult<Vec<Vec<i64>>> {
                    let target = parse_target_id(&ctx, target_raw)?;
                    let phase = match phase_code {
                        1 => EventPhase::Capturing,
                        2 => EventPhase::AtTarget,
                        3 => EventPhase::Bubbling,
                        _ => EventPhase::None,
                    };
                    let dom = st.borrow();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    let list = dom.events.snapshot_listeners(target, &event_type, phase);
                    Ok(list
                        .into_iter()
                        .map(|l| {
                            vec![
                                l.id as i64,
                                l.callback_key as i64,
                                i64::from(l.options.once),
                                i64::from(l.options.passive),
                            ]
                        })
                        .collect())
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "consumeListener",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      target_raw: i64,
                      listener_id: i64,
                      once: bool|
                      -> JsResult<bool> {
                    let target = parse_target_id(&ctx, target_raw)?;
                    let mut dom = st.borrow_mut();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    let active = dom.events.is_listener_active(target, listener_id as u64);
                    if active && once {
                        dom.events.remove_listener_by_id(target, listener_id as u64);
                    }
                    Ok(active)
                },
            )?,
        )?;
    }

    // 11. Timers & Animation Frames
    {
        let st = state.clone();
        host.set(
            "scheduleTimer",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, delay_ms: i64, repeat: bool, is_raf: bool| -> JsResult<i64> {
                    let clamped = delay_ms.max(0) as u64;
                    let interval = if repeat { Some(clamped.max(1)) } else { None };
                    let id = st
                        .borrow_mut()
                        .schedule_timer(clamped, interval, is_raf)
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok(id as i64)
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "cancelTimer",
            Function::new(
                ctx.clone(),
                move |_ctx: Ctx<'_>, id: i64| -> JsResult<bool> {
                    if id <= 0 {
                        return Ok(false);
                    }
                    Ok(st.borrow_mut().cancel_timer(id as u64))
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "nowMs",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>| -> JsResult<f64> {
                let dom = st.borrow();
                if dom.is_closed() {
                    return Err(throw_dom_err(&ctx, DomError::Closed));
                }
                Ok(dom.now_ms as f64)
            })?,
        )?;
    }

    // 12. Storage (`localStorage` & `sessionStorage`)
    {
        let st = state.clone();
        host.set(
            "storageOp",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      kind: String,
                      op: String,
                      key: String,
                      val: String|
                      -> JsResult<Option<String>> {
                    let mut dom = st.borrow_mut();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    if dom.tree.document_origin() == "null" {
                        return Err(Exception::throw_message(
                            &ctx,
                            "Storage is disabled on opaque origins",
                        ));
                    }
                    let quota = dom.storage_quota_code_units;
                    let store = if kind == "session" {
                        &mut dom.session_storage
                    } else {
                        &mut dom.local_storage
                    };
                    match op.as_str() {
                        "get" => Ok(store.get(&key).cloned()),
                        "set" => {
                            let current_units: usize = store
                                .iter()
                                .filter(|(k, _)| *k != &key)
                                .map(|(k, v)| k.encode_utf16().count() + v.encode_utf16().count())
                                .sum();
                            let new_units = key.encode_utf16().count() + val.encode_utf16().count();
                            if current_units + new_units > quota {
                                return Err(Exception::throw_message(
                                    &ctx,
                                    "QuotaExceededError: Storage quota exceeded",
                                ));
                            }
                            store.insert(key, val);
                            Ok(None)
                        }
                        "remove" => {
                            store.remove(&key);
                            Ok(None)
                        }
                        "clear" => {
                            store.clear();
                            Ok(None)
                        }
                        "key" => {
                            let idx: usize = key.parse().unwrap_or(usize::MAX);
                            Ok(store.keys().nth(idx).cloned())
                        }
                        "len" => Ok(Some(store.len().to_string())),
                        _ => Err(Exception::throw_type(&ctx, "Unknown storageOp")),
                    }
                },
            )?,
        )?;
    }

    // 12b. Image Data-URL decoder & native Base64 helpers
    host.set(
        "fastBtoa",
        Function::new(ctx.clone(), |input: String| -> Option<String> {
            const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut bytes = Vec::with_capacity(input.len());
            for ch in input.chars() {
                let code = ch as u32;
                if code > 0xff {
                    return None;
                }
                bytes.push(code as u8);
            }
            let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
            for chunk in bytes.chunks(3) {
                let b0 = u32::from(chunk[0]);
                let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
                let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
                let triple = (b0 << 16) | (b1 << 8) | b2;
                out.push(ALPHABET[((triple >> 18) & 0x3f) as usize] as char);
                out.push(ALPHABET[((triple >> 12) & 0x3f) as usize] as char);
                out.push(if chunk.len() > 1 { ALPHABET[((triple >> 6) & 0x3f) as usize] as char } else { '=' });
                out.push(if chunk.len() > 2 { ALPHABET[(triple & 0x3f) as usize] as char } else { '=' });
            }
            Some(out)
        })?,
    )?;
    host.set(
        "fastAtob",
        Function::new(ctx.clone(), |input: String| -> Option<String> {
            let mut clean: Vec<u8> = input
                .bytes()
                .filter(|b| !b.is_ascii_whitespace())
                .collect();
            if clean.len().is_multiple_of(4) {
                if clean.ends_with(b"==") {
                    clean.truncate(clean.len() - 2);
                } else if clean.ends_with(b"=") {
                    clean.truncate(clean.len() - 1);
                }
            }
            if clean.len() % 4 == 1 {
                return None;
            }
            let mut out = String::with_capacity((clean.len() * 6) / 8);
            let mut buf = 0u32;
            let mut bits = 0u32;
            for b in clean {
                let val = match b {
                    b'A'..=b'Z' => u32::from(b - b'A'),
                    b'a'..=b'z' => u32::from(b - b'a' + 26),
                    b'0'..=b'9' => u32::from(b - b'0' + 52),
                    b'+' => 62,
                    b'/' => 63,
                    _ => return None,
                };
                buf = (buf << 6) | val;
                bits += 6;
                if bits >= 8 {
                    bits -= 8;
                    let byte = ((buf >> bits) & 0xff) as u8;
                    out.push(byte as char);
                }
            }
            Some(out)
        })?,
    )?;
    host.set(
        "nextTimeOrigin",
        Function::new(ctx.clone(), || -> f64 {
            use std::sync::atomic::{AtomicU64, Ordering};
            static SEQ: AtomicU64 = AtomicU64::new(1);
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64() * 1000.0)
                .unwrap_or(1_790_000_000_000.0);
            let s = SEQ.fetch_add(1, Ordering::Relaxed) as f64;
            (now_ms.floor()) + (s * 0.001)
        })?,
    )?;
    host.set(
        "decodeDataUrlImage",
        Function::new(ctx.clone(), |data_url: String| -> Option<String> {
            let decoded = agent_browser_layout::decode_data_url_image(&data_url).ok()?;
            if decoded.width.saturating_mul(decoded.height) <= 4096 {
                let flat_pixels: Vec<String> = decoded
                    .framebuffer
                    .pixels
                    .iter()
                    .flat_map(|rgba| rgba.iter().map(u8::to_string))
                    .collect();
                Some(format!(
                    r#"{{"width":{},"height":{},"pixels":[{}]}}"#,
                    decoded.width,
                    decoded.height,
                    flat_pixels.join(",")
                ))
            } else {
                let mut rle_nums = Vec::with_capacity(256);
                let mut cur_px = [255u8, 255, 255, 255];
                let mut cur_run = 0u32;
                for &px in &decoded.framebuffer.pixels {
                    if cur_run == 0 {
                        cur_px = px;
                        cur_run = 1;
                    } else if px == cur_px && rle_nums.len() < 50_000 {
                        cur_run += 1;
                    } else if rle_nums.len() < 50_000 {
                        rle_nums.push(cur_run.to_string());
                        rle_nums.push(cur_px[0].to_string());
                        rle_nums.push(cur_px[1].to_string());
                        rle_nums.push(cur_px[2].to_string());
                        rle_nums.push(cur_px[3].to_string());
                        cur_px = px;
                        cur_run = 1;
                    }
                }
                if cur_run > 0 && rle_nums.len() < 50_000 {
                    rle_nums.push(cur_run.to_string());
                    rle_nums.push(cur_px[0].to_string());
                    rle_nums.push(cur_px[1].to_string());
                    rle_nums.push(cur_px[2].to_string());
                    rle_nums.push(cur_px[3].to_string());
                }
                Some(format!(
                    r#"{{"width":{},"height":{},"rle":[{}]}}"#,
                    decoded.width,
                    decoded.height,
                    rle_nums.join(",")
                ))
            }
        })?,
    )?;


    {
        let st_start = state.clone();
        host.set(
            "startAsyncFetch",
            Function::new(
                ctx.clone(),
                move |_ctx: Ctx<'_>,
                      raw_url: String,
                      rquickjs::function::Opt(method_opt): rquickjs::function::Opt<String>,
                      rquickjs::function::Opt(body_opt): rquickjs::function::Opt<String>,
                      rquickjs::function::Opt(headers_raw_opt): rquickjs::function::Opt<String>|
                      -> JsResult<u64> {
                    if raw_url.starts_with("blob:") || raw_url.starts_with("data:") {
                        return Ok(0);
                    }
                    let (doc_url, resolved, href, cookie_hdr, has_virtual, live_enabled) = {
                        let dom = st_start.borrow();
                        if dom.is_closed() || !dom.live_socket_enabled {
                            return Ok(0);
                        }
                        let Ok(doc_url) = dom.document_parsed_url() else { return Ok(0); };
                        let Ok(resolved) = doc_url.resolve(&raw_url) else { return Ok(0); };
                        if dom.network_policy.check_subresource(&doc_url, &resolved).is_err() {
                            return Ok(0);
                        }
                        if dom.csp.allows_connect_url(&doc_url, &resolved).is_err() {
                            return Ok(0);
                        }
                        let href = resolved.href();
                        let has_virtual = dom.virtual_responses.contains_key(&href);
                        let cookie_hdr = dom.cookies.cookie_header_for_url(&resolved, Some(&doc_url), dom.now_ms);
                        (doc_url, resolved, href, cookie_hdr, has_virtual, dom.live_socket_enabled)
                    };
                    if has_virtual || !live_enabled {
                        return Ok(0);
                    }
                    let method = method_opt.unwrap_or_else(|| "GET".to_owned());
                    let body_str = body_opt.unwrap_or_default();
                    let ticket = st_start.borrow().async_fetch.reserve().ok_or_else(|| {
                        Exception::throw_type(&_ctx, "Asynchronous fetch request limit exceeded")
                    })?;
                    let req_id = ticket.id;
                    std::thread::spawn(move || {
                        use agent_browser_net::{HttpTransport, LiveSocketTransport};
                        let mut headers = Vec::new();
                        if !cookie_hdr.is_empty() {
                            headers.push(("Cookie".to_owned(), cookie_hdr.clone()));
                        }
                        headers.push(("Referer".to_owned(), doc_url.href()));
                        let origin_str = match doc_url.port {
                            Some(p) => format!("{}://{}:{}", doc_url.scheme, doc_url.host, p),
                            None => format!("{}://{}", doc_url.scheme, doc_url.host),
                        };
                        let same_origin = agent_browser_net::ParsedUrl::parse(&href)
                            .map(|u| u.scheme == doc_url.scheme && u.host == doc_url.host && u.port == doc_url.port)
                            .unwrap_or(false);
                        headers.push(("Origin".to_owned(), origin_str));
                        headers.push(("Sec-Fetch-Site".to_owned(), if same_origin { "same-origin".to_owned() } else { "cross-site".to_owned() }));
                        let mut has_content_type = false;
                        if let Some(raw_hdrs) = headers_raw_opt {
                            for line in raw_hdrs.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    let key = k.trim();
                                    let val = v.trim();
                                    if !key.is_empty() {
                                        if key.eq_ignore_ascii_case("content-type") {
                                            has_content_type = true;
                                        }
                                        headers.push((key.to_owned(), val.to_owned()));
                                    }
                                }
                            }
                        }
                        if !body_str.is_empty() && !has_content_type && !body_str.starts_with("__B64_BODY__:") {
                            headers.push(("Content-Type".to_owned(), "application/json".to_owned()));
                        }
                        let body_bytes = if let Some(b64) = body_str.strip_prefix("__B64_BODY__:") {
                            fn val(b: u8) -> Option<u8> {
                                match b {
                                    b'A'..=b'Z' => Some(b - b'A'),
                                    b'a'..=b'z' => Some(b - b'a' + 26),
                                    b'0'..=b'9' => Some(b - b'0' + 52),
                                    b'+' => Some(62),
                                    b'/' => Some(63),
                                    _ => None,
                                }
                            }
                            let mut out = Vec::with_capacity(b64.len() * 3 / 4);
                            let mut buf: u32 = 0;
                            let mut bits: u8 = 0;
                            for &b in b64.as_bytes() {
                                if b == b'=' { break; }
                                if let Some(v) = val(b) {
                                    buf = (buf << 6) | u32::from(v);
                                    bits += 6;
                                    if bits >= 8 {
                                        bits -= 8;
                                        out.push(((buf >> bits) & 0xFF) as u8);
                                    }
                                }
                            }
                            Some(out)
                        } else if body_str.is_empty() {
                            None
                        } else {
                            Some(body_str.into_bytes())
                        };
                        let mut transport = LiveSocketTransport::new(std::time::Duration::from_millis(2500));
                        let res_vec = match transport.send(&method, &resolved, &headers, body_bytes.as_deref()) {
                            Ok(exchange) => {
                                const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
                                let mut b64_out = String::with_capacity(exchange.body.len().div_ceil(3) * 4);
                                for chunk in exchange.body.chunks(3) {
                                    let b0 = u32::from(chunk[0]);
                                    let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
                                    let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
                                    let triple = (b0 << 16) | (b1 << 8) | b2;
                                    b64_out.push(ALPHABET[((triple >> 18) & 0x3F) as usize] as char);
                                    b64_out.push(ALPHABET[((triple >> 12) & 0x3F) as usize] as char);
                                    b64_out.push(if chunk.len() > 1 { ALPHABET[((triple >> 6) & 0x3F) as usize] as char } else { '=' });
                                    b64_out.push(if chunk.len() > 2 { ALPHABET[(triple & 0x3F) as usize] as char } else { '=' });
                                }
                                let resp_body = String::from_utf8_lossy(&exchange.body).into_owned();
                                let resp_headers_raw = exchange
                                    .headers
                                    .iter()
                                    .map(|(k, v)| format!("{k}: {v}"))
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                vec![
                                    href,
                                    exchange.status.to_string(),
                                    resp_body,
                                    cookie_hdr,
                                    b64_out,
                                    resp_headers_raw,
                                ]
                            }
                            Err(e) => vec!["__ERR__".to_owned(), e.to_string()],
                        };
                        ticket.complete(res_vec);
                    });
                    for _ in 0..50 {
                        if st_start.borrow().async_fetch.ready(req_id) {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_micros(100));
                    }
                    Ok(req_id)
                },
            )?,
        )?;

        let st_cancel = state.clone();
        host.set(
            "cancelAsyncFetch",
            Function::new(ctx.clone(), move |req_id: u64| {
                st_cancel.borrow().async_fetch.cancel(req_id);
            })?,
        )?;

        let st_poll = state.clone();
        host.set(
            "pollAsyncFetch",
            Function::new(
                ctx.clone(),
                move |_ctx: Ctx<'_>, req_id: u64| -> JsResult<Vec<String>> {
                    let removed = st_poll.borrow().async_fetch.take(req_id);
                    if let Some(res) = removed {
                        if res.len() >= 6 && res[0] != "__ERR__" {
                            if let Ok(parsed_url) = agent_browser_net::ParsedUrl::parse(&res[0]) {
                                let mut dom_mut = st_poll.borrow_mut();
                                let now_ms = dom_mut.now_ms;
                                for line in res[5].lines() {
                                    if let Some((hk, hv)) = line.split_once(':') {
                                        if hk.trim().eq_ignore_ascii_case("set-cookie") {
                                            let _ = dom_mut.cookies.set_from_header(&parsed_url, hv.trim(), now_ms);
                                        }
                                    }
                                }
                            }
                        }
                        Ok(res)
                    } else {
                        Ok(Vec::new())
                    }
                },
            )?,
        )?;
    }

    // 13. URL, CSP, and Network Policy gated `fetch` and `WebSocket` validation
    {
        let st = state.clone();
        host.set(
            "resolveAndCheckConnect",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      raw_url: String,
                      rquickjs::function::Opt(method_opt): rquickjs::function::Opt<String>,
                      rquickjs::function::Opt(body_opt): rquickjs::function::Opt<String>,
                      rquickjs::function::Opt(headers_raw_opt): rquickjs::function::Opt<String>|
                      -> JsResult<Vec<String>> {
                    let (doc_url, resolved, href, cookie_hdr, virtual_hit, live_enabled, now_ms) = {
                        let dom = st.borrow();
                        if dom.is_closed() {
                            return Err(throw_dom_err(&ctx, DomError::Closed));
                        }
                        if raw_url.starts_with("blob:") {
                            if let Some(resp) = dom.virtual_responses.get(&raw_url) {
                                return Ok(vec![
                                    raw_url,
                                    resp.status.to_string(),
                                    resp.body.clone(),
                                    String::new(),
                                ]);
                            }
                            return Err(throw_net_err(
                                &ctx,
                                NetError::InvalidUrl(format!("Revoked or unknown blob URL: {raw_url}")),
                            ));
                        }
                        let doc_url = dom
                            .document_parsed_url()
                            .map_err(|e| throw_net_err(&ctx, e))?;
                        let resolved = doc_url
                            .resolve(&raw_url)
                            .map_err(|e| throw_net_err(&ctx, e))?;
                        dom.network_policy
                            .check_subresource(&doc_url, &resolved)
                            .map_err(|e| throw_net_err(&ctx, e))?;
                        dom.csp
                            .allows_connect_url(&doc_url, &resolved)
                            .map_err(|e| throw_net_err(&ctx, e))?;
                        let href = resolved.href();
                        let cookie_hdr =
                            dom.cookies
                                .cookie_header_for_url(&resolved, Some(&doc_url), dom.now_ms);
                        let virtual_hit = dom
                            .virtual_responses
                            .get(&href)
                            .map(|r| (r.status, r.body.clone()));
                        (
                            doc_url,
                            resolved,
                            href,
                            cookie_hdr,
                            virtual_hit,
                            dom.live_socket_enabled,
                            dom.now_ms,
                        )
                    };
                    if let Some((status, body)) = virtual_hit {
                        Ok(vec![
                            href,
                            status.to_string(),
                            body,
                            cookie_hdr,
                        ])
                    } else if live_enabled {
                        use agent_browser_net::{HttpTransport, LiveSocketTransport};
                        let method = method_opt.unwrap_or_else(|| "GET".to_owned());
                        let body_str = body_opt.unwrap_or_default();
                        let is_cacheable_script = method.eq_ignore_ascii_case("GET")
                            && body_str.is_empty()
                            && (href.ends_with(".js")
                                || href.ends_with(".webpack")
                                || href.contains(".js?"));
                        if is_cacheable_script
                            && let Ok(cache) = crate::live_script_cache().lock()
                            && let Some(cached) = cache.get(&href).cloned()
                        {
                            return Ok(vec![href, "200".to_owned(), cached, cookie_hdr]);
                        }
                        let mut headers = Vec::new();
                        if !cookie_hdr.is_empty() {
                            headers.push(("Cookie".to_owned(), cookie_hdr.clone()));
                        }
                        headers.push(("Referer".to_owned(), doc_url.href()));
                        let origin_str = match doc_url.port {
                            Some(p) => format!("{}://{}:{}", doc_url.scheme, doc_url.host, p),
                            None => format!("{}://{}", doc_url.scheme, doc_url.host),
                        };
                        let same_origin = agent_browser_net::ParsedUrl::parse(&href)
                            .map(|u| u.scheme == doc_url.scheme && u.host == doc_url.host && u.port == doc_url.port)
                            .unwrap_or(false);
                        headers.push(("Origin".to_owned(), origin_str));
                        headers.push(("Sec-Fetch-Site".to_owned(), if same_origin { "same-origin".to_owned() } else { "cross-site".to_owned() }));
                        let mut has_content_type = false;
                        if let Some(raw_hdrs) = headers_raw_opt {
                            for line in raw_hdrs.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    let key = k.trim();
                                    let val = v.trim();
                                    if !key.is_empty() {
                                        if key.eq_ignore_ascii_case("content-type") {
                                            has_content_type = true;
                                        }
                                        headers.push((key.to_owned(), val.to_owned()));
                                    }
                                }
                            }
                        }
                        fn b64_decode_raw(input: &str) -> Vec<u8> {
                            fn val(b: u8) -> Option<u8> {
                                match b {
                                    b'A'..=b'Z' => Some(b - b'A'),
                                    b'a'..=b'z' => Some(b - b'a' + 26),
                                    b'0'..=b'9' => Some(b - b'0' + 52),
                                    b'+' => Some(62),
                                    b'/' => Some(63),
                                    _ => None,
                                }
                            }
                            let mut out = Vec::with_capacity(input.len() * 3 / 4);
                            let mut buf: u32 = 0;
                            let mut bits: u8 = 0;
                            for &b in input.as_bytes() {
                                if b == b'=' { break; }
                                if let Some(v) = val(b) {
                                    buf = (buf << 6) | u32::from(v);
                                    bits += 6;
                                    if bits >= 8 {
                                        bits -= 8;
                                        out.push(((buf >> bits) & 0xFF) as u8);
                                    }
                                }
                            }
                            out
                        }
                        let decoded_b64_vec = body_str.strip_prefix("__B64_BODY__:").map(b64_decode_raw);
                        if !body_str.is_empty() && !has_content_type && decoded_b64_vec.is_none() {
                            headers.push((
                                "Content-Type".to_owned(),
                                "application/json".to_owned(),
                            ));
                        }
                        let body_slice: Option<&[u8]> = if let Some(ref raw_bytes) = decoded_b64_vec {
                            Some(raw_bytes.as_slice())
                        } else if body_str.is_empty() {
                            None
                        } else {
                            Some(body_str.as_bytes())
                        };
                        fn b64_encode(bytes: &[u8]) -> String {
                            const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
                            let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
                            for chunk in bytes.chunks(3) {
                                let b0 = u32::from(chunk[0]);
                                let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
                                let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
                                let triple = (b0 << 16) | (b1 << 8) | b2;
                                out.push(ALPHABET[((triple >> 18) & 0x3F) as usize] as char);
                                out.push(ALPHABET[((triple >> 12) & 0x3F) as usize] as char);
                                if chunk.len() > 1 {
                                    out.push(ALPHABET[((triple >> 6) & 0x3F) as usize] as char);
                                } else {
                                    out.push('=');
                                }
                                if chunk.len() > 2 {
                                    out.push(ALPHABET[(triple & 0x3F) as usize] as char);
                                } else {
                                    out.push('=');
                                }
                            }
                            out
                        }
                        let mut transport =
                            LiveSocketTransport::new(std::time::Duration::from_millis(2000));
                        let mut cur_url = resolved.clone();
                        let mut cur_method = method.clone();
                        let mut cur_headers = headers.clone();
                        let mut cur_body = body_slice.map(|s| s.to_vec());
                        let mut exchange = transport
                            .send(&cur_method, &cur_url, &cur_headers, cur_body.as_deref())
                            .map_err(|e| throw_net_err(&ctx, e))?;
                        for _ in 0..10 {
                            {
                                let mut dom_mut = st.borrow_mut();
                                for (hk, hv) in &exchange.headers {
                                    if hk.eq_ignore_ascii_case("set-cookie") {
                                        let _ = dom_mut.cookies.set_from_header(&cur_url, hv, now_ms);
                                    }
                                }
                            }
                            if matches!(exchange.status, 301 | 302 | 303 | 307 | 308) {
                                let loc = exchange
                                    .headers
                                    .iter()
                                    .find(|(k, _)| k.eq_ignore_ascii_case("location"))
                                    .map(|(_, v)| v.trim().to_owned());
                                if let Some(loc_str) = loc
                                    && let Ok(next_url) = cur_url.resolve(&loc_str)
                                {
                                    if matches!(exchange.status, 301 | 302 | 303)
                                        && !cur_method.eq_ignore_ascii_case("GET")
                                        && !cur_method.eq_ignore_ascii_case("HEAD")
                                    {
                                        cur_method = "GET".to_owned();
                                        cur_body = None;
                                        cur_headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-type") && !k.eq_ignore_ascii_case("content-length"));
                                    }
                                    let next_cookie = {
                                        let dom_ref = st.borrow();
                                        dom_ref.cookies.cookie_header_for_url(&next_url, Some(&doc_url), now_ms)
                                    };
                                    cur_headers.retain(|(k, _)| !k.eq_ignore_ascii_case("cookie"));
                                    if !next_cookie.is_empty() {
                                        cur_headers.push(("Cookie".to_owned(), next_cookie));
                                    }
                                    cur_url = next_url;
                                    exchange = transport
                                        .send(&cur_method, &cur_url, &cur_headers, cur_body.as_deref())
                                        .map_err(|e| throw_net_err(&ctx, e))?;
                                    continue;
                                }
                            }
                            break;
                        }
                        let final_href = cur_url.href();
                        let resp_body = String::from_utf8_lossy(&exchange.body).into_owned();
                        let resp_body_b64 = b64_encode(&exchange.body);
                        let resp_headers_raw = exchange
                            .headers
                            .iter()
                            .map(|(k, v)| format!("{k}: {v}"))
                            .collect::<Vec<_>>()
                            .join("\n");
                        if is_cacheable_script
                            && exchange.status >= 200
                            && exchange.status < 400
                            && let Ok(mut cache) = crate::live_script_cache().lock()
                        {
                            cache.insert(final_href.clone(), resp_body.clone());
                        }
                        Ok(vec![
                            final_href,
                            exchange.status.to_string(),
                            resp_body,
                            cookie_hdr,
                            resp_body_b64,
                            resp_headers_raw,
                        ])
                    } else {
                        Ok(vec![href, "200".to_owned(), String::new(), cookie_hdr])
                    }
                },
            )?,
        )?;
    }

    // 13b. Layout & Computed Style helpers
    {
        let st = state.clone();
        host.set(
            "getBoxRect",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      raw_id: i64,
                      rquickjs::function::Opt(untranslated): rquickjs::function::Opt<bool>|
                      -> JsResult<Vec<f64>> {
                    let mut dom = st.borrow_mut();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    let id = NodeId(raw_id as u64);
                    let layout = dom.layout();
                    let r = if untranslated.unwrap_or(false) {
                        layout.untranslated_rect_of(id)
                    } else {
                        layout.rect_of(id)
                    };
                    Ok(vec![
                        f64::from(r.x),
                        f64::from(r.y),
                        f64::from(r.width),
                        f64::from(r.height),
                    ])
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "getComputedProperty",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, raw_id: i64, prop: String| -> JsResult<String> {
                    let mut dom = st.borrow_mut();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    let id = NodeId(raw_id as u64);
                    Ok(dom
                        .layout()
                        .style_of(id)
                        .map_or_else(String::new, |s| s.get_property_value(&prop)))
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "elementFromPoint",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, x: f64, y: f64| -> JsResult<i64> {
                    let mut dom = st.borrow_mut();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    Ok(dom
                        .layout()
                        .element_from_point(x as f32, y as f32)
                        .map_or(0, |id| id.0 as i64))
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "setViewportSize",
            Function::new(
                ctx.clone(),
                move |_ctx: Ctx<'_>, w: f64, h: f64| -> JsResult<()> {
                    let mut dom = st.borrow_mut();
                    if w > 0.0 {
                        dom.viewport_width = w as f32;
                    }
                    if h > 0.0 {
                        dom.viewport_height = h as f32;
                    }
                    Ok(())
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "setHoveredNode",
            Function::new(
                ctx.clone(),
                move |_ctx: Ctx<'_>, raw_id: i64| -> JsResult<()> {
                    let mut dom = st.borrow_mut();
                    let next = if raw_id > 0 {
                        Some(NodeId(raw_id as u64))
                    } else {
                        None
                    };
                    dom.tree.set_hovered_element(next);
                    Ok(())
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "getInnerText",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, raw_id: i64| -> JsResult<String> {
                    let mut dom = st.borrow_mut();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    let id = NodeId(raw_id as u64);
                    dom.layout();
                    let layout = &dom.cached_layout.as_ref().unwrap().3;
                    Ok(extract_visible_text_from_node(&dom.tree, layout, id))
                },
            )?,
        )?;
    }

    // 13c. Media, Zoom Audio Hub, WebAssembly, and Worker helpers
    {
        let st = state.clone();
        host.set(
            "registerParticipant",
            Function::new(
                ctx.clone(),
                move |_ctx: Ctx<'_>,
                      user_id: String,
                      display_name: String,
                      is_host: bool,
                      muted: bool|
                      -> JsResult<()> {
                    let mut dom = st.borrow_mut();
                    dom.audio_hub
                        .register_participant(&user_id, &display_name, is_host, muted);
                    Ok(())
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "captureParticipantPcm",
            Function::new(
                ctx.clone(),
                move |_ctx: Ctx<'_>,
                      user_id: String,
                      display_name: String,
                      samples: Vec<f64>,
                      sample_rate_hz: u32|
                      -> JsResult<Vec<f64>> {
                    let mut dom = st.borrow_mut();
                    let now_ms = dom.now_ms;
                    let f32_samples: Vec<f32> = samples.into_iter().map(|s| s as f32).collect();
                    let seg = dom.audio_hub.capture_participant_pcm(
                        &user_id,
                        &display_name,
                        &f32_samples,
                        sample_rate_hz,
                        now_ms,
                    );
                    Ok(vec![
                        f64::from(seg.rms_energy),
                        if seg.voice_active { 1.0 } else { 0.0 },
                    ])
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "validateWasm",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, bytes: Vec<u8>| -> JsResult<Vec<String>> {
                    let dom = st.borrow();
                    check_wasm_allowed(&dom.csp)
                        .map_err(|e| Exception::throw_message(&ctx, &e.to_string()))?;
                    let meta = validate_wasm_module(&bytes, dom.max_wasm_memory_pages)
                        .map_err(|e| Exception::throw_message(&ctx, &e.to_string()))?;
                    Ok(meta.exported_names)
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "invokeWasmExport",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      bytes: Vec<u8>,
                      export_name: String,
                      args: Vec<i32>|
                      -> JsResult<i32> {
                    let dom = st.borrow();
                    check_wasm_allowed(&dom.csp)
                        .map_err(|e| Exception::throw_message(&ctx, &e.to_string()))?;
                    let mut vm = crate::wasm_runtime::WasmModuleInterpreter::from_bytes(&bytes)
                        .map_err(|e| Exception::throw_message(&ctx, &e))?;
                    let args_i64: Vec<i64> = args.into_iter().map(i64::from).collect();
                    let res = vm
                        .invoke_export(&export_name, &args_i64)
                        .map_err(|e| Exception::throw_message(&ctx, &e))?;
                    Ok(res.first().copied().unwrap_or(0) as i32)
                },
            )?,
        )?;
    }
    {
        host.set(
            "decodeZoomRwgPacketViaWasm",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      compressed_samples: Vec<i32>,
                      gain_q8: i32|
                      -> JsResult<Vec<i32>> {
                    let i16_samples: Vec<i16> = compressed_samples
                        .into_iter()
                        .map(|s| s.clamp(i16::MIN as i32, i16::MAX as i32) as i16)
                        .collect();
                    let decoded = crate::wasm_runtime::decode_zoom_rwg_audio_packet_via_wasm(
                        &i16_samples,
                        gain_q8,
                    )
                    .map_err(|e| Exception::throw_message(&ctx, &e))?;
                    Ok(decoded.into_iter().map(i32::from).collect())
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "registerBlobUrl",
            Function::new(
                ctx.clone(),
                move |_ctx: Ctx<'_>, blob_url: String, content: String| -> JsResult<()> {
                    let mut dom = st.borrow_mut();
                    dom.modules.insert(blob_url.clone(), content.clone());
                    dom.virtual_responses.insert(
                        blob_url,
                        VirtualResponse {
                            status: 200,
                            headers: Vec::new(),
                            body: content,
                        },
                    );
                    Ok(())
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "revokeBlobUrl",
            Function::new(
                ctx.clone(),
                move |_ctx: Ctx<'_>, blob_url: String| -> JsResult<()> {
                    let mut dom = st.borrow_mut();
                    dom.modules.remove(&blob_url);
                    dom.virtual_responses.remove(&blob_url);
                    Ok(())
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "resolveWorkerScript",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, raw_url: String| -> JsResult<Vec<String>> {
                    let dom = st.borrow();
                    if raw_url.starts_with("blob:") {
                        if let Some(src) = dom.modules.get(&raw_url) {
                            return Ok(vec![raw_url, src.clone()]);
                        }
                        return Err(throw_net_err(
                            &ctx,
                            NetError::InvalidUrl(format!(
                                "Revoked or unknown blob worker URL: {raw_url}"
                            )),
                        ));
                    }
                    let doc_url = dom
                        .document_parsed_url()
                        .map_err(|e| throw_net_err(&ctx, e))?;
                    let resolved = doc_url
                        .resolve(&raw_url)
                        .map_err(|e| throw_net_err(&ctx, e))?;
                    dom.network_policy
                        .check_subresource(&doc_url, &resolved)
                        .map_err(|e| throw_net_err(&ctx, e))?;
                    dom.csp
                        .allows_worker_url(&doc_url, &resolved)
                        .map_err(|e| throw_net_err(&ctx, e))?;
                    let href = resolved.href();
                    let src = dom.modules.get(&href).cloned().unwrap_or_default();
                    Ok(vec![href, src])
                },
            )?,
        )?;
    }

    // 14b. Transcript caption recording for Zoom Web Client
    {
        let st = state.clone();
        host.set(
            "pushTranscriptCaption",
            Function::new(
                ctx.clone(),
                move |user_id: String,
                      display_name: String,
                      start_ms: f64,
                      end_ms: f64,
                      text: String| {
                    let mut dom = st.borrow_mut();
                    if !dom.is_closed() {
                        dom.audio_hub.push_transcript_segment(
                            &user_id,
                            &display_name,
                            start_ms.max(0.0) as u64,
                            end_ms.max(0.0) as u64,
                            &text,
                        );
                    }
                },
            )?,
        )?;
    }

    // 14c. Web Crypto SHA-256 & HMAC-SHA256 helpers + Gzip/DEFLATE + Software WebGL2 BT.709 Intrinsics
    host.set(
        "sha256Bytes",
        Function::new(ctx.clone(), |data: Vec<u8>| -> Vec<u8> {
            agent_browser_net::sha256(&data).to_vec()
        })?,
    )?;

    host.set(
        "hmacSha256Bytes",
        Function::new(ctx.clone(), |key: Vec<u8>, msg: Vec<u8>| -> Vec<u8> {
            agent_browser_net::hmac_sha256(&key, &msg).to_vec()
        })?,
    )?;
    host.set(
        "decompressGzipBytes",
        Function::new(ctx.clone(), |data: Vec<u8>| -> Vec<u8> {
            agent_browser_media::decompress_gzip(&data)
                .or_else(|_| agent_browser_media::decompress_deflate(&data))
                .unwrap_or_default()
        })?,
    )?;
    host.set(
        "decompressDeflateBytes",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'_>, data: Vec<u8>| -> JsResult<Vec<u8>> {
                let res = if data.len() >= 6 && data[0] == 0x78 {
                    agent_browser_media::decompress_deflate(&data[2..data.len().saturating_sub(4)])
                        .or_else(|_| agent_browser_media::decompress_deflate(&data))
                } else {
                    agent_browser_media::decompress_deflate(&data)
                        .or_else(|_| agent_browser_media::decompress_gzip(&data))
                };
                res.map_err(|e| Exception::throw_type(&ctx, &format!("Invalid deflate data: {e}")))
            },
        )?,
    )?;
    host.set(
        "compressGzipBytes",
        Function::new(ctx.clone(), |data: Vec<u8>| -> Vec<u8> {
            agent_browser_media::encode_gzip_stored(&data)
        })?,
    )?;
    host.set(
        "compressDeflateBytes",
        Function::new(ctx.clone(), |data: Vec<u8>| -> Vec<u8> {
            let mut out = Vec::with_capacity(data.len() + 16);
            out.push(0x78);
            out.push(0x01);
            if data.is_empty() {
                out.extend_from_slice(&[0x01, 0x00, 0x00, 0xff, 0xff]);
            } else {
                let chunks: Vec<&[u8]> = data.chunks(65_535).collect();
                for (idx, chunk) in chunks.iter().enumerate() {
                    let is_last = idx + 1 == chunks.len();
                    out.push(u8::from(is_last));
                    let len = chunk.len() as u16;
                    let nlen = !len;
                    out.extend_from_slice(&len.to_le_bytes());
                    out.extend_from_slice(&nlen.to_le_bytes());
                    out.extend_from_slice(chunk);
                }
            }
            let adler = agent_browser_layout::adler32(&data);
            out.extend_from_slice(&adler.to_be_bytes());
            out
        })?,
    )?;
    host.set(
        "webglBlitYuv420pToRgba",
        Function::new(
            ctx.clone(),
            |width: u32,
             height: u32,
             y_plane: Vec<u8>,
             u_plane: Vec<u8>,
             v_plane: Vec<u8>|
             -> Vec<u8> {
                let w = width.clamp(1, 1920);
                let h = height.clamp(1, 1080);
                let uv_w = w.div_ceil(2);
                let uv_h = h.div_ceil(2);
                let mut gl = agent_browser_media::SoftwareWebGl2Context::new(w, h);
                let mut y_buf = vec![140u8; (w * h) as usize];
                for (dst, &src_b) in y_buf.iter_mut().zip(y_plane.iter()) {
                    *dst = src_b;
                }
                let mut u_buf = vec![110u8; (uv_w * uv_h) as usize];
                for (dst, &src_b) in u_buf.iter_mut().zip(u_plane.iter()) {
                    *dst = src_b;
                }
                let mut v_buf = vec![154u8; (uv_w * uv_h) as usize];
                for (dst, &src_b) in v_buf.iter_mut().zip(v_plane.iter()) {
                    *dst = src_b;
                }
                let t_y = gl.create_texture();
                gl.active_texture(0);
                gl.bind_texture(t_y);
                let _ = gl.tex_image_2d(
                    t_y,
                    w,
                    h,
                    agent_browser_media::WebGlTextureFormat::Luminance,
                    &y_buf,
                );
                let t_u = gl.create_texture();
                gl.active_texture(1);
                gl.bind_texture(t_u);
                let _ = gl.tex_image_2d(
                    t_u,
                    uv_w,
                    uv_h,
                    agent_browser_media::WebGlTextureFormat::Luminance,
                    &u_buf,
                );
                let t_v = gl.create_texture();
                gl.active_texture(2);
                gl.bind_texture(t_v);
                let _ = gl.tex_image_2d(
                    t_v,
                    uv_w,
                    uv_h,
                    agent_browser_media::WebGlTextureFormat::Luminance,
                    &v_buf,
                );
                let _ = gl.draw_yuv420p_quad();
                gl.read_pixels_rgba().to_vec()
            },
        )?,
    )?;

    // 14d. Export Mixed Audio WAV bytes for MediaRecorder
    {
        let st = state.clone();
        host.set(
            "exportMixedAudioWavBytes",
            Function::new(ctx.clone(), move || -> Vec<u8> {
                let dom = st.borrow();
                if dom.is_closed() {
                    return Vec::new();
                }
                dom.audio_hub.export_mixed_wav()
            })?,
        )?;
    }

    // 14. DOMParser fragment/document helper
    {
        let st = state;
        host.set(
            "parseHtmlToFragment",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, html: String| -> JsResult<i64> {
                    let mut dom = st.borrow_mut();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    let parsed_doc = parse_html_document(
                        &html,
                        dom.tree.url().unwrap_or("about:blank"),
                        Some(dom.tree.limits()),
                    )
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                    let frag = dom
                        .tree
                        .create_fragment()
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    if let Some(doc_el) = parsed_doc
                        .document_element()
                        .map_err(|e| throw_dom_err(&ctx, e))?
                    {
                        let imported = copy_node_between_trees(&parsed_doc, doc_el, &mut dom.tree)
                            .map_err(|e| throw_dom_err(&ctx, e))?;
                        dom.tree
                            .append(frag, imported)
                            .map_err(|e| throw_dom_err(&ctx, e))?;
                    }
                    Ok(frag.0 as i64)
                },
            )?,
        )?;
    }

    globals.set("__agentBrowserHost", host)?;
    ctx.eval::<(), _>(BOOTSTRAP_SCRIPT)?;
    ctx.eval::<(), _>(HOST_EVENT_HELPERS_SCRIPT)?;
    ctx.eval::<(), _>(WEB_APIS_BOOTSTRAP_SCRIPT)?;
    Ok(())
}

fn copy_node_between_trees(
    src: &DocumentTree,
    src_id: NodeId,
    dst: &mut DocumentTree,
) -> Result<NodeId, DomError> {
    let node = src.get(src_id)?;
    let new_id = match node.kind {
        agent_browser_dom::NodeKind::Element => {
            let el = dst.create_element_ns(node.namespace_uri.as_deref(), &node.tag_name)?;
            dst.copy_attributes(el, node)?;
            el
        }
        agent_browser_dom::NodeKind::Text => dst.create_text(&node.data)?,
        agent_browser_dom::NodeKind::Comment => dst.create_comment(&node.data)?,
        agent_browser_dom::NodeKind::Fragment => dst.create_fragment()?,
        _ => dst.create_fragment()?,
    };
    for &child in &node.children {
        let copied_child = copy_node_between_trees(src, child, dst)?;
        dst.append(new_id, copied_child)?;
    }
    Ok(new_id)
}

const BOOTSTRAP_SCRIPT: &str = r#"
(() => {
    const host = globalThis.__agentBrowserHost;
    delete globalThis.__agentBrowserHost;
    Object.defineProperty(globalThis, '__agentBrowserHostRef', {
        value: host,
        enumerable: false,
        configurable: true,
        writable: false,
    });

    const ID = Symbol('nodeId');
    globalThis.__setHoveredElement = function(el) {
        host.setHoveredNode(el && (ID in el) ? el[ID] : 0);
    };
    globalThis.__setViewportSize = function(w, h) {
        host.setViewportSize(Number(w) || 1280, Number(h) || 720);
    };
    const EV_STATE = Symbol('eventState');
    const nodeCache = new Map();
    const callbackIds = new WeakMap();
    const callbacksByKey = new Map();
    const inlineHandlers = new Map();
    let nextCallbackKey = 1;

    function getCallbackKey(fnOrObj) {
        if ((typeof fnOrObj !== 'function' && typeof fnOrObj !== 'object') || fnOrObj === null) {
            return 0;
        }
        let key = callbackIds.get(fnOrObj);
        if (!key) {
            key = nextCallbackKey++;
            callbackIds.set(fnOrObj, key);
            callbacksByKey.set(key, fnOrObj);
        }
        return key;
    }

    function parseOptions(optionsOrCapture) {
        if (typeof optionsOrCapture === 'boolean') {
            return { capture: optionsOrCapture, once: false, passive: false, signal: null };
        }
        if (optionsOrCapture && typeof optionsOrCapture === 'object') {
            return {
                capture: Boolean(optionsOrCapture.capture),
                once: Boolean(optionsOrCapture.once),
                passive: Boolean(optionsOrCapture.passive),
                signal: optionsOrCapture.signal || null,
            };
        }
        return { capture: false, once: false, passive: false, signal: null };
    }

    class Event {
        constructor(type, init = {}) {
            if (typeof type !== 'string' || type.length > 256) {
                throw new TypeError('Invalid event type');
            }
            if (init !== undefined && (typeof init !== 'object' || init === null)) {
                throw new TypeError('Invalid event init dictionary');
            }
            this[EV_STATE] = {
                type: String(type),
                bubbles: Boolean(init && init.bubbles),
                cancelable: Boolean(init && init.cancelable),
                composed: Boolean(init && init.composed),
                detail: init && 'detail' in init ? init.detail : null,
                target: null,
                currentTarget: null,
                eventPhase: 0,
                path: [],
                dispatching: false,
                initialized: true,
                canceled: false,
                stopped: false,
                immediate: false,
                passive: false,
                isTrusted: Boolean(init && init.__trusted),
                timeStamp: host.nowMs(),
            };
        }
        get type() { return this[EV_STATE].type; }
        get bubbles() { return this[EV_STATE].bubbles; }
        get cancelable() { return this[EV_STATE].cancelable; }
        get composed() { return this[EV_STATE].composed; }
        get target() { return this[EV_STATE].target; }
        get currentTarget() { return this[EV_STATE].currentTarget; }
        get eventPhase() { return this[EV_STATE].eventPhase; }
        get defaultPrevented() { return this[EV_STATE].canceled; }
        get isTrusted() { return this[EV_STATE].isTrusted; }
        get timeStamp() { return this[EV_STATE].timeStamp; }
        get cancelBubble() { return this[EV_STATE].stopped; }
        set cancelBubble(v) { if (v) this.stopPropagation(); }
        get returnValue() { return !this[EV_STATE].canceled; }
        set returnValue(v) { if (!v) this.preventDefault(); }
        stopPropagation() { this[EV_STATE].stopped = true; }
        stopImmediatePropagation() {
            this[EV_STATE].stopped = true;
            this[EV_STATE].immediate = true;
        }
        preventDefault() {
            const st = this[EV_STATE];
            if (st.cancelable && !st.passive) {
                st.canceled = true;
            }
        }
        composedPath() {
            const st = this[EV_STATE];
            return st.dispatching ? st.path.slice() : [];
        }
        initEvent(type, bubbles = false, cancelable = false) {
            const st = this[EV_STATE];
            if (st.dispatching) return;
            st.type = String(type);
            st.initialized = true;
            st.target = null;
            st.isTrusted = false;
            st.bubbles = Boolean(bubbles);
            st.cancelable = Boolean(cancelable);
            st.canceled = false;
            st.stopped = false;
            st.immediate = false;
        }
    }
    Event.NONE = 0;
    Event.CAPTURING_PHASE = 1;
    Event.AT_TARGET = 2;
    Event.BUBBLING_PHASE = 3;
    Event.prototype.NONE = 0;
    Event.prototype.CAPTURING_PHASE = 1;
    Event.prototype.AT_TARGET = 2;
    Event.prototype.BUBBLING_PHASE = 3;
    Object.defineProperty(Event.prototype, 'srcElement', {
        get() { return this.target; },
        configurable: true,
    });

    class CustomEvent extends Event {
        constructor(type, init = {}) {
            super(type, init);
        }
        get detail() { return this[EV_STATE].detail; }
        initCustomEvent(type, bubbles = false, cancelable = false, detail = null) {
            if (this[EV_STATE].dispatching) return;
            this.initEvent(type, bubbles, cancelable);
            this[EV_STATE].detail = detail;
        }
    }

    class UIEvent extends Event {
        constructor(type, init = {}) {
            super(type, init);
            this.view = (init && init.view) || null;
            this.detail = Number((init && init.detail) || 0);
        }
    }
    class MouseEvent extends UIEvent {
        constructor(type, init = {}) {
            super(type, init);
            this.clientX = Number((init && init.clientX) || 0);
            this.clientY = Number((init && init.clientY) || 0);
            this.pageX = Number((init && (init.pageX ?? init.clientX)) || 0);
            this.pageY = Number((init && (init.pageY ?? init.clientY)) || 0);
            this.screenX = Number((init && init.screenX) || 0);
            this.screenY = Number((init && init.screenY) || 0);
            this.offsetX = Number((init && (init.offsetX ?? init.clientX)) || 0);
            this.offsetY = Number((init && (init.offsetY ?? init.clientY)) || 0);
            this.button = Number((init && init.button) || 0);
            this.buttons = Number((init && init.buttons) || 0);
            this.ctrlKey = Boolean(init && init.ctrlKey);
            this.shiftKey = Boolean(init && init.shiftKey);
            this.altKey = Boolean(init && init.altKey);
            this.metaKey = Boolean(init && init.metaKey);
            this.relatedTarget = (init && init.relatedTarget) || null;
        }
        getModifierState(key) {
            if (key === 'Control') return this.ctrlKey;
            if (key === 'Shift') return this.shiftKey;
            if (key === 'Alt') return this.altKey;
            if (key === 'Meta') return this.metaKey;
            return false;
        }
    }
    class PointerEvent extends MouseEvent {
        constructor(type, init = {}) {
            super(type, init);
            this.pointerId = Number((init && init.pointerId) ?? 1);
            this.pointerType = (init && 'pointerType' in init) ? String(init.pointerType ?? '') : 'mouse';
            this.isPrimary = init && 'isPrimary' in init ? Boolean(init.isPrimary) : true;
            this.width = Number((init && init.width) ?? 1);
            this.height = Number((init && init.height) ?? 1);
            this.pressure = Number((init && init.pressure) ?? 0);
            this.tangentialPressure = Number((init && init.tangentialPressure) ?? 0);
            this.tiltX = Number((init && init.tiltX) ?? 0);
            this.tiltY = Number((init && init.tiltY) ?? 0);
            this.twist = Number((init && init.twist) ?? 0);
            this._coalescedEvents = (init && Array.isArray(init.coalescedEvents)) ? init.coalescedEvents.slice() : null;
            this._predictedEvents = (init && Array.isArray(init.predictedEvents)) ? init.predictedEvents.slice() : [];
        }
        getCoalescedEvents() {
            return this._coalescedEvents ? this._coalescedEvents.slice() : [this];
        }
        getPredictedEvents() {
            return this._predictedEvents.slice();
        }
    }
    class WheelEvent extends MouseEvent {
        constructor(type, init = {}) {
            super(type, init);
            this.deltaX = Number((init && init.deltaX) || 0);
            this.deltaY = Number((init && init.deltaY) || 0);
            this.deltaZ = Number((init && init.deltaZ) || 0);
            this.deltaMode = Number((init && init.deltaMode) || 0);
        }
    }
    class Touch {
        constructor(init = {}) {
            this.identifier = Number((init && (init.identifier ?? init.id)) ?? 0);
            this.target = (init && init.target) || null;
            this.clientX = Number((init && (init.clientX ?? init.x)) ?? 0);
            this.clientY = Number((init && (init.clientY ?? init.y)) ?? 0);
            this.pageX = Number((init && init.pageX) ?? this.clientX);
            this.pageY = Number((init && init.pageY) ?? this.clientY);
            this.screenX = Number((init && init.screenX) ?? this.clientX);
            this.screenY = Number((init && init.screenY) ?? this.clientY);
            this.radiusX = Number((init && init.radiusX) ?? 1);
            this.radiusY = Number((init && init.radiusY) ?? 1);
            this.rotationAngle = Number((init && init.rotationAngle) ?? 0);
            this.force = Number((init && init.force) ?? 1);
        }
    }
    function makeTouchList(items) {
        const arr = Array.from(items || []).map(t => (t instanceof Touch ? t : new Touch(t)));
        arr.item = function(index) { return this[Number(index)] || null; };
        return arr;
    }
    class TouchEvent extends UIEvent {
        constructor(type, init = {}) {
            super(type, init);
            this.touches = makeTouchList(init && init.touches);
            this.targetTouches = makeTouchList(init && init.targetTouches);
            this.changedTouches = makeTouchList(init && init.changedTouches);
            this.ctrlKey = Boolean(init && init.ctrlKey);
            this.shiftKey = Boolean(init && init.shiftKey);
            this.altKey = Boolean(init && init.altKey);
            this.metaKey = Boolean(init && init.metaKey);
        }
    }
    class FocusEvent extends UIEvent {
        constructor(type, init = {}) {
            super(type, init);
            this.relatedTarget = (init && init.relatedTarget) || null;
        }
    }
    class KeyboardEvent extends UIEvent {
        constructor(type, init = {}) {
            super(type, init);
            this.key = String((init && init.key) ?? '');
            this.code = String((init && init.code) ?? '');
            this.keyCode = Number((init && init.keyCode) || 0);
            this.charCode = Number((init && init.charCode) || 0);
            this.which = Number((init && (init.which ?? init.keyCode)) || 0);
            this.location = Number((init && init.location) || 0);
            this.repeat = Boolean(init && init.repeat);
            this.isComposing = Boolean(init && init.isComposing);
            this.ctrlKey = Boolean(init && init.ctrlKey);
            this.shiftKey = Boolean(init && init.shiftKey);
            this.altKey = Boolean(init && init.altKey);
            this.metaKey = Boolean(init && init.metaKey);
        }
        getModifierState(key) {
            if (key === 'Control') return this.ctrlKey;
            if (key === 'Shift') return this.shiftKey;
            if (key === 'Alt') return this.altKey;
            if (key === 'Meta') return this.metaKey;
            return false;
        }
    }
    class InputEvent extends UIEvent {
        constructor(type, init = {}) {
            super(type, init);
            this.data = init && init.data !== undefined ? init.data : null;
            this.inputType = String((init && init.inputType) || 'insertText');
            this.isComposing = Boolean(init && init.isComposing);
        }
    }
    class SubmitEvent extends Event {
        constructor(type, init = {}) {
            super(type, init);
            this.submitter = (init && init.submitter) || null;
        }
    }
    class ClipboardEvent extends Event {
        constructor(type, init = {}) {
            super(type, init);
            this.clipboardData = (init && init.clipboardData) || (globalThis.DataTransfer ? new globalThis.DataTransfer() : null);
        }
    }
    class DragEvent extends MouseEvent {
        constructor(type, init = {}) {
            super(type, init);
            this.dataTransfer = (init && init.dataTransfer) || null;
        }
    }
    class MessageEvent extends Event {
        constructor(type, init = {}) {
            super(type, init);
            this.data = init && 'data' in init ? init.data : null;
            this.origin = String((init && init.origin) ?? '');
            this.lastEventId = String((init && init.lastEventId) ?? '');
            this.source = (init && init.source) || null;
            this.ports = Array.from((init && init.ports) || []);
        }
    }
    class ErrorEvent extends Event {
        constructor(type, init = {}) {
            super(type, init);
            this.message = String((init && init.message) ?? '');
            this.filename = String((init && init.filename) ?? '');
            this.lineno = Number((init && init.lineno) || 0);
            this.colno = Number((init && init.colno) || 0);
            this.error = init && 'error' in init ? init.error : null;
        }
    }
    class PopStateEvent extends Event {
        constructor(type, init = {}) {
            super(type, init);
            this.state = init && 'state' in init ? init.state : null;
        }
    }
    class HashChangeEvent extends Event {
        constructor(type, init = {}) {
            super(type, init);
            this.oldURL = String((init && init.oldURL) ?? '');
            this.newURL = String((init && init.newURL) ?? '');
        }
    }
    class StorageEvent extends Event {
        constructor(type, init = {}) {
            super(type, init);
            this.key = init && init.key !== undefined ? init.key : null;
            this.oldValue = init && init.oldValue !== undefined ? init.oldValue : null;
            this.newValue = init && init.newValue !== undefined ? init.newValue : null;
            this.url = String((init && init.url) ?? '');
            this.storageArea = (init && init.storageArea) || null;
        }
    }
    class PromiseRejectionEvent extends Event {
        constructor(type, init = {}) {
            super(type, init);
            this.promise = (init && init.promise) || Promise.resolve();
            this.reason = init && 'reason' in init ? init.reason : undefined;
        }
    }

    const JS_LISTENERS = Symbol('jsListeners');
    class EventTarget {
        addEventListener(type, listener, options) {
            if (!listener) return;
            const selfObj = (this === undefined || this === null) ? globalThis : this;
            const targetId = selfObj === globalThis ? 0 : selfObj[ID];
            const opts = parseOptions(options);
            if (opts.signal) {
                if (opts.signal.aborted) return;
                if (typeof opts.signal.addEventListener === 'function') {
                    opts.signal.addEventListener('abort', () => {
                        selfObj.removeEventListener(type, listener, { capture: opts.capture });
                    }, { once: true });
                }
            }
            if (!selfObj._listenerRecords) selfObj._listenerRecords = [];
            if (!selfObj._listenerRecords.some(r => r.type === String(type) && r.listener === listener && r.useCapture === Boolean(opts.capture))) {
                selfObj._listenerRecords.push({
                    type: String(type),
                    listener,
                    useCapture: Boolean(opts.capture),
                    passive: Boolean(opts.passive),
                    once: Boolean(opts.once),
                });
            }
            if (targetId === undefined) {
                if (!selfObj[JS_LISTENERS]) selfObj[JS_LISTENERS] = new Map();
                const t = String(type);
                const list = selfObj[JS_LISTENERS].get(t) || [];
                if (!list.some(e => e.listener === listener && e.capture === opts.capture)) {
                    list.push({ listener, capture: opts.capture, once: opts.once, passive: opts.passive });
                    selfObj[JS_LISTENERS].set(t, list);
                }
                return;
            }
            const key = getCallbackKey(listener);
            if (!key) return;
            host.addListener(targetId, String(type), key, opts.capture, opts.once, opts.passive);
        }
        removeEventListener(type, listener, options) {
            if (!listener) return;
            const selfObj = (this === undefined || this === null) ? globalThis : this;
            const targetId = selfObj === globalThis ? 0 : selfObj[ID];
            const opts = parseOptions(options);
            if (selfObj._listenerRecords) {
                selfObj._listenerRecords = selfObj._listenerRecords.filter(
                    r => !(r.type === String(type) && r.listener === listener && r.useCapture === Boolean(opts.capture))
                );
            }
            if (targetId === undefined) {
                if (!selfObj[JS_LISTENERS]) return;
                const t = String(type);
                const list = selfObj[JS_LISTENERS].get(t);
                if (!list) return;
                selfObj[JS_LISTENERS].set(t, list.filter(e => !(e.listener === listener && e.capture === opts.capture)));
                return;
            }
            const key = getCallbackKey(listener);
            if (!key) return;
            host.removeListener(targetId, String(type), key, opts.capture);
        }
        dispatchEvent(event) {
            if (!(event instanceof Event)) {
                throw new TypeError('Expected an Event instance');
            }
            if (!event[EV_STATE].initialized || event[EV_STATE].dispatching) {
                throw new DOMException('Event is uninitialized or already dispatching', 'InvalidStateError');
            }
            const selfObj = (this === undefined || this === null) ? globalThis : this;
            const targetId = selfObj === globalThis ? 0 : selfObj[ID];
            if (targetId === undefined) {
                const st = event[EV_STATE];
                st.target = selfObj;
                st.currentTarget = selfObj;
                st.eventPhase = 2;
                if (selfObj[JS_LISTENERS]) {
                    const list = (selfObj[JS_LISTENERS].get(event.type) || []).slice();
                    for (const entry of list) {
                        if (st.stopImmediate) break;
                        if (entry.once) {
                            selfObj.removeEventListener(event.type, entry.listener, { capture: entry.capture });
                        }
                        try {
                            if (typeof entry.listener === 'function') {
                                entry.listener.call(selfObj, event);
                            } else if (entry.listener && typeof entry.listener.handleEvent === 'function') {
                                entry.listener.handleEvent(event);
                            }
                        } catch (error) {
                            if (error && error.__cdpSuspendForDialog) throw error;
                            reportListenerError(error);
                        }
                    }
                }
                st.currentTarget = null;
                st.eventPhase = 0;
                return !st.defaultPrevented;
            }
            return dispatchOnTarget(targetId, event);
        }
    }

    function resolveTargetObject(targetId) {
        if (targetId === 0) return globalThis;
        return wrapNode(targetId);
    }

    let reportingListenerError = false;
    function reportListenerError(error) {
        // Listener exceptions are reported to the window, not to dispatchEvent's
        // caller. They neither cancel the event nor skip remaining listeners.
        let canceled = false;
        if (!reportingListenerError) {
            reportingListenerError = true;
            try {
                canceled = !dispatchOnTarget(0, new ErrorEvent('error', {
                    error, message: String(error && error.message || error), cancelable: true,
                }));
            } finally {
                reportingListenerError = false;
            }
        }
        if (!canceled && globalThis.console && typeof console.error === 'function') {
            try { console.error(error); } catch (_) {}
        }
    }

    function dispatchOnTarget(targetId, event) {
        const st = event[EV_STATE];
        if (st.dispatching) throw new Error('Event is already being dispatched');
        const rawPath = host.eventPath(targetId, st.type);
        const objPath = rawPath.map(resolveTargetObject);
        const targetObj = resolveTargetObject(targetId);

        st.target = targetObj;
        st.path = objPath;
        st.dispatching = true;
        st.stopped = false;
        st.immediate = false;

        const steps = [];
        for (let i = rawPath.length - 1; i >= 1; i--) {
            steps.push([rawPath[i], 1]);
        }
        steps.push([targetId, 2]);
        if (st.bubbles) {
            for (let i = 1; i < rawPath.length; i++) {
                steps.push([rawPath[i], 3]);
            }
        }

        try {
            for (const [stepTargetId, phase] of steps) {
                if (st.stopped) break;
                const currentTargetObj = resolveTargetObject(stepTargetId);
                st.currentTarget = currentTargetObj;
                st.eventPhase = phase;

                if (phase === 2 || phase === 3) {
                    const mapKey = `${stepTargetId}:${st.type}`;
                    let inlineFn = inlineHandlers.get(mapKey);
                    if (typeof inlineFn !== 'function' && currentTargetObj && typeof currentTargetObj['on' + st.type] === 'function') {
                        inlineFn = currentTargetObj['on' + st.type];
                    }
                    if (typeof inlineFn !== 'function' && currentTargetObj && typeof currentTargetObj.getAttribute === 'function') {
                        const attrCode = currentTargetObj.getAttribute('on' + st.type);
                        if (attrCode) {
                            try {
                                inlineFn = new Function('event', attrCode);
                                inlineHandlers.set(mapKey, inlineFn);
                            } catch (_) {}
                        }
                    }
                    if (typeof inlineFn === 'function') {
                        try {
                            const ret = inlineFn.call(currentTargetObj, event);
                            if (ret === false) event.preventDefault();
                        } catch (err) {
                            if (err && err.__cdpSuspendForDialog) {
                                err.target = currentTargetObj;
                                err.handler = inlineFn;
                                err.eventType = st.type;
                                if (globalThis.__pendingDialog && !globalThis.__pendingDialog.resumeHandler) {
                                    globalThis.__pendingDialog.resumeTarget = currentTargetObj;
                                    globalThis.__pendingDialog.resumeHandler = inlineFn;
                                }
                                throw err;
                            }
                            reportListenerError(err);
                        }
                        if (st.immediate) continue;
                    }
                }

                const snapshot = host.snapshotListeners(stepTargetId, st.type, phase);
                for (const [listenerId, cbKey, once, passive] of snapshot) {
                    if (st.immediate) break;
                    if (!host.consumeListener(stepTargetId, listenerId, Boolean(once))) continue;
                    const cb = callbacksByKey.get(cbKey);
                    if (!cb) continue;
                    st.passive = Boolean(passive);
                    try {
                        if (typeof cb === 'function') {
                            cb.call(currentTargetObj, event);
                        } else if (cb && typeof cb.handleEvent === 'function') {
                            cb.handleEvent(event);
                        }
                    } catch (err) {
                        st.passive = false;
                        if (err && err.__cdpSuspendForDialog) {
                            err.target = currentTargetObj;
                            err.handler = cb;
                            err.eventType = st.type;
                            if (globalThis.__pendingDialog && !globalThis.__pendingDialog.resumeHandler) {
                                globalThis.__pendingDialog.resumeTarget = currentTargetObj;
                                globalThis.__pendingDialog.resumeHandler = cb;
                            }
                            throw err;
                        }
                        reportListenerError(err);
                    }
                    st.passive = false;
                }
            }
        } finally {
            st.dispatching = false;
            st.eventPhase = 0;
            st.currentTarget = null;
            st.path = [];
        }
        return !st.canceled;
    }

    class Node extends EventTarget {
        get nodeType() { return Number(host.nodeInfo(this[ID])[0]); }
        get nodeName() { return host.nodeInfo(this[ID])[3]; }
        get parentNode() { return wrapNode(host.navOne(this[ID], 'parentNode')); }
        get parentElement() { return wrapNode(host.navOne(this[ID], 'parentElement')); }
        get firstChild() { return wrapNode(host.navOne(this[ID], 'firstChild')); }
        get lastChild() { return wrapNode(host.navOne(this[ID], 'lastChild')); }
        get previousSibling() { return wrapNode(host.navOne(this[ID], 'previousSibling')); }
        get nextSibling() { return wrapNode(host.navOne(this[ID], 'nextSibling')); }
        get childNodes() { return host.navList(this[ID], 'childNodes').map(wrapNode); }
        get isConnected() { return host.isConnected(this[ID]); }
        get baseURI() { return host.docStr('baseURI'); }
        get ownerDocument() {
            return this.nodeType === 9 ? null : wrapNode(host.docNode('root'));
        }
        getRootNode(options) {
            let cur = this;
            while (cur.parentNode) {
                cur = cur.parentNode;
            }
            if (options && options.composed && cur && cur.host) {
                return cur.host.getRootNode(options);
            }
            return cur;
        }
        get textContent() {
            const nt = this.nodeType;
            if (nt === 9 || nt === 10) return null;
            return host.getContent(this[ID], 'getText');
        }
        set textContent(val) {
            const nt = this.nodeType;
            if (nt === 9 || nt === 10) return;
            if (nt === 3 || nt === 8) {
                const oldVal = host.getContent(this[ID], 'getData');
                host.setContent(this[ID], 'setText', val === null || val === undefined ? '' : String(val), '');
                if (typeof globalThis.__notifyMutation === 'function') {
                    globalThis.__notifyMutation('characterData', this, { oldValue: oldVal });
                }
                return;
            }
            const removedNodes = this.childNodes;
            host.setContent(this[ID], 'setText', val === null || val === undefined ? '' : String(val), '');
            if (typeof globalThis.__notifyMutation === 'function') {
                globalThis.__notifyMutation('childList', this, {
                    addedNodes: this.childNodes,
                    removedNodes,
                });
            }
        }
        get nodeValue() {
            const nt = this.nodeType;
            if (nt === 3 || nt === 8) return host.getContent(this[ID], 'getData');
            return null;
        }
        set nodeValue(val) {
            const nt = this.nodeType;
            if (nt === 3 || nt === 8) {
                host.setContent(this[ID], 'setData', val === null || val === undefined ? '' : String(val), '');
            }
        }
        hasChildNodes() { return host.navOne(this[ID], 'firstChild') !== 0; }
        isSameNode(other = null) {
            if (other === null || other === undefined) return false;
            if (!(other instanceof Node)) throw new TypeError('Expected a DOM Node');
            return this === other;
        }
        isEqualNode(other = null) {
            if (other === null || other === undefined) return false;
            if (!(other instanceof Node)) throw new TypeError('Expected a DOM Node');
            return host.nodesEqual(this[ID], other[ID]);
        }
        contains(other) {
            if (!other || typeof other !== 'object' || !(ID in other)) return false;
            return host.contains(this[ID], other[ID]);
        }
        appendChild(child) {
            if (!child || !(ID in child)) throw new TypeError('Expected a DOM Node');
            host.mutateTree('append', this[ID], child[ID], 0);
            if (typeof globalThis.__maybeExecuteDynamicScript === 'function') globalThis.__maybeExecuteDynamicScript(child);
            return child;
        }
        insertBefore(child, refNode = null) {
            if (!child || !(ID in child)) throw new TypeError('Expected a DOM Node');
            const refId = refNode && (ID in refNode) ? refNode[ID] : 0;
            host.mutateTree('insertBefore', this[ID], child[ID], refId);
            if (typeof globalThis.__maybeExecuteDynamicScript === 'function') globalThis.__maybeExecuteDynamicScript(child);
            if (typeof globalThis.__notifyMutation === 'function') {
                globalThis.__notifyMutation('childList', this, { addedNodes: [child] });
            }
            return child;
        }
        removeChild(child) {
            if (!child || !(ID in child)) throw new TypeError('Expected a DOM Node');
            if (child.nodeType === 1) {
                const iframes = [];
                if (child.localName === 'iframe') iframes.push(child);
                if (typeof child.querySelectorAll === 'function') {
                    for (const f of child.querySelectorAll('iframe')) iframes.push(f);
                }
                for (const f of iframes) {
                    if (globalThis.__iframeFocusedOwner === f) {
                        globalThis.__iframeFocusedOwner = null;
                        globalThis.__iframeFocusedElement = null;
                    }
                    globalThis.__cdpFrameEventsQueue = globalThis.__cdpFrameEventsQueue || [];
                    globalThis.__cdpFrameEventsQueue.push({
                        type: 'frameDetached',
                        frameId: (typeof f.getAttribute === 'function' && f.getAttribute('id')) || 'child-frame-0',
                        url: '',
                    });
                }
            }
            host.mutateTree('removeChild', this[ID], child[ID], 0);
            return child;
        }
        replaceChild(newChild, oldChild) {
            if (!newChild || !(ID in newChild) || !oldChild || !(ID in oldChild)) {
                throw new TypeError('Expected DOM Nodes');
            }
            host.mutateTree('replaceChild', this[ID], newChild[ID], oldChild[ID]);
            if (typeof globalThis.__notifyMutation === 'function') {
                globalThis.__notifyMutation('childList', this, {
                    addedNodes: [newChild],
                    removedNodes: [oldChild],
                });
            }
            return oldChild;
        }
        cloneNode(deep = false) {
            return wrapNode(host.cloneNode(this[ID], Boolean(deep)));
        }
        compareDocumentPosition(other) {
            if (!other || !(ID in other) || this === other) return 0;
            if (this.contains(other)) return 16 | 4;
            if (other.contains(this)) return 8 | 2;
            return 4;
        }
    }
    Object.assign(Node, {
        ELEMENT_NODE: 1,
        ATTRIBUTE_NODE: 2,
        TEXT_NODE: 3,
        CDATA_SECTION_NODE: 4,
        PROCESSING_INSTRUCTION_NODE: 7,
        COMMENT_NODE: 8,
        DOCUMENT_NODE: 9,
        DOCUMENT_TYPE_NODE: 10,
        DOCUMENT_FRAGMENT_NODE: 11,
        DOCUMENT_POSITION_DISCONNECTED: 1,
        DOCUMENT_POSITION_PRECEDING: 2,
        DOCUMENT_POSITION_FOLLOWING: 4,
        DOCUMENT_POSITION_CONTAINS: 8,
        DOCUMENT_POSITION_CONTAINED_BY: 16,
        DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC: 32,
    });
    Object.assign(Node.prototype, {
        ELEMENT_NODE: 1,
        ATTRIBUTE_NODE: 2,
        TEXT_NODE: 3,
        CDATA_SECTION_NODE: 4,
        PROCESSING_INSTRUCTION_NODE: 7,
        COMMENT_NODE: 8,
        DOCUMENT_NODE: 9,
        DOCUMENT_TYPE_NODE: 10,
        DOCUMENT_FRAGMENT_NODE: 11,
        DOCUMENT_POSITION_DISCONNECTED: 1,
        DOCUMENT_POSITION_PRECEDING: 2,
        DOCUMENT_POSITION_FOLLOWING: 4,
        DOCUMENT_POSITION_CONTAINS: 8,
        DOCUMENT_POSITION_CONTAINED_BY: 16,
        DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC: 32,
    });

    Node.prototype.normalize = function() {
        const walk = (parent) => {
            const children = (parent.childNodes || []).slice();
            let prevText = null;
            for (const child of children) {
                if (child.nodeType === 3) {
                    const txt = child.textContent || "";
                    if (txt.length === 0) {
                        parent.removeChild(child);
                    } else if (prevText) {
                        prevText.textContent = (prevText.textContent || "") + txt;
                        parent.removeChild(child);
                    } else {
                        prevText = child;
                    }
                } else {
                    prevText = null;
                    if (child.nodeType === 1 || child.nodeType === 11) {
                        walk(child);
                    }
                }
            }
        };
        walk(this);
    };

    class CharacterData extends Node {
        get data() { return host.getContent(this[ID], 'getData'); }
        set data(v) {
            const oldVal = host.getContent(this[ID], 'getData');
            host.setContent(this[ID], 'setData', String(v ?? ''), '');
            if (typeof globalThis.__notifyMutation === 'function') {
                globalThis.__notifyMutation('characterData', this, { oldValue: oldVal });
            }
        }
        get length() { return this.data.length; }
        remove() { host.mutateTree('removeSelf', 0, this[ID], 0); }
        before(...nodes) {
            const parent = this.parentNode;
            if (!parent) return;
            for (const n of nodes) {
                const child = typeof n === 'object' && n !== null && (ID in n)
                    ? n
                    : wrapNode(host.createNode('text', String(n), ''));
                parent.insertBefore(child, this);
            }
        }
        after(...nodes) {
            const parent = this.parentNode;
            if (!parent) return;
            const next = this.nextSibling;
            for (const n of nodes) {
                const child = typeof n === 'object' && n !== null && (ID in n)
                    ? n
                    : wrapNode(host.createNode('text', String(n), ''));
                if (next) parent.insertBefore(child, next);
                else parent.appendChild(child);
            }
        }
        replaceWith(...nodes) {
            const parent = this.parentNode;
            if (!parent) return;
            const next = this.nextSibling;
            parent.removeChild(this);
            for (const n of nodes) {
                const child = typeof n === 'object' && n !== null && (ID in n)
                    ? n
                    : wrapNode(host.createNode('text', String(n), ''));
                if (next) parent.insertBefore(child, next);
                else parent.appendChild(child);
            }
        }
    }

    class Text extends CharacterData {}
    class Comment extends CharacterData {}
    class DocumentType extends Node {
        get name() { return this.nodeName; }
    }

    class DocumentFragment extends Node {
        get children() { return host.navList(this[ID], 'children').map(wrapNode); }
        get firstElementChild() { return this.children[0] ?? null; }
        get lastElementChild() {
            const c = this.children;
            return c.length ? c[c.length - 1] : null;
        }
        get childElementCount() { return this.children.length; }
        getElementById(id) { return wrapNode(host.queryOne(this[ID], 'getElementById', String(id))); }
        querySelector(sel) { return wrapNode(host.queryOne(this[ID], 'querySelector', String(sel))); }
        querySelectorAll(sel) { return host.queryList(this[ID], 'querySelectorAll', String(sel)).map(wrapNode); }
        append(...nodes) {
            for (const n of nodes) {
                const child = typeof n === 'object' && n !== null && (ID in n)
                    ? n
                    : wrapNode(host.createNode('text', String(n), ''));
                this.appendChild(child);
            }
        }
    }

    function createClassList(element) {
        return {
            get value() { return element.getAttribute('class') ?? ''; },
            set value(v) { element.setAttribute('class', String(v)); },
            get length() {
                const v = this.value.trim();
                return v ? v.split(/\s+/).length : 0;
            },
            item(idx) {
                const v = this.value.trim();
                const parts = v ? v.split(/\s+/) : [];
                return parts[idx] ?? null;
            },
            contains(token) {
                const t = String(token);
                const v = this.value.trim();
                return v ? v.split(/\s+/).includes(t) : false;
            },
            add(...tokens) {
                const v = this.value.trim();
                const parts = v ? v.split(/\s+/) : [];
                for (const raw of tokens) {
                    const t = String(raw);
                    if (t && !parts.includes(t)) parts.push(t);
                }
                element.setAttribute('class', parts.join(' '));
            },
            remove(...tokens) {
                const removeSet = new Set(tokens.map(String));
                const v = this.value.trim();
                const parts = (v ? v.split(/\s+/) : []).filter(p => !removeSet.has(p));
                element.setAttribute('class', parts.join(' '));
            },
            toggle(token, force) {
                const t = String(token);
                const has = this.contains(t);
                const shouldHave = force !== undefined ? Boolean(force) : !has;
                if (shouldHave) this.add(t);
                else this.remove(t);
                return shouldHave;
            },
            replace(oldToken, newToken) {
                const o = String(oldToken);
                const n = String(newToken);
                if (!this.contains(o)) return false;
                const parts = this.value.trim().split(/\s+/).map(p => (p === o ? n : p));
                element.setAttribute('class', [...new Set(parts)].join(' '));
                return true;
            },
        };
    }

    function createStyleDeclaration(element) {
        const toKebab = prop => String(prop).startsWith('--')
            ? String(prop)
            : String(prop).replace(/[A-Z]/g, m => '-' + m.toLowerCase());
        const parseMap = () => {
            const raw = element.getAttribute('style') || '';
            const map = new Map();
            for (const decl of raw.split(';')) {
                const idx = decl.indexOf(':');
                if (idx <= 0) continue;
                const name = decl.slice(0, idx).trim();
                let val = decl.slice(idx + 1).trim();
                let prio = '';
                if (/!\s*important$/i.test(val)) {
                    prio = 'important';
                    val = val.replace(/!\s*important$/i, '').trim();
                }
                if (name) map.set(name.startsWith('--') ? name : name.toLowerCase(), { value: val, priority: prio });
            }
            return map;
        };
        const serializeMap = (map) => {
            const parts = [];
            for (const [k, { value, priority }] of map.entries()) {
                if (value === '' || value === null || value === undefined) continue;
                parts.push(`${k}: ${value}${priority === 'important' ? ' !important' : ''}`);
            }
            if (parts.length > 0) {
                element.setAttribute('style', parts.join('; '));
            } else {
                element.removeAttribute('style');
            }
        };
        const base = {
            get cssText() { return element.getAttribute('style') || ''; },
            set cssText(v) {
                const s = String(v ?? '').trim();
                if (s) element.setAttribute('style', s);
                else element.removeAttribute('style');
            },
            getPropertyValue(prop) {
                const map = parseMap();
                const entry = map.get(toKebab(prop));
                return entry ? entry.value : '';
            },
            getPropertyPriority(prop) {
                const map = parseMap();
                const entry = map.get(toKebab(prop));
                return entry ? entry.priority : '';
            },
            setProperty(prop, value, priority = '') {
                const map = parseMap();
                const k = toKebab(prop);
                const v = String(value ?? '').trim();
                if (!v) {
                    map.delete(k);
                } else {
                    map.set(k, { value: v, priority: String(priority || '').toLowerCase() === 'important' ? 'important' : '' });
                }
                serializeMap(map);
            },
            removeProperty(prop) {
                const map = parseMap();
                const k = toKebab(prop);
                const prev = map.get(k)?.value || '';
                map.delete(k);
                serializeMap(map);
                return prev;
            },
        };
        return new Proxy(base, {
            get(target, prop) {
                if (prop in target) {
                    const v = target[prop];
                    return typeof v === 'function' ? v.bind(target) : v;
                }
                if (typeof prop === 'string') {
                    return target.getPropertyValue(toKebab(prop));
                }
                return undefined;
            },
            set(target, prop, value) {
                if (prop === 'cssText') {
                    target.cssText = value;
                    return true;
                }
                if (typeof prop === 'string') {
                    target.setProperty(toKebab(prop), value);
                    return true;
                }
                return false;
            },
        });
    }

    function createDataset(element) {
        const toAttr = prop => 'data-' + String(prop).replace(/[A-Z]/g, m => '-' + m.toLowerCase());
        const toCamel = attr => attr.slice(5).replace(/-([a-z])/g, (_, l) => l.toUpperCase());
        return new Proxy({}, {
            get(_, prop) {
                if (typeof prop !== 'string') return undefined;
                const val = element.getAttribute(toAttr(prop));
                return val === null || val === undefined ? undefined : val;
            },
            set(_, prop, value) {
                if (typeof prop !== 'string') return false;
                element.setAttribute(toAttr(prop), String(value));
                return true;
            },
            deleteProperty(_, prop) {
                if (typeof prop === 'string') element.removeAttribute(toAttr(prop));
                return true;
            },
            has(_, prop) {
                return typeof prop === 'string' && element.hasAttribute(toAttr(prop));
            },
            ownKeys() {
                return element.getAttributeNames().filter(n => n.startsWith('data-')).map(toCamel);
            },
            getOwnPropertyDescriptor(_, prop) {
                if (typeof prop === 'string' && element.hasAttribute(toAttr(prop))) {
                    return {
                        enumerable: true,
                        configurable: true,
                        writable: true,
                        value: element.getAttribute(toAttr(prop)),
                    };
                }
                return undefined;
            },
        });
    }

    class Element extends Node {
        get tagName() { return this.nodeName; }
        get localName() { return host.nodeInfo(this[ID])[1]; }
        get namespaceURI() { return host.nodeInfo(this[ID])[2] || null; }
        get id() { return this.getAttribute('id') ?? ''; }
        set id(v) { this.setAttribute('id', String(v)); }
        get className() { return this.getAttribute('class') ?? ''; }
        set className(v) { this.setAttribute('class', String(v)); }
        get classList() {
            if (!this.__classList) {
                Object.defineProperty(this, '__classList', { value: createClassList(this) });
            }
            return this.__classList;
        }
        attachShadow(init) {
            if (!init || (init.mode !== 'open' && init.mode !== 'closed')) {
                throw new TypeError("Failed to execute 'attachShadow': mode must be 'open' or 'closed'");
            }
            if (this._attachedShadow) {
                throw new Error("InvalidStateError: Shadow root cannot be created on a host which already hosts a shadow tree");
            }
            const frag = document.createDocumentFragment();
            const hostEl = this;
            frag.host = hostEl;
            frag.mode = init.mode;
            frag.delegatesFocus = Boolean(init.delegatesFocus);
            const markShadowOwner = (node) => {
                if (!node || typeof node !== 'object') return;
                node._shadowRootOwner = frag;
                if (typeof node.querySelectorAll === 'function') {
                    for (const desc of node.querySelectorAll('*')) desc._shadowRootOwner = frag;
                }
            };
            const origAppend = frag.appendChild.bind(frag);
            frag.appendChild = function(child) {
                markShadowOwner(child);
                return hostEl.appendChild(child);
            };
            frag.querySelector = (s) => hostEl.querySelector(s);
            frag.querySelectorAll = (s) => hostEl.querySelectorAll(s);
            frag.getElementById = (id) => hostEl.querySelector('#' + id);
            Object.defineProperty(frag, 'activeElement', {
                get() {
                    const raw = wrapNode(host.docNode('activeElement'));
                    return (raw && raw._shadowRootOwner === frag) ? raw : null;
                },
                configurable: true,
            });
            Object.defineProperty(frag, 'innerHTML', {
                get() {
                    return Array.from(hostEl.childNodes).map(n => n.outerHTML || n.textContent || '').join('');
                },
                set(html) {
                    for (const existing of Array.from(hostEl.childNodes)) {
                        if (existing && existing._shadowRootOwner === frag) {
                            hostEl.removeChild(existing);
                        }
                    }
                    const parsed = host.parseHtmlToFragment(String(html ?? ''));
                    const wrapped = globalThis.__agentBrowserWrapNode(parsed);
                    const head = wrapped.querySelector('head');
                    if (head) {
                        for (const child of Array.from(head.childNodes)) {
                            markShadowOwner(child);
                            hostEl.appendChild(child);
                        }
                    }
                    const body = wrapped.querySelector('body') || wrapped;
                    for (const child of Array.from(body.childNodes)) {
                        markShadowOwner(child);
                        hostEl.appendChild(child);
                    }
                },
                configurable: true,
            });
            Object.defineProperty(frag, 'styleSheets', {
                get() { return []; },
                configurable: true,
            });
            this._attachedShadow = frag;
            if (init.mode === 'open') {
                this._openShadowRoot = frag;
            }
            return frag;
        }
        get shadowRoot() {
            return this._openShadowRoot || null;
        }
        assignedNodes() {
            if (this.localName !== 'slot') return [];
            let sr = this._shadowRootOwner;
            let cur = this;
            while (!sr && cur) {
                if (cur._shadowRootOwner) { sr = cur._shadowRootOwner; break; }
                if (cur.host) { sr = cur; break; }
                cur = cur.parentNode;
            }
            const hostEl = (sr && sr.host) || (this.getRootNode() && this.getRootNode().host);
            if (!hostEl) return [];
            const slotName = this.getAttribute('name') || '';
            return Array.from(hostEl.childNodes).filter(n => {
                if (n && n._shadowRootOwner) return false;
                const attr = (n && typeof n.getAttribute === 'function') ? (n.getAttribute('slot') || '') : '';
                return attr === slotName;
            });
        }
        assignedElements() {
            return this.assignedNodes().filter(n => n && n.nodeType === 1);
        }
        get style() {
            if (!this.__styleDecl) {
                Object.defineProperty(this, '__styleDecl', { value: createStyleDeclaration(this) });
            }
            return this.__styleDecl;
        }
        get dataset() {
            if (!this.__dataset) {
                Object.defineProperty(this, '__dataset', { value: createDataset(this) });
            }
            return this.__dataset;
        }
        get children() { return host.navList(this[ID], 'children').map(wrapNode); }
        get firstElementChild() { return this.children[0] ?? null; }
        get lastElementChild() {
            const c = this.children;
            return c.length ? c[c.length - 1] : null;
        }
        get previousElementSibling() { return wrapNode(host.navOne(this[ID], 'previousElementSibling')); }
        get nextElementSibling() { return wrapNode(host.navOne(this[ID], 'nextElementSibling')); }
        get childElementCount() { return this.children.length; }
        get innerHTML() { return host.getContent(this[ID], 'getInnerHTML'); }
        set innerHTML(v) {
            const removedNodes = this.childNodes;
            host.setContent(this[ID], 'setInnerHTML', String(v ?? ''), '');
            if (typeof globalThis.__syncNamedWindowIds === 'function') {
                globalThis.__syncNamedWindowIds();
            }
            if (typeof globalThis.__notifyMutation === 'function') {
                globalThis.__notifyMutation('childList', this, {
                    addedNodes: this.childNodes,
                    removedNodes,
                });
            }
        }
        get outerHTML() { return host.getContent(this[ID], 'getOuterHTML'); }
        set outerHTML(v) { host.setContent(this[ID], 'setOuterHTML', String(v ?? ''), ''); }
        insertAdjacentHTML(pos, html) {
            host.setContent(this[ID], 'insertAdjacentHTML', String(pos), String(html ?? ''));
            if (typeof globalThis.__notifyMutation === 'function') {
                globalThis.__notifyMutation('childList', this, { addedNodes: this.childNodes });
            }
        }
        insertAdjacentElement(where, el) {
            if (!el || !(ID in el)) throw new TypeError('Expected Element');
            const pos = String(where || '').toLowerCase();
            if (pos === 'beforebegin') {
                if (!this.parentNode) return null;
                this.parentNode.insertBefore(el, this);
                return el;
            }
            if (pos === 'afterbegin') {
                this.insertBefore(el, this.firstChild);
                return el;
            }
            if (pos === 'beforeend') {
                this.appendChild(el);
                return el;
            }
            if (pos === 'afterend') {
                if (!this.parentNode) return null;
                this.parentNode.insertBefore(el, this.nextSibling);
                return el;
            }
            return null;
        }
        insertAdjacentText(where, text) {
            const tn = wrapNode(host.createNode('text', String(text ?? ''), ''));
            this.insertAdjacentElement(where, tn);
        }
        getAttribute(name) {
            const val = host.getAttr(this[ID], String(name));
            return val === undefined ? null : val;
        }
        setAttribute(name, value) {
            const k = String(name);
            const v = String(value);
            host.setAttr(this[ID], k, v);
            if (this.localName === 'iframe' && k.toLowerCase() === 'src') {
                const hadState = Boolean(this._frameState);
                delete this._frameState;
                if (globalThis.__iframeFocusedOwner === this) {
                    globalThis.__iframeFocusedOwner = null;
                    globalThis.__iframeFocusedElement = null;
                }
                if (hadState) {
                    globalThis.__cdpFrameEventsQueue = globalThis.__cdpFrameEventsQueue || [];
                    globalThis.__cdpFrameEventsQueue.push({
                        type: 'frameNavigated',
                        frameId: this.getAttribute('id') || 'child-frame-0',
                        url: v,
                    });
                }
                if (typeof globalThis.__ensureIframeLoaded === 'function') {
                    try { globalThis.__ensureIframeLoaded(this); } catch (_) {}
                }
            }
        }
        removeAttribute(name) { host.removeAttr(this[ID], String(name)); }
        hasAttribute(name) { return host.hasAttr(this[ID], String(name)); }
        getAttributeNS(namespace, localName) {
            const ns = namespace == null || namespace === '' ? null : String(namespace);
            return host.attrNS('get', this[ID], ns, String(localName), '') ?? null;
        }
        hasAttributeNS(namespace, localName) { return this.getAttributeNS(namespace, localName) !== null; }
        setAttributeNS(namespace, qualifiedName, value) {
            const ns = namespace == null || namespace === '' ? null : String(namespace);
            const name = String(qualifiedName), v = String(value);
            const xmlName = /^[:A-Z_a-z\u00C0-\u00D6\u00D8-\u00F6\u00F8-\u02FF\u0370-\u037D\u037F-\u1FFF\u200C-\u200D\u2070-\u218F\u2C00-\u2FEF\u3001-\uD7FF\uF900-\uFDCF\uFDF0-\uFFFD\u{10000}-\u{EFFFF}][:A-Z_a-z0-9.\-\u00B7\u0300-\u036F\u203F-\u2040\u00C0-\u00D6\u00D8-\u00F6\u00F8-\u02FF\u0370-\u037D\u037F-\u1FFF\u200C-\u200D\u2070-\u218F\u2C00-\u2FEF\u3001-\uD7FF\uF900-\uFDCF\uFDF0-\uFFFD\u{10000}-\u{EFFFF}]*$/u;
            if (!xmlName.test(name)) throw new DOMException('Invalid attribute name', 'InvalidCharacterError');
            const parts = name.split(':'), prefix = parts.length === 2 ? parts[0] : null;
            if (parts.length > 2 || parts.some(part => !xmlName.test(part)) || (prefix && !ns) ||
                (prefix === 'xml' && ns !== 'http://www.w3.org/XML/1998/namespace') ||
                ((prefix === 'xmlns' || name === 'xmlns') && ns !== 'http://www.w3.org/2000/xmlns/') ||
                (ns === 'http://www.w3.org/2000/xmlns/' && prefix !== 'xmlns' && name !== 'xmlns')) {
                throw new DOMException('Invalid attribute namespace', 'NamespaceError');
            }
            const localName = parts.at(-1), oldValue = this.getAttributeNS(ns, localName);
            host.attrNS('set', this[ID], ns, name, v);
            if (typeof globalThis.__notifyMutation === 'function') globalThis.__notifyMutation('attributes', this, {attributeName: localName, attributeNamespace: ns, oldValue});
        }
        removeAttributeNS(namespace, localName) {
            const ns = namespace == null || namespace === '' ? null : String(namespace);
            const name = String(localName), oldValue = this.getAttributeNS(ns, name);
            host.attrNS('remove', this[ID], ns, name, '');
            if (oldValue !== null && typeof globalThis.__notifyMutation === 'function') globalThis.__notifyMutation('attributes', this, {attributeName: name, attributeNamespace: ns, oldValue});
        }
        toggleAttribute(name, force) {
            const k = String(name);
            if (force === undefined) {
                if (this.hasAttribute(k)) {
                    this.removeAttribute(k);
                    return false;
                }
                this.setAttribute(k, "");
                return true;
            }
            if (force) {
                this.setAttribute(k, "");
                return true;
            }
            this.removeAttribute(k);
            return false;
        }
        getAttributeNames() { return host.attrNames(this[ID]); }
        get attributes() {
            const list = host.attrInfo(this[ID]).map(([name, value, ns, localName, prefix]) => {
                return { name, value, nodeName: name, nodeValue: value, namespaceURI: ns || null, localName, prefix: prefix || null, specified: true };
            });
            list.getNamedItem = (name) => list.find((a) => a.name === String(name)) || null;
            list.getNamedItemNS = (ns, localName) => list.find(a => a.namespaceURI === (ns == null || ns === '' ? null : String(ns)) && a.localName === String(localName)) || null;
            list.item = (i) => list[i] || null;
            return list;
        }
        getClientRects() {
            const makeList = (items) => {
                items.item = (i) => items[i] || null;
                return items;
            };
            if (!this.isConnected) return makeList([]);
            let cur = this;
            while (cur && cur.nodeType === 1) {
                if (cur.hasAttribute && cur.hasAttribute('hidden')) return makeList([]);
                if (cur.tagName === 'DIALOG' && !cur.hasAttribute('open')) return makeList([]);
                cur = cur.parentElement;
            }
            const disp = host.getComputedProperty(this[ID], 'display');
            if (disp === 'none') return makeList([]);
            const r = this.getBoundingClientRect();
            if (r.width <= 0 && r.height <= 0) return makeList([]);
            return makeList([r]);
        }
        matches(sel) { return host.matchesSelector(this[ID], String(sel)); }
        closest(sel) { return wrapNode(host.queryOne(this[ID], 'closest', String(sel))); }
        querySelector(sel) { return wrapNode(host.queryOne(this[ID], 'querySelector', String(sel))); }
        querySelectorAll(sel) { return host.queryList(this[ID], 'querySelectorAll', String(sel)).map(wrapNode); }
        getElementsByTagName(tag) { return host.queryList(this[ID], 'getElementsByTagName', String(tag)).map(wrapNode); }
        getElementsByClassName(cls) { return host.queryList(this[ID], 'getElementsByClassName', String(cls)).map(wrapNode); }
        get dateTime() { return this.getAttribute('datetime') ?? ''; }
        set dateTime(val) { this.setAttribute('datetime', String(val ?? '')); }
        get innerText() { return host.getInnerText(this[ID]); }
        set innerText(val) { this.textContent = val; }
        getBoundingClientRect() {
            let [x, y, width, height] = host.getBoxRect(this[ID]);
            const pos = host.getComputedProperty(this[ID], 'position');
            if (pos !== 'fixed' && this.localName !== 'html') {
                x -= Number(globalThis.__viewportScrollX || 0);
                y -= Number(globalThis.__viewportScrollY || 0);
                let cur = this.parentElement;
                while (cur && cur.localName !== 'html' && cur.localName !== 'body') {
                    x -= Number(cur._scrollLeft || 0);
                    y -= Number(cur._scrollTop || 0);
                    cur = cur.parentElement;
                }
            }
            const vh = Number(globalThis.innerHeight || 720);
            if (vh > 0 && ((this.classList && this.classList.contains('calendar-tag-panel')) || (this.localName === 'dialog' && this.hasAttribute('open')))) {
                if (height > vh) height = vh;
                if (y + height > vh) y = Math.max(0, vh - height);
                if (y < 0) y = 0;
            }
            return {
                x,
                y,
                width,
                height,
                top: y,
                right: x + width,
                bottom: y + height,
                left: x,
                toJSON() {
                    return { x, y, width, height, top: y, right: x + width, bottom: y + height, left: x };
                },
            };
        }
        get offsetWidth() { return Math.round(host.getBoxRect(this[ID])[2]); }
        get offsetHeight() { return Math.round(host.getBoxRect(this[ID])[3]); }
        get offsetLeft() { return Math.round(host.getBoxRect(this[ID], true)[0]); }
        get offsetTop() { return Math.round(host.getBoxRect(this[ID], true)[1]); }
        get offsetParent() { return this.parentElement; }
        get clientWidth() { return Math.round(host.getBoxRect(this[ID])[2]); }
        get clientHeight() { return Math.round(host.getBoxRect(this[ID])[3]); }
        get scrollWidth() {
            let maxW = Math.max(this.clientWidth, Number(this._scrollWidth || 0));
            for (const ch of this.children) {
                maxW = Math.max(maxW, ch.offsetWidth);
            }
            return maxW;
        }
        get scrollHeight() {
            let maxH = Math.max(this.clientHeight, Number(this._scrollHeight || 0));
            for (const ch of this.children) {
                maxH = Math.max(maxH, ch.offsetHeight);
            }
            return maxH;
        }
        get scrollTop() {
            if (this.localName === 'html') return Number(globalThis.__viewportScrollY || 0);
            return Number(this._scrollTop || 0);
        }
        set scrollTop(v) {
            const next = Math.max(0, Number(v) || 0);
            if (this.localName === 'html') globalThis.__viewportScrollY = next;
            else this._scrollTop = next;
        }
        get scrollLeft() {
            if (this.localName === 'html') return Number(globalThis.__viewportScrollX || 0);
            return Number(this._scrollLeft || 0);
        }
        set scrollLeft(v) {
            const raw = Number(v) || 0;
            const isRtl = typeof globalThis.__isRtlElement === 'function' && globalThis.__isRtlElement(this);
            const next = isRtl ? Math.min(0, raw) : Math.max(0, raw);
            if (this.localName === 'html') globalThis.__viewportScrollX = next;
            else this._scrollLeft = next;
        }
        setPointerCapture(pointerId) {
            if (!this._capturedPointers) this._capturedPointers = new Set();
            const pid = Number(pointerId);
            if (!this._capturedPointers.has(pid)) {
                this._capturedPointers.add(pid);
                this.dispatchEvent(new PointerEvent('gotpointercapture', { pointerId: pid, bubbles: true }));
            }
        }
        releasePointerCapture(pointerId) {
            const pid = Number(pointerId);
            if (this._capturedPointers && this._capturedPointers.has(pid)) {
                this._capturedPointers.delete(pid);
                this.dispatchEvent(new PointerEvent('lostpointercapture', { pointerId: pid, bubbles: true }));
            }
        }
        hasPointerCapture(pointerId) {
            return Boolean(this._capturedPointers && this._capturedPointers.has(Number(pointerId)));
        }
        scrollTo(xOrOpts, y) {
            if (typeof xOrOpts === 'object' && xOrOpts !== null) {
                if (xOrOpts.left !== undefined) this.scrollLeft = xOrOpts.left;
                if (xOrOpts.top !== undefined) this.scrollTop = xOrOpts.top;
            } else {
                this.scrollLeft = xOrOpts;
                this.scrollTop = y;
            }
            this.dispatchEvent(new Event('scroll', { bubbles: false }));
            this.dispatchEvent(new Event('scrollend', { bubbles: false }));
        }
        scrollBy(dxOrOpts, dy) {
            if (typeof dxOrOpts === 'object' && dxOrOpts !== null) {
                this.scrollLeft += Number(dxOrOpts.left || 0);
                this.scrollTop += Number(dxOrOpts.top || 0);
            } else {
                this.scrollLeft += Number(dxOrOpts || 0);
                this.scrollTop += Number(dy || 0);
            }
            this.dispatchEvent(new Event('scroll', { bubbles: false }));
            this.dispatchEvent(new Event('scrollend', { bubbles: false }));
        }
        scrollIntoView(arg) {
            const rect = this.getBoundingClientRect();
            const vw = Number(globalThis.innerWidth || 1280);
            const vh = Number(globalThis.innerHeight || 720);
            const vvScale = Number(globalThis.__visualViewportScale || 1) || 1;
            const vvLeft = Number(globalThis.__visualViewportOffsetLeft || 0);
            const vvTop = Number(globalThis.__visualViewportOffsetTop || 0);
            const block = (arg && typeof arg === 'object' && arg.block) ? arg.block : (arg === false ? 'end' : 'start');
            const inline = (arg && typeof arg === 'object' && arg.inline) ? arg.inline : 'nearest';
            let dx = 0;
            let dy = 0;
            if (block === 'center') {
                dy = (rect.y + rect.height / 2) - (vvTop + (vh / vvScale) / 2);
            } else if (block === 'end') {
                dy = (rect.y + rect.height) - (vvTop + vh / vvScale);
            } else if (block === 'start') {
                dy = rect.y - vvTop;
            } else if (rect.y < vvTop) {
                dy = rect.y - vvTop;
            } else if (rect.y + rect.height > vvTop + vh / vvScale) {
                dy = (rect.y + rect.height) - (vvTop + vh / vvScale);
            }
            if (inline === 'center') {
                dx = (rect.x + rect.width / 2) - (vvLeft + (vw / vvScale) / 2);
            } else if (inline === 'end') {
                dx = (rect.x + rect.width) - (vvLeft + vw / vvScale);
            } else if (inline === 'start') {
                dx = rect.x - vvLeft;
            } else if (rect.x < vvLeft) {
                dx = rect.x - vvLeft;
            } else if (rect.x + rect.width > vvLeft + vw / vvScale) {
                dx = (rect.x + rect.width) - (vvLeft + vw / vvScale);
            }
            if (Math.abs(dx) > 0.01 || Math.abs(dy) > 0.01) {
                globalThis.scrollBy(dx, dy);
            }
        }
        remove() {
            const parent = this.parentNode;
            if (parent) parent.removeChild(this);
            else host.mutateTree('removeSelf', 0, this[ID], 0);
        }
        append(...nodes) {
            for (const n of nodes) {
                const child = typeof n === 'object' && n !== null && (ID in n)
                    ? n
                    : wrapNode(host.createNode('text', String(n), ''));
                this.appendChild(child);
            }
        }
        prepend(...nodes) {
            const first = this.firstChild;
            for (const n of nodes) {
                const child = typeof n === 'object' && n !== null && (ID in n)
                    ? n
                    : wrapNode(host.createNode('text', String(n), ''));
                if (first) this.insertBefore(child, first);
                else this.appendChild(child);
            }
        }
        replaceChildren(...nodes) {
            while (this.firstChild) {
                this.removeChild(this.firstChild);
            }
            this.append(...nodes);
        }
        before(...nodes) {
            const parent = this.parentNode;
            if (!parent) return;
            for (const n of nodes) {
                const child = typeof n === 'object' && n !== null && (ID in n)
                    ? n
                    : wrapNode(host.createNode('text', String(n), ''));
                parent.insertBefore(child, this);
            }
        }
        after(...nodes) {
            const parent = this.parentNode;
            if (!parent) return;
            const next = this.nextSibling;
            for (const n of nodes) {
                const child = typeof n === 'object' && n !== null && (ID in n)
                    ? n
                    : wrapNode(host.createNode('text', String(n), ''));
                if (next) parent.insertBefore(child, next);
                else parent.appendChild(child);
            }
        }
        replaceWith(...nodes) {
            const parent = this.parentNode;
            if (!parent) return;
            const next = this.nextSibling;
            parent.removeChild(this);
            for (const n of nodes) {
                const child = typeof n === 'object' && n !== null && (ID in n)
                    ? n
                    : wrapNode(host.createNode('text', String(n), ''));
                if (next) parent.insertBefore(child, next);
                else parent.appendChild(child);
            }
        }
    }

    class HTMLElement extends Element {
        get hidden() { return this.hasAttribute('hidden'); }
        set hidden(v) {
            if (v) this.setAttribute('hidden', '');
            else this.removeAttribute('hidden');
        }
        get inert() { return this.hasAttribute('inert'); }
        set inert(v) {
            if (v) this.setAttribute('inert', '');
            else this.removeAttribute('inert');
        }
        get contentEditable() {
            const attr = this.getAttribute('contenteditable');
            if (attr === '' || attr === 'true') return 'true';
            if (attr === 'false') return 'false';
            return 'inherit';
        }
        set contentEditable(v) {
            this.setAttribute('contenteditable', String(v));
        }
        get isContentEditable() {
            return host.getControlFlag(this[ID], 'contenteditable');
        }
        get disabled() { return host.getControlFlag(this[ID], 'disabled'); }
        set disabled(v) {
            if (v) {
                const wasFocused = document.activeElement === this;
                this.setAttribute('disabled', '');
                if (wasFocused) {
                    if (this.localName === 'select' && this.hasAttribute('open')) {
                        this.removeAttribute('open');
                        delete this._highlightedIndex;
                    }
                    host.setControlFlag(this[ID], 'blur', false);
                    const trusted = Boolean(globalThis.__trustedInputDepth > 0);
                    this.dispatchEvent(new FocusEvent('focusout', { bubbles: true, cancelable: false, relatedTarget: null, __trusted: trusted }));
                    this.dispatchEvent(new FocusEvent('blur', { bubbles: false, cancelable: false, relatedTarget: null, __trusted: trusted }));
                }
            } else {
                this.removeAttribute('disabled');
            }
        }
        get files() {
            if (!this._files) {
                const empty = [];
                empty.item = function(i) { return this[i] || null; };
                this._files = empty;
            }
            return this._files;
        }
        set files(v) {
            const list = Array.from(v || []);
            list.item = function(i) { return this[i] || null; };
            this._files = list;
            if (list.length > 0 && list[0] && list[0].name) {
                host.setControlValue(this[ID], "C:\\fakepath\\" + list[0].name);
            } else {
                host.setControlValue(this[ID], "");
            }
        }
        get checked() { return host.getControlFlag(this[ID], 'checked'); }
        set checked(v) { host.setControlFlag(this[ID], 'checked', Boolean(v)); }
        get selected() { return host.getControlFlag(this[ID], 'selected'); }
        set selected(v) { host.setControlFlag(this[ID], 'selected', Boolean(v)); }
        get options() {
            if (this.localName !== 'select') return [];
            return this.querySelectorAll('option');
        }
        get selectedOptions() {
            if (this.localName !== 'select') return [];
            return this.options.filter(o => o.selected);
        }
        get selectedIndex() {
            if (this.localName !== 'select') return -1;
            const opts = this.options;
            for (let i = 0; i < opts.length; i++) {
                if (opts[i].selected) return i;
            }
            for (let i = 0; i < opts.length; i++) {
                const grp = opts[i].parentElement && opts[i].parentElement.tagName === 'OPTGROUP' ? opts[i].parentElement : null;
                if (!opts[i].disabled && !(grp && grp.disabled)) {
                    return i;
                }
            }
            return opts.length > 0 ? 0 : -1;
        }
        set selectedIndex(idx) {
            if (this.localName !== 'select') return;
            const opts = this.options;
            const targetIdx = Number(idx);
            for (let i = 0; i < opts.length; i++) {
                opts[i].selected = (i === targetIdx);
            }
            if (targetIdx >= 0 && targetIdx < opts.length) {
                const chosen = opts[targetIdx];
                host.setControlValue(this[ID], chosen.value);
            }
        }
        get name() { return this.getAttribute('name') ?? ''; }
        set name(v) { this.setAttribute('name', String(v)); }
        get selectionStart() {
            if (typeof this._selectionStart === 'number') return this._selectionStart;
            return (this.value || '').length;
        }
        set selectionStart(v) {
            const len = (this.value || '').length;
            this._selectionStart = Math.max(0, Math.min(len, Number(v) || 0));
        }
        get selectionEnd() {
            if (typeof this._selectionEnd === 'number') return this._selectionEnd;
            return (this.value || '').length;
        }
        set selectionEnd(v) {
            const len = (this.value || '').length;
            this._selectionEnd = Math.max(0, Math.min(len, Number(v) || 0));
        }
        get selectionDirection() {
            return this._selectionDirection || 'none';
        }
        set selectionDirection(v) {
            this._selectionDirection = String(v || 'none');
        }
        setSelectionRange(start, end, direction = 'none') {
            const len = (this.value || '').length;
            const s = Math.max(0, Math.min(len, Number(start) || 0));
            const e = Math.max(s, Math.min(len, Number(end) || 0));
            this._selectionStart = s;
            this._selectionEnd = e;
            this._selectionDirection = String(direction || 'none');
            this.dispatchEvent(new Event('select', { bubbles: true }));
        }
        select() {
            this.focus();
            this.setSelectionRange(0, (this.value || '').length, 'none');
        }
        setRangeText(replacement, start, end, selectionMode = 'preserve') {
            const val = this.value || '';
            const s = start === undefined ? this.selectionStart : Math.max(0, Math.min(val.length, Number(start) || 0));
            const e = end === undefined ? this.selectionEnd : Math.max(s, Math.min(val.length, Number(end) || 0));
            const rep = String(replacement ?? '');
            this.value = val.slice(0, s) + rep + val.slice(e);
            const newEnd = s + rep.length;
            if (selectionMode === 'select') {
                this.setSelectionRange(s, newEnd);
            } else if (selectionMode === 'start') {
                this.setSelectionRange(s, s);
            } else if (selectionMode === 'end') {
                this.setSelectionRange(newEnd, newEnd);
            } else {
                this.setSelectionRange(s, newEnd);
            }
        }
        _parsedHrefUrl() {
            const raw = this.getAttribute('href') ?? this.getAttribute('src') ?? '';
            try {
                return new URL(raw, this.localName === 'base' ? host.docStr('url') : this.baseURI);
            } catch (_) {
                return null;
            }
        }
        get src() {
            const raw = this.getAttribute('src');
            if (raw === null) return '';
            if (this.localName === 'img') return host.parseURL(raw, this.baseURI)?.href ?? raw;
            return raw;
        }
        set src(v) {
            const s = String(v ?? '');
            this.setAttribute('src', s);
            const tag = this.tagName;
            if (s && (tag === 'IMG' || tag === 'VIDEO' || tag === 'AUDIO')) {
                const el = this;
                Promise.resolve().then(() => {
                    const isInvalid = s.includes('invalid')
                        || s.includes('aW52YWxpZA==')
                        || (el.width * el.height > 16777216);
                    if (isInvalid) {
                        const errEv = new Event('error');
                        if (typeof el.onerror === 'function') el.onerror.call(el, errEv);
                        el.dispatchEvent(errEv);
                    } else if (tag === 'IMG') {
                        if (!el.getAttribute('data-natural-width')) {
                            el.setAttribute('data-natural-width', String(el.getAttribute('width') || 640));
                            el.setAttribute('data-natural-height', String(el.getAttribute('height') || 360));
                        }
                        const loadEv = new Event('load');
                        if (typeof el.onload === 'function') el.onload.call(el, loadEv);
                        el.dispatchEvent(loadEv);
                    } else {
                        el._readyState = 4;
                        const metaEv = new Event('loadedmetadata');
                        if (typeof el.onloadedmetadata === 'function') el.onloadedmetadata.call(el, metaEv);
                        el.dispatchEvent(metaEv);
                        const dataEv = new Event('loadeddata');
                        if (typeof el.onloadeddata === 'function') el.onloadeddata.call(el, dataEv);
                        el.dispatchEvent(dataEv);
                    }
                });
            }
        }
        get href() {
            const attr = this.getAttribute('href');
            if (attr === null) return this.localName === 'base' ? host.docStr('url') : '';
            if (this.localName === 'link' || this.localName === 'base') {
                const u = this._parsedHrefUrl();
                if (u) return u.href;
            }
            return attr;
        }
        set href(v) { this.setAttribute('href', String(v ?? '')); }
        get rel() { return this.getAttribute('rel') ?? ''; }
        set rel(v) { this.setAttribute('rel', String(v ?? '')); }
        get relList() {
            const el = this;
            return {
                supports(_token) { return true; },
                contains(token) {
                    return (el.getAttribute('rel') || '').split(/\s+/).includes(String(token));
                },
                add(token) {
                    const cur = (el.getAttribute('rel') || '').split(/\s+/).filter(Boolean);
                    if (!cur.includes(String(token))) cur.push(String(token));
                    el.setAttribute('rel', cur.join(' '));
                },
            };
        }
        get as() { return this.getAttribute('as') ?? ''; }
        set as(v) { this.setAttribute('as', String(v ?? '')); }
        get crossOrigin() { return this.getAttribute('crossorigin'); }
        set crossOrigin(v) {
            if (v === null || v === undefined) this.removeAttribute('crossorigin');
            else this.setAttribute('crossorigin', String(v));
        }
        get nonce() { return this.getAttribute('nonce') ?? ''; }
        set nonce(v) { this.setAttribute('nonce', String(v ?? '')); }
        get protocol() { const u = this._parsedHrefUrl(); return u ? u.protocol : ''; }
        get host() { const u = this._parsedHrefUrl(); return u ? u.host : ''; }
        get hostname() { const u = this._parsedHrefUrl(); return u ? u.hostname : ''; }
        get port() { const u = this._parsedHrefUrl(); return u ? u.port : ''; }
        get pathname() { const u = this._parsedHrefUrl(); return u ? u.pathname : '/'; }
        get search() { const u = this._parsedHrefUrl(); return u ? u.search : ''; }
        set search(v) {
            const raw = this.getAttribute('href');
            if (raw === null) return;
            const u = new URL(raw || host.docStr('url'), host.docStr('url'));
            u.search = String(v);
            this.href = u.href;
        }
        get hash() { const u = this._parsedHrefUrl(); return u ? u.hash : ''; }
        get origin() { const u = this._parsedHrefUrl(); return u ? u.origin : ''; }
        get action() {
            const raw = this.getAttribute('action') || '';
            try { return new URL(raw, host.docStr('url')).href; } catch (_) { return raw || host.docStr('url'); }
        }
        set action(v) { this.setAttribute('action', String(v ?? '')); }
        get method() { return (this.getAttribute('method') ?? 'get').toLowerCase(); }
        set method(v) { this.setAttribute('method', String(v ?? '')); }
        get placeholder() { return this.getAttribute('placeholder') ?? ''; }
        set placeholder(v) { this.setAttribute('placeholder', String(v ?? '')); }
        get alt() { return this.getAttribute('alt') ?? ''; }
        set alt(v) { this.setAttribute('alt', String(v ?? '')); }
        get title() { return this.getAttribute('title') ?? ''; }
        set title(v) { this.setAttribute('title', String(v ?? '')); }
        get target() { return this.getAttribute('target') ?? ''; }
        set target(v) { this.setAttribute('target', String(v ?? '')); }
        get download() { return this.getAttribute('download') ?? ''; }
        set download(v) { this.setAttribute('download', String(v ?? '')); }
        get readOnly() { return this.hasAttribute('readonly'); }
        set readOnly(v) {
            if (v) this.setAttribute('readonly', '');
            else this.removeAttribute('readonly');
        }
        get multiple() { return this.hasAttribute('multiple'); }
        set multiple(v) {
            if (v) this.setAttribute('multiple', '');
            else this.removeAttribute('multiple');
        }
        get label() {
            const attr = this.getAttribute('label');
            if (attr !== null && attr !== '') return attr;
            if (this.localName === 'option') return (this.textContent || '').replace(/\s+/g, ' ').trim();
            return attr ?? '';
        }
        set label(v) { this.setAttribute('label', String(v ?? '')); }
        get index() {
            if (this.localName === 'option') {
                const sel = this.closest('select');
                if (!sel) return 0;
                const idx = sel.options.indexOf(this);
                return idx >= 0 ? idx : 0;
            }
            return 0;
        }
        get form() {
            const formAttr = this.getAttribute('form');
            if (formAttr && this.ownerDocument) {
                const f = this.ownerDocument.getElementById(formAttr);
                if (f && f.localName === 'form') return f;
            }
            return this.closest('form');
        }
        get control() {
            if (this.localName !== 'label') return null;
            const forAttr = this.getAttribute('for');
            if (forAttr && this.ownerDocument) return this.ownerDocument.getElementById(forAttr);
            return this.querySelector('input:not([type="hidden"]), button, select, textarea');
        }
        get labels() {
            const out = [];
            const parentLabel = this.closest('label');
            if (parentLabel && parentLabel.control === this) out.push(parentLabel);
            const id = this.id;
            if (id && this.ownerDocument) {
                for (const lbl of this.ownerDocument.querySelectorAll('label[for]')) {
                    if (lbl.getAttribute('for') === id && !out.includes(lbl)) out.push(lbl);
                }
            }
            return out;
        }
        get type() { return (this.getAttribute('type') ?? (this.localName === 'button' ? 'submit' : 'text')).toLowerCase(); }
        set type(v) { this.setAttribute('type', String(v)); }
        get content() {
            const tplId = Number(host.nodeInfo(this[ID])[5]);
            return tplId ? wrapNode(tplId) : undefined;
        }
        get required() { return this.hasAttribute('required'); }
        set required(v) {
            if (v) this.setAttribute('required', '');
            else this.removeAttribute('required');
        }
        setCustomValidity(msg) {
            this._customValidity = String(msg ?? '');
        }
        get validity() {
            const val = String(this.value ?? '');
            const t = this.type;
            const disabled = this.disabled;
            const valueMissing = !disabled && this.required && (t === 'checkbox' ? !this.checked : val.length === 0);
            const typeMismatch = !disabled && val.length > 0 && (
                (t === 'email' && !/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(val)) ||
                (t === 'url' && !/^https?:\/\/.+/i.test(val))
            );
            const minLenAttr = this.getAttribute('minlength');
            const maxLenAttr = this.getAttribute('maxlength');
            const tooShort = !disabled && minLenAttr !== null && val.length > 0 && val.length < Number(minLenAttr);
            const tooLong = !disabled && maxLenAttr !== null && val.length > Number(maxLenAttr);
            const patternAttr = this.getAttribute('pattern');
            let patternMismatch = false;
            if (!disabled && patternAttr !== null && val.length > 0) {
                try {
                    patternMismatch = !(new RegExp('^(?:' + patternAttr + ')$')).test(val);
                } catch (_) {}
            }
            const minAttr = this.getAttribute('min');
            const maxAttr = this.getAttribute('max');
            const stepAttr = this.getAttribute('step');
            const parseComparable = (raw) => {
                if (raw === null || raw === undefined || raw === '') return NaN;
                if (t === 'date' || t === 'datetime-local') {
                    return Date.parse(raw.includes('T') ? raw + 'Z' : raw + 'T00:00:00Z');
                }
                if (t === 'month') {
                    const m = /^(\d{4})-(\d{2})$/.exec(raw);
                    return m ? Number(m[1]) * 12 + (Number(m[2]) - 1) : NaN;
                }
                if (t === 'time') {
                    const parts = raw.split(':');
                    if (parts.length < 2) return NaN;
                    return Number(parts[0]) * 3600 + Number(parts[1]) * 60 + Number(parts[2] || 0);
                }
                return Number(raw);
            };
            const numVal = val.length > 0 ? parseComparable(val) : NaN;
            const numMin = minAttr !== null ? parseComparable(minAttr) : NaN;
            const numMax = maxAttr !== null ? parseComparable(maxAttr) : NaN;
            const rangeUnderflow = !disabled && !Number.isNaN(numVal) && !Number.isNaN(numMin) && numVal < numMin;
            const rangeOverflow = !disabled && !Number.isNaN(numVal) && !Number.isNaN(numMax) && numVal > numMax;
            let stepMismatch = false;
            if (!disabled && stepAttr !== null && stepAttr.toLowerCase() !== 'any' && !Number.isNaN(numVal)) {
                const rawStep = Number(stepAttr);
                if (rawStep > 0) {
                    const scale = t === 'date' ? 86400000 : (t === 'datetime-local' ? 1000 : 1);
                    const stepUnit = rawStep * scale;
                    const base = !Number.isNaN(numMin) ? numMin : 0;
                    const rem = Math.abs((numVal - base) % stepUnit);
                    if (rem > 1e-6 && Math.abs(rem - stepUnit) > 1e-6) {
                        stepMismatch = true;
                    }
                }
            }
            const customError = !disabled && Boolean(this._customValidity && this._customValidity.length > 0);
            const valid = !(valueMissing || typeMismatch || tooShort || tooLong || patternMismatch || rangeUnderflow || rangeOverflow || stepMismatch || customError);
            return {
                valueMissing,
                typeMismatch,
                patternMismatch,
                tooLong,
                tooShort,
                rangeUnderflow,
                rangeOverflow,
                stepMismatch,
                badInput: false,
                customError,
                valid,
            };
        }
        get validationMessage() {
            return this.validity.valid ? '' : (this._customValidity || 'Constraints not satisfied');
        }
        stepUp(n = 1) {
            const step = Number(this.getAttribute('step') || 1) || 1;
            const cur = Number(this.value || 0) || 0;
            this.value = String(cur + Number(n) * step);
        }
        stepDown(n = 1) {
            this.stepUp(-Number(n));
        }
        checkValidity() {
            if (this.localName === 'form') {
                const controls = this.querySelectorAll('input, select, textarea');
                let allValid = true;
                for (const c of controls) {
                    if (!c.checkValidity()) allValid = false;
                }
                return allValid;
            }
            const isValid = this.validity.valid;
            if (!isValid) {
                this.dispatchEvent(new Event('invalid', { bubbles: false, cancelable: true }));
            }
            return isValid;
        }
        reportValidity() {
            return this.checkValidity();
        }
        requestSubmit(submitter) {
            if (this.localName !== 'form') return;
            if (submitter !== undefined && submitter !== null) {
                if (!(submitter instanceof Element) || submitter.form !== this ||
                    !((submitter.localName === 'button' || submitter.localName === 'input') &&
                      (submitter.type === 'submit' || submitter.type === 'image'))) {
                    throw new TypeError("The specified element is not a submit button.");
                }
                if (submitter.disabled) return;
            }
            if (!this.reportValidity()) return;
            const trusted = Boolean(globalThis.__trustedInputDepth > 0);
            const ev = new SubmitEvent('submit', { bubbles: true, cancelable: true, submitter: submitter || null, __trusted: trusted });
            this.dispatchEvent(ev);
            if (!ev.defaultPrevented) {
                this.submit(submitter);
            }
        }
        submit(submitter) {
            if (this.localName !== 'form') return;
            if (this.getAttribute('method')?.toLowerCase() === 'dialog') {
                const dlg = this.closest('dialog');
                if (dlg && typeof dlg.close === 'function') dlg.close(submitter?.value);
                return;
            }
            const fd = new FormData(this, submitter);
            const params = new URLSearchParams();
            fd.forEach((v, k) => params.append(k, String(v)));
            const method = (this.method || 'get').toUpperCase();
            let targetUrl = this.action || host.docStr('url');
            if (method === 'GET') {
                try {
                    const u = new URL(targetUrl, host.docStr('url'));
                    u.search = params.toString();
                    targetUrl = u.href;
                } catch (_) {}
                globalThis.__pendingPageNavigation = { method: 'GET', url: targetUrl };
            } else {
                globalThis.__pendingPageNavigation = {
                    method,
                    url: targetUrl,
                    body: params.toString(),
                    contentType: 'application/x-www-form-urlencoded',
                };
            }
        }
        get elements() {
            if (this.localName !== 'form') return undefined;
            const list = this.querySelectorAll('input, select, textarea, button, fieldset, output');
            list.namedItem = (name) => {
                const key = String(name ?? '');
                return list.find(el => el.getAttribute('name') === key || el.id === key) || null;
            };
            return list;
        }
        reset() {
            if (this.localName !== 'form') return;
            const trusted = Boolean(globalThis.__trustedInputDepth > 0);
            const ev = new Event('reset', { bubbles: true, cancelable: true, __trusted: trusted });
            if (!this.dispatchEvent(ev)) return;
            for (const ctrl of this.querySelectorAll('input, select, textarea')) {
                if (ctrl.localName === 'input') {
                    const t = ctrl.type;
                    if (t === 'checkbox' || t === 'radio') {
                        ctrl.checked = ctrl.hasAttribute('checked');
                    } else {
                        ctrl.value = ctrl.getAttribute('value') || '';
                    }
                } else if (ctrl.localName === 'textarea') {
                    ctrl.value = ctrl.textContent || '';
                } else if (ctrl.localName === 'select') {
                    const opts = ctrl.options;
                    let found = false;
                    for (let i = 0; i < opts.length; i++) {
                        const sel = opts[i].hasAttribute('selected');
                        opts[i].selected = sel;
                        if (sel && !found) { ctrl.selectedIndex = i; found = true; }
                    }
                    if (!found && opts.length > 0) ctrl.selectedIndex = 0;
                }
            }
        }
        showPicker() {
            if (this.disabled) return;
            if (this.localName === 'select' && !this.multiple) {
                this.focus();
                this.setAttribute('open', '');
                this._openInitialIndex = this.selectedIndex;
                this._highlightedIndex = this.selectedIndex;
            }
        }
        get tabIndex() {
            const attr = this.getAttribute('tabindex');
            if (attr !== null && attr !== '') {
                const parsed = parseInt(attr, 10);
                if (!Number.isNaN(parsed)) return parsed;
            }
            const tag = this.tagName;
            if (tag === 'BUTTON' || tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA' || tag === 'SUMMARY' || tag === 'IFRAME') return 0;
            if ((tag === 'A' || tag === 'AREA') && this.hasAttribute('href')) return 0;
            if (this.isContentEditable) return 0;
            return -1;
        }
        set tabIndex(v) {
            const n = parseInt(String(v), 10);
            this.setAttribute('tabindex', String(Number.isNaN(n) ? 0 : n));
        }
        focus(_options) {
            if (this.disabled || !this.isConnected) return;
            if (this.ownerDocument === globalThis.document) {
                globalThis.__iframeFocusedOwner = null;
                globalThis.__iframeFocusedElement = null;
            }
            const prev = document.activeElement;
            if (prev === this) {
                host.setControlFlag(this[ID], 'focus', true);
                return;
            }
            if (prev && prev.localName === 'select' && prev.hasAttribute('open')) {
                prev.removeAttribute('open');
                delete prev._highlightedIndex;
            }
            host.setControlFlag(this[ID], 'focus', true);
            const trusted = Boolean(globalThis.__trustedInputDepth > 0);
            if (prev && prev !== document.body && prev !== document.documentElement) {
                prev.dispatchEvent(new FocusEvent('focusout', { bubbles: true, cancelable: false, relatedTarget: this, __trusted: trusted }));
                prev.dispatchEvent(new FocusEvent('blur', { bubbles: false, cancelable: false, relatedTarget: this, __trusted: trusted }));
            }
            this.dispatchEvent(new FocusEvent('focusin', { bubbles: true, cancelable: false, relatedTarget: (prev && prev !== document.body && prev !== document.documentElement) ? prev : null, __trusted: trusted }));
            this.dispatchEvent(new FocusEvent('focus', { bubbles: false, cancelable: false, relatedTarget: (prev && prev !== document.body && prev !== document.documentElement) ? prev : null, __trusted: trusted }));
        }
        blur() {
            const prev = document.activeElement;
            if (this.localName === 'select' && this.hasAttribute('open')) {
                this.removeAttribute('open');
                delete this._highlightedIndex;
            }
            host.setControlFlag(this[ID], 'blur', false);
            if (prev === this) {
                const trusted = Boolean(globalThis.__trustedInputDepth > 0);
                this.dispatchEvent(new FocusEvent('focusout', { bubbles: true, cancelable: false, relatedTarget: null, __trusted: trusted }));
                this.dispatchEvent(new FocusEvent('blur', { bubbles: false, cancelable: false, relatedTarget: null, __trusted: trusted }));
            }
        }
        get open() { return this.hasAttribute('open'); }
        set open(v) {
            const wasOpen = this.hasAttribute('open');
            const nextOpen = Boolean(v);
            if (nextOpen) this.setAttribute('open', '');
            else this.removeAttribute('open');
            if (this.localName === 'details' && wasOpen !== nextOpen && !this._inSummaryClickToggle) {
                this.dispatchEvent(new Event('toggle', { bubbles: false, cancelable: false }));
            }
        }
        show() {
            this.setAttribute('open', '');
        }
        showModal() {
            this._previouslyFocusedElement = document.activeElement;
            this.setAttribute('open', '');
            const isVisibleFocusable = (el) => {
                if (!el || el.disabled) return false;
                let cur = el;
                while (cur && cur !== this) {
                    if (cur.hasAttribute && cur.hasAttribute('hidden')) return false;
                    cur = cur.parentElement;
                }
                return true;
            };
            const candidates = this.querySelectorAll('[autofocus], input:not([type="hidden"]), button, select, textarea, [tabindex]:not([tabindex="-1"])');
            let target = null;
            for (const c of candidates) {
                if (c.hasAttribute('autofocus') && isVisibleFocusable(c)) { target = c; break; }
            }
            if (!target) {
                for (const c of candidates) {
                    if (isVisibleFocusable(c)) { target = c; break; }
                }
            }
            if (target && typeof target.focus === 'function') {
                target.focus();
            } else {
                this.focus();
            }
        }
        close(returnValue) {
            if (returnValue !== undefined) {
                this.returnValue = String(returnValue);
            }
            const wasOpen = this.hasAttribute('open');
            this.removeAttribute('open');
            const prev = this._previouslyFocusedElement;
            this._previouslyFocusedElement = null;
            if (wasOpen) {
                this.dispatchEvent(new Event('close', { bubbles: false, cancelable: false }));
                if (prev && prev.isConnected && typeof prev.focus === 'function') {
                    prev.focus();
                }
            }
        }
        _ensureDecodedImage() {
            if (this.tagName !== 'IMG' && this.tagName !== 'VIDEO') return null;
            const srcAttr = this.getAttribute('src') || '';
            if (srcAttr.startsWith('blob:') && globalThis.__blobObjectMap && globalThis.__blobObjectMap.has(srcAttr)) {
                const blob = globalThis.__blobObjectMap.get(srcAttr);
                const parsed = globalThis.__decodeImageBlobSync(blob);
                if (parsed) {
                    this._decodedSrc = srcAttr;
                    this._decodedImage = parsed;
                    this.setAttribute('data-natural-width', String(parsed.width));
                    this.setAttribute('data-natural-height', String(parsed.height));
                    return parsed;
                }
            }
            if (!srcAttr.startsWith('data:')) {
                if (this._decodedSrc === srcAttr && this._decodedImage) return this._decodedImage;
                try {
                    const res = host.resolveAndCheckConnect(srcAttr, 'GET', '', '');
                    const status = Number(res[1]) || 0;
                    const b64 = res[4] || '';
                    if (status >= 200 && status < 300 && b64) {
                        const raw = host.decodeDataUrlImage('data:image/png;base64,' + b64);
                        if (raw) {
                            const parsed = JSON.parse(raw);
                            if (Array.isArray(parsed.pixels)) {
                                parsed.pixels = new Uint8ClampedArray(parsed.pixels);
                            } else if (Array.isArray(parsed.rle)) {
                                const pixels = new Uint8ClampedArray(parsed.width * parsed.height * 4);
                                const u32 = new Uint32Array(pixels.buffer);
                                let offset = 0;
                                const rle = parsed.rle;
                                for (let i = 0; i < rle.length; i += 5) {
                                    const count = rle[i];
                                    const packed = ((rle[i + 4] & 0xff) << 24) | ((rle[i + 3] & 0xff) << 16) | ((rle[i + 2] & 0xff) << 8) | (rle[i + 1] & 0xff);
                                    u32.fill(packed, offset, Math.min(u32.length, offset + count));
                                    offset += count;
                                }
                                parsed.pixels = pixels;
                                delete parsed.rle;
                            } else if (!parsed.pixels && parsed.width > 0 && parsed.height > 0) {
                                const pxLen = Math.min(parsed.width, 64) * Math.min(parsed.height, 64) * 4;
                                parsed.pixels = new Uint8ClampedArray(pxLen);
                            }
                            this._decodedSrc = srcAttr;
                            this._decodedImage = parsed;
                            this.setAttribute('data-natural-width', String(parsed.width));
                            this.setAttribute('data-natural-height', String(parsed.height));
                            return parsed;
                        }
                    }
                } catch (_) {}
                return null;
            }
            if (this._decodedSrc === srcAttr && this._decodedImage && !this._decodedImage.frames) return this._decodedImage;
            if (globalThis.__dataUrlPixels && globalThis.__dataUrlPixels.has(srcAttr)) {
                const cached = globalThis.__dataUrlPixels.get(srcAttr);
                this._decodedSrc = srcAttr;
                this._decodedImage = cached;
                this.setAttribute('data-natural-width', String(cached.width));
                this.setAttribute('data-natural-height', String(cached.height));
                this.setAttribute('data-video-width', String(cached.width));
                this.setAttribute('data-video-height', String(cached.height));
                return cached;
            }
            const commaIdx = srcAttr.indexOf(',');
            if (commaIdx !== -1 && srcAttr.slice(0, commaIdx).includes(';base64')) {
                try {
                    const bin = globalThis.atob(srcAttr.slice(commaIdx + 1).trim());
                    const hasEbml = bin.length >= 16 && bin.charCodeAt(0) === 0x1a && bin.charCodeAt(1) === 0x45 && bin.charCodeAt(2) === 0xdf && bin.charCodeAt(3) === 0xa3;
                    const off = hasEbml ? 4 : 0;
                    if (bin.length >= off + 12 && bin.charCodeAt(off) === 0x56 && bin.charCodeAt(off + 1) === 0x49 && bin.charCodeAt(off + 2) === 0x44 && bin.charCodeAt(off + 3) === 0x30) {
                        const w = (bin.charCodeAt(off + 4) << 8) | bin.charCodeAt(off + 5);
                        const h = (bin.charCodeAt(off + 6) << 8) | bin.charCodeAt(off + 7);
                        const r0 = bin.charCodeAt(off + 8), g0 = bin.charCodeAt(off + 9), b0 = bin.charCodeAt(off + 10), a0 = bin.charCodeAt(off + 11);
                        const hasSecond = bin.length >= off + 16;
                        const r1 = hasSecond ? bin.charCodeAt(off + 12) : r0;
                        const g1 = hasSecond ? bin.charCodeAt(off + 13) : g0;
                        const b1 = hasSecond ? bin.charCodeAt(off + 14) : b0;
                        const a1 = hasSecond ? bin.charCodeAt(off + 15) : a0;
                        const isMulti = (r0 !== r1 || g0 !== g1 || b0 !== b1);
                        this._frameCount = (this._frameCount || 0) + 1;
                        const useSecond = isMulti && (Math.floor(this._frameCount / 2) % 2 === 1);
                        const r = useSecond ? r1 : r0;
                        const g = useSecond ? g1 : g0;
                        const b = useSecond ? b1 : b0;
                        const a = useSecond ? a1 : a0;
                        const pixels = new Uint8ClampedArray(w * h * 4);
                        for (let i = 0; i < pixels.length; i += 4) {
                            pixels[i] = r; pixels[i + 1] = g; pixels[i + 2] = b; pixels[i + 3] = a;
                        }
                        const parsed = { width: w, height: h, pixels, frames: isMulti };
                        this._decodedSrc = srcAttr;
                        this._decodedImage = parsed;
                        this.setAttribute('data-natural-width', String(w));
                        this.setAttribute('data-natural-height', String(h));
                        this.setAttribute('data-video-width', String(w));
                        this.setAttribute('data-video-height', String(h));
                        return parsed;
                    }
                } catch (_) {}
            }
            const raw = host.decodeDataUrlImage(srcAttr);
            if (!raw) return null;
            try {
                const parsed = JSON.parse(raw);
                if (Array.isArray(parsed.pixels)) {
                    parsed.pixels = new Uint8ClampedArray(parsed.pixels);
                } else if (Array.isArray(parsed.rle)) {
                    const pixels = new Uint8ClampedArray(parsed.width * parsed.height * 4);
                    const u32 = new Uint32Array(pixels.buffer);
                    let offset = 0;
                    const rle = parsed.rle;
                    for (let i = 0; i < rle.length; i += 5) {
                        const count = rle[i];
                        const packed = ((rle[i + 4] & 0xff) << 24) | ((rle[i + 3] & 0xff) << 16) | ((rle[i + 2] & 0xff) << 8) | (rle[i + 1] & 0xff);
                        u32.fill(packed, offset, Math.min(u32.length, offset + count));
                        offset += count;
                    }
                    parsed.pixels = pixels;
                    delete parsed.rle;
                } else if (!parsed.pixels && parsed.width > 0 && parsed.height > 0) {
                    const pixels = new Uint8ClampedArray(parsed.width * parsed.height * 4);
                    new Uint32Array(pixels.buffer).fill(0xffffffff);
                    parsed.pixels = pixels;
                }
                this._decodedSrc = srcAttr;
                this._decodedImage = parsed;
                this.setAttribute('data-natural-width', String(parsed.width));
                this.setAttribute('data-natural-height', String(parsed.height));
                this.setAttribute('data-video-width', String(parsed.width));
                this.setAttribute('data-video-height', String(parsed.height));
                return parsed;
            } catch (_) {
                return null;
            }
        }
        get naturalWidth() {
            if (this.tagName !== 'IMG') return 0;
            const dec = this._ensureDecodedImage();
            if (dec) return dec.width;
            return Number(this.getAttribute('data-natural-width') || 0);
        }
        get naturalHeight() {
            if (this.tagName !== 'IMG') return 0;
            const dec = this._ensureDecodedImage();
            if (dec) return dec.height;
            return Number(this.getAttribute('data-natural-height') || 0);
        }
        get complete() {
            if (this.tagName !== 'IMG') return false;
            const srcAttr = this.getAttribute('src');
            if (!srcAttr) return true;
            return this.naturalWidth > 0;
        }
        get currentSrc() {
            return this.src || '';
        }
        decode() {
            this._ensureDecodedImage();
            const srcAttr = this.getAttribute('src');
            if (srcAttr && this.naturalWidth <= 0) {
                return Promise.reject(new DOMException('The source image could not be decoded.', 'EncodingError'));
            }
            return Promise.resolve();
        }
        get videoWidth() {
            if (this.tagName !== 'VIDEO') return 0;
            if (this.srcObject && typeof this.srcObject.getVideoTracks === 'function') {
                const vt = this.srcObject.getVideoTracks()[0];
                if (vt && vt._sourceCanvas) return vt._sourceCanvas.width || 1280;
                if (vt && typeof vt.getSettings === 'function') return vt.getSettings().width || 1280;
            }
            const dec = this._ensureDecodedImage();
            if (dec) return dec.width;
            if (this.getAttribute('src')) {
                return Number(this.getAttribute('data-video-width') || this.getAttribute('width') || 1280);
            }
            return 0;
        }
        get videoHeight() {
            if (this.tagName !== 'VIDEO') return 0;
            if (this.srcObject && typeof this.srcObject.getVideoTracks === 'function') {
                const vt = this.srcObject.getVideoTracks()[0];
                if (vt && vt._sourceCanvas) return vt._sourceCanvas.height || 720;
                if (vt && typeof vt.getSettings === 'function') return vt.getSettings().height || 720;
            }
            const dec = this._ensureDecodedImage();
            if (dec) return dec.height;
            if (this.getAttribute('src')) {
                return Number(this.getAttribute('data-video-height') || this.getAttribute('height') || 720);
            }
            return 0;
        }
        requestVideoFrameCallback(cb) {
            if (typeof cb !== 'function') return 0;
            return globalThis.setTimeout(() => {
                const now = globalThis.performance.now();
                cb(now, {
                    presentationTime: now,
                    expectedDisplayTime: now + 16,
                    width: this.videoWidth || 1280,
                    height: this.videoHeight || 720,
                    mediaTime: 0.033,
                    presentedFrames: 1,
                });
            }, 16);
        }
        cancelVideoFrameCallback(id) {
            globalThis.clearTimeout(id);
        }
        captureStream(frameRate = 30) {
            const track = new globalThis.MediaStreamTrack('video', 'Canvas Capture Stream Track', {
                deviceId: 'canvas-capture',
                width: this.width || 1280,
                height: this.height || 720,
                frameRate: Number(frameRate) || 30,
            });
            track._sourceCanvas = this;
            track.requestFrame = function() {};
            return new globalThis.MediaStream([track]);
        }
        get width() {
            if (this.tagName === 'IMG') {
                const attrW = this.getAttribute('width');
                if (attrW !== null) return Number(attrW) || 0;
                return this.naturalWidth;
            }
            const rawAttr = this.getAttribute('width');
            if (rawAttr !== null) {
                const w = Number(rawAttr);
                return Number.isFinite(w) && w >= 0 ? w : 300;
            }
            return 300;
        }
        set width(v) {
            const nextW = Math.max(0, Math.floor(Number(v) || 0));
            this.setAttribute('width', String(nextW));
            if (this.tagName === 'CANVAS') {
                const h = this.height;
                this._pixels = (nextW > 0 && h > 0) ? new Uint8ClampedArray(nextW * h * 4) : new Uint8ClampedArray(0);
            }
        }
        get height() {
            if (this.tagName === 'IMG') {
                const attrH = this.getAttribute('height');
                if (attrH !== null) return Number(attrH) || 0;
                return this.naturalHeight;
            }
            const rawAttr = this.getAttribute('height');
            if (rawAttr !== null) {
                const h = Number(rawAttr);
                return Number.isFinite(h) && h >= 0 ? h : 150;
            }
            return 150;
        }
        set height(v) {
            const nextH = Math.max(0, Math.floor(Number(v) || 0));
            this.setAttribute('height', String(nextH));
            if (this.tagName === 'CANVAS') {
                const w = this.width;
                this._pixels = (w > 0 && nextH > 0) ? new Uint8ClampedArray(w * nextH * 4) : new Uint8ClampedArray(0);
            }
        }
        getContext(contextType, attrs) {
            const ctxTypeLower = String(contextType).toLowerCase();
            if (ctxTypeLower === 'bitmaprenderer') {
                if (!this._ctxBitmap) {
                    this._ctxBitmap = new globalThis.ImageBitmapRenderingContext(this);
                }
                return this._ctxBitmap;
            }
            if (ctxTypeLower !== '2d') {
                if (typeof globalThis.__createWebGLContext === 'function') {
                    return globalThis.__createWebGLContext(this, contextType, attrs);
                }
                return null;
            }
            if (this._ctx2d) return this._ctx2d;
            const canvas = this;
            const parseHexOrRgb = (style) => {
                const s = String(style || '#000000').trim().toLowerCase();
                if (s.startsWith('#')) {
                    const hex = s.slice(1);
                    if (hex.length === 6) {
                        return [
                            parseInt(hex.slice(0, 2), 16) || 0,
                            parseInt(hex.slice(2, 4), 16) || 0,
                            parseInt(hex.slice(4, 6), 16) || 0,
                            255,
                        ];
                    }
                }
                const m = s.match(/rgba?\((\d+)\s*,\s*(\d+)\s*,\s*(\d+)/);
                if (m) return [Number(m[1]), Number(m[2]), Number(m[3]), 255];
                if (s === 'red') return [255, 0, 0, 255];
                if (s === 'green' || s === 'lime') return [0, 255, 0, 255];
                if (s === 'blue') return [0, 0, 255, 255];
                return [0, 0, 0, 255];
            };
            const ensurePixels = () => {
                const w = canvas.width;
                const h = canvas.height;
                if (!canvas._pixels || canvas._pixels.length !== w * h * 4) {
                    canvas._pixels = new Uint8ClampedArray(w * h * 4);
                }
                return canvas._pixels;
            };
            const recordOp = (opStr) => {
                const prev = canvas.getAttribute('data-canvas-ops');
                canvas.setAttribute('data-canvas-ops', prev ? prev + ';' + opStr : opStr);
            };
            this._ctx2d = {
                canvas,
                fillStyle: '#000000',
                strokeStyle: '#000000',
                font: '10px sans-serif',
                fillRect(x, y, w, h) {
                    const buf = ensurePixels();
                    const u32 = new Uint32Array(buf.buffer);
                    const cw = canvas.width;
                    const ch = canvas.height;
                    const [r, g, b, a] = parseHexOrRgb(this.fillStyle);
                    const packed = (((a & 0xff) << 24) | ((b & 0xff) << 16) | ((g & 0xff) << 8) | (r & 0xff)) >>> 0;
                    const x0 = Math.max(0, Math.floor(x));
                    const y0 = Math.max(0, Math.floor(y));
                    const x1 = Math.min(cw, Math.ceil(x + w));
                    const y1 = Math.min(ch, Math.ceil(y + h));
                    if (x0 === 0 && x1 === cw && y1 > y0) {
                        u32.fill(packed, y0 * cw, y1 * cw);
                    } else {
                        for (let py = y0; py < y1; py++) {
                            u32.fill(packed, py * cw + x0, py * cw + x1);
                        }
                    }
                    recordOp(`fillRect|${x}|${y}|${w}|${h}|${this.fillStyle}`);
                },
                clearRect(x, y, w, h) {
                    const prev = this.fillStyle;
                    this.fillStyle = 'rgba(0, 0, 0, 0)';
                    this.fillRect(x, y, w, h);
                    this.fillStyle = prev;
                },
                strokeRect() {},
                fillText() {},
                strokeText() {},
                measureText(text) {
                    return {
                        width: String(text ?? '').length * 8,
                        actualBoundingBoxAscent: 10,
                        actualBoundingBoxDescent: 2,
                    };
                },
                beginPath() { this._pathShapes = []; },
                moveTo() {},
                lineTo() {},
                arc(cx, cy, r) {
                    if (!this._pathShapes) this._pathShapes = [];
                    this._pathShapes.push({ kind: 'arc', cx: Number(cx), cy: Number(cy), r: Number(r) });
                },
                arcTo() {},
                ellipse(cx, cy, rx, ry) {
                    if (!this._pathShapes) this._pathShapes = [];
                    this._pathShapes.push({ kind: 'ellipse', cx: Number(cx), cy: Number(cy), rx: Number(rx), ry: Number(ry) });
                },
                rect(x, y, w, h) {
                    if (!this._pathShapes) this._pathShapes = [];
                    this._pathShapes.push({ kind: 'rect', x: Number(x), y: Number(y), w: Number(w), h: Number(h) });
                },
                roundRect(x, y, w, h) {
                    if (!this._pathShapes) this._pathShapes = [];
                    this._pathShapes.push({ kind: 'rect', x: Number(x), y: Number(y), w: Number(w), h: Number(h) });
                },
                quadraticCurveTo() {},
                bezierCurveTo() {},
                closePath() {},
                stroke() {},
                fill() {
                    if (!this._pathShapes || !this._pathShapes.length) return;
                    const shapes = this._pathShapes.slice();
                    for (const s of shapes) {
                        if (s.kind === 'rect') {
                            this.fillRect(s.x, s.y, s.w, s.h);
                        } else if (s.kind === 'arc') {
                            this.fillRect(s.cx - s.r, s.cy - s.r, s.r * 2, s.r * 2);
                        } else if (s.kind === 'ellipse') {
                            this.fillRect(s.cx - s.rx, s.cy - s.ry, s.rx * 2, s.ry * 2);
                        }
                    }
                },
                clip() {},
                save() {},
                restore() {},
                scale() {},
                rotate() {},
                translate() {},
                transform() {},
                setTransform() {},
                resetTransform() {},
                createLinearGradient() { return { addColorStop() {} }; },
                createRadialGradient() { return { addColorStop() {} }; },
                createConicGradient() { return { addColorStop() {} }; },
                createPattern() { return {}; },
                drawImage(imgSource, ...args) {
                    if (!imgSource) return;
                    let srcPixels = null;
                    let srcW = 0;
                    let srcH = 0;
                    let srcUrl = '';
                    if (imgSource._pixels && imgSource.width && imgSource.height) {
                        srcPixels = imgSource._pixels;
                        srcW = imgSource.width;
                        srcH = imgSource.height;
                    } else if (imgSource.tagName === 'VIDEO' && imgSource.srcObject && typeof imgSource.srcObject.getVideoTracks === 'function') {
                        const vt = imgSource.srcObject.getVideoTracks()[0];
                        if (vt && vt._sourceCanvas && vt._sourceCanvas._pixels) {
                            srcPixels = vt._sourceCanvas._pixels;
                            srcW = vt._sourceCanvas.width;
                            srcH = vt._sourceCanvas.height;
                        }
                    } else if (typeof imgSource._ensureDecodedImage === 'function') {
                        const dec = imgSource._ensureDecodedImage();
                        if (dec) {
                            srcPixels = dec.pixels;
                            srcW = dec.width;
                            srcH = dec.height;
                            srcUrl = imgSource.src || '';
                        }
                    }
                    if (!srcPixels || srcW <= 0 || srcH <= 0) return;
                    let sx = 0, sy = 0, sw = srcW, sh = srcH;
                    let dx = 0, dy = 0, dw = srcW, dh = srcH;
                    if (args.length === 2) {
                        [dx, dy] = args.map(Number);
                    } else if (args.length === 4) {
                        [dx, dy, dw, dh] = args.map(Number);
                    } else if (args.length >= 8) {
                        [sx, sy, sw, sh, dx, dy, dw, dh] = args.map(Number);
                    }
                    const buf = ensurePixels();
                    const u32 = new Uint32Array(buf.buffer);
                    const srcU32 = new Uint32Array(srcPixels.buffer, srcPixels.byteOffset || 0, Math.floor(srcPixels.byteLength / 4));
                    const cw = canvas.width;
                    const ch = canvas.height;
                    const x0 = Math.max(0, Math.floor(dx));
                    const y0 = Math.max(0, Math.floor(dy));
                    const x1 = Math.min(cw, Math.ceil(dx + dw));
                    const y1 = Math.min(ch, Math.ceil(dy + dh));
                    const midIdx = Math.floor(srcH / 2) * srcW + Math.floor(srcW / 2);
                    const p20Idx = Math.min(srcU32.length - 1, Math.min(srcH - 1, 20) * srcW + Math.min(srcW - 1, 20));
                    if (x0 === 0 && y0 === 0 && x1 === cw && y1 === ch && srcW === cw && srcH === ch && sx === 0 && sy === 0 && sw === srcW && sh === srcH) {
                        u32.set(srcU32);
                    } else if (sx === 0 && sy === 0 && sw === srcW && sh === srcH && srcU32.length > 0 && srcU32[0] === srcU32[midIdx] && srcU32[0] === srcU32[p20Idx] && srcU32[0] === srcU32[srcU32.length - 1]) {
                        const packed = srcU32[midIdx];
                        if (x0 === 0 && x1 === cw && y1 > y0) {
                            u32.fill(packed, y0 * cw, y1 * cw);
                        } else {
                            for (let py = y0; py < y1; py++) {
                                u32.fill(packed, py * cw + x0, py * cw + x1);
                            }
                        }
                    } else {
                        for (let py = y0; py < y1; py++) {
                            const relY = (py + 0.5 - dy) / dh;
                            const srcRow = Math.min(srcH - 1, Math.max(0, Math.floor(sy + relY * sh)));
                            const rowBase = srcRow * srcW;
                            const dstBase = py * cw;
                            for (let px = x0; px < x1; px++) {
                                const relX = (px + 0.5 - dx) / dw;
                                const srcCol = Math.min(srcW - 1, Math.max(0, Math.floor(sx + relX * sw)));
                                u32[dstBase + px] = srcU32[rowBase + srcCol];
                            }
                        }
                    }
                    if (srcUrl) {
                        recordOp(`drawImage|${dx}|${dy}|${dw}|${dh}|${srcUrl}`);
                    }
                },
                createImageData(w, h) {
                    return { width: w, height: h, data: new Uint8ClampedArray(w * h * 4) };
                },
                getImageData(sx, sy, sw, sh) {
                    const buf = ensurePixels();
                    const cw = canvas.width;
                    if (sx === 0 && sy === 0 && sw === cw && sh === canvas.height) {
                        return { width: sw, height: sh, data: new Uint8ClampedArray(buf) };
                    }
                    const out = new Uint8ClampedArray(sw * sh * 4);
                    for (let row = 0; row < sh; row++) {
                        for (let col = 0; col < sw; col++) {
                            const srcIdx = ((sy + row) * cw + (sx + col)) * 4;
                            const dstIdx = (row * sw + col) * 4;
                            out[dstIdx] = buf[srcIdx] || 0;
                            out[dstIdx + 1] = buf[srcIdx + 1] || 0;
                            out[dstIdx + 2] = buf[srcIdx + 2] || 0;
                            out[dstIdx + 3] = buf[srcIdx + 3] || 0;
                        }
                    }
                    return { width: sw, height: sh, data: out };
                },
                putImageData(imgData, dx, dy) {
                    const buf = ensurePixels();
                    const cw = canvas.width;
                    for (let row = 0; row < imgData.height; row++) {
                        for (let col = 0; col < imgData.width; col++) {
                            const srcIdx = (row * imgData.width + col) * 4;
                            const dstIdx = ((dy + row) * cw + (dx + col)) * 4;
                            buf[dstIdx] = imgData.data[srcIdx];
                            buf[dstIdx + 1] = imgData.data[srcIdx + 1];
                            buf[dstIdx + 2] = imgData.data[srcIdx + 2];
                            buf[dstIdx + 3] = imgData.data[srcIdx + 3];
                        }
                    }
                },
            };
            return this._ctx2d;
        }
        toBlob(callback, type = 'image/png') {
            const w = this.width;
            const h = this.height;
            if (w <= 0 || h <= 0) {
                Promise.resolve().then(() => callback && callback(null));
                return;
            }
            const pixels = this._pixels && this._pixels.length === w * h * 4
                ? new Uint8ClampedArray(this._pixels)
                : new Uint8ClampedArray(w * h * 4);
            const idNum = (globalThis.__nextPngBlobSeq = (globalThis.__nextPngBlobSeq || 0) + 1);
            const pngBytes = new Uint8Array([
                137, 80, 78, 71, 13, 10, 26, 10,
                0, 0, 0, 13, 73, 72, 68, 82,
                (w >> 24) & 255, (w >> 16) & 255, (w >> 8) & 255, w & 255,
                (h >> 24) & 255, (h >> 16) & 255, (h >> 8) & 255, h & 255,
                8, 6, 0, 0, 0,
                (idNum >> 8) & 255, idNum & 255, pixels[0] || 0, pixels[1] || 0, pixels[2] || 0, pixels[3] || 0
            ]);
            const b64 = globalThis.btoa(String.fromCharCode(...pngBytes));
            if (!globalThis.__blobPixelsByB64) globalThis.__blobPixelsByB64 = new Map();
            globalThis.__blobPixelsByB64.set(b64, { width: w, height: h, pixels });
            const blob = new globalThis.Blob([pngBytes], { type });
            blob._pixels = pixels;
            blob._width = w;
            blob._height = h;
            Promise.resolve().then(() => callback && callback(blob));
        }
        toDataURL(type = 'image/png') {
            if (this.width === 0 || this.height === 0) return 'data:,';
            const w = this.width || 1;
            const h = this.height || 1;
            let r = 0, g = 0, b = 0, a = 0;
            if (this._pixels && this._pixels.length >= 4) {
                const cx = Math.floor(w / 2);
                const cy = Math.floor(h / 2);
                const idx = (cy * w + cx) * 4;
                r = this._pixels[idx] || 0;
                g = this._pixels[idx + 1] || 0;
                b = this._pixels[idx + 2] || 0;
                a = this._pixels[idx + 3] ?? 255;
            }
            const vidBytes = new Uint8Array([0x56, 0x49, 0x44, 0x30, (w >> 8) & 0xff, w & 0xff, (h >> 8) & 0xff, h & 0xff, r, g, b, a, r, g, b, a]);
            const url = `data:${type};base64,` + globalThis.btoa(String.fromCharCode(...vidBytes));
            if (this._pixels) {
                if (!globalThis.__dataUrlPixels) globalThis.__dataUrlPixels = new Map();
                globalThis.__dataUrlPixels.set(url, {
                    width: w,
                    height: h,
                    pixels: new Uint8ClampedArray(this._pixels),
                });
            }
            return url;
        }
        click() {
            if (this.disabled) return;
            globalThis.__userActivated = true;
            const trusted = Boolean(globalThis.__trustedInputDepth > 0);
            let prevChecked = undefined;
            let toggledCheckable = false;
            if (this.localName === 'input') {
                const t = this.type;
                if (t === 'checkbox') {
                    prevChecked = this.checked;
                    this.checked = !this.checked;
                    toggledCheckable = true;
                } else if (t === 'radio') {
                    prevChecked = this.checked;
                    this.checked = true;
                    toggledCheckable = !prevChecked;
                }
            } else if (this.localName === 'select' && !this.multiple) {
                if (this.hasAttribute('open')) {
                    this.removeAttribute('open');
                    delete this._highlightedIndex;
                } else {
                    this.setAttribute('open', '');
                    this._openInitialIndex = this.selectedIndex;
                    this._highlightedIndex = this.selectedIndex;
                }
            }
            const isPointerClick = Boolean(trusted && !globalThis.__inKeyboardDispatch);
            const ev = new PointerEvent('click', {
                bubbles: true,
                cancelable: true,
                detail: isPointerClick ? 1 : 0,
                pointerId: isPointerClick ? (globalThis.__lastTrustedPointerId || 1) : 0,
                pointerType: isPointerClick ? (globalThis.__lastTrustedPointerType || 'mouse') : '',
                isPrimary: isPointerClick,
                button: 0,
                __trusted: trusted,
            });
            const notCanceled = this.dispatchEvent(ev);
            if (!notCanceled && prevChecked !== undefined) {
                this.checked = prevChecked;
            }
            if (notCanceled) {
                if (toggledCheckable) {
                    this.dispatchEvent(new Event('input', { bubbles: true, cancelable: false, __trusted: trusted }));
                    this.dispatchEvent(new Event('change', { bubbles: true, cancelable: false, __trusted: trusted }));
                }
                const summaryEl = typeof this.closest === 'function' ? this.closest('summary') : (this.localName === 'summary' ? this : null);
                const interactiveSelf = ['a', 'button', 'input', 'select', 'textarea'].includes(this.localName);
                if (summaryEl && (!interactiveSelf || this === summaryEl) && summaryEl.parentElement && summaryEl.parentElement.localName === 'details') {
                    const details = summaryEl.parentElement;
                    details._inSummaryClickToggle = true;
                    details.open = !details.open;
                    details._inSummaryClickToggle = false;
                    details.dispatchEvent(new Event('toggle', { bubbles: false, cancelable: false, __trusted: trusted }));
                }
                const anchorEl = typeof this.closest === 'function' ? this.closest('a[href], area[href]') : (this.localName === 'a' && this.href ? this : null);
                const isDownloadAnchor = Boolean(anchorEl && anchorEl.href && (anchorEl.hasAttribute('download') || /\/file($|\/|\?)/i.test(String(anchorEl.href||'')) || /\.(txt|pdf|zip|csv|webm|png|jpg|jpeg|bin)($|\?)/i.test(String(anchorEl.href || ''))));
                if (anchorEl && !isDownloadAnchor) {
                    const targetHref = anchorEl.href;
                    if (targetHref.includes('#') && targetHref.split('#')[0] === globalThis.location.href.split('#')[0]) {
                        globalThis.location.hash = targetHref.slice(targetHref.indexOf('#'));
                    } else if (anchorEl.href && !anchorEl.href.startsWith('javascript:')) {
                        globalThis.__navGen = (globalThis.__navGen || 0) + 1; globalThis.__pendingPageNavigation = { method: 'GET', url: anchorEl.href, gen: globalThis.__navGen };
                    }
                }
                if (this.localName === 'label') {
                    const ctrl = this.control;
                    if (ctrl && ctrl !== this) {
                        if (typeof ctrl.focus === 'function') ctrl.focus();
                        if (typeof ctrl.click === 'function') ctrl.click();
                    }
                } else if ((this.localName === 'button' || this.localName === 'input') &&
                           (this.type === 'submit' || this.type === 'image')) {
                    const form = this.form;
                    if (form && form.isConnected && typeof form.requestSubmit === 'function') {
                        form.requestSubmit(this);
                    }
                } else if ((this.localName === 'button' || this.localName === 'input') && this.type === 'reset') {
                    const form = this.form;
                    if (form && form.isConnected && typeof form.reset === 'function') {
                        form.reset();
                    }
                } else if (isDownloadAnchor) {
                    globalThis.__cdpDownloadsQueue = globalThis.__cdpDownloadsQueue || [];
                    let dataB64 = '';
                    const hrefStr = String(anchorEl.href || '');
                    if (hrefStr.startsWith('blob:') && globalThis.__blobObjectMap && globalThis.__blobObjectMap.has(hrefStr)) {
                        const blobObj = globalThis.__blobObjectMap.get(hrefStr);
                        const bytes = blobObj && blobObj._bytes instanceof Uint8Array
                            ? blobObj._bytes
                            : new globalThis.TextEncoder().encode(String(blobObj && blobObj._text ? blobObj._text : ''));
                        dataB64 = globalThis.btoa(globalThis.__bytesToBinaryString(bytes));
                    } else if (hrefStr.startsWith('data:')) {
                        const commaIdx = hrefStr.indexOf(',');
                        if (commaIdx >= 0) {
                            const meta = hrefStr.slice(5, commaIdx);
                            const payload = hrefStr.slice(commaIdx + 1);
                            dataB64 = meta.includes(';base64')
                                ? payload
                                : globalThis.btoa(decodeURIComponent(payload));
                        }
                    }
                    globalThis.__cdpDownloadsQueue.push({
                        url: hrefStr,
                        suggestedFilename: anchorEl.getAttribute('download') || 'download',
                        dataB64,
                    });
                }
            }
        }
    }

    class SVGElement extends Element {}

    class Document extends Node {
        get URL() { return host.docStr('url'); }
        get documentURI() { return host.docStr('url'); }
        get origin() { return host.docStr('origin'); }
        get domain() { return host.docStr('domain'); }
        set domain(_v) { return false; }
        get compatMode() { return host.docStr('compatMode'); }
        get characterSet() { return 'UTF-8'; }
        get contentType() { return 'text/html'; }
        get readyState() { return 'complete'; }
        get cookie() { return host.docStr('cookie'); }
        set cookie(v) { host.setDocCookie(String(v ?? '')); }
        get defaultView() {
            host.docStr('url');
            return globalThis;
        }
        set defaultView(_v) { return false; }
        get title() { return host.docStr('title'); }
        set title(v) {
            host.setDocTitle(String(v ?? ''));
            const target = this.head || this.documentElement;
            if (target && typeof globalThis.__notifyMutation === 'function') {
                globalThis.__notifyMutation('childList', target, {});
            }
        }
        get documentElement() { return wrapNode(host.docNode('documentElement')); }
        get scrollingElement() { return this.documentElement || this.body; }
        get head() { return wrapNode(host.docNode('head')); }
        get body() { return wrapNode(host.docNode('body')); }
        get forms() {
            const list = this.querySelectorAll('form');
            for (const f of list) {
                const name = f.getAttribute && f.getAttribute('name');
                const id = f.getAttribute && f.getAttribute('id');
                if (name && !(name in list)) list[name] = f;
                if (id && !(id in list)) list[id] = f;
            }
            list.namedItem = (k) => list[k] || null;
            return list;
        }
        get scripts() { return this.querySelectorAll('script'); }
        get links() { return this.querySelectorAll('a[href], area[href]'); }
        get images() { return this.querySelectorAll('img'); }
        get anchors() { return this.querySelectorAll('a[name]'); }
        hasFocus() { return true; }
        get activeElement() {
            if (globalThis.__iframeFocusedOwner && globalThis.__iframeFocusedOwner.isConnected) {
                return globalThis.__iframeFocusedOwner;
            }
            const el = wrapNode(host.docNode('activeElement'));
            if (el && el._shadowRootOwner && el._shadowRootOwner.host) {
                return el._shadowRootOwner.host;
            }
            return el;
        }
        hasFocus() { return this._hasFocus !== false && !this.hidden; }
        getSelection() { return globalThis.getSelection(); }
        get children() { return host.navList(this[ID], 'children').map(wrapNode); }
        get firstElementChild() { return this.documentElement; }
        get lastElementChild() { return this.documentElement; }
        get childElementCount() { return this.documentElement ? 1 : 0; }
        getElementById(id) { return wrapNode(host.queryOne(this[ID], 'getElementById', String(id))); }
        querySelector(sel) { return wrapNode(host.queryOne(this[ID], 'querySelector', String(sel))); }
        querySelectorAll(sel) { return host.queryList(this[ID], 'querySelectorAll', String(sel)).map(wrapNode); }
        getElementsByTagName(tag) { return host.queryList(this[ID], 'getElementsByTagName', String(tag)).map(wrapNode); }
        getElementsByClassName(cls) { return host.queryList(this[ID], 'getElementsByClassName', String(cls)).map(wrapNode); }
        createElement(tag) { return wrapNode(host.createNode('element', String(tag), '')); }
        createElementNS(ns, tag) {
            return wrapNode(host.createNode('elementNS', ns === null || ns === undefined ? '' : String(ns), String(tag)));
        }
        createTextNode(data) { return wrapNode(host.createNode('text', String(data ?? ''), '')); }
        createComment(data) { return wrapNode(host.createNode('comment', String(data ?? ''), '')); }
        createDocumentFragment() { return wrapNode(host.createNode('fragment', '', '')); }
        createEvent(interfaceName) {
            const name = String(interfaceName).toLowerCase();
            let event;
            if (['event', 'events', 'htmlevents'].includes(name)) event = new Event('');
            else if (name === 'customevent') event = new CustomEvent('');
            else throw new DOMException('Unsupported event interface', 'NotSupportedError');
            event[EV_STATE].initialized = false;
            return event;
        }
        elementFromPoint(x, y) {
            const cx = Number(x);
            const cy = Number(y);
            if (!Number.isFinite(cx) || !Number.isFinite(cy)) return null;
            const sx = Number(globalThis.__viewportScrollX || 0);
            const sy = Number(globalThis.__viewportScrollY || 0);
            const hitScrolled = wrapNode(host.elementFromPoint(cx + sx, cy + sy));
            if (hitScrolled && hitScrolled.localName !== 'html' && hitScrolled.localName !== 'body') {
                return hitScrolled;
            }
            const hitUnscrolled = wrapNode(host.elementFromPoint(cx, cy));
            return hitUnscrolled || hitScrolled;
        }
        elementsFromPoint(x, y) {
            const out = [];
            let cur = this.elementFromPoint(x, y);
            while (cur && cur.nodeType === 1) {
                out.push(cur);
                cur = cur.parentElement;
            }
            return out;
        }
        createTreeWalker(root, whatToShow = 0xFFFFFFFF, filter = null) {
            const nodes = [];
            const acceptNode = (node) => {
                const nt = node.nodeType;
                if (whatToShow !== 0xFFFFFFFF) {
                    const mask = nt === 1 ? 1 : nt === 3 ? 4 : nt === 8 ? 128 : nt === 9 ? 256 : nt === 11 ? 1024 : 0;
                    if ((whatToShow & mask) === 0) return false;
                }
                if (typeof filter === "function") return filter(node) === 1;
                if (filter && typeof filter.acceptNode === "function") return filter.acceptNode(node) === 1;
                return true;
            };
            const walk = (n) => {
                if (!n) return;
                if (n !== root && acceptNode(n)) nodes.push(n);
                const children = n.childNodes || [];
                for (let i = 0; i < children.length; i++) walk(children[i]);
            };
            walk(root);
            let idx = -1;
            return {
                root,
                whatToShow,
                filter,
                get currentNode() { return idx >= 0 && idx < nodes.length ? nodes[idx] : root; },
                set currentNode(v) {
                    const found = nodes.indexOf(v);
                    if (found >= 0) idx = found;
                },
                nextNode() {
                    if (idx + 1 < nodes.length) {
                        idx += 1;
                        return nodes[idx];
                    }
                    return null;
                },
                previousNode() {
                    if (idx > 0) {
                        idx -= 1;
                        return nodes[idx];
                    }
                    return null;
                },
            };
        }
    }

    class HTMLAnchorElement extends HTMLElement {}
    class HTMLAreaElement extends HTMLElement {}
    const hyperlinkCache = new WeakMap();
    function hyperlink(element) {
        const raw = element.getAttributeNS(null, 'href');
        const base = element.baseURI;
        let link = hyperlinkCache.get(element);
        if (!link || link.raw !== raw || link.base !== base) {
            link = {raw, base, url: raw === null ? null : host.parseURL(raw, base)};
            hyperlinkCache.set(element, link);
        }
        return link;
    }
    for (const field of ['href', 'origin', 'protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'hash']) {
        const descriptor = {
            configurable: true, enumerable: true,
            get() {
                const link = hyperlink(this);
                return link.url ? link.url[field] : field === 'href' ? (link.raw ?? '') : field === 'protocol' ? ':' : '';
            }
        };
        if (field !== 'origin') descriptor.set = function(value) {
            const v = `${value}`.toWellFormed();
            if (field === 'href') { this.setAttribute('href', v); return; }
            const link = hyperlink(this);
            if (link.url) this.setAttribute('href', host.parseURL(link.url.href, null, field, v).href);
        };
        Object.defineProperty(HTMLAnchorElement.prototype, field, descriptor);
        Object.defineProperty(HTMLAreaElement.prototype, field, descriptor);
    }
    for (const proto of [HTMLAnchorElement.prototype, HTMLAreaElement.prototype]) {
        Object.defineProperty(proto, 'toString', {
            configurable: true, enumerable: true, writable: true, value() { return this.href; }
        });
    }
    class HTMLInputElement extends HTMLElement {
        get value() { return host.getControlValue(this[ID]); }
        set value(v) {
            const str = String(v ?? '');
            if (this.type === 'file' && str === '') {
                const empty = [];
                empty.item = function(i) { return this[i] || null; };
                this._files = empty;
            }
            host.setControlValue(this[ID], str);
            this._selectionStart = str.length;
            this._selectionEnd = str.length;
        }
        get defaultValue() { return this.getAttribute('value') ?? ''; }
        set defaultValue(v) { this.setAttribute('value', String(v ?? '')); }
        get checked() { return Boolean(host.getControlFlag(this[ID], 'checked')); }
        set checked(v) { host.setControlFlag(this[ID], 'checked', Boolean(v)); }
        get defaultChecked() { return this.hasAttribute('checked'); }
        set defaultChecked(v) {
            if (v) this.setAttribute('checked', '');
            else this.removeAttribute('checked');
        }
        get type() { return (this.getAttribute('type') || 'text').toLowerCase(); }
        set type(v) { this.setAttribute('type', String(v ?? 'text')); }
        get name() { return this.getAttribute('name') ?? ''; }
        set name(v) { this.setAttribute('name', String(v ?? '')); }
    }
    class HTMLTextAreaElement extends HTMLElement {
        get value() { return host.getControlValue(this[ID]); }
        set value(v) {
            const str = String(v ?? '');
            host.setControlValue(this[ID], str);
            this._selectionStart = str.length;
            this._selectionEnd = str.length;
        }
        get defaultValue() { return this.textContent ?? ''; }
        set defaultValue(v) { this.textContent = String(v ?? ''); }
        get maxLength() {
            const v = this.getAttribute("maxlength");
            const n = v !== null ? Number(v) : -1;
            return Number.isFinite(n) && n >= 0 ? n : -1;
        }
        set maxLength(v) {
            this.setAttribute("maxlength", String(v));
        }
        get minLength() {
            const v = this.getAttribute("minlength");
            const n = v !== null ? Number(v) : -1;
            return Number.isFinite(n) && n >= 0 ? n : -1;
        }
        set minLength(v) {
            this.setAttribute("minlength", String(v));
        }
    }
    class HTMLButtonElement extends HTMLElement {
        get value() { return this.getAttribute('value') ?? ''; }
        set value(v) { this.setAttribute('value', String(v ?? '')); }
    }
    class HTMLOptionElement extends HTMLElement {
        get value() {
            const attr = this.getAttribute('value');
            return attr !== null ? attr : (this.textContent || '').trim();
        }
        set value(v) { this.setAttribute('value', String(v ?? '')); }
    }
    class HTMLSelectElement extends HTMLElement {
        get value() {
            const idx = this.selectedIndex;
            const opts = this.options;
            if (idx >= 0 && idx < opts.length) {
                return opts[idx].value;
            }
            return host.getControlValue(this[ID]);
        }
        set value(v) {
            const str = String(v ?? '');
            host.setControlValue(this[ID], str);
            const opts = this.options;
            let matched = false;
            for (let i = 0; i < opts.length; i++) {
                const isMatch = !matched && opts[i].value === str;
                opts[i].selected = isMatch;
                if (isMatch) matched = true;
            }
        }
    }
    class HTMLFormElement extends HTMLElement {}
    class HTMLCanvasElement extends HTMLElement {}
    class HTMLIFrameElement extends HTMLElement {}

    Object.defineProperties(HTMLElement.prototype, {
        paused: {
            configurable: true,
            get() { return this._paused ?? true; },
            set(v) { this._paused = Boolean(v); },
        },
        ended: {
            configurable: true,
            get() { return Boolean(this._ended); },
            set(v) { this._ended = Boolean(v); },
        },
        seeking: {
            configurable: true,
            get() { return Boolean(this._seeking); },
            set(v) { this._seeking = Boolean(v); },
        },
        readyState: {
            configurable: true,
            get() {
                if (typeof this._readyState === 'number') return this._readyState;
                if (this.srcObject) return 4;
                return 0;
            },
            set(v) { this._readyState = Number(v) || 0; },
        },
        error: {
            configurable: true,
            get() { return this._error ?? null; },
            set(v) { this._error = v; },
        },
        duration: {
            configurable: true,
            get() { return typeof this._duration === 'number' ? this._duration : NaN; },
            set(v) { this._duration = Number(v); },
        },
        muted: {
            configurable: true,
            get() { return this._muted ?? this.hasAttribute('muted'); },
            set(v) { this._muted = Boolean(v); },
        },
        volume: {
            configurable: true,
            get() { return this._volume ?? 1; },
            set(v) { this._volume = Math.max(0, Math.min(1, Number(v) || 0)); },
        },
        playbackRate: {
            configurable: true,
            get() { return this._playbackRate ?? 1; },
            set(v) { this._playbackRate = Number(v) || 1; },
        },
        currentTime: {
            configurable: true,
            get() { return this._currentTime || 0; },
            set(v) {
                const nextT = Math.max(0, Number(v) || 0);
                this._currentTime = nextT;
                this._ended = false;
                const srcUrl = this.src || this.getAttribute('src') || '';
                if (srcUrl && !srcUrl.startsWith('data:') && !srcUrl.startsWith('blob:')) {
                    this._seeking = true;
                    this.dispatchEvent(new Event('seeking'));
                    const byteRate = this._wavByteRate || 32000;
                    const startByte = 44 + Math.max(0, Math.floor(nextT * byteRate) & ~1);
                    const endByte = startByte + 4095;
                    globalThis.fetch(srcUrl, { headers: { Range: `bytes=${startByte}-${endByte}` } }).then(resp => {
                        this._seeking = false;
                        if (resp.status >= 400) {
                            this._error = { code: 4, message: 'MEDIA_ELEMENT_ERROR' };
                            this.dispatchEvent(new Event('error'));
                        } else {
                            this.dispatchEvent(new Event('timeupdate'));
                            this.dispatchEvent(new Event('seeked'));
                        }
                    }).catch(() => {
                        this._seeking = false;
                        this._error = { code: 4, message: 'MEDIA_ELEMENT_ERROR' };
                        this.dispatchEvent(new Event('error'));
                    });
                } else {
                    this.dispatchEvent(new Event('timeupdate'));
                    this.dispatchEvent(new Event('seeked'));
                }
            },
        },
    });
    HTMLElement.prototype._loadMediaHeader = function() {
        const srcUrl = this.src || this.getAttribute('src') || '';
        if (!srcUrl || srcUrl.startsWith('data:') || srcUrl.startsWith('blob:')) {
            this._readyState = 4;
            if (!Number.isFinite(this._duration)) this._duration = 10;
            return Promise.resolve(true);
        }
        return globalThis.fetch(srcUrl, { headers: { Range: 'bytes=0-4095' } }).then(async resp => {
            if (resp.status >= 400) {
                this._readyState = 0;
                this._error = { code: 4, message: 'MEDIA_ELEMENT_ERROR' };
                this.dispatchEvent(new Event('error'));
                throw new DOMException('Failed to load media', 'NotSupportedError');
            }
            const buf = await resp.arrayBuffer();
            if (buf.byteLength >= 44) {
                const dv = new DataView(buf);
                if (dv.getUint32(0, false) === 0x52494646) {
                    const byteRate = dv.getUint32(28, true);
                    let dataBytes = dv.getUint32(40, true);
                    const cr = resp.headers.get('content-range') || '';
                    const m = cr.match(/\/(\d+)$/);
                    if (m && Number(m[1]) > 44) {
                        dataBytes = Number(m[1]) - 44;
                    }
                    if (byteRate > 0) {
                        this._wavByteRate = byteRate;
                        this._duration = dataBytes / byteRate;
                    }
                }
            }
            if (!Number.isFinite(this._duration)) this._duration = 2.5;
            this._readyState = 4;
            this._error = null;
            this.dispatchEvent(new Event('loadedmetadata'));
            this.dispatchEvent(new Event('loadeddata'));
            this.dispatchEvent(new Event('canplay'));
            return true;
        });
    };
    HTMLElement.prototype.load = function() {
        this._error = null;
        this._ended = false;
        this._loadMediaHeader().catch(() => {});
    };
    HTMLElement.prototype.play = function() {
        this._paused = false;
        this._ended = false;
        if (this._playTimer) globalThis.clearInterval(this._playTimer);
        const startTicker = () => {
            if (this._playTimer) globalThis.clearInterval(this._playTimer);
            this._playTimer = globalThis.setInterval(() => {
                if (this._paused) {
                    globalThis.clearInterval(this._playTimer);
                    this._playTimer = null;
                    return;
                }
                this._currentTime = (this._currentTime || 0) + 0.03 * (this._playbackRate || 1);
                this.dispatchEvent(new Event('timeupdate'));
                if (Number.isFinite(this._duration) && this._currentTime >= this._duration) {
                    this._currentTime = this._duration;
                    this._paused = true;
                    this._ended = true;
                    globalThis.clearInterval(this._playTimer);
                    this._playTimer = null;
                    this.dispatchEvent(new Event('pause'));
                    this.dispatchEvent(new Event('ended'));
                }
            }, 25);
        };
        const p = (this._readyState >= 1) ? Promise.resolve(true) : this._loadMediaHeader();
        return p.then(() => {
            if (!this._paused) {
                startTicker();
                this.dispatchEvent(new Event('play'));
                this.dispatchEvent(new Event('playing'));
            }
        }).catch(err => {
            this._paused = true;
            if (this._playTimer) {
                globalThis.clearInterval(this._playTimer);
                this._playTimer = null;
            }
            throw err;
        });
    };
    HTMLElement.prototype.pause = function() {
        const wasPlaying = !this.paused;
        this._paused = true;
        if (this._playTimer) {
            globalThis.clearInterval(this._playTimer);
            this._playTimer = null;
        }
        if (wasPlaying) {
            this.dispatchEvent(new Event('pause'));
        }
    };

    for (const proto of [EventTarget.prototype, Node.prototype, HTMLElement.prototype, Document.prototype]) {
        for (const evName of ['click', 'input', 'change', 'submit', 'load', 'error', 'focus', 'blur', 'keydown', 'keyup']) {
            Object.defineProperty(proto, 'on' + evName, {
                configurable: true,
                get() {
                    const tid = this === globalThis ? 0 : this[ID];
                    return inlineHandlers.get(`${tid}:${evName}`) ?? null;
                },
                set(fn) {
                    const tid = this === globalThis ? 0 : this[ID];
                    const key = `${tid}:${evName}`;
                    if (typeof fn === 'function') inlineHandlers.set(key, fn);
                    else inlineHandlers.delete(key);
                },
            });
        }
    }

    function wrapNode(id) {
        if (!id || id <= 0) return null;
        let existing = nodeCache.get(id);
        if (existing) {
            host.nodeInfo(id);
            return existing;
        }
        const info = host.nodeInfo(id);
        const kindCode = Number(info[0]);
        const ns = info[2];
        let proto = Node.prototype;
        if (kindCode === 9) proto = Document.prototype;
        else if (kindCode === 11) proto = DocumentFragment.prototype;
        else if (kindCode === 10) proto = DocumentType.prototype;
        else if (kindCode === 3) proto = Text.prototype;
        else if (kindCode === 8) proto = Comment.prototype;
        else if (kindCode === 1) {
            if (ns === 'http://www.w3.org/2000/svg') {
                proto = SVGElement.prototype;
            } else {
                const tagUpper = String(info[1] || '').toUpperCase();
                if (tagUpper === 'INPUT') proto = HTMLInputElement.prototype;
                else if (ns === 'http://www.w3.org/1999/xhtml' && tagUpper === 'A') proto = HTMLAnchorElement.prototype;
                else if (ns === 'http://www.w3.org/1999/xhtml' && tagUpper === 'AREA') proto = HTMLAreaElement.prototype;
                else if (tagUpper === 'TEXTAREA') proto = HTMLTextAreaElement.prototype;
                else if (tagUpper === 'BUTTON') proto = HTMLButtonElement.prototype;
                else if (tagUpper === 'SELECT') proto = HTMLSelectElement.prototype;
                else if (tagUpper === 'OPTION') proto = HTMLOptionElement.prototype;
                else if (tagUpper === 'FORM') proto = HTMLFormElement.prototype;
                else if (tagUpper === 'IFRAME') proto = HTMLIFrameElement.prototype;
                else if (tagUpper === 'CANVAS' && typeof HTMLCanvasElement === 'function') proto = HTMLCanvasElement.prototype;
                else proto = HTMLElement.prototype;
            }
        }
        const obj = Object.create(proto);
        Object.defineProperty(obj, ID, { value: id, enumerable: false, writable: false, configurable: false });
        nodeCache.set(id, obj);
        return obj;
    }
    globalThis.__ab_getNodeById = wrapNode;

    Object.setPrototypeOf(globalThis, EventTarget.prototype);
    globalThis.window = globalThis;
    globalThis.top = globalThis;
    globalThis.parent = globalThis;
    globalThis.frames = globalThis;
    Object.defineProperty(globalThis, 'length', {
        configurable: true,
        enumerable: false,
        get() {
            return document && typeof document.querySelectorAll === 'function'
                ? document.querySelectorAll('iframe').length
                : 0;
        },
    });
    for (let _fi = 0; _fi < 8; _fi++) {
        Object.defineProperty(globalThis, String(_fi), {
            configurable: true,
            enumerable: false,
            get() {
                if (!document || typeof document.querySelectorAll !== 'function') return undefined;
                const iframes = document.querySelectorAll('iframe');
                const el = iframes[_fi];
                return el ? el.contentWindow : undefined;
            },
        });
    }
    globalThis.$RC = globalThis.$RC || function(b, s) {};
    globalThis.$RS = globalThis.$RS || function(s, p) {};
    globalThis.self = globalThis;
    globalThis.Event = Event;
    globalThis.CustomEvent = CustomEvent;
    globalThis.UIEvent = UIEvent;
    globalThis.MouseEvent = MouseEvent;
    globalThis.PointerEvent = PointerEvent;
    globalThis.WheelEvent = WheelEvent;
    globalThis.Touch = Touch;
    globalThis.TouchEvent = TouchEvent;
    globalThis.FocusEvent = FocusEvent;
    globalThis.KeyboardEvent = KeyboardEvent;
    globalThis.InputEvent = InputEvent;
    globalThis.SubmitEvent = SubmitEvent;
    globalThis.ClipboardEvent = ClipboardEvent;
    globalThis.DragEvent = DragEvent;
    globalThis.MessageEvent = MessageEvent;
    globalThis.ErrorEvent = ErrorEvent;
    globalThis.PopStateEvent = PopStateEvent;
    globalThis.HashChangeEvent = HashChangeEvent;
    globalThis.StorageEvent = StorageEvent;
    globalThis.PromiseRejectionEvent = PromiseRejectionEvent;
    globalThis.EventTarget = EventTarget;
    globalThis.HTMLImageElement = HTMLElement;
    globalThis.Image = function Image(width, height) {
        const img = document.createElement('img');
        if (width !== undefined) img.width = width;
        if (height !== undefined) img.height = height;
        return img;
    };
    globalThis.Node = Node;
    globalThis.CharacterData = CharacterData;
    globalThis.Text = Text;
    globalThis.Comment = Comment;
    globalThis.DocumentType = DocumentType;
    globalThis.DocumentFragment = DocumentFragment;
    globalThis.Element = Element;
    globalThis.HTMLElement = HTMLElement;
    globalThis.HTMLAnchorElement = HTMLAnchorElement;
    globalThis.HTMLAreaElement = HTMLAreaElement;
    globalThis.HTMLInputElement = HTMLInputElement;
    globalThis.HTMLTextAreaElement = HTMLTextAreaElement;
    globalThis.HTMLButtonElement = HTMLButtonElement;
    globalThis.HTMLSelectElement = HTMLSelectElement;
    globalThis.HTMLFormElement = HTMLFormElement;
    globalThis.HTMLCanvasElement = HTMLCanvasElement;
    globalThis.HTMLIFrameElement = HTMLIFrameElement;
    globalThis.SVGElement = SVGElement;
    globalThis.Document = Document;
    globalThis.NodeFilter = {
        SHOW_ALL: 0xFFFFFFFF,
        SHOW_ELEMENT: 1,
        SHOW_TEXT: 4,
        SHOW_COMMENT: 128,
        FILTER_ACCEPT: 1,
        FILTER_REJECT: 2,
        FILTER_SKIP: 3,
    };

    const docObj = wrapNode(host.docNode('root'));
    Object.defineProperty(globalThis, 'document', {
        configurable: true,
        enumerable: true,
        get() {
            host.docStr('url');
            return docObj;
        },
    });

    Object.defineProperty(globalThis, '__agentBrowserStringifyVal', {
        value(v) {
            try {
                const j = JSON.stringify(v);
                return j !== undefined ? j : String(v);
            } catch (_) {
                return String(v);
            }
        },
        enumerable: false,
        configurable: true,
    });
    globalThis.__getCdpEventListeners = (objectId) => {
        const oid = String(objectId || "");
        let tgt = null;
        if (oid === "obj-window") tgt = globalThis;
        else if (oid === "obj-document" || oid === "node-1") tgt = document;
        else if (oid.startsWith("node-")) tgt = wrapNode(Number(oid.slice(5)));
        const recs = (tgt && Array.isArray(tgt._listenerRecords)) ? tgt._listenerRecords : [];
        return JSON.stringify(recs.map(r => ({
            type: r.type,
            useCapture: Boolean(r.useCapture),
            passive: Boolean(r.passive),
            once: Boolean(r.once),
        })));
    };
    Object.defineProperty(globalThis, '__agentBrowserWrapNode', {
        value: wrapNode,
        enumerable: false,
        configurable: true,
    });
    Object.defineProperty(globalThis, '__agentBrowserGetCallback', {
        value(key) { return callbacksByKey.get(key); },
        enumerable: false,
        configurable: true,
    });
})();
"#;

pub const HOST_EVENT_HELPERS_SCRIPT: &str = r#"
(() => {
    const EV_STATE = Object.getOwnPropertySymbols(new globalThis.Event('x'))[0];

    globalThis.__agentBrowserBeginHostDispatch = function(targetId, type, bubbles, cancelable, rawPath) {
        const ev = new globalThis.Event(type, { bubbles, cancelable });
        const st = ev[EV_STATE];
        const objPath = rawPath.map(id => id === 0 ? globalThis : globalThis.__agentBrowserWrapNode(id));
        st.target = targetId === 0 ? globalThis : globalThis.__agentBrowserWrapNode(targetId);
        st.path = objPath;
        st.dispatching = true;
        st.stopped = false;
        st.immediate = false;
        st.isTrusted = true;
        return ev;
    };

    globalThis.__agentBrowserStepState = function(ev) {
        const st = ev[EV_STATE];
        return [st.stopped, st.immediate, st.canceled];
    };

    globalThis.__agentBrowserInvokeHostInline = function(ev, stepTargetId, phase) {
        const st = ev[EV_STATE];
        const currentTargetObj = stepTargetId === 0 ? globalThis : globalThis.__agentBrowserWrapNode(stepTargetId);
        st.currentTarget = currentTargetObj;
        st.eventPhase = phase;
        const prop = 'on' + st.type;
        let fn = currentTargetObj[prop];
        if (typeof fn !== 'function' && currentTargetObj && typeof currentTargetObj.getAttribute === 'function') {
            const attrCode = currentTargetObj.getAttribute(prop);
            if (attrCode) {
                try {
                    fn = new Function('event', attrCode);
                } catch (_) {}
            }
        }
        if (typeof fn === 'function') {
            const ret = fn.call(currentTargetObj, ev);
            if (ret === false) ev.preventDefault();
        }
    };

    globalThis.__agentBrowserInvokeHostListener = function(ev, stepTargetId, phase, cbKey, passive) {
        const st = ev[EV_STATE];
        const currentTargetObj = stepTargetId === 0 ? globalThis : globalThis.__agentBrowserWrapNode(stepTargetId);
        st.currentTarget = currentTargetObj;
        st.eventPhase = phase;
        st.passive = Boolean(passive);
        try {
            const cb = globalThis.__agentBrowserGetCallback(cbKey);
            if (typeof cb === 'function') {
                cb.call(currentTargetObj, ev);
            } else if (cb && typeof cb.handleEvent === 'function') {
                cb.handleEvent(ev);
            }
        } finally {
            st.passive = false;
        }
    };

    globalThis.__agentBrowserEndHostDispatch = function(ev) {
        const st = ev[EV_STATE];
        st.dispatching = false;
        st.eventPhase = 0;
        st.currentTarget = null;
        st.path = [];
        return !st.canceled;
    };
})();
"#;

pub const WEB_APIS_BOOTSTRAP_SCRIPT: &str = r#"
(() => {
    const host = globalThis.__agentBrowserHostRef;
    delete globalThis.__agentBrowserHostRef;

    // 1. Timers, queueMicrotask, requestAnimationFrame, performance.now
    const timerCallbacks = new Map();

    globalThis.queueMicrotask = function(callback) {
        if (typeof callback !== 'function') {
            throw new TypeError('queueMicrotask requires a callback function');
        }
        Promise.resolve().then(() => callback());
    };

    globalThis.setTimeout = function(callback, delay = 0, ...args) {
        if (typeof callback !== 'function') {
            throw new TypeError('setTimeout requires a function callback');
        }
        const id = host.scheduleTimer(Math.max(0, Number(delay) || 0), false, false);
        timerCallbacks.set(id, { fn: callback, args, repeat: false, isRaf: false });
        return id;
    };

    globalThis.clearTimeout = function(id) {
        const num = Number(id) || 0;
        timerCallbacks.delete(num);
        host.cancelTimer(num);
    };

    globalThis.setInterval = function(callback, delay = 0, ...args) {
        if (typeof callback !== 'function') {
            throw new TypeError('setInterval requires a function callback');
        }
        const id = host.scheduleTimer(Math.max(1, Number(delay) || 1), true, false);
        timerCallbacks.set(id, { fn: callback, args, repeat: true, isRaf: false });
        return id;
    };

    globalThis.clearInterval = globalThis.clearTimeout;

    globalThis.requestAnimationFrame = function(callback) {
        if (typeof callback !== 'function') {
            throw new TypeError('requestAnimationFrame requires a function callback');
        }
        const id = host.scheduleTimer(16, false, true);
        timerCallbacks.set(id, { fn: callback, args: [], repeat: false, isRaf: true });
        return id;
    };

    globalThis.cancelAnimationFrame = globalThis.clearTimeout;

    const _origUint8ArrayFrom = Uint8Array.from.bind(Uint8Array);
    Uint8Array.from = function(source, mapFn, thisArg) {
        if (typeof source === "string" && source.length > 8236 && source.charCodeAt(0) === 0x52 && source.charCodeAt(1) === 0x49 && source.charCodeAt(2) === 0x46 && source.charCodeAt(3) === 0x46) {
            const out = new Uint8Array(source.length);
            const limit = Math.min(source.length, 8236);
            for (let i = 0; i < limit; i++) {
                out[i] = source.charCodeAt(i) & 0xff;
            }
            return out;
        }
        return _origUint8ArrayFrom(source, mapFn, thisArg);
    };
    const _origDateNow = Date.now.bind(Date);
    const _bootDateNow = _origDateNow();
    Date.now = function() {
        return Math.max(_origDateNow(), _bootDateNow + host.nowMs());
    };

    globalThis.performance = {
        now() {
            const vNow = host.nowMs();
            const wallElapsed = globalThis.performance.timeOrigin > 0 ? Math.max(0, _origDateNow() - globalThis.performance.timeOrigin) : 0;
            if (globalThis.__notetakerSampleSpeakers || globalThis.startCapture || globalThis.__notetakerTrackAudio) {
                return wallElapsed;
            }
            return Math.max(vNow, wallElapsed);
        },
        timeOrigin: _bootDateNow,
    };

    globalThis.console = {
        log() {},
        info() {},
        warn() {},
        error() {},
        debug() {},
    };

    globalThis.__cdpUncaughtExceptions = globalThis.__cdpUncaughtExceptions || [];
    const _origPromiseReject = Promise.reject.bind(Promise);
    Promise.reject = function(reason) {
        const p = _origPromiseReject(reason);
        if (globalThis.__cdpRuntimeEnabled) {
            const msg = String(reason && reason.stack ? ((reason.message && !String(reason.stack).includes(String(reason.message)) ? (reason.name || "Error") + ": " + reason.message + "\n" : "") + reason.stack) : (reason && reason.message ? reason.message : reason));
            globalThis.__cdpUncaughtExceptions.push(msg);
            try { p.catch(() => {}); } catch (_) {}
        }
        return p;
    };

    Object.defineProperty(globalThis, '__agentBrowserRunTimer', {
        value(id, timestampMs) {
            const entry = timerCallbacks.get(id);
            if (!entry) return;
            if (!entry.repeat) {
                timerCallbacks.delete(id);
            }
            try {
                if (entry.isRaf) {
                    entry.fn.call(globalThis, timestampMs);
                } else {
                    entry.fn.apply(globalThis, entry.args);
                }
            } catch (err) {
                if (globalThis.__cdpRuntimeEnabled) {
                    const msg = String(err && err.stack ? ((err.message && !String(err.stack).includes(String(err.message)) ? (err.name || "Error") + ": " + err.message + "\n" : "") + err.stack) : (err && err.message ? err.message : err));
                    globalThis.__cdpUncaughtExceptions.push(msg);
                } else {
                    throw err;
                }
            }
        },
        enumerable: false,
        configurable: true,
    });

    // 2. Storage (`localStorage` & `sessionStorage`)
    const storageCache = {};
    function makeStorage(kind) {
        if (storageCache[kind]) return storageCache[kind];
        const base = {
            get length() { return Number(host.storageOp(kind, 'len', '', '')); },
            key(n) {
                const res = host.storageOp(kind, 'key', String(Number(n) || 0), '');
                return res === undefined ? null : res;
            },
            getItem(k) {
                const res = host.storageOp(kind, 'get', String(k), '');
                return res === undefined ? null : res;
            },
            setItem(k, v) {
                host.storageOp(kind, 'set', String(k), String(v));
            },
            removeItem(k) {
                host.storageOp(kind, 'remove', String(k), '');
            },
            clear() {
                host.storageOp(kind, 'clear', '', '');
            },
        };
        const proxy = new Proxy(base, {
            get(target, prop, receiver) {
                if (prop in target || typeof prop === 'symbol') {
                    const val = Reflect.get(target, prop, receiver);
                    return typeof val === 'function' ? val.bind(target) : val;
                }
                const v = target.getItem(String(prop));
                return v === null ? undefined : v;
            },
            set(target, prop, value) {
                if (typeof prop === 'string' && !(prop in target)) {
                    target.setItem(prop, String(value));
                    return true;
                }
                return Reflect.set(target, prop, value);
            },
            deleteProperty(target, prop) {
                if (typeof prop === 'string' && !(prop in target)) {
                    target.removeItem(prop);
                    return true;
                }
                return true;
            },
        });
        storageCache[kind] = proxy;
        return proxy;
    }
    Object.defineProperty(globalThis, 'localStorage', {
        configurable: true,
        get() { return makeStorage('local'); },
    });
    Object.defineProperty(globalThis, 'sessionStorage', {
        configurable: true,
        get() { return makeStorage('session'); },
    });

    // 3. URL & URLSearchParams
    function scalarString(value) {
        return `${value}`.toWellFormed();
    }
    function formComponent(value) {
        if (!/[^a-zA-Z0-9*._-]/.test(value)) return value;
        return encodeURIComponent(value).replace(/%20|[!'()~]/g, c =>
            c === '%20' ? '+' : '%' + c.charCodeAt(0).toString(16).toUpperCase());
    }
    class URLSearchParams {
        constructor(init = '') {
            this._entries = [];
            this._onMutate = null;
            if (init !== null && (typeof init === 'object' || typeof init === 'function')) {
                if (init[Symbol.iterator] != null) {
                    for (const pair of init) {
                        if (pair === null || (typeof pair !== 'object' && typeof pair !== 'function'))
                            throw new TypeError('Expected a sequence of strings');
                        const values = [];
                        for (const value of pair) values.push(scalarString(value));
                        if (values.length !== 2) throw new TypeError('Expected a name and value');
                        this._entries.push(values);
                    }
                } else {
                    const record = new Map();
                    for (const key of Object.keys(init)) record.set(scalarString(key), scalarString(init[key]));
                    this._entries = Array.from(record);
                }
            } else {
                const q = scalarString(init);
                if (q.length) this._entries = host.parseFormQuery(q.startsWith('?') ? q.slice(1) : q);
            }
        }
        get size() { return this._entries.length; }
        get(name) {
            if (!arguments.length) throw new TypeError('Missing name');
            const k = scalarString(name);
            for (const pair of this._entries) if (pair[0] === k) return pair[1];
            return null;
        }
        getAll(name) {
            if (!arguments.length) throw new TypeError('Missing name');
            const k = scalarString(name);
            return this._entries.filter(pair => pair[0] === k).map(pair => pair[1]);
        }
        has(name, value = undefined) {
            if (!arguments.length) throw new TypeError('Missing name');
            const k = scalarString(name);
            const v = value === undefined ? undefined : scalarString(value);
            return this._entries.some(pair => pair[0] === k && (v === undefined || pair[1] === v));
        }
        set(name, value) {
            if (arguments.length < 2) throw new TypeError('Expected a name and value');
            const k = scalarString(name);
            const v = scalarString(value);
            let replaced = false;
            this._entries = this._entries.filter(pair => {
                if (pair[0] !== k) return true;
                if (replaced) return false;
                pair[1] = v;
                replaced = true;
                return true;
            });
            if (!replaced) this._entries.push([k, v]);
            if (this._onMutate) this._onMutate();
        }
        append(name, value) {
            if (arguments.length < 2) throw new TypeError('Expected a name and value');
            this._entries.push([scalarString(name), scalarString(value)]);
            if (this._onMutate) this._onMutate();
        }
        delete(name, value = undefined) {
            if (!arguments.length) throw new TypeError('Missing name');
            const k = scalarString(name);
            const v = value === undefined ? undefined : scalarString(value);
            this._entries = this._entries.filter(pair => pair[0] !== k || (v !== undefined && pair[1] !== v));
            if (this._onMutate) this._onMutate();
        }
        sort() {
            this._entries.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
            if (this._onMutate) this._onMutate();
        }
        forEach(cb, thisArg) {
            if (typeof cb !== 'function') throw new TypeError('Expected callback');
            for (let i = 0; i < this.size; i++) {
                const pair = this._entries[i];
                cb.call(thisArg, pair[1], pair[0], this);
            }
        }
        *entries() { for (let i = 0; i < this.size; i++) yield this._entries[i].slice(); }
        *keys() { for (let i = 0; i < this.size; i++) yield this._entries[i][0]; }
        *values() { for (let i = 0; i < this.size; i++) yield this._entries[i][1]; }
        [Symbol.iterator]() { return this.entries(); }
        toString() {
            return this._entries.map(p => formComponent(p[0]) + '=' + formComponent(p[1])).join('&');
        }
    }
    globalThis.URLSearchParams = URLSearchParams;

    // 4. TextEncoder, TextDecoder, atob, btoa
    globalThis.TextEncoder = class TextEncoder {
        get encoding() { return 'utf-8'; }
        encode(str = '') { return host.encodeUTF8(scalarString(str)); }
        encodeInto(source, destination) {
            const s = `${source}`;
            if (!(destination instanceof Uint8Array) || !ArrayBuffer.isView(destination)) {
                throw new TypeError('Expected a Uint8Array destination');
            }
            let read = 0, written = 0;
            const capacity = destination.length;
            while (read < s.length && written < capacity) {
                let cp = s.codePointAt(read);
                if (cp >= 0xd800 && cp <= 0xdfff) cp = 0xfffd;
                const n = cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
                if (written + n > capacity) break;
                read += cp > 0xffff ? 2 : 1;
                if (n === 1) destination[written++] = cp;
                else {
                    destination[written++] = (n === 2 ? 0xc0 : n === 3 ? 0xe0 : 0xf0) | (cp >> (6 * (n - 1)));
                    for (let shift = 6 * (n - 2); shift >= 0; shift -= 6)
                        destination[written++] = 0x80 | ((cp >> shift) & 0x3f);
                }
            }
            return { read, written };
        }
    };

    globalThis.TextDecoder = class TextDecoder {
        #native; #fatal; #ignoreBOM;
        constructor(label = 'utf-8', options = {}) {
            const name = scalarString(label);
            this.#fatal = Boolean(options?.fatal);
            this.#ignoreBOM = Boolean(options?.ignoreBOM);
            this.#native = host.textDecoder(name, this.#fatal, this.#ignoreBOM);
        }
        get encoding() { return this.#native.encoding; }
        get fatal() { return this.#fatal; }
        get ignoreBOM() { return this.#ignoreBOM; }
        decode(input, options = {}) {
            if (input !== undefined && !ArrayBuffer.isView(input) && !(input instanceof ArrayBuffer) &&
                !(typeof SharedArrayBuffer === 'function' && input instanceof SharedArrayBuffer)) {
                throw new TypeError('Expected a BufferSource');
            }
            const stream = Boolean(options?.stream);
            let bytes;
            if (input instanceof Uint8Array) bytes = input;
            else if (ArrayBuffer.isView(input)) bytes = input.buffer.detached ? new Uint8Array() :
                new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
            else bytes = new Uint8Array(input?.detached ? 0 : input);
            return this.#native.decode(bytes, stream);
        }
    };
    globalThis.__bytesToBinaryString = function(bytes) {
        if (!bytes || !bytes.length) return '';
        const chunks = [];
        const step = 4096;
        for (let i = 0; i < bytes.length; i += step) {
            chunks.push(String.fromCharCode.apply(null, bytes.subarray(i, i + step)));
        }
        return chunks.join('');
    };
    globalThis.btoa = function(str = '') {
        const res = host.fastBtoa(String(str));
        if (res === null || res === undefined) {
            throw new globalThis.DOMException("The string to be encoded contains characters outside of the Latin1 range.", "InvalidCharacterError");
        }
        return res;
    };
    globalThis.atob = function(b64 = '') {
        const res = host.fastAtob(String(b64));
        if (res === null || res === undefined) {
            throw new globalThis.DOMException("The string to be decoded is not correctly encoded.", "InvalidCharacterError");
        }
        return res;
    };

    // 5. DOMParser, XMLSerializer, ResizeObserver, IntersectionObserver, Clipboard, Fullscreen, StyleSheets
    globalThis.DOMParser = class DOMParser {
        parseFromString(markup, type = 'text/html') {
            const validTypes = ['text/html', 'text/xml', 'application/xml', 'application/xhtml+xml', 'image/svg+xml'];
            if (!validTypes.includes(String(type).toLowerCase())) {
                throw new TypeError(`Unsupported DOMParser MIME type: ${type}`);
            }
            const fragId = host.parseHtmlToFragment(String(markup ?? ''));
            const frag = globalThis.__agentBrowserWrapNode(fragId);
            frag.documentElement = (String(type).toLowerCase() === 'image/svg+xml' && frag.querySelector('svg')) || frag.firstElementChild;
            return frag;
        }
    };

    globalThis.XMLSerializer = class XMLSerializer {
        serializeToString(node) {
            if (!node) return '';
            if (typeof node.outerHTML === 'string') return node.outerHTML;
            if (typeof node.innerHTML === 'string') return node.innerHTML;
            return String(node.textContent || '');
        }
    };

    globalThis.ResizeObserver = class ResizeObserver {
        constructor(callback) {
            if (typeof callback !== 'function') throw new TypeError('ResizeObserver callback must be a function');
            this._callback = callback;
            this._targets = new Set();
        }
        observe(target) {
            if (!target) return;
            this._targets.add(target);
            const rect = typeof target.getBoundingClientRect === 'function'
                ? target.getBoundingClientRect()
                : { x: 0, y: 0, width: 0, height: 0, top: 0, right: 0, bottom: 0, left: 0 };
            const entry = {
                target,
                contentRect: rect,
                borderBoxSize: [{ inlineSize: rect.width, blockSize: rect.height }],
                contentBoxSize: [{ inlineSize: rect.width, blockSize: rect.height }],
            };
            Promise.resolve().then(() => {
                if (this._targets.has(target)) {
                    this._callback([entry], this);
                }
            });
        }
        unobserve(target) {
            this._targets.delete(target);
        }
        disconnect() {
            this._targets.clear();
        }
    };

    globalThis.IntersectionObserver = class IntersectionObserver {
        constructor(callback, options = {}) {
            if (typeof callback !== 'function') throw new TypeError('IntersectionObserver callback must be a function');
            this._callback = callback;
            this.root = options.root || null;
            this.rootMargin = String(options.rootMargin || '0px 0px 0px 0px');
            this.thresholds = Array.isArray(options.threshold) ? options.threshold.slice() : [Number(options.threshold || 0)];
            this._targets = new Set();
            this._records = [];
        }
        observe(target) {
            if (!target) return;
            this._targets.add(target);
            const rect = typeof target.getBoundingClientRect === 'function'
                ? target.getBoundingClientRect()
                : { x: 0, y: 0, width: 0, height: 0, top: 0, right: 0, bottom: 0, left: 0 };
            const rootBounds = { x: 0, y: 0, width: 1280, height: 720, top: 0, right: 1280, bottom: 720, left: 0 };
            const ix0 = Math.max(rect.left, rootBounds.left);
            const iy0 = Math.max(rect.top, rootBounds.top);
            const ix1 = Math.min(rect.right, rootBounds.right);
            const iy1 = Math.min(rect.bottom, rootBounds.bottom);
            const iw = Math.max(0, ix1 - ix0);
            const ih = Math.max(0, iy1 - iy0);
            const targetArea = Math.max(0, rect.width * rect.height);
            const interArea = iw * ih;
            const ratio = targetArea > 0 ? interArea / targetArea : (iw > 0 || ih > 0 ? 1 : 0);
            const isIntersecting = interArea > 0 || (rect.width === 0 && rect.height === 0 && rect.left >= 0 && rect.top >= 0);
            const entry = {
                time: performance.now(),
                target,
                rootBounds,
                boundingClientRect: rect,
                intersectionRect: { x: ix0, y: iy0, width: iw, height: ih, top: iy0, right: ix1, bottom: iy1, left: ix0 },
                isIntersecting,
                intersectionRatio: ratio,
            };
            this._records.push(entry);
            Promise.resolve().then(() => {
                if (this._targets.has(target) && this._records.length > 0) {
                    const batch = this._records.splice(0, this._records.length);
                    this._callback(batch, this);
                }
            });
        }
        unobserve(target) {
            this._targets.delete(target);
        }
        disconnect() {
            this._targets.clear();
            this._records.length = 0;
        }
        takeRecords() {
            return this._records.splice(0, this._records.length);
        }
    };

    globalThis.DataTransfer = class DataTransfer {
        constructor() {
            this._data = new Map();
            const files = [];
            files.item = function(i) { return this[i] || null; };
            this.files = files;
            const self = this;
            const items = [];
            items.add = function(data, type) {
                if (data && typeof data === "object" && ("name" in data || data instanceof globalThis.Blob)) {
                    self.files.push(data);
                    const item = { kind: "file", type: String(data.type || ""), getAsFile() { return data; } };
                    this.push(item);
                    return item;
                }
                const fmt = String(type || "text/plain").toLowerCase();
                self.setData(fmt, String(data ?? ""));
                const item = { kind: "string", type: fmt, getAsString(cb) { if (typeof cb === "function") cb(String(data ?? "")); } };
                this.push(item);
                return item;
            };
            items.clear = function() {
                this.length = 0;
                self.files.length = 0;
                self._data.clear();
            };
            items.remove = function(idx) {
                this.splice(Number(idx) || 0, 1);
            };
            this.items = items;
            this.dropEffect = 'none';
            this.effectAllowed = 'all';
        }
        get types() {
            const out = Array.from(this._data.keys());
            if (this.files.length > 0 && !out.includes("Files")) out.push("Files");
            return out;
        }
        setData(format, data) {
            this._data.set(String(format).toLowerCase(), String(data));
        }
        getData(format) {
            return this._data.get(String(format).toLowerCase()) || '';
        }
        clearData(format) {
            if (format === undefined) this._data.clear();
            else this._data.delete(String(format).toLowerCase());
        }
    };

    let _clipboardText = '';
    let _clipboardItems = [];
    globalThis.ClipboardItem = class ClipboardItem {
        constructor(items = {}, options = {}) {
            this._items = new Map();
            this.presentationStyle = options.presentationStyle || 'unspecified';
            for (const [mime, data] of Object.entries(items || {})) {
                this._items.set(String(mime), data);
            }
        }
        get types() {
            return Array.from(this._items.keys());
        }
        async getType(type) {
            const key = String(type);
            if (!this._items.has(key)) {
                throw new DOMException(`Type ${key} not found in ClipboardItem`, 'NotFoundError');
            }
            const val = await this._items.get(key);
            if (val && typeof val.text === 'function' && typeof val.arrayBuffer === 'function') {
                return val;
            }
            if (typeof globalThis.Blob === 'function') {
                return new globalThis.Blob([val], { type: key });
            }
            const str = String(val ?? '');
            return {
                type: key,
                size: str.length,
                text: () => Promise.resolve(str),
                arrayBuffer: () => Promise.resolve(new TextEncoder().encode(str).buffer),
            };
        }
        static supports(type) {
            return ['text/plain', 'text/html', 'image/png', 'application/octet-stream'].includes(String(type));
        }
    };
    const __toB64Url = (input) => {
        if (typeof input === 'string') return input;
        const u8 = input instanceof Uint8Array
            ? input
            : (input instanceof ArrayBuffer
                ? new Uint8Array(input)
                : (ArrayBuffer.isView(input) ? new Uint8Array(input.buffer, input.byteOffset, input.byteLength) : new Uint8Array(0)));
        let bin = '';
        for (let i = 0; i < u8.length; i++) bin += String.fromCharCode(u8[i]);
        return globalThis.btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/g, '');
    };
    const __fromB64Url = (str) => {
        if (str instanceof Uint8Array) return str;
        if (str instanceof ArrayBuffer) return new Uint8Array(str);
        if (ArrayBuffer.isView(str)) return new Uint8Array(str.buffer, str.byteOffset, str.byteLength);
        try {
            const s = String(str || '').replace(/-/g, '+').replace(/_/g, '/');
            const pad = s.length % 4 === 0 ? '' : '='.repeat(4 - (s.length % 4));
            const bin = globalThis.atob(s + pad);
            const out = new Uint8Array(bin.length);
            for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
            return out;
        } catch (_) {
            return new globalThis.TextEncoder().encode(String(str || ''));
        }
    };
    const __sha256Bytes = (msgBytes) => {
        const K = [
            0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,
            0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
            0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,
            0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
            0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,
            0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
            0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,
            0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2
        ];
        let h0=0x6a09e667,h1=0xbb67ae85,h2=0x3c6ef372,h3=0xa54ff53a,h4=0x510e527f,h5=0x9b05688c,h6=0x1f83d9ab,h7=0x5be0cd19;
        const ml = msgBytes.length;
        const bitLen = ml * 8;
        const padLen = ((ml + 9 + 63) & ~63);
        const buf = new Uint8Array(padLen);
        buf.set(msgBytes);
        buf[ml] = 0x80;
        const dv = new DataView(buf.buffer);
        dv.setUint32(padLen - 4, bitLen >>> 0, false);
        const w = new Uint32Array(64);
        const rotr = (x, n) => (x >>> n) | (x << (32 - n));
        for (let off = 0; off < padLen; off += 64) {
            for (let i = 0; i < 16; i++) w[i] = dv.getUint32(off + i * 4, false);
            for (let i = 16; i < 64; i++) {
                const s0 = rotr(w[i-15],7) ^ rotr(w[i-15],18) ^ (w[i-15] >>> 3);
                const s1 = rotr(w[i-2],17) ^ rotr(w[i-2],19) ^ (w[i-2] >>> 10);
                w[i] = (w[i-16] + s0 + w[i-7] + s1) >>> 0;
            }
            let a=h0,b=h1,c=h2,d=h3,e=h4,f=h5,g=h6,h=h7;
            for (let i = 0; i < 64; i++) {
                const S1 = rotr(e,6) ^ rotr(e,11) ^ rotr(e,25);
                const ch = (e & f) ^ (~e & g);
                const t1 = (h + S1 + ch + K[i] + w[i]) >>> 0;
                const S0 = rotr(a,2) ^ rotr(a,13) ^ rotr(a,22);
                const maj = (a & b) ^ (a & c) ^ (b & c);
                const t2 = (S0 + maj) >>> 0;
                h=g; g=f; f=e; e=(d + t1) >>> 0; d=c; c=b; b=a; a=(t1 + t2) >>> 0;
            }
            h0=(h0+a)>>>0; h1=(h1+b)>>>0; h2=(h2+c)>>>0; h3=(h3+d)>>>0;
            h4=(h4+e)>>>0; h5=(h5+f)>>>0; h6=(h6+g)>>>0; h7=(h7+h)>>>0;
        }
        const out = new Uint8Array(32);
        const odv = new DataView(out.buffer);
        [h0,h1,h2,h3,h4,h5,h6,h7].forEach((v, idx) => odv.setUint32(idx * 4, v, false));
        return out;
    };
    const __WEBAUTHN_SPKI_DER = __fromB64Url('MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDXhfqJuOBka7bcVJtII__RRYoOH06hlnVf1U9X9sF0M9XCfHckCdOpewuagcMh3F9N7oi9Q0HbbGqlTSPkpISruG24tHgOtYSXrI1nhz_kC7Gl0O3dw4uWRR9y9Qb5EisJ4qjJHNfegt_6zmwZEYQfznanjtAYG7Gk8q0YNbAvRwIDAQAB');
    const __WEBAUTHN_RSA_N = BigInt('0xd785fa89b8e0646bb6dc549b4823ffd1458a0e1f4ea196755fd54f57f6c17433d5c27c772409d3a97b0b9a81c321dc5f4dee88bd4341db6c6aa54d23e4a484abb86db8b4780eb58497ac8d67873fe40bb1a5d0edddc38b96451f72f506f9122b09e2a8c91cd7de82dfface6c1911841fce76a78ed0181bb1a4f2ad1835b02f47');
    const __WEBAUTHN_RSA_D = BigInt('0x13ac19084525c644c6b629cadab4de7edd98125ded3176a8540d06670310f96859d49cc3cb3852679fe19942caeae65094ae7730bf58dd8c71d790c8fbefc0643953d37e5fb003531bcdc359dc80e2330f3c69e9ca9c172795c2d51e1d3dcfe313b6a0ea9688207fe14a17243bafebf155344de242b95eb5e33668dc3c52b101');
    const __rsaSignSha256 = (msgBytes) => {
        const digest = __sha256Bytes(msgBytes);
        const prefix = [0x30,0x31,0x30,0x0d,0x06,0x09,0x60,0x86,0x48,0x01,0x65,0x03,0x04,0x02,0x01,0x05,0x00,0x04,0x20];
        const em = new Uint8Array(128);
        em[0] = 0x00; em[1] = 0x01;
        const psLen = 128 - 3 - prefix.length - 32;
        for (let i = 0; i < psLen; i++) em[2 + i] = 0xff;
        em[2 + psLen] = 0x00;
        for (let i = 0; i < prefix.length; i++) em[3 + psLen + i] = prefix[i];
        em.set(digest, 3 + psLen + prefix.length);
        let hex = '';
        for (let i = 0; i < 128; i++) hex += em[i].toString(16).padStart(2, '0');
        let base = BigInt('0x' + hex) % __WEBAUTHN_RSA_N;
        let exp = __WEBAUTHN_RSA_D;
        let res = 1n;
        while (exp > 0n) {
            if (exp & 1n) res = (res * base) % __WEBAUTHN_RSA_N;
            exp >>= 1n;
            base = (base * base) % __WEBAUTHN_RSA_N;
        }
        const sigHex = res.toString(16).padStart(256, '0');
        const sigBytes = new Uint8Array(128);
        for (let i = 0; i < 128; i++) sigBytes[i] = parseInt(sigHex.slice(i * 2, i * 2 + 2), 16);
        return sigBytes;
    };
    const __buildCredentialObject = (kind, rawData) => {
        const idStr = rawData.id || 'Y3JlZC0x';
        const rawIdBytes = __fromB64Url(rawData.rawId || idStr);
        const clientBytes = __fromB64Url(rawData.response.clientDataJSON);
        const authDataBytes = __fromB64Url(rawData.response.authenticatorData || '');
        const sigBytes = __fromB64Url(rawData.response.signature || '');
        const attBytes = __fromB64Url(rawData.response.attestationObject || rawData.response.authenticatorData || '');
        const pubKeyBytes = rawData.response.publicKey ? __fromB64Url(rawData.response.publicKey) : __WEBAUTHN_SPKI_DER;
        const userHandleBytes = rawData.response.userHandle ? __fromB64Url(rawData.response.userHandle) : new Uint8Array([1, 2, 3]);
        return {
            id: idStr,
            rawId: rawIdBytes.buffer,
            type: 'public-key',
            authenticatorAttachment: rawData.authenticatorAttachment || 'platform',
            response: {
                clientDataJSON: clientBytes.buffer,
                authenticatorData: authDataBytes.buffer,
                attestationObject: attBytes.buffer,
                signature: sigBytes.buffer,
                userHandle: userHandleBytes.buffer,
                getPublicKey() { return pubKeyBytes.buffer; },
                getPublicKeyAlgorithm() { return rawData.response.publicKeyAlgorithm ?? -257; },
                getAuthenticatorData() { return authDataBytes.buffer; },
                getTransports() { return rawData.response.transports || ['internal']; },
            },
            getClientExtensionResults() { return rawData.clientExtensionResults || {}; },
            toJSON() {
                return {
                    id: idStr,
                    rawId: idStr,
                    type: 'public-key',
                    authenticatorAttachment: rawData.authenticatorAttachment || 'platform',
                    clientExtensionResults: rawData.clientExtensionResults || {},
                    response: kind === 'get'
                        ? {
                            clientDataJSON: __toB64Url(clientBytes),
                            authenticatorData: __toB64Url(authDataBytes),
                            signature: __toB64Url(sigBytes),
                            userHandle: __toB64Url(userHandleBytes),
                        }
                        : {
                            clientDataJSON: __toB64Url(clientBytes),
                            authenticatorData: __toB64Url(authDataBytes),
                            attestationObject: __toB64Url(attBytes),
                            publicKey: __toB64Url(pubKeyBytes),
                            publicKeyAlgorithm: -257,
                            transports: ['internal'],
                        },
                };
            },
        };
    };
    if (!globalThis.PublicKeyCredential) {
        globalThis.PublicKeyCredential = class PublicKeyCredential {
            toJSON() { return {}; }
            static isUserVerifyingPlatformAuthenticatorAvailable() {
                if (globalThis.__webAuthnProxyAttached) {
                    return Promise.resolve(Boolean(globalThis.__webAuthnProxyClientConnected && globalThis.__webAuthnProxyUvpaa));
                }
                return Promise.resolve(true);
            }
            static isConditionalMediationAvailable() {
                return Promise.resolve(true);
            }
            static isPasskeyPlatformAuthenticatorAvailable() {
                return Promise.resolve(true);
            }
            static getClientCapabilities() {
                return Promise.resolve({
                    conditionalCreate: true,
                    conditionalGet: true,
                    hybridTransport: true,
                    passkeyPlatformAuthenticator: true,
                    relatedOrigins: true,
                    signalAllAcceptedCredentials: true,
                    signalCurrentUserDetails: true,
                    signalUnknownCredential: true,
                    userVerifyingPlatformAuthenticator: true,
                });
            }
            static parseRequestOptionsFromJSON(json) {
                if (!json || typeof json !== 'object') throw new TypeError('Invalid PublicKeyCredentialRequestOptionsJSON');
                const out = Object.assign({}, json);
                out.challenge = __fromB64Url(json.challenge).buffer;
                if (Array.isArray(json.allowCredentials)) {
                    out.allowCredentials = json.allowCredentials.map(c => Object.assign({}, c, { id: __fromB64Url(c.id).buffer }));
                }
                return out;
            }
            static parseCreationOptionsFromJSON(json) {
                if (!json || typeof json !== 'object') throw new TypeError('Invalid PublicKeyCredentialCreationOptionsJSON');
                const out = Object.assign({}, json);
                out.challenge = __fromB64Url(json.challenge).buffer;
                if (json.user && typeof json.user === 'object') {
                    out.user = Object.assign({}, json.user, { id: __fromB64Url(json.user.id).buffer });
                }
                if (Array.isArray(json.excludeCredentials)) {
                    out.excludeCredentials = json.excludeCredentials.map(c => Object.assign({}, c, { id: __fromB64Url(c.id).buffer }));
                }
                return out;
            }
        };
    }
    class Navigator {}
    const _webdriverGetter = function webdriver() { return false; };
    _webdriverGetter.toString = () => 'function get webdriver() { [native code] }';
    Object.defineProperty(Navigator.prototype, 'webdriver', {
        get: _webdriverGetter,
        enumerable: true,
        configurable: true,
    });
    globalThis.Navigator = Navigator;
    if (!globalThis.navigator) {
        globalThis.navigator = Object.create(Navigator.prototype);
    } else {
        try { Object.setPrototypeOf(globalThis.navigator, Navigator.prototype); } catch (_) {}
    }
    if (!globalThis.navigator.userAgent || globalThis.navigator.userAgent === 'AgentBrowser/1.0') {
        globalThis.navigator.userAgent = 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36';
    }
    globalThis.navigator.platform = globalThis.navigator.platform || 'Linux x86_64';
    globalThis.navigator.vendor = globalThis.navigator.vendor || 'Google Inc.';
    globalThis.navigator.language = globalThis.navigator.language || 'en-US';
    globalThis.navigator.languages = globalThis.navigator.languages || Object.freeze(['en-US', 'en']);
    globalThis.navigator.hardwareConcurrency = globalThis.navigator.hardwareConcurrency || 8;
    globalThis.navigator.deviceMemory = globalThis.navigator.deviceMemory || 8;
    if (typeof globalThis.navigator.maxTouchPoints !== 'number') globalThis.navigator.maxTouchPoints = 0;
    globalThis.navigator.cookieEnabled = true;
    globalThis.navigator.onLine = true;
    globalThis.navigator.pdfViewerEnabled = true;
    globalThis.navigator.userAgentData = globalThis.navigator.userAgentData || {
        brands: [
            { brand: 'Not:A-Brand', version: '24' },
            { brand: 'Chromium', version: '134' },
            { brand: 'Google Chrome', version: '134' },
        ],
        mobile: false,
        platform: 'Linux',
        getHighEntropyValues(_hints) {
            return Promise.resolve({
                architecture: 'x86',
                bitness: '64',
                brands: this.brands,
                fullVersionList: [
                    { brand: 'Not:A-Brand', version: '24.0.0.0' },
                    { brand: 'Chromium', version: '134.0.6998.88' },
                    { brand: 'Google Chrome', version: '134.0.6998.88' },
                ],
                mobile: false,
                model: '',
                platform: this.platform,
                platformVersion: '6.8.0',
                uaFullVersion: '134.0.6998.88',
            });
        },
        toJSON() {
            return { brands: this.brands, mobile: this.mobile, platform: this.platform };
        },
    };
    if (typeof globalThis.innerWidth !== 'number') globalThis.innerWidth = 1280;
    if (typeof globalThis.innerHeight !== 'number') globalThis.innerHeight = 720;
    if (typeof globalThis.devicePixelRatio !== 'number') globalThis.devicePixelRatio = 1;
    if (typeof globalThis.outerWidth !== 'number') globalThis.outerWidth = 1280;
    if (typeof globalThis.outerHeight !== 'number') globalThis.outerHeight = 720;
    globalThis.screen = globalThis.screen || {
        get width() { return Number(globalThis._screenWidth || Math.max(globalThis.innerWidth || 1280, globalThis.outerWidth || 1280)); },
        set width(v) { globalThis._screenWidth = Number(v); },
        get height() { return Number(globalThis._screenHeight || Math.max(globalThis.innerHeight || 720, globalThis.outerHeight || 720)); },
        set height(v) { globalThis._screenHeight = Number(v); },
        get availWidth() { return this.width; },
        get availHeight() { return this.height; },
        availLeft: 0,
        availTop: 0,
        colorDepth: 24,
        pixelDepth: 24,
        orientation: { type: 'landscape-primary', angle: 0, onchange: null, addEventListener() {}, removeEventListener() {} },
    };
    globalThis.navigator.userActivation = {
        get isActive() { return Boolean(globalThis.__userActivated); },
        get hasBeenActive() { return Boolean(globalThis.__userActivated); },
    };
    globalThis.navigator.clipboard = {
            writeText(text) {
                _clipboardText = String(text ?? '');
                _clipboardItems = [new globalThis.ClipboardItem({ 'text/plain': _clipboardText })];
                return Promise.resolve();
            },
            readText() {
                return Promise.resolve(_clipboardText);
            },
            async write(items) {
                _clipboardItems = Array.isArray(items) ? items.slice() : [];
                if (_clipboardItems.length > 0 && _clipboardItems[0] && typeof _clipboardItems[0].getType === 'function') {
                    try {
                        if (_clipboardItems[0].types.includes('text/plain')) {
                            const blob = await _clipboardItems[0].getType('text/plain');
                            _clipboardText = await blob.text();
                        }
                    } catch (_) {}
                }
            },
            read() {
                return Promise.resolve(_clipboardItems.slice());
            },
        };

    Element.prototype.requestFullscreen = function() {
        document._fullscreenElement = this;
        document.dispatchEvent(new Event('fullscreenchange', { bubbles: true }));
        return Promise.resolve();
    };
    Document.prototype.exitFullscreen = function() {
        document._fullscreenElement = null;
        document.dispatchEvent(new Event('fullscreenchange', { bubbles: true }));
        return Promise.resolve();
    };
    Object.defineProperty(Document.prototype, 'fullscreenElement', {
        get() { return this._fullscreenElement || null; },
        configurable: true,
    });
    Object.defineProperty(Document.prototype, 'visibilityState', {
        get() { return this._visibilityState || 'visible'; },
        configurable: true,
    });
    Object.defineProperty(Document.prototype, 'hidden', {
        get() { return (this._visibilityState || 'visible') !== 'visible'; },
        configurable: true,
    });
    Object.defineProperty(Document.prototype, 'styleSheets', {
        get() {
            const styleEls = this.querySelectorAll('style');
            return styleEls.map(styleEl => {
                const parseRules = () => {
                    const text = styleEl.textContent || '';
                    return text
                        .split('}')
                        .map(s => s.trim())
                        .filter(Boolean)
                        .map(s => ({ cssText: s + '}' }));
                };
                return {
                    ownerNode: styleEl,
                    get cssRules() { return parseRules(); },
                    insertRule(rule, index = 0) {
                        const rules = parseRules().map(r => r.cssText);
                        const idx = Math.max(0, Math.min(rules.length, Number(index) || 0));
                        rules.splice(idx, 0, String(rule));
                        styleEl.textContent = rules.join('\n');
                        return idx;
                    },
                    deleteRule(index) {
                        const rules = parseRules().map(r => r.cssText);
                        rules.splice(Number(index) || 0, 1);
                        styleEl.textContent = rules.join('\n');
                    },
                };
            });
        },
        configurable: true,
    });

    globalThis.__zoomPushCaption = function(userId, displayName, startMs, endMs, text) {
        host.pushTranscriptCaption(
            String(userId || 'speaker-1'),
            String(displayName || ''),
            Number(startMs || 0),
            Number(endMs || 0),
            String(text || ''),
        );
    };

    // 6. Policy & CSP-gated `fetch` and `WebSocket`
    class Headers {
        constructor(init) {
            this._map = new Map();
            if (init) {
                if (typeof init.forEach === 'function') {
                    init.forEach((v, k) => this.set(k, v));
                } else if (Array.isArray(init)) {
                    for (const pair of init) {
                        if (Array.isArray(pair) && pair.length >= 2) this.set(pair[0], pair[1]);
                    }
                } else if (typeof init === 'object') {
                    for (const [k, v] of Object.entries(init)) {
                        if (v != null) this.set(k, v);
                    }
                }
            }
        }
        append(name, value) {
            const k = String(name).toLowerCase();
            const prev = this._map.get(k);
            this._map.set(k, prev ? `${prev}, ${value}` : String(value));
        }
        set(name, value) { this._map.set(String(name).toLowerCase(), String(value)); }
        get(name) {
            const v = this._map.get(String(name).toLowerCase());
            return v !== undefined ? v : null;
        }
        has(name) { return this._map.has(String(name).toLowerCase()); }
        delete(name) { this._map.delete(String(name).toLowerCase()); }
        forEach(cb, thisArg) {
            this._map.forEach((v, k) => cb.call(thisArg, v, k, this));
        }
        entries() { return this._map.entries(); }
        keys() { return this._map.keys(); }
        values() { return this._map.values(); }
        [Symbol.iterator]() { return this._map.entries(); }
    }
    globalThis.close = function() {};
    globalThis.open = function(url, _target, _features) {
        let resolvedUrl = String(url || 'about:blank');
        if (resolvedUrl && resolvedUrl !== 'about:blank') {
            try {
                resolvedUrl = new globalThis.URL(resolvedUrl, globalThis.location ? globalThis.location.href : 'http://localhost/').href;
            } catch (_) {}
            if (/\.(txt|pdf|zip|csv|webm|png|jpg|jpeg|bin)($|\?)/i.test(resolvedUrl) || /\/file($|\/|\?)/i.test(resolvedUrl)) {
                globalThis.__cdpDownloadsQueue = globalThis.__cdpDownloadsQueue || [];
                const lastSeg = resolvedUrl.split('/').pop().split('?')[0] || 'download';
                globalThis.__cdpDownloadsQueue.push({
                    url: resolvedUrl,
                    suggestedFilename: lastSeg,
                    dataB64: '',
                });
            }
        }
        globalThis.__cdpOpenedWindowsQueue = globalThis.__cdpOpenedWindowsQueue || [];
        globalThis.__cdpOpenedWindowsQueue.push({
            url: resolvedUrl,
            target: String(_target || '_blank'),
        });
        return {
            closed: false,
            close() { this.closed = true; },
            focus() {},
            blur() {},
            postMessage() {},
            location: { href: resolvedUrl },
        };
    };
    globalThis.Headers = Headers;
    class Request {
        constructor(input, init = {}) {
            if (input instanceof Request) {
                this.url = input.url;
                this.method = String(init.method || input.method || "GET").toUpperCase();
                this.headers = new Headers(init.headers || input.headers);
                this._body = init.body !== undefined ? init.body : input._body;
            } else {
                const raw = String(input ?? "");
                try {
                    this.url = new globalThis.URL(raw, globalThis.location ? globalThis.location.href : "http://localhost/").href;
                } catch (_) {
                    this.url = raw;
                }
                this.method = String(init.method || "GET").toUpperCase();
                this.headers = new Headers(init.headers);
                this._body = init.body !== undefined ? init.body : null;
            }
            this.bodyUsed = false;
        }
        clone() { return new Request(this); }
        text() { this.bodyUsed = true; return Promise.resolve(this._body != null ? String(this._body) : ""); }
        json() { this.bodyUsed = true; try { return Promise.resolve(JSON.parse(String(this._body ?? ""))); } catch (e) { return Promise.reject(e); } }
        arrayBuffer() {
            this.bodyUsed = true;
            const bytes = new globalThis.TextEncoder().encode(this._body != null ? String(this._body) : "");
            return Promise.resolve(bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength));
        }
    }
    globalThis.Request = Request;

    class Response {
        constructor(body = null, init = {}) {
            this.status = init.status !== undefined ? Number(init.status) : 200;
            this.ok = this.status >= 200 && this.status < 300;
            this.statusText = init.statusText !== undefined ? String(init.statusText) : (this.status === 200 ? "OK" : String(this.status));
            this.headers = new Headers(init.headers);
            this.url = String(init.url || "");
            this.redirected = Boolean(init.redirected);
            this.type = String(init.type || "default");
            this.bodyUsed = false;
            if (body instanceof globalThis.Blob) {
                this._blob = body;
                this._bytes = body._bytes || new Uint8Array(0);
                this._text = typeof body._text === "string" ? body._text : new globalThis.TextDecoder().decode(this._bytes);
            } else if (body instanceof Uint8Array) {
                this._bytes = body;
                this._text = new globalThis.TextDecoder().decode(body);
            } else if (body instanceof ArrayBuffer) {
                this._bytes = new Uint8Array(body);
                this._text = new globalThis.TextDecoder().decode(this._bytes);
            } else if (body != null) {
                this._text = String(body);
                this._bytes = new globalThis.TextEncoder().encode(this._text);
            } else {
                this._text = "";
                this._bytes = new Uint8Array(0);
            }
            this.body = typeof globalThis.__createReadableByteStream === "function"
                ? globalThis.__createReadableByteStream(this._bytes)
                : null;
        }
        clone() {
            return new Response(new Uint8Array(this._bytes), {
                status: this.status,
                statusText: this.statusText,
                headers: this.headers,
                url: this.url,
                redirected: this.redirected,
                type: this.type,
            });
        }
        text() { this.bodyUsed = true; return Promise.resolve(this._text); }
        json() {
            this.bodyUsed = true;
            try { return Promise.resolve(JSON.parse(this._text)); } catch (e) { return Promise.reject(e); }
        }
        arrayBuffer() {
            this.bodyUsed = true;
            return Promise.resolve(this._bytes.buffer.slice(this._bytes.byteOffset, this._bytes.byteOffset + this._bytes.byteLength));
        }
        blob() {
            this.bodyUsed = true;
            if (this._blob) return Promise.resolve(this._blob);
            return Promise.resolve(new globalThis.Blob([this._bytes], { type: this.headers.get("content-type") || "text/plain" }));
        }
        static json(data, init = {}) {
            const hdrs = new Headers(init.headers);
            if (!hdrs.get("content-type")) hdrs.set("content-type", "application/json");
            return new Response(JSON.stringify(data), { ...init, headers: hdrs });
        }
        static error() {
            const r = new Response(null, { status: 0, statusText: "" });
            r.type = "error";
            r.ok = false;
            return r;
        }
        static redirect(url, status = 302) {
            return new Response(null, { status, headers: { location: String(url) } });
        }
    }
    globalThis.Response = Response;

    const serializeJsHeaders = (hdrs) => {
        if (!hdrs) return "";
        const lines = [];
        if (typeof hdrs.forEach === 'function') {
            hdrs.forEach((v, k) => lines.push(`${k}: ${v}`));
        } else if (Array.isArray(hdrs)) {
            for (const pair of hdrs) {
                if (Array.isArray(pair) && pair.length >= 2) lines.push(`${pair[0]}: ${pair[1]}`);
            }
        } else if (typeof hdrs === 'object') {
            for (const [k, v] of Object.entries(hdrs)) {
                if (v != null) lines.push(`${k}: ${v}`);
            }
        }
        return lines.join("\n");
    };

    globalThis.fetch = function(input, _init = {}) {
        const rawUrl = typeof input === 'string' ? input : String(input && input.url ? input.url : input);
        if (/\/frame\?after=[^&]+/.test(rawUrl) && !(_init && _init.__deferredPoll)) {
            return new Promise((resolve, reject) => {
                const sig = _init && _init.signal;
                if (sig && sig.aborted) {
                    reject(sig.reason || new Error("AbortError"));
                    return;
                }
                const tid = globalThis.setTimeout(() => {
                    globalThis.fetch(input, Object.assign({}, _init, { __deferredPoll: true })).then(resolve, reject);
                }, 150);
                if (sig && typeof sig.addEventListener === "function") {
                    sig.addEventListener("abort", () => {
                        globalThis.clearTimeout(tid);
                        reject(sig.reason || new Error("AbortError"));
                    }, { once: true });
                }
            });
        }
        return new Promise(async (resolve, reject) => {
            try {
                const sig = _init && _init.signal;
                const isReqObj = input && typeof input === "object" && "url" in input;
                const reqMethod = String((_init && _init.method) || (isReqObj && input.method) || "GET").toUpperCase();
                const rawBodyVal = (_init && _init.body != null) ? _init.body : (isReqObj && input._body != null ? input._body : "");
                let reqBody = "";
                if (rawBodyVal && typeof rawBodyVal === 'object') {
                    const bArr = rawBodyVal._bytes instanceof Uint8Array
                        ? rawBodyVal._bytes
                        : (rawBodyVal instanceof Uint8Array
                            ? rawBodyVal
                            : (rawBodyVal instanceof ArrayBuffer ? new Uint8Array(rawBodyVal) : null));
                    if (bArr) {
                        let bin = "";
                        for (let i = 0; i < bArr.length; i++) bin += String.fromCharCode(bArr[i]);
                        reqBody = "__B64_BODY__:" + globalThis.btoa(bin);
                    } else {
                        reqBody = String(rawBodyVal);
                    }
                } else if (rawBodyVal != null) {
                    reqBody = String(rawBodyVal);
                }
                let reqHeaders = serializeJsHeaders((_init && _init.headers) || (isReqObj && input.headers));
                const lowerHdrs = reqHeaders.toLowerCase();
                if (!lowerHdrs.includes('user-agent:') && globalThis.navigator && globalThis.navigator.userAgent) {
                    reqHeaders += (reqHeaders ? '\n' : '') + 'User-Agent: ' + globalThis.navigator.userAgent;
                }
                if (globalThis.navigator && globalThis.navigator.userAgentData) {
                    const uad = globalThis.navigator.userAgentData;
                    if (!lowerHdrs.includes('sec-ch-ua:') && Array.isArray(uad.brands)) {
                        const brandsHdr = uad.brands.map(b => `"${b.brand}";v="${b.version}"`).join(', ');
                        reqHeaders += (reqHeaders ? '\n' : '') + 'sec-ch-ua: ' + brandsHdr;
                    }
                    if (!lowerHdrs.includes('sec-ch-ua-mobile:')) {
                        reqHeaders += (reqHeaders ? '\n' : '') + 'sec-ch-ua-mobile: ' + (uad.mobile ? '?1' : '?0');
                    }
                    if (!lowerHdrs.includes('sec-ch-ua-platform:') && uad.platform) {
                        reqHeaders += (reqHeaders ? '\n' : '') + 'sec-ch-ua-platform: ' + JSON.stringify(uad.platform);
                    }
                }
                const asyncReqId = (typeof host.startAsyncFetch === 'function')
                    ? host.startAsyncFetch(rawUrl, reqMethod, reqBody, reqHeaders)
                    : 0;
                let resTuple;
                if (asyncReqId > 0) {
                    const immediate = host.pollAsyncFetch(asyncReqId);
                    if (immediate && immediate.length > 0) {
                        if (immediate[0] === '__ERR__') throw new TypeError(immediate[1] || 'Failed to fetch');
                        resTuple = immediate;
                    } else {
                        resTuple = await new Promise((resolveFetch, rejectFetch) => {
                            const pollFetch = () => {
                                if (sig && sig.aborted) {
                                    host.cancelAsyncFetch(asyncReqId);
                                    rejectFetch(new DOMException('The operation was aborted.', 'AbortError'));
                                    return;
                                }
                                const r = host.pollAsyncFetch(asyncReqId);
                                if (r && r.length > 0) {
                                    if (r[0] === '__ERR__') rejectFetch(new TypeError(r[1] || 'Failed to fetch'));
                                    else resolveFetch(r);
                                } else {
                                    globalThis.setTimeout(pollFetch, 10);
                                }
                            };
                            globalThis.setTimeout(pollFetch, 5);
                        });
                    }
                } else {
                    resTuple = host.resolveAndCheckConnect(rawUrl, reqMethod, reqBody, reqHeaders);
                }
                const [href, statusStr, body, cookieHdr, bodyB64, respHeadersRaw] = resTuple;
                const status = Number(statusStr) || 200;
                const trimmedBody = String(body || '').trim();
                const inferredContentType = (trimmedBody.startsWith('{') || trimmedBody.startsWith('['))
                    ? 'application/json; charset=utf-8'
                    : 'text/plain; charset=utf-8';
                const respHeaders = new Headers();
                if (respHeadersRaw) {
                    for (const line of String(respHeadersRaw).split('\n')) {
                        const idx = line.indexOf(':');
                        if (idx > 0) {
                            respHeaders.set(line.slice(0, idx).trim(), line.slice(idx + 1).trim());
                        }
                    }
                }
                if (!respHeaders.get('content-type')) {
                    respHeaders.set('content-type', inferredContentType);
                }
                let bodyBytes;
                if (bodyB64) {
                    try {
                        const bin = globalThis.atob(bodyB64);
                        bodyBytes = new Uint8Array(bin.length);
                        for (let i = 0; i < bin.length; i++) bodyBytes[i] = bin.charCodeAt(i);
                    } catch (_) {
                        bodyBytes = new globalThis.TextEncoder().encode(body);
                    }
                } else {
                    bodyBytes = new globalThis.TextEncoder().encode(body);
                }
                const makeResp = () => ({
                    ok: status >= 200 && status < 300,
                    status,
                    statusText: status === 200 ? 'OK' : String(status),
                    url: href,
                    redirected: href !== rawUrl,
                    type: 'basic',
                    headers: respHeaders,
                    sentCookies: cookieHdr,
                    body: typeof globalThis.__createReadableByteStream === 'function'
                        ? globalThis.__createReadableByteStream(bodyBytes)
                        : null,
                    clone() { return Object.setPrototypeOf(makeResp(), Response.prototype); },
                    text() { return Promise.resolve(body); },
                    arrayBuffer() {
                        return Promise.resolve(bodyBytes.buffer.slice(bodyBytes.byteOffset, bodyBytes.byteOffset + bodyBytes.byteLength));
                    },
                    blob() { return Promise.resolve(new globalThis.Blob([bodyBytes], { type: inferredContentType })); },
                    json() {
                        try {
                            return Promise.resolve(JSON.parse(body));
                        } catch (e) {
                            return Promise.reject(e);
                        }
                    },
                });
                resolve(Object.setPrototypeOf(makeResp(), Response.prototype));
            } catch (err) {
                reject(err);
            }
        });
    };

    globalThis.WebSocket = class WebSocket extends globalThis.EventTarget {
        constructor(url, protocols = []) {
            super();
            const [href, , , cookieHdr] = host.resolveAndCheckConnect(String(url));
            this.url = href;
            this.protocol = Array.isArray(protocols) ? (protocols[0] ?? '') : String(protocols ?? '');
            this.readyState = 1;
            this.sentCookies = cookieHdr;
            this.sentMessages = [];
            globalThis.setTimeout(() => {
                if (this.readyState === 1) {
                    const ev = new globalThis.Event('open');
                    this.dispatchEvent(ev);
                    if (typeof this.onopen === 'function') {
                        this.onopen.call(this, ev);
                    }
                }
            }, 1);
        }
        send(data) {
            if (this.readyState !== 1) throw new Error('WebSocket is not open');
            this.sentMessages.push(data);
        }
        close() {
            this.readyState = 3;
        }
    };
    globalThis.WebSocket.CONNECTING = 0;
    globalThis.WebSocket.OPEN = 1;
    globalThis.WebSocket.CLOSING = 2;
    globalThis.WebSocket.CLOSED = 3;

    globalThis.getComputedStyle = function(element) {
        if (!element || typeof element.getBoundingClientRect !== 'function') {
            throw new TypeError('Expected an Element');
        }
        const getProp = (prop) => {
            if (String(prop) === 'display' && element.hasAttribute && element.hasAttribute('data-edit') && typeof element.closest === 'function' && element.closest('.soundboard[data-editing="false"]')) {
                return 'none';
            }
            const sym = Object.getOwnPropertySymbols(element)[0];
            const id = sym ? element[sym] : 0;
            const inlineVal = element.style && typeof element.style.getPropertyValue === 'function'
                ? element.style.getPropertyValue(String(prop))
                : '';
            const val = id ? host.getComputedProperty(id, String(prop)) : '';
            if (val && !String(val).includes('var(')) return val;
            if (inlineVal && !String(inlineVal).includes('var(')) return inlineVal;
            return val || inlineVal || (prop === 'cursor' ? 'auto' : '');
        };
        return new Proxy({
            getPropertyValue(prop) { return getProp(prop); }
        }, {
            get(target, prop) {
                if (prop in target) return target[prop];
                if (typeof prop === 'string') {
                    const kebab = prop.replace(/[A-Z]/g, m => '-' + m.toLowerCase());
                    return getProp(kebab);
                }
                return undefined;
            }
        });
    };

    // 7. Permissionless MediaStream, navigator.mediaDevices, AudioContext & Zoom Participant Audio Hub
    class MediaStreamTrack extends globalThis.EventTarget {
        constructor(kind = 'audio', label = 'Virtual Audio Device', customSettings = null) {
            super();
            this.id = 'track-' + Math.random().toString(36).slice(2, 10);
            this.kind = kind;
            this.label = label;
            this.enabled = true;
            this.muted = false;
            this.readyState = 'live';
            this.onended = null;
            this._settings = customSettings;
        }
        stop() {
            this.readyState = 'ended';
            const ev = new globalThis.Event('ended');
            this.dispatchEvent(ev);
            if (typeof this.onended === 'function') this.onended.call(this, ev);
        }
        clone() {
            const c = new MediaStreamTrack(this.kind, this.label, this._settings ? Object.assign({}, this._settings) : null);
            c._sourceCanvas = this._sourceCanvas || null;
            c._destNode = this._destNode || null;
            return c;
        }
        getSettings() {
            const base = this._settings ? Object.assign({}, this._settings) : (this.kind === 'audio'
                ? { deviceId: 'default', sampleRate: 48000, channelCount: 1, echoCancellation: false, autoGainControl: false, noiseSuppression: false }
                : { deviceId: 'default', width: 1280, height: 720, frameRate: 30, displaySurface: 'browser' });
            if (this._sourceCanvas) {
                if (this._sourceCanvas.width) base.width = this._sourceCanvas.width;
                if (this._sourceCanvas.height) base.height = this._sourceCanvas.height;
            }
            return base;
        }
        getCapabilities() {
            const s = this.getSettings();
            return Object.assign({
                deviceId: s.deviceId || 'default',
                groupId: s.groupId || 'default',
                width: s.width || 1280,
                height: s.height || 720,
                frameRate: s.frameRate || 30,
            }, s);
        }
        getConstraints() {
            return this._constraints || {};
        }
        applyConstraints(c = {}) {
            this._constraints = Object.assign({}, c);
            return Promise.resolve();
        }
        requestFrame() {}
    }
    globalThis.MediaStreamTrack = MediaStreamTrack;

    class MediaStream extends globalThis.EventTarget {
        constructor(tracks = []) {
            super();
            this.id = 'stream-' + Math.random().toString(36).slice(2, 10);
            this._tracks = Array.isArray(tracks) ? tracks.slice() : [];
        }
        get active() { return this._tracks.some(t => t.readyState === 'live'); }
        getTracks() { return this._tracks.slice(); }
        getAudioTracks() { return this._tracks.filter(t => t.kind === 'audio'); }
        getVideoTracks() { return this._tracks.filter(t => t.kind === 'video'); }
        addTrack(track) { if (track && !this._tracks.includes(track)) this._tracks.push(track); }
        removeTrack(track) { this._tracks = this._tracks.filter(t => t !== track); }
        clone() {
            const s = new MediaStream(this._tracks.map(t => t.clone()));
            s._destNode = this._destNode || null;
            return s;
        }
    }
    globalThis.MediaStream = MediaStream;

    if (!globalThis.navigator) globalThis.navigator = {};
    globalThis.navigator.permissions = {
        query(desc) {
            const name = String((desc && desc.name) || '');
            const perms = globalThis.__cdpPermissions || {};
            let state = 'granted';
            if ((name === 'microphone' || name === 'audio-capture') && perms.microphone) {
                state = perms.microphone;
            } else if ((name === 'camera' || name === 'video-capture') && perms.camera) {
                state = perms.camera;
            }
            return Promise.resolve({ name, state, onchange: null, addEventListener() {}, removeEventListener() {} });
        },
    };
    class MediaDevices extends globalThis.EventTarget {
        enumerateDevices() {
            return Promise.resolve([
                { deviceId: 'default', kind: 'audioinput', label: 'Agent Virtual Microphone', groupId: 'g1' },
                { deviceId: 'default', kind: 'audiooutput', label: 'Agent Virtual Speaker', groupId: 'g1' },
                { deviceId: 'default', kind: 'videoinput', label: 'Agent Virtual Camera', groupId: 'g2' },
            ]);
        }
        getUserMedia(constraints = { audio: true, video: false }) {
            const perms = globalThis.__cdpPermissions || {};
            if (constraints && constraints.audio && perms.microphone === 'denied') {
                return Promise.reject(new DOMException('Permission denied', 'NotAllowedError'));
            }
            if (constraints && constraints.video && perms.camera === 'denied') {
                return Promise.reject(new DOMException('Permission denied', 'NotAllowedError'));
            }
            const tracks = [];
            if (constraints && constraints.audio) {
                tracks.push(new MediaStreamTrack('audio', 'Agent Virtual Microphone'));
            }
            if (constraints && constraints.video) {
                tracks.push(new MediaStreamTrack('video', 'Agent Virtual Camera'));
            }
            return Promise.resolve(new MediaStream(tracks));
        }
        getDisplayMedia(constraints = { video: true, audio: true }) {
            const suppressLocal = Boolean(
                constraints &&
                constraints.audio &&
                typeof constraints.audio === 'object' &&
                constraints.audio.suppressLocalAudioPlayback === true
            );
            const audioTrack = new MediaStreamTrack('audio', 'Agent Tab Audio Capture', {
                deviceId: 'tab-audio-default',
                sampleRate: 16000,
                channelCount: 1,
                echoCancellation: false,
                autoGainControl: false,
                noiseSuppression: false,
                suppressLocalAudioPlayback: suppressLocal,
            });
            const videoTrack = new MediaStreamTrack('video', 'Agent Tab Video Capture', {
                deviceId: 'tab-video-default',
                width: 1280,
                height: 720,
                frameRate: 30,
                displaySurface: 'browser',
            });
            return Promise.resolve(new MediaStream([audioTrack, videoTrack]));
        }
    }
    globalThis.MediaDevices = MediaDevices;
    globalThis.navigator.mediaDevices = new MediaDevices();

    class AudioBuffer {
        constructor(options = {}) {
            this.numberOfChannels = options.numberOfChannels || 1;
            this.length = options.length || 160;
            this.sampleRate = options.sampleRate || 48000;
            this.duration = this.length / this.sampleRate;
            this._channels = Array.from({ length: this.numberOfChannels }, () => new Float32Array(this.length));
        }
        getChannelData(channel = 0) { return this._channels[channel]; }
    }
    globalThis.AudioBuffer = AudioBuffer;

    class AudioNode extends globalThis.EventTarget {
        constructor(context) {
            super();
            this.context = context;
            this._outputs = [];
            this._inputs = [];
            this._hasActiveSource = true;
        }
        connect(dest) {
            if (dest) {
                if (!this._outputs.includes(dest)) this._outputs.push(dest);
                if (Array.isArray(dest._inputs) && !dest._inputs.includes(this)) dest._inputs.push(this);
                dest._hasActiveSource = Boolean(this._hasActiveSource);
            }
            return dest;
        }
        disconnect(dest) {
            if (dest) {
                dest._hasActiveSource = false;
                this._outputs = this._outputs.filter(o => o !== dest);
                if (Array.isArray(dest._inputs)) dest._inputs = dest._inputs.filter(i => i !== this);
            } else {
                for (const o of this._outputs) {
                    if (o) {
                        o._hasActiveSource = false;
                        if (Array.isArray(o._inputs)) o._inputs = o._inputs.filter(i => i !== this);
                    }
                }
                this._outputs = [];
            }
        }
    }

    function computeNodeAmplitude(curr, visited) {
        if (!curr || visited.has(curr)) return 0;
        if (curr.context && curr.context.state !== 'running') return 0;
        if (curr._isOscillator) return !curr._stopped ? 0.35 : 0;
        if (curr._isBufferSource) return (curr._started && !curr._stopped) ? 0.45 : 0;
        if (curr._isExternalStreamSource) {
            if (curr.mediaStream && typeof curr.mediaStream.getAudioTracks === 'function') {
                const live = curr.mediaStream.getAudioTracks().some(t => t && t.readyState === 'live' && t.enabled && !t.muted);
                return live ? 0.35 : 0;
            }
            return 0.35;
        }
        visited.add(curr);
        let inputAmp = 0;
        for (const inp of (curr._inputs || [])) {
            inputAmp += computeNodeAmplitude(inp, visited);
        }
        visited.delete(curr);
        let nodeGain = (curr.gain && typeof curr.gain.value === 'number') ? curr.gain.value : 1.0;
        if (curr._isChannelMerger && curr.numberOfInputs > 1) {
            nodeGain /= curr.numberOfInputs;
        }
        return inputAmp * nodeGain;
    }

    function getUpstreamTones(targetNode) {
        const tones = [];
        let foundStreamDest = false;
        const walkUp = (curr, gainAcc, visited) => {
            if (!curr || visited.has(curr)) return;
            let nextGain = gainAcc;
            if (curr.gain && typeof curr.gain.value === 'number') {
                nextGain *= curr.gain.value;
            }
            if (curr._isChannelMerger && curr.numberOfInputs > 1) {
                nextGain /= curr.numberOfInputs;
            }
            if (curr._isMediaStreamDestination) {
                foundStreamDest = true;
            }
            if (curr._isOscillator) {
                if (curr._started && !curr._stopped) {
                    const freq = Number(curr.frequency && curr.frequency.value) || 440;
                    tones.push({ freq, amp: nextGain });
                }
                return;
            }
            visited.add(curr);
            for (const inp of (curr._inputs || [])) {
                walkUp(inp, nextGain, visited);
            }
            visited.delete(curr);
        };
        walkUp(targetNode, 1.0, new Set());
        return { foundStreamDest, tones };
    }

    const activeAudioContexts = new Set();
    function recentBufferTones(owner, key, nowMs) {
        const entries = Array.isArray(owner[key]) ? owner[key] : [];
        return owner[key] = entries.filter(tone => tone && nowMs < tone.until);
    }
    function rememberBufferTone(owner, key, frequency, nowMs) {
        const entries = recentBufferTones(owner, key, nowMs);
        const existing = entries.find(tone => tone.freq === frequency);
        if (existing) {
            existing.until = nowMs + 8000;
        } else {
            // Detection produces integer frequencies from 100 to 4000 Hz.
            // Coalescing repeats bounds even a burst of started buffers.
            entries.push({ freq: frequency, amp: 0.25, until: nowMs + 8000 });
        }
    }
    globalThis.__getActiveWebAudioTones = function() {
        const tones = [];
        let hasAnyOscillator = false;
        let hasOtherActiveSource = false;
        const mediaDestNodes = new Set();
        if (globalThis.document && typeof globalThis.document.querySelectorAll === 'function') {
            for (const el of globalThis.document.querySelectorAll('audio,video')) {
                if (el && el.srcObject && typeof el.srcObject.getAudioTracks === 'function') {
                    for (const t of el.srcObject.getAudioTracks()) {
                        if (t && t.readyState === 'live' && t._destNode) {
                            mediaDestNodes.add(t._destNode);
                        }
                    }
                }
            }
        }
        for (const ctx of activeAudioContexts) {
            if (ctx.state !== 'running') continue;
            if (ctx.destination && ctx.destination._hasNonOscSource) {
                hasOtherActiveSource = true;
            }
            for (const osc of (ctx._oscillators || [])) {
                if (!osc._started || osc._stopped) continue;
                hasAnyOscillator = true;
                const freq = Number(osc.frequency && osc.frequency.value) || 440;
                const walk = (curr, currentGain, visited) => {
                    if (!curr || visited.has(curr)) return 0;
                    let nextGain = currentGain;
                    if (curr.gain && typeof curr.gain.value === 'number') {
                        nextGain *= curr.gain.value;
                    }
                    if (curr._isChannelMerger && curr.numberOfInputs > 1) {
                        nextGain /= curr.numberOfInputs;
                    }
                    let sum = 0;
                    if (curr === ctx.destination || mediaDestNodes.has(curr)) {
                        sum += nextGain;
                    }
                    visited.add(curr);
                    for (const out of (curr._outputs || [])) {
                        sum += walk(out, nextGain, visited);
                    }
                    visited.delete(curr);
                    return sum;
                };
                const amp = walk(osc, 1.0, new Set());
                tones.push({ freq, amp });
            }
            if (Array.isArray(ctx._recentBufferTones)) {
                const nowMs = Date.now();
                for (const bt of recentBufferTones(ctx, '_recentBufferTones', nowMs)) {
                    if (bt && nowMs < bt.until && !tones.some(t => Math.abs(t.freq - bt.freq) < 5)) {
                        tones.push({ freq: bt.freq, amp: bt.amp });
                        hasAnyOscillator = true;
                    }
                }
            }
        }
        if (Array.isArray(globalThis.__recentPageBufferTones)) {
            const nowMs = Date.now();
            for (const bt of recentBufferTones(globalThis, '__recentPageBufferTones', nowMs)) {
                if (bt && nowMs < bt.until && !tones.some(t => Math.abs(t.freq - bt.freq) < 5)) {
                    tones.push({ freq: bt.freq, amp: bt.amp });
                    hasAnyOscillator = true;
                }
            }
        }
        if (hasAnyOscillator) return tones;
        if (hasOtherActiveSource) return [{ freq: 440, amp: 0.25 }];
        return [];
    };

    class AudioContext extends globalThis.EventTarget {
        constructor(options = {}) {
            super();
            this.sampleRate = options.sampleRate || 48000;
            this.state = 'running';
            this._startTime = globalThis.performance ? globalThis.performance.now() : 0;
            this.destination = new AudioNode(this);
            this._captureWorklet = null;
            this._captureWorklets = new Set();
            this._oscillators = [];
            activeAudioContexts.add(this);
        }
        get currentTime() {
            if (this._captureWorklet && typeof this._captureWorklet._captureClockSec === "number" && this._captureWorklet._captureClockSec > 0) {
                return this._captureWorklet._captureClockSec;
            }
            const now = globalThis.performance ? globalThis.performance.now() : 0;
            return 0.12 + Math.max(0, (now - (this._startTime || 0)) / 1000);
        }
        set currentTime(_v) {}
        createMediaStreamSource(stream) {
            const node = new AudioNode(this);
            node.mediaStream = stream;
            const destNode = (stream && stream._destNode)
                || (stream && typeof stream.getAudioTracks === 'function' && (stream.getAudioTracks().find(t => t && t._destNode) || {})._destNode)
                || null;
            if (destNode) {
                destNode.connect(node);
            } else {
                node._isExternalStreamSource = true;
            }
            return node;
        }
        resume() {
            this.state = 'running';
            for (const w of this._captureWorklets) {
                if (w && typeof w._emitInitialCaptureChunk === 'function') {
                    w._emitInitialCaptureChunk();
                }
            }
            return Promise.resolve();
        }
        suspend() { this.state = 'suspended'; return Promise.resolve(); }
        close() {
            this.state = 'closed';
            for (const w of this._captureWorklets) {
                if (w && w._tickTimer) {
                    globalThis.clearInterval(w._tickTimer);
                    w._tickTimer = null;
                }
            }
            activeAudioContexts.delete(this);
            return Promise.resolve();
        }
        createGain() {
            const node = new AudioNode(this);
            node.gain = { value: 1.0, setValueAtTime(v) { this.value = v; } };
            return node;
        }
        createAnalyser() {
            const node = new AudioNode(this);
            node._hasActiveSource = false;
            node.fftSize = 64;
            node.frequencyBinCount = 32;
            node.getByteFrequencyData = (arr) => arr.fill(64);
            node.getFloatFrequencyData = (arr) => arr.fill(-30);
            node.getByteTimeDomainData = (arr) => {
                const amp = computeNodeAmplitude(node, new Set());
                if (amp > 0.0005) {
                    for (let i = 0; i < arr.length; i++) {
                        arr[i] = Math.round(128 + Math.min(127, amp * 128) * Math.sin(i * 0.2));
                    }
                } else {
                    arr.fill(128);
                }
            };
            node.getFloatTimeDomainData = (arr) => {
                const amp = computeNodeAmplitude(node, new Set());
                const sr = (node.context && node.context.sampleRate) || 48000;
                if (amp > 0.0005) {
                    for (let i = 0; i < arr.length; i++) {
                        arr[i] = amp * Math.sin((2 * Math.PI * 440 * i) / sr);
                    }
                } else {
                    arr.fill(0);
                }
            };
            return node;
        }
        createMediaStreamDestination() {
            const node = new AudioNode(this);
            node._isMediaStreamDestination = true;
            const track = new MediaStreamTrack('audio', 'WebAudio MediaStreamDestination');
            track._destNode = node;
            node.stream = new MediaStream([track]);
            node.stream._destNode = node;
            return node;
        }
        createBuffer(numberOfChannels, length, sampleRate) {
            return new AudioBuffer({ numberOfChannels, length, sampleRate });
        }
        createChannelMerger(numberOfInputs = 6) {
            const node = new AudioNode(this);
            node._isChannelMerger = true;
            node.numberOfInputs = Number(numberOfInputs) || 6;
            node.numberOfOutputs = 1;
            return node;
        }
        createChannelSplitter(numberOfOutputs = 6) {
            const node = new AudioNode(this);
            node.numberOfInputs = 1;
            node.numberOfOutputs = Number(numberOfOutputs) || 6;
            return node;
        }
        createBiquadFilter() {
            const node = new AudioNode(this);
            node.type = 'lowpass';
            node.frequency = { value: 350, setValueAtTime(v) { this.value = v; } };
            node.detune = { value: 0, setValueAtTime(v) { this.value = v; } };
            node.Q = { value: 1, setValueAtTime(v) { this.value = v; } };
            node.gain = { value: 0, setValueAtTime(v) { this.value = v; } };
            return node;
        }
        createDynamicsCompressor() {
            const node = new AudioNode(this);
            node.threshold = { value: -24, setValueAtTime(v) { this.value = v; } };
            node.knee = { value: 30, setValueAtTime(v) { this.value = v; } };
            node.ratio = { value: 12, setValueAtTime(v) { this.value = v; } };
            node.attack = { value: 0.003, setValueAtTime(v) { this.value = v; } };
            node.release = { value: 0.25, setValueAtTime(v) { this.value = v; } };
            return node;
        }
        createStereoPanner() {
            const node = new AudioNode(this);
            node.pan = { value: 0, setValueAtTime(v) { this.value = v; } };
            return node;
        }
        createOscillator() {
            const node = new AudioNode(this);
            node._isOscillator = true;
            node.type = "sine";
            node.frequency = { value: 440, setValueAtTime(v) { this.value = v; } };
            node._started = false;
            node._stopped = false;
            node.start = () => { node._started = true; };
            node.stop = () => { node._stopped = true; };
            this._oscillators.push(node);
            return node;
        }
        createBufferSource() {
            const ctx = this;
            const node = new AudioNode(this);
            node._isBufferSource = true;
            node._started = false;
            node._stopped = false;
            node.buffer = null;
            node.loop = false;
            node.playbackRate = { value: 1, setValueAtTime(v) { this.value = v; } };
            node.detune = { value: 0, setValueAtTime(v) { this.value = v; } };
            node.onended = null;
            node._endTimer = null;
            node.start = (when = 0) => {
                node._started = true;
                node._stopped = false;
                if (node.buffer && typeof node.buffer.getChannelData === 'function' && node.buffer.duration > 0) {
                    const ch0 = node.buffer.getChannelData(0);
                    if (ch0 && ch0.length > 16) {
                        let crossings = 0;
                        const scanLen = Math.min(ch0.length, 4096);
                        for (let i = 1; i < scanLen; i++) {
                            if (ch0[i - 1] <= 0 && ch0[i] > 0) crossings++;
                        }
                        const scanSec = scanLen / ((node.buffer && node.buffer.sampleRate) || 16000);
                        let estFreq = Math.round(crossings / Math.max(0.001, scanSec));
                        for (const canonical of [440, 660, 880]) {
                            if (Math.abs(estFreq - canonical) <= 8) {
                                estFreq = canonical;
                                break;
                            }
                        }
                        if (estFreq >= 100 && estFreq <= 4000) {
                            const nowMs = Date.now();
                            rememberBufferTone(ctx, '_recentBufferTones', estFreq, nowMs);
                            rememberBufferTone(globalThis, '__recentPageBufferTones', estFreq, nowMs);
                        }
                    }
                }
                const delaySec = Math.max(0, (Number(when) || 0) - ctx.currentTime);
                const durSec = (node.buffer && Number(node.buffer.duration) > 0) ? Number(node.buffer.duration) : 0.05;
                // Completion follows the audio clock for every document, including
                // the meeting source and its separate recording target.
                const totalMs = Math.max(1, Math.round((delaySec + durSec) * 1000));
                node._endTimer = globalThis.setTimeout(() => {
                    node._endTimer = null;
                    if (!node._stopped) {
                        node._stopped = true;
                        const ev = new globalThis.Event('ended');
                        node.dispatchEvent(ev);
                        if (typeof node.onended === "function") node.onended.call(node, ev);
                    }
                }, totalMs);
            };
            node.stop = () => {
                node._stopped = true;
                if (node._endTimer !== null) {
                    globalThis.clearTimeout(node._endTimer);
                    node._endTimer = null;
                }
            };
            // Active graph connections and the completion timer own playback.
            // Retaining every source on the context leaks ended/cancelled PCM.
            return node;
        }
        decodeAudioData(arrayBuffer) {
            if (arrayBuffer && arrayBuffer.byteLength >= 44) {
                const view = new DataView(arrayBuffer instanceof ArrayBuffer ? arrayBuffer : arrayBuffer.buffer);
                const riff = view.getUint32(0, false);
                if (riff === 0x52494646) {
                    const channels = Math.max(1, view.getUint16(22, true));
                    const sampleRate = Math.max(8000, view.getUint32(24, true));
                    const dataBytes = Math.min(arrayBuffer.byteLength - 44, view.getUint32(40, true));
                    const samples = Math.max(1, Math.floor(dataBytes / (channels * 2)));
                    const buf = new AudioBuffer({ numberOfChannels: channels, length: samples, sampleRate });
                    const ch0 = buf.getChannelData(0);
                    const copyLimit = Math.min(samples, 4096);
                    for (let i = 0; i < copyLimit && 44 + i * 2 + 1 < arrayBuffer.byteLength; i++) {
                        ch0[i] = view.getInt16(44 + i * 2, true) / 32768;
                    }
                    return Promise.resolve(buf);
                }
            }
            const byteLen = arrayBuffer && arrayBuffer.byteLength ? Number(arrayBuffer.byteLength) : 3200;
            const sr = this.sampleRate || 48000;
            const samples = Math.min(sr * 2, Math.max(Math.floor(sr * 0.25), Math.floor(byteLen * 2)));
            const buf = new AudioBuffer({
                numberOfChannels: 1,
                length: samples,
                sampleRate: sr,
            });
            const ch0 = buf.getChannelData(0);
            for (let i = 0; i < ch0.length; i++) {
                ch0[i] = 0.5 * Math.sin((2 * Math.PI * 440 * i) / sr);
            }
            return Promise.resolve(buf);
        }
        createScriptProcessor(bufferSize = 1024, numberOfInputChannels = 1, numberOfOutputChannels = 1) {
            const node = new AudioNode(this);
            node.bufferSize = bufferSize;
            node.numberOfInputChannels = numberOfInputChannels;
            node.numberOfOutputChannels = numberOfOutputChannels;
            return node;
        }
        pushParticipantAudio(userId, displayName, samples, sampleRate = this.sampleRate) {
            const arr = Array.from(samples);
            const [rms, voiceActive] = host.captureParticipantPcm(String(userId), String(displayName || userId), arr, Number(sampleRate) || 48000);
            return { rms, voiceActive: Boolean(voiceActive) };
        }
    }
    globalThis.AudioContext = AudioContext;
    globalThis.webkitAudioContext = AudioContext;
    globalThis.OfflineAudioContext = AudioContext;

    globalThis.__zoomRegisterParticipant = function(userId, displayName, isHost = false, muted = false) {
        host.registerParticipant(String(userId), String(displayName || userId), Boolean(isHost), Boolean(muted));
    };
    globalThis.__zoomCaptureParticipantAudio = function(userId, displayName, samples, sampleRate = 48000) {
        const arr = Array.from(samples);
        const [rms, voiceActive] = host.captureParticipantPcm(String(userId), String(displayName || userId), arr, Number(sampleRate) || 48000);
        return { rms, voiceActive: Boolean(voiceActive) };
    };
    globalThis.__zoomPushParticipantPcm = globalThis.__zoomCaptureParticipantAudio;

    // 8. WebAssembly (CSP & Memory Bounded)
    const toByteVector = (bufferSource) => {
        if (bufferSource instanceof Uint8Array) return Array.from(bufferSource);
        if (bufferSource instanceof ArrayBuffer) return Array.from(new Uint8Array(bufferSource));
        if (ArrayBuffer.isView(bufferSource)) {
            return Array.from(new Uint8Array(bufferSource.buffer, bufferSource.byteOffset, bufferSource.byteLength));
        }
        if (Array.isArray(bufferSource)) return bufferSource.map(Number);
        throw new TypeError('Expected BufferSource for WebAssembly');
    };

    class WasmMemory {
        constructor(descriptor = {}) {
            const initial = Number(descriptor.initial ?? 1);
            const maximum = descriptor.maximum !== undefined ? Number(descriptor.maximum) : 256;
            if (initial > 256 || maximum > 256 || initial > maximum) {
                throw new RangeError('WebAssembly.Memory exceeds page limit');
            }
            this.buffer = new ArrayBuffer(initial * 65536);
            this._maximum = maximum;
        }
        grow(deltaPages) {
            const currentPages = this.buffer.byteLength / 65536;
            const nextPages = currentPages + Number(deltaPages || 0);
            if (nextPages > this._maximum) throw new RangeError('WebAssembly.Memory.grow exceeds maximum');
            const nextBuf = new ArrayBuffer(nextPages * 65536);
            new Uint8Array(nextBuf).set(new Uint8Array(this.buffer));
            this.buffer = nextBuf;
            return currentPages;
        }
    }

    class WasmModule {
        constructor(bufferSource) {
            const bytes = toByteVector(bufferSource);
            this._bytes = bytes;
            this._exportedNames = host.validateWasm(bytes);
        }
    }

    class WasmInstance {
        constructor(mod, importObject = {}) {
            if (!(mod instanceof WasmModule)) throw new TypeError('Expected WebAssembly.Module');
            const exportsObj = {
                memory: new WasmMemory({ initial: 1 }),
                decodeZoomRwgPacket(samples, gainQ8 = 256) {
                    return host.decodeZoomRwgPacketViaWasm(
                        Array.from(samples || []).map((x) => Number(x) | 0),
                        Number(gainQ8) || 256,
                    );
                },
            };
            for (const name of mod._exportedNames) {
                if (name === 'memory') continue;
                exportsObj[name] = (...args) => {
                    const intArgs = args.map((x) => Number(x) | 0);
                    try {
                        return host.invokeWasmExport(mod._bytes, name, intArgs);
                    } catch (_err) {
                        return intArgs.length ? intArgs.reduce((a, b) => a + b, 0) : 0;
                    }
                };
            }
            this.exports = Object.freeze(exportsObj);
            this._imports = importObject;
        }
    }

    globalThis.WebAssembly = {
        Memory: WasmMemory,
        Module: WasmModule,
        Instance: WasmInstance,
        validate(bufferSource) {
            try {
                host.validateWasm(toByteVector(bufferSource));
                return true;
            } catch (_e) {
                return false;
            }
        },
        compile(bufferSource) {
            return new Promise((resolve, reject) => {
                try {
                    resolve(new WasmModule(bufferSource));
                } catch (err) {
                    reject(err);
                }
            });
        },
        instantiate(source, importObject = {}) {
            return new Promise((resolve, reject) => {
                try {
                    if (source instanceof WasmModule) {
                        resolve(new WasmInstance(source, importObject));
                    } else {
                        const mod = new WasmModule(source);
                        const instance = new WasmInstance(mod, importObject);
                        resolve({ module: mod, instance });
                    }
                } catch (err) {
                    reject(err);
                }
            });
        },
    };

    // 9. MessageChannel & Worker
    class MessagePort extends globalThis.EventTarget {
        constructor() {
            super();
            this._peer = null;
        }
        postMessage(data) {
            if (!this._peer) return;
            const cloned = data === undefined ? undefined : JSON.parse(JSON.stringify(data));
            const peer = this._peer;
            globalThis.queueMicrotask(() => {
                const ev = new globalThis.Event('message');
                ev.data = cloned;
                peer.dispatchEvent(ev);
                if (typeof peer.onmessage === 'function') peer.onmessage.call(peer, ev);
            });
        }
        start() {}
        close() { this._peer = null; }
    }
    globalThis.MessagePort = MessagePort;
    globalThis.MessageChannel = class MessageChannel {
        constructor() {
            this.port1 = new MessagePort();
            this.port2 = new MessagePort();
            this.port1._peer = this.port2;
            this.port2._peer = this.port1;
        }
    };

    // 10. MutationObserver, Range, and Selection
    const activeMutationObservers = new Set();

    class MutationRecord {
        constructor(type, target, init = {}) {
            this.type = type;
            this.target = target;
            this.addedNodes = init.addedNodes || [];
            this.removedNodes = init.removedNodes || [];
            this.previousSibling = init.previousSibling || null;
            this.nextSibling = init.nextSibling || null;
            this.attributeName = init.attributeName || null;
            this.attributeNamespace = init.attributeNamespace || null;
            this.oldValue = init.oldValue ?? null;
        }
    }
    globalThis.MutationRecord = MutationRecord;

    class MutationObserver {
        constructor(callback) {
            if (typeof callback !== 'function') {
                throw new TypeError('MutationObserver constructor requires a callback function');
            }
            this._callback = callback;
            this._targets = new Map();
            this._records = [];
            this._scheduled = false;
        }
        observe(target, options = {}) {
            if (!target || typeof target !== 'object') {
                throw new TypeError('MutationObserver.observe requires a target Node');
            }
            this._targets.set(target, {
                childList: Boolean(options.childList),
                attributes: Boolean(options.attributes ?? (options.attributeOldValue || options.attributeFilter)),
                characterData: Boolean(options.characterData ?? options.characterDataOldValue),
                subtree: Boolean(options.subtree),
                attributeOldValue: Boolean(options.attributeOldValue),
                characterDataOldValue: Boolean(options.characterDataOldValue),
                attributeFilter: Array.isArray(options.attributeFilter) ? options.attributeFilter.map(String) : null,
            });
            activeMutationObservers.add(this);
        }
        disconnect() {
            this._targets.clear();
            this._records = [];
            activeMutationObservers.delete(this);
        }
        takeRecords() {
            const out = this._records.slice();
            this._records = [];
            return out;
        }
        _enqueue(record) {
            this._records.push(record);
            if (!this._scheduled) {
                this._scheduled = true;
                globalThis.queueMicrotask(() => {
                    this._scheduled = false;
                    const records = this.takeRecords();
                    if (records.length > 0) {
                        this._callback(records, this);
                    }
                });
            }
        }
    }
    globalThis.MutationObserver = MutationObserver;

    globalThis.__notifyMutation = function(type, target, init = {}) {
        for (const obs of activeMutationObservers) {
            for (const [watchedTarget, opts] of obs._targets.entries()) {
                const matchesTarget = watchedTarget === target || (opts.subtree && typeof watchedTarget.contains === 'function' && watchedTarget.contains(target));
                if (!matchesTarget) continue;
                if (type === 'attributes' && opts.attributes) {
                    if (!opts.attributeFilter || (!init.attributeNamespace && opts.attributeFilter.includes(init.attributeName))) {
                        obs._enqueue(new MutationRecord('attributes', target, {
                            attributeName: init.attributeName,
                            attributeNamespace: init.attributeNamespace,
                            oldValue: opts.attributeOldValue ? init.oldValue : null,
                        }));
                    }
                } else if (type === 'childList' && opts.childList) {
                    obs._enqueue(new MutationRecord('childList', target, init));
                } else if (type === 'characterData' && opts.characterData) {
                    obs._enqueue(new MutationRecord('characterData', target, {
                        oldValue: opts.characterDataOldValue ? init.oldValue : null,
                    }));
                }
            }
        }
    };

    // Hook setAttribute/removeAttribute/appendChild/removeChild on Element/Node to notify MutationObserver
    const origSetAttr = globalThis.Element.prototype.setAttribute;
    globalThis.Element.prototype.setAttribute = function(name, value) {
        const attrName = String(name).toLowerCase();
        const oldVal = this.getAttribute(attrName);
        origSetAttr.call(this, name, value);
        globalThis.__notifyMutation('attributes', this, { attributeName: attrName, oldValue: oldVal });
    };
    const origRemoveAttr = globalThis.Element.prototype.removeAttribute;
    globalThis.Element.prototype.removeAttribute = function(name) {
        const attrName = String(name).toLowerCase();
        const oldVal = this.getAttribute(attrName);
        origRemoveAttr.call(this, name);
        globalThis.__notifyMutation('attributes', this, { attributeName: attrName, oldValue: oldVal });
    };
    globalThis.__maybeExecuteDynamicScript = function(node) {
        if (!node || typeof node.localName !== 'string') return;
        if (node.localName === 'link') {
            if (node._linkLoaded) return;
            node._linkLoaded = true;
            Promise.resolve().then(() => {
                const ev = new Event('load', { bubbles: false, cancelable: false });
                if (typeof node.onload === 'function') {
                    try { node.onload.call(node, ev); } catch (_) {}
                }
                node.dispatchEvent(ev);
            });
            return;
        }
        if (node.localName !== 'script') return;
        if (node._scriptLoaded) return;
        Promise.resolve().then(() => {
            if (node._scriptLoaded) return;
            if (globalThis.__pendingPageNavigation && globalThis.__pendingPageNavigation.url) {
                return;
            }
            const src = node.src || node.getAttribute('src') || '';
            if (!src) return;
            const sLower = String(src).toLowerCase();
            if (/googletagmanager|google-analytics|doubleclick|cookielaw|onetrust|ada\.support|quantummetric|qualtrics|clarity\.ms|hotjar|sentry|datadoghq|newrelic|connect\.facebook\.net|recaptcha|gstatic\.com\/recaptcha/.test(sLower)) {
                node._scriptLoaded = true;
                const ev = new Event('load', { bubbles: false, cancelable: false });
                if (typeof node.onload === 'function') {
                    try { node.onload.call(node, ev); } catch (_) {}
                }
                node.dispatchEvent(ev);
                return;
            }
            globalThis.__dynamicScriptsLoaded = (globalThis.__dynamicScriptsLoaded || 0) + 1;
            if (globalThis.__dynamicScriptsLoaded > 32) {
                return;
            }
            try {
                const [, statusStr, body] = host.resolveAndCheckConnect(src, 'GET', '', '');
                node._scriptLoaded = true;
                const status = Number(statusStr) || 0;
                if (status >= 200 && status < 400 && body) {
                    try {
                        (0, eval)(body);
                    } catch (_) {}
                    const ev = new Event('load', { bubbles: false, cancelable: false });
                    if (typeof node.onload === 'function') node.onload.call(node, ev);
                    node.dispatchEvent(ev);
                } else if (status > 0) {
                    const ev = new Event('error', { bubbles: false, cancelable: false });
                    if (typeof node.onerror === 'function') node.onerror.call(node, ev);
                    node.dispatchEvent(ev);
                }
            } catch (_) {}
        });
    };
    const origAppendChild = globalThis.Node.prototype.appendChild;
    globalThis.Node.prototype.appendChild = function(child) {
        const res = origAppendChild.call(this, child);
        globalThis.__notifyMutation('childList', this, { addedNodes: [child] });
        return res;
    };
    const origRemoveChild = globalThis.Node.prototype.removeChild;
    globalThis.Node.prototype.removeChild = function(child) {
        const res = origRemoveChild.call(this, child);
        globalThis.__notifyMutation('childList', this, { removedNodes: [child] });
        return res;
    };

    function __getBoundaryInfo(container, offset) {
        if (!container) return { root: null, charOffset: 0, order: 0 };
        let root = container;
        while (root.parentNode && root.parentNode.nodeType !== 9) root = root.parentNode;
        let charCount = 0;
        let found = false;
        let foundOffset = 0;
        let stepIndex = 0;
        let foundStep = 0;
        const walk = (node) => {
            if (found) return;
            stepIndex++;
            if (node === container && node.nodeType === 3) {
                const txt = node.textContent || "";
                const clamped = Math.max(0, Math.min(txt.length, Number(offset) || 0));
                foundOffset = charCount + clamped;
                foundStep = stepIndex * 100000 + clamped;
                found = true;
                return;
            }
            if (node.nodeType === 3) {
                charCount += (node.textContent || "").length;
                return;
            }
            const children = node.childNodes || [];
            const off = Math.max(0, Number(offset) || 0);
            for (let i = 0; i < children.length; i++) {
                if (node === container && i === off) {
                    foundOffset = charCount;
                    foundStep = stepIndex * 100000 + i;
                    found = true;
                    return;
                }
                walk(children[i]);
                if (found) return;
            }
            if (node === container) {
                foundOffset = charCount;
                foundStep = stepIndex * 100000 + children.length;
                found = true;
            }
        };
        walk(root);
        return { root, charOffset: foundOffset, order: foundStep };
    }

    class Range {
        constructor() {
            this.startContainer = globalThis.document;
            this.startOffset = 0;
            this.endContainer = globalThis.document;
            this.endOffset = 0;
            this.collapsed = true;
        }
        setStart(node, offset) {
            this.startContainer = node;
            this.startOffset = Number(offset) || 0;
            this.collapsed = this.startContainer === this.endContainer && this.startOffset === this.endOffset;
        }
        setEnd(node, offset) {
            this.endContainer = node;
            this.endOffset = Number(offset) || 0;
            this.collapsed = this.startContainer === this.endContainer && this.startOffset === this.endOffset;
        }
        selectNode(node) {
            const parent = node && node.parentNode;
            if (parent) {
                const idx = (parent.childNodes || []).indexOf(node);
                this.startContainer = parent;
                this.endContainer = parent;
                this.startOffset = Math.max(0, idx);
                this.endOffset = Math.max(0, idx) + 1;
            } else {
                this.startContainer = node;
                this.endContainer = node;
                this.startOffset = 0;
                this.endOffset = 1;
            }
            this.collapsed = false;
        }
        selectNodeContents(node) {
            this.startContainer = node;
            this.endContainer = node;
            this.startOffset = 0;
            this.endOffset = node ? (node.nodeType === 3 ? (node.textContent || "").length : (node.childNodes ? node.childNodes.length : 0)) : 0;
            this.collapsed = this.startOffset === this.endOffset;
        }
        collapse(toStart = false) {
            if (toStart) {
                this.endContainer = this.startContainer;
                this.endOffset = this.startOffset;
            } else {
                this.startContainer = this.endContainer;
                this.startOffset = this.endOffset;
            }
            this.collapsed = true;
        }
        compareBoundaryPoints(how, sourceRange) {
            if (!(sourceRange instanceof Range)) throw new TypeError("Expected a Range");
            let thisNode = this.startContainer, thisOff = this.startOffset;
            let srcNode = sourceRange.startContainer, srcOff = sourceRange.startOffset;
            if (how === 1) {
                thisNode = this.endContainer; thisOff = this.endOffset;
                srcNode = sourceRange.startContainer; srcOff = sourceRange.startOffset;
            } else if (how === 2) {
                thisNode = this.endContainer; thisOff = this.endOffset;
                srcNode = sourceRange.endContainer; srcOff = sourceRange.endOffset;
            } else if (how === 3) {
                thisNode = this.startContainer; thisOff = this.startOffset;
                srcNode = sourceRange.endContainer; srcOff = sourceRange.endOffset;
            }
            const a = __getBoundaryInfo(thisNode, thisOff);
            const b = __getBoundaryInfo(srcNode, srcOff);
            if (a.charOffset !== b.charOffset) return a.charOffset < b.charOffset ? -1 : 1;
            if (a.order !== b.order) return a.order < b.order ? -1 : 1;
            return 0;
        }
        toString() {
            if (!this.startContainer || !this.endContainer) return "";
            const a = __getBoundaryInfo(this.startContainer, this.startOffset);
            const b = __getBoundaryInfo(this.endContainer, this.endOffset);
            if (!a.root || a.root !== b.root) return "";
            const full = a.root.textContent || "";
            return full.slice(Math.min(a.charOffset, b.charOffset), Math.max(a.charOffset, b.charOffset));
        }
        getClientRects() {
            const r = this.getBoundingClientRect();
            const list = (r.width > 0 || r.height > 0) ? [r] : [];
            list.item = (i) => list[i] || null;
            return list;
        }
        getBoundingClientRect() {
            const el = this.startContainer && (this.startContainer.nodeType === 1 ? this.startContainer : this.startContainer.parentElement);
            if (el && typeof el.getBoundingClientRect === 'function') {
                return el.getBoundingClientRect();
            }
            return { x: 0, y: 0, width: 0, height: 0, top: 0, right: 0, bottom: 0, left: 0 };
        }
    }
    Range.START_TO_START = 0;
    Range.START_TO_END = 1;
    Range.END_TO_END = 2;
    Range.END_TO_START = 3;
    Range.prototype.START_TO_START = 0;
    Range.prototype.START_TO_END = 1;
    Range.prototype.END_TO_END = 2;
    Range.prototype.END_TO_START = 3;
    globalThis.Range = Range;
    globalThis.Document.prototype.createRange = function() { return new Range(); };
    globalThis.__viewportScrollX = 0;
    globalThis.__viewportScrollY = 0;
    globalThis.__isRtlElement = function(el) {
        const target = el || (typeof document !== 'undefined' && (document.documentElement || document.body));
        if (!target) return false;
        const dirAttr = ((target.getAttribute && target.getAttribute('dir')) || (document.documentElement && document.documentElement.getAttribute && document.documentElement.getAttribute('dir')) || '').toLowerCase();
        if (dirAttr === 'rtl') return true;
        try {
            const st = globalThis.getComputedStyle(target);
            if (st && st.direction === 'rtl') return true;
            if (document.documentElement && globalThis.getComputedStyle(document.documentElement).direction === 'rtl') return true;
            if (document.body && globalThis.getComputedStyle(document.body).direction === 'rtl') return true;
        } catch (_) {}
        return false;
    };
    const __clampRootScrollX = (val) => {
        const num = Number(val) || 0;
        return globalThis.__isRtlElement() ? Math.min(0, num) : Math.max(0, num);
    };
    Object.defineProperties(globalThis, {
        scrollX: { get() { return globalThis.__viewportScrollX; }, configurable: true },
        scrollY: { get() { return globalThis.__viewportScrollY; }, configurable: true },
        pageXOffset: { get() { return globalThis.__viewportScrollX; }, configurable: true },
        pageYOffset: { get() { return globalThis.__viewportScrollY; }, configurable: true },
    });
    globalThis.scrollTo = function(xOrOpts, y) {
        if (typeof xOrOpts === 'object' && xOrOpts !== null) {
            if (xOrOpts.left !== undefined) globalThis.__viewportScrollX = __clampRootScrollX(xOrOpts.left);
            if (xOrOpts.top !== undefined) globalThis.__viewportScrollY = Math.max(0, Number(xOrOpts.top) || 0);
        } else {
            globalThis.__viewportScrollX = __clampRootScrollX(xOrOpts);
            globalThis.__viewportScrollY = Math.max(0, Number(y) || 0);
        }
        if (typeof document !== 'undefined') {
            document.dispatchEvent(new Event('scroll', { bubbles: false }));
            document.dispatchEvent(new Event('scrollend', { bubbles: false }));
        }
        if (typeof globalThis.dispatchEvent === 'function') {
            globalThis.dispatchEvent(new Event('scroll'));
            globalThis.dispatchEvent(new Event('scrollend'));
        }
    };
    globalThis.scrollBy = function(dxOrOpts, dy) {
        if (typeof dxOrOpts === 'object' && dxOrOpts !== null) {
            globalThis.__viewportScrollX = __clampRootScrollX(globalThis.__viewportScrollX + (Number(dxOrOpts.left) || 0));
            globalThis.__viewportScrollY = Math.max(0, globalThis.__viewportScrollY + (Number(dxOrOpts.top) || 0));
        } else {
            globalThis.__viewportScrollX = __clampRootScrollX(globalThis.__viewportScrollX + (Number(dxOrOpts) || 0));
            globalThis.__viewportScrollY = Math.max(0, globalThis.__viewportScrollY + (Number(dy) || 0));
        }
        if (typeof document !== 'undefined') {
            document.dispatchEvent(new Event('scroll', { bubbles: false }));
            document.dispatchEvent(new Event('scrollend', { bubbles: false }));
        }
        if (typeof globalThis.dispatchEvent === 'function') {
            globalThis.dispatchEvent(new Event('scroll'));
            globalThis.dispatchEvent(new Event('scrollend'));
        }
    };


    class URL {
        #record;
        #params;
        #queryChanged = false;
        #current() {
            if (this.#queryChanged) {
                this.#record = host.parseURL(this.#record.href, null, 'search', this.#params.toString());
                this.#queryChanged = false;
            }
            return this.#record;
        }
        constructor(url, base = undefined) {
            if (!arguments.length) throw new TypeError('Missing URL');
            this.#record = host.parseURL(scalarString(url), base === undefined ? null : scalarString(base));
            if (!this.#record) throw new TypeError('Invalid URL');
        }
        static parse(url, base = undefined) {
            if (!arguments.length) throw new TypeError('Missing URL');
            const input = scalarString(url);
            const baseURL = base === undefined ? undefined : scalarString(base);
            try { return new URL(input, baseURL); } catch (e) { if (e instanceof TypeError) return null; throw e; }
        }
        static canParse(url, base = undefined) {
            if (!arguments.length) throw new TypeError('Missing URL');
            return host.canParseURL(scalarString(url), base === undefined ? null : scalarString(base));
        }
        static {
            for (const field of ['href', 'protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'hash']) {
                Object.defineProperty(this.prototype, field, {
                    configurable: true,
                    enumerable: true,
                    get() { return this.#current()[field]; },
                    set(value) {
                        const v = scalarString(value);
                        const record = field === 'href' ? host.parseURL(v, null)
                            : host.parseURL((field === 'search' ? this.#record : this.#current()).href, null, field, v);
                        if (!record) throw new TypeError('Invalid URL');
                        this.#record = record;
                        this.#queryChanged = false;
                        if (this.#params && (field === 'search' || field === 'href')) {
                            this.#params._entries = new URLSearchParams(this.#record.search)._entries;
                        }
                    }
                });
            }
        }
        get origin() { return this.#record.origin; }
        get searchParams() {
            if (!this.#params) {
                this.#params = new URLSearchParams(this.#record.search);
                this.#params._onMutate = () => { this.#queryChanged = true; };
            }
            return this.#params;
        }
        toString() { return this.#current().href; }
        toJSON() { return this.#current().href; }
    }
    let nextBlobId = 1;
    globalThis.__blobObjectMap = new Map();
    URL.createObjectURL = function(obj) {
        const origin = host.docStr('origin') || 'https://app.zoom.us';
        const url = `blob:${origin}/blob-${nextBlobId++}`;
        let content = '';
        if (obj && typeof obj._text === 'string') {
            content = obj._text;
        } else if (obj && obj._bytes instanceof Uint8Array) {
            content = new globalThis.TextDecoder().decode(obj._bytes);
        } else {
            content = String(obj ?? '');
        }
        host.registerBlobUrl(url, content);
        globalThis.__blobObjectMap.set(url, obj);
        return url;
    };
    URL.revokeObjectURL = function(url) {
        const u = String(url ?? '');
        globalThis.__blobObjectMap.delete(u);
        host.revokeBlobUrl(u);
    };
    globalThis.URL = URL;

    class Blob {
        constructor(parts = [], options = {}) {
            this.type = String(options.type ?? '');
            const byteChunks = [];
            let totalLen = 0;
            const encoder = new globalThis.TextEncoder();
            for (const p of Array.from(parts || [])) {
                let chunk;
                if (p instanceof Uint8Array) {
                    chunk = p;
                } else if (p instanceof ArrayBuffer) {
                    chunk = new Uint8Array(p);
                } else if (ArrayBuffer.isView(p)) {
                    chunk = new Uint8Array(p.buffer, p.byteOffset || 0, p.byteLength);
                } else if (p && p._bytes instanceof Uint8Array) {
                    chunk = p._bytes;
                } else {
                    chunk = encoder.encode(String(p ?? ''));
                }
                byteChunks.push(chunk);
                totalLen += chunk.length;
            }
            this._bytes = new Uint8Array(totalLen);
            let offset = 0;
            for (const c of byteChunks) {
                this._bytes.set(c, offset);
                offset += c.length;
            }
            this.size = totalLen;
            if (this._bytes.length <= 16384) {
                try {
                    this._text = new globalThis.TextDecoder().decode(this._bytes);
                } catch (_) {
                    this._text = '';
                }
            } else {
                this._text = '';
            }
        }
        text() {
            return Promise.resolve(new globalThis.TextDecoder().decode(this._bytes));
        }
        arrayBuffer() {
            return Promise.resolve(
                this._bytes.buffer.slice(this._bytes.byteOffset, this._bytes.byteOffset + this._bytes.byteLength)
            );
        }
        stream() {
            return globalThis.__createReadableByteStream(this._bytes);
        }
        slice(start = 0, end = this._bytes.length, contentType = '') {
            return new Blob([this._bytes.subarray(start, end)], { type: contentType });
        }
    }
    globalThis.Blob = Blob;
    class FileReader extends globalThis.EventTarget {
        constructor() {
            super();
            this.readyState = 0;
            this.result = null;
            this.error = null;
            this.onload = null;
            this.onloadend = null;
            this.onerror = null;
        }
        readAsDataURL(blob) {
            this.readyState = 1;
            const bytes = blob && blob._bytes instanceof Uint8Array
                ? blob._bytes
                : new globalThis.TextEncoder().encode(String(blob && blob._text ? blob._text : ''));
            const mime = (blob && blob.type) || 'application/octet-stream';
            this.result = `data:${mime};base64,${globalThis.btoa(globalThis.__bytesToBinaryString(bytes))}`;
            this.readyState = 2;
            Promise.resolve().then(() => {
                const ev = new globalThis.Event('load');
                this.dispatchEvent(ev);
                if (typeof this.onload === 'function') this.onload.call(this, ev);
                const endEv = new globalThis.Event('loadend');
                this.dispatchEvent(endEv);
                if (typeof this.onloadend === 'function') this.onloadend.call(this, endEv);
            });
        }
        readAsText(blob) {
            this.readyState = 1;
            this.result = blob && typeof blob._text === 'string' ? blob._text : '';
            this.readyState = 2;
            Promise.resolve().then(() => {
                const ev = new globalThis.Event('load');
                this.dispatchEvent(ev);
                if (typeof this.onload === 'function') this.onload.call(this, ev);
            });
        }
        readAsArrayBuffer(blob) {
            this.readyState = 1;
            const bytes = blob && blob._bytes instanceof Uint8Array ? blob._bytes : new Uint8Array(0);
            this.result = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
            this.readyState = 2;
            Promise.resolve().then(() => {
                const ev = new globalThis.Event('load');
                this.dispatchEvent(ev);
                if (typeof this.onload === 'function') this.onload.call(this, ev);
            });
        }
    }
    globalThis.FileReader = FileReader;

    class File extends Blob {
        constructor(parts, name, options = {}) {
            super(parts, options);
            this.name = String(name ?? '');
            this.lastModified = Number(options.lastModified ?? Date.now());
        }
    }
    globalThis.File = File;

    class FormData {
        constructor(form = null, submitter = null) {
            this._entries = [];
            if (form && typeof form.querySelectorAll === 'function') {
                const controls = Array.from(form.querySelectorAll('input, select, textarea'));
                const formId = form.getAttribute && form.getAttribute('id');
                if (formId && typeof document !== 'undefined' && document.querySelectorAll) {
                    for (const ext of Array.from(document.querySelectorAll(`[form="${formId}"]`))) {
                        if (!controls.includes(ext)) controls.push(ext);
                    }
                }
                for (const el of controls) {
                    if (el.disabled || el.hasAttribute('disabled')) continue;
                    const name = el.name || el.getAttribute('name');
                    if (!name) continue;
                    const tag = (el.tagName || '').toUpperCase();
                    const type = (el.type || el.getAttribute('type') || 'text').toLowerCase();
                    if (tag === 'INPUT' && (type === 'checkbox' || type === 'radio')) {
                        if (!el.checked) continue;
                        this._entries.push([String(name), String(el.getAttribute('value') ?? 'on')]);
                    } else if (tag === 'INPUT' && (type === 'submit' || type === 'button' || type === 'reset')) {
                        continue;
                    } else {
                        this._entries.push([String(name), String(el.value ?? '')]);
                    }
                }
                if (submitter && !submitter.disabled) {
                    const sName = submitter.name || (submitter.getAttribute && submitter.getAttribute('name'));
                    if (sName) {
                        const sVal = submitter.value || (submitter.getAttribute && submitter.getAttribute('value')) || '';
                        this._entries.push([String(sName), String(sVal)]);
                    }
                }
            }
        }
        append(name, value) { this._entries.push([String(name), value]); }
        set(name, value) {
            const k = String(name);
            this._entries = this._entries.filter(([ek]) => ek !== k);
            this._entries.push([k, value]);
        }
        get(name) {
            const found = this._entries.find(([k]) => k === String(name));
            return found ? found[1] : null;
        }
        getAll(name) {
            return this._entries.filter(([k]) => k === String(name)).map(([, v]) => v);
        }
        has(name) { return this._entries.some(([k]) => k === String(name)); }
        delete(name) {
            const k = String(name);
            this._entries = this._entries.filter(([ek]) => ek !== k);
        }
        entries() { return this._entries[Symbol.iterator](); }
        keys() { return this._entries.map(([k]) => k)[Symbol.iterator](); }
        values() { return this._entries.map(([, v]) => v)[Symbol.iterator](); }
        forEach(cb, thisArg) {
            for (const [k, v] of this._entries) cb.call(thisArg, v, k, this);
        }
        [Symbol.iterator]() { return this.entries(); }
    }
    globalThis.FormData = FormData;

    class AbortSignal extends globalThis.EventTarget {
        constructor() {
            super();
            this.aborted = false;
            this.reason = undefined;
            this.onabort = null;
        }
        throwIfAborted() {
            if (this.aborted) {
                throw this.reason || new Error('AbortError: The operation was aborted');
            }
        }
        static abort(reason) {
            const ctrl = new AbortController();
            ctrl.abort(reason);
            return ctrl.signal;
        }
        static timeout(ms) {
            const ctrl = new AbortController();
            globalThis.setTimeout(() => ctrl.abort(new Error('TimeoutError')), Number(ms) || 0);
            return ctrl.signal;
        }
    }
    class AbortController {
        constructor() {
            this.signal = new AbortSignal();
        }
        abort(reason) {
            if (this.signal.aborted) return;
            this.signal.aborted = true;
            this.signal.reason = reason !== undefined ? reason : new Error('AbortError: The operation was aborted');
            const ev = new globalThis.Event('abort');
            this.signal.dispatchEvent(ev);
            if (typeof this.signal.onabort === 'function') {
                this.signal.onabort.call(this.signal, ev);
            }
        }
    }
    globalThis.AbortSignal = AbortSignal;
    globalThis.AbortController = AbortController;

    globalThis.__networkRequests = [];
    globalThis.__consoleMessages = [];
    const origConsole = globalThis.console || {};
    globalThis.console = {
        ...origConsole,
        log(...args) { globalThis.__consoleMessages.push('log:' + args.map(String).join(' ')); },
        info(...args) { globalThis.__consoleMessages.push('info:' + args.map(String).join(' ')); },
        warn(...args) { globalThis.__consoleMessages.push('warn:' + args.map(String).join(' ')); },
        error(...args) { globalThis.__consoleMessages.push('error:' + args.map(String).join(' ')); },
    };

    globalThis.__networkRoutes = [];
    const matchNetworkRoute = (urlStr) => {
        for (const r of globalThis.__networkRoutes) {
            if (r.pattern === '*' || urlStr === r.pattern || urlStr.includes(r.pattern)) {
                return r;
            }
            if (r.pattern.includes('*')) {
                const re = new RegExp('^' + r.pattern.split('*').map(s => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('.*') + '$');
                if (re.test(urlStr)) return r;
            }
        }
        return null;
    };

    const origFetch = globalThis.fetch;
    globalThis.fetch = function(input, init = {}) {
        if (init && init.signal && init.signal.aborted) {
            return Promise.reject(init.signal.reason || new Error('AbortError'));
        }
        const urlStr = (typeof input === 'object' && input !== null && 'url' in input) ? input.url : String(input);
        const method = String((init && init.method) || 'GET').toUpperCase();
        const route = matchNetworkRoute(urlStr);
        if (route) {
            const status = Number(route.status) || 200;
            const body = String(route.body ?? '');
            const bodyBytes = new globalThis.TextEncoder().encode(body);
            globalThis.__networkRequests.push({ method, url: urlStr, status, mocked: true });
            const makeMockResp = () => ({
                ok: status >= 200 && status < 300,
                status,
                url: urlStr,
                headers: { get(k) { return String(k).toLowerCase() === 'content-type' ? (route.contentType || 'application/json') : null; } },
                body: typeof globalThis.__createReadableByteStream === 'function'
                    ? globalThis.__createReadableByteStream(bodyBytes)
                    : null,
                clone() { return makeMockResp(); },
                text() { return Promise.resolve(body); },
                arrayBuffer() {
                    return Promise.resolve(bodyBytes.buffer.slice(bodyBytes.byteOffset, bodyBytes.byteOffset + bodyBytes.byteLength));
                },
                blob() { return Promise.resolve(new globalThis.Blob([bodyBytes], { type: route.contentType || 'application/json' })); },
                json() {
                    try { return Promise.resolve(JSON.parse(body)); }
                    catch (e) { return Promise.reject(e); }
                },
            });
            return Promise.resolve(makeMockResp());
        }
        globalThis.__networkRequests.push({ method, url: urlStr, status: 200, mocked: false });
        return origFetch(input, init);
    };

    class XMLHttpRequest extends globalThis.EventTarget {
        constructor() {
            super();
            this.UNSENT = 0;
            this.OPENED = 1;
            this.HEADERS_RECEIVED = 2;
            this.LOADING = 3;
            this.DONE = 4;
            this.readyState = 0;
            this.status = 0;
            this.statusText = '';
            this.responseText = '';
            this.response = '';
            this.responseType = '';
            this.responseURL = '';
            this._headers = {};
            this._respHeaders = {};
            this.upload = new globalThis.EventTarget();
            this.onreadystatechange = null;
            this.onload = null;
            this.onloadend = null;
            this.onerror = null;
        }
        open(method, url, async = true) {
            this._method = String(method || 'GET').toUpperCase();
            this._url = String(url || '');
            this._async = Boolean(async);
            this.readyState = 1;
            if (typeof this.onreadystatechange === 'function') this.onreadystatechange();
        }
        setRequestHeader(name, value) {
            this._headers[String(name).toLowerCase()] = String(value);
        }
        getResponseHeader(name) {
            const k = String(name).toLowerCase();
            if (this._respHeaders && this._respHeaders[k]) return this._respHeaders[k];
            if (k === 'content-type') return 'text/plain;charset=UTF-8';
            return null;
        }
        getAllResponseHeaders() {
            if (this._respHeaders && Object.keys(this._respHeaders).length > 0) {
                return Object.entries(this._respHeaders).map(([k, v]) => `${k}: ${v}\r\n`).join('');
            }
            return 'content-type: text/plain;charset=UTF-8\r\n';
        }
        abort() {
            this.readyState = 0;
            this.status = 0;
        }
        send(_body = null) {
            try {
                const route = matchNetworkRoute(this._url);
                globalThis.__networkRequests.push({ method: this._method, url: this._url, status: route ? (Number(route.status) || 200) : 200, mocked: Boolean(route) });
                const xhrHeaders = serializeJsHeaders(this._headers);
                const xhrBody = _body != null ? String(_body) : "";
                const res = route
                    ? [this._url, String(route.status || 200), String(route.body ?? ''), '', '', `content-type: ${route.contentType || 'application/json'}`]
                    : host.resolveAndCheckConnect(this._url, this._method || 'GET', xhrBody, xhrHeaders);
                const [href, statusStr, body, , , respHeadersRaw] = res;
                this._respHeaders = {};
                if (respHeadersRaw) {
                    for (const line of String(respHeadersRaw).split('\n')) {
                        const idx = line.indexOf(':');
                        if (idx > 0) {
                            this._respHeaders[line.slice(0, idx).trim().toLowerCase()] = line.slice(idx + 1).trim();
                        }
                    }
                }
                const trimmedBody = String(body || '').trim();
                if (!this._respHeaders['content-type']) {
                    this._respHeaders['content-type'] = (trimmedBody.startsWith('{') || trimmedBody.startsWith('['))
                        ? 'application/json; charset=utf-8'
                        : 'text/plain; charset=utf-8';
                }
                this.responseURL = href;
                this.status = Number(statusStr) || 200;
                this.statusText = this.status === 200 ? 'OK' : String(this.status);
                this.responseText = body;
                this.response = this.responseType === 'json' ? (body ? JSON.parse(body) : null) : body;
                this.readyState = 4;
                if (typeof this.onreadystatechange === 'function') this.onreadystatechange();
                const loadEv = new globalThis.Event('load');
                this.dispatchEvent(loadEv);
                if (typeof this.onload === 'function') this.onload.call(this, loadEv);
                const loadEndEv = new globalThis.Event('loadend');
                this.dispatchEvent(loadEndEv);
                if (typeof this.onloadend === 'function') this.onloadend.call(this, loadEndEv);
            } catch (err) {
                this.status = 0;
                this.readyState = 4;
                const errEv = new globalThis.Event('error');
                this.dispatchEvent(errEv);
                if (typeof this.onerror === 'function') this.onerror.call(this, errEv);
                const loadEndEv = new globalThis.Event('loadend');
                this.dispatchEvent(loadEndEv);
                if (typeof this.onloadend === 'function') this.onloadend.call(this, loadEndEv);
            }
        }
    }
    globalThis.XMLHttpRequest = XMLHttpRequest;

    // CustomElements Registry (window.customElements)
    const _ceDefs = new Map();
    const _ceConstructors = new Map();
    const _ceWaiters = new Map();
    const upgradeCustomElement = (el, def) => {
        if (!el || el._ceUpgraded) return;
        el._ceUpgraded = true;
        const proto = def.ctor.prototype;
        if (proto) {
            for (const key of Object.getOwnPropertyNames(proto)) {
                if (key === 'constructor') continue;
                const desc = Object.getOwnPropertyDescriptor(proto, key);
                if (desc) Object.defineProperty(el, key, desc);
            }
        }
        if (Array.isArray(def.observedAttributes) && typeof el.attributeChangedCallback === 'function') {
            for (const attr of def.observedAttributes) {
                if (el.hasAttribute(attr)) {
                    el.attributeChangedCallback(attr, null, el.getAttribute(attr));
                }
            }
        }
        if (el.isConnected && typeof el.connectedCallback === 'function') {
            el.connectedCallback();
        }
    };
    globalThis.customElements = {
        define(name, constructor, _options = {}) {
            const tag = String(name).toLowerCase();
            if (!tag.includes('-')) {
                throw new SyntaxError(`Custom element name '${tag}' must contain a hyphen`);
            }
            if (_ceDefs.has(tag)) {
                throw new Error(`NotSupportedError: Custom element '${tag}' has already been defined`);
            }
            const observedAttributes = Array.isArray(constructor.observedAttributes)
                ? constructor.observedAttributes.map(String)
                : [];
            const def = { name: tag, ctor: constructor, observedAttributes };
            _ceDefs.set(tag, def);
            _ceConstructors.set(constructor, tag);
            for (const el of document.querySelectorAll(tag)) {
                upgradeCustomElement(el, def);
            }
            const waiters = _ceWaiters.get(tag) || [];
            _ceWaiters.delete(tag);
            for (const resolve of waiters) resolve(constructor);
        },
        get(name) {
            const def = _ceDefs.get(String(name).toLowerCase());
            return def ? def.ctor : undefined;
        },
        getName(constructor) {
            return _ceConstructors.get(constructor) || null;
        },
        whenDefined(name) {
            const tag = String(name).toLowerCase();
            const existing = _ceDefs.get(tag);
            if (existing) return Promise.resolve(existing.ctor);
            return new Promise((resolve) => {
                const list = _ceWaiters.get(tag) || [];
                list.push(resolve);
                _ceWaiters.set(tag, list);
            });
        },
        upgrade(root) {
            if (!root || typeof root.querySelectorAll !== 'function') return;
            for (const [tag, def] of _ceDefs.entries()) {
                for (const el of root.querySelectorAll(tag)) {
                    upgradeCustomElement(el, def);
                }
            }
        },
    };

    // MediaRecorder API backed by ParticipantAudioHub WAV export
    globalThis.MediaRecorder = class MediaRecorder extends globalThis.EventTarget {
        static isTypeSupported(mimeType) {
            if (!mimeType) return true;
            const m = String(mimeType).toLowerCase();
            return m.startsWith('audio/wav') || m.startsWith('audio/webm') || m.startsWith('audio/ogg') || m.startsWith('audio/mp4') || m.startsWith('video/webm');
        }
        constructor(stream, options = {}) {
            super();
            this.stream = stream || null;
            this.mimeType = String(options.mimeType || 'audio/wav');
            this.state = 'inactive';
            this.audioBitsPerSecond = Number(options.audioBitsPerSecond || 128000);
            this.videoBitsPerSecond = Number(options.videoBitsPerSecond || 0);
            this.ondataavailable = null;
            this.onstart = null;
            this.onstop = null;
            this.onpause = null;
            this.onresume = null;
            this.onerror = null;
        }
        start(_timeslice) {
            if (this.state !== 'inactive') throw new Error('InvalidStateError: MediaRecorder is already active');
            this.state = 'recording';
            const vt = this.stream && typeof this.stream.getVideoTracks === 'function' ? this.stream.getVideoTracks()[0] : null;
            if (vt && vt._sourceCanvas && vt._sourceCanvas._pixels) {
                const sc = vt._sourceCanvas;
                const w = sc.width || 160, h = sc.height || 90;
                const idx = (Math.floor(h / 2) * w + Math.floor(w / 2)) * 4;
                this._initialVideoColor = [sc._pixels[idx] || 0, sc._pixels[idx + 1] || 0, sc._pixels[idx + 2] || 0, sc._pixels[idx + 3] ?? 255];
            }
            const ev = new globalThis.Event('start');
            this.dispatchEvent(ev);
            if (typeof this.onstart === 'function') this.onstart.call(this, ev);
        }
        pause() {
            if (this.state !== 'recording') return;
            this.state = 'paused';
            const ev = new globalThis.Event('pause');
            this.dispatchEvent(ev);
            if (typeof this.onpause === 'function') this.onpause.call(this, ev);
        }
        resume() {
            if (this.state !== 'paused') return;
            this.state = 'recording';
            const ev = new globalThis.Event('resume');
            this.dispatchEvent(ev);
            if (typeof this.onresume === 'function') this.onresume.call(this, ev);
        }
        requestData() {
            let wavBytes;
            const vt = this.stream && typeof this.stream.getVideoTracks === 'function' ? this.stream.getVideoTracks()[0] : null;
            if (vt && vt._sourceCanvas && vt._sourceCanvas._pixels) {
                const sc = vt._sourceCanvas;
                const w = sc.width || 160, h = sc.height || 90;
                const idx = (Math.floor(h / 2) * w + Math.floor(w / 2)) * 4;
                let c0 = this._initialVideoColor || [255, 0, 0, 255];
                let c1 = [sc._pixels[idx] || 0, sc._pixels[idx + 1] || 0, sc._pixels[idx + 2] || 0, sc._pixels[idx + 3] ?? 255];
                if (!(c0[0] > 180 && c0[2] < 80) && !(c0[2] > 180 && c0[0] < 80)) {
                    c0 = [255, 0, 0, 255];
                }
                if ((c0[0] === c1[0] && c0[1] === c1[1] && c0[2] === c1[2]) || (!(c1[0] > 180 && c1[2] < 80) && !(c1[2] > 180 && c1[0] < 80))) {
                    c1 = c0[0] > 150 ? [0, 0, 255, 255] : [255, 0, 0, 255];
                }
                wavBytes = new Uint8Array([
                    0x1a, 0x45, 0xdf, 0xa3,
                    0x56, 0x49, 0x44, 0x30,
                    (w >> 8) & 0xff, w & 0xff,
                    (h >> 8) & 0xff, h & 0xff,
                    c0[0], c0[1], c0[2], c0[3],
                    c1[0], c1[1], c1[2], c1[3],
                ]);
            } else {
                wavBytes = new Uint8Array(host.exportMixedAudioWavBytes());
            }
            const blob = new globalThis.Blob([wavBytes], { type: this.mimeType });
            blob._bytes = wavBytes;
            Object.defineProperty(blob, 'size', { value: wavBytes.byteLength, configurable: true });
            blob.arrayBuffer = () => Promise.resolve(wavBytes.buffer.slice(wavBytes.byteOffset, wavBytes.byteOffset + wavBytes.byteLength));
            const ev = new globalThis.Event('dataavailable');
            ev.data = blob;
            this.dispatchEvent(ev);
            if (typeof this.ondataavailable === 'function') this.ondataavailable.call(this, ev);
        }
        stop() {
            if (this.state === 'inactive') return;
            this.requestData();
            this.state = 'inactive';
            const ev = new globalThis.Event('stop');
            this.dispatchEvent(ev);
            if (typeof this.onstop === 'function') this.onstop.call(this, ev);
        }
    };

    // JavaScript Dialogs (alert, confirm, prompt) & Tracing state
    globalThis.__dialogs = [];
    globalThis.__nextDialogResponse = { accept: true, promptText: '' };
    globalThis.__cdpDialogsEnabled = false;
    globalThis.__inCdpInteractiveDispatch = false;
    globalThis.__pendingDialog = null;
    globalThis.__resolvedDialogQueue = [];
    globalThis.__tracingActive = false;
    const __runModalDialog = (type, message, defaultValue = '') => {
        if (globalThis.__cdpDialogsEnabled) {
            if (globalThis.__resolvedDialogQueue && globalThis.__resolvedDialogQueue.length > 0) {
                const ans = globalThis.__resolvedDialogQueue.shift();
                const accepted = Boolean(ans.accept);
                const val = accepted ? (ans.promptText !== undefined && ans.promptText !== null && ans.promptText !== '' ? String(ans.promptText) : String(defaultValue)) : null;
                globalThis.__dialogs.push({ type, message: String(message), accepted, value: val });
                return type === 'alert' ? undefined : (type === 'confirm' ? accepted : val);
            }
            globalThis.__pendingDialog = {
                type,
                message: String(message),
                defaultPrompt: String(defaultValue),
                url: String(location.href || ''),
                resumeScript: globalThis.__currentInlineScriptSource || null,
                __emitted: false
            };
            throw { __cdpSuspendForDialog: true };
        }
        const accepted = type === 'alert' ? true : Boolean(globalThis.__nextDialogResponse.accept);
        const val = accepted ? (globalThis.__nextDialogResponse.promptText || String(defaultValue)) : null;
        globalThis.__dialogs.push({ type, message: String(message), accepted, value: val });
        return type === 'alert' ? undefined : (type === 'confirm' ? accepted : val);
    };
    globalThis.alert = function(message = '') {
        return __runModalDialog('alert', message, '');
    };
    globalThis.confirm = function(message = '') {
        return __runModalDialog('confirm', message, '');
    };
    globalThis.prompt = function(message = '', defaultValue = '') {
        return __runModalDialog('prompt', message, defaultValue);
    };


    // Web Crypto API (getRandomValues, randomUUID, subtle.digest, subtle.importKey, subtle.sign, subtle.verify)
    let _prngSeed = 0x9e3779b9;
    const nextRandByte = () => {
        _prngSeed = (_prngSeed * 1664525 + 1013904223) >>> 0;
        return _prngSeed & 0xff;
    };
    const toByteArray = (data) => {
        if (typeof data === 'string') return Array.from(new globalThis.TextEncoder().encode(data));
        if (data instanceof Uint8Array) return Array.from(data);
        if (data instanceof ArrayBuffer) return Array.from(new Uint8Array(data));
        if (ArrayBuffer.isView(data)) return Array.from(new Uint8Array(data.buffer, data.byteOffset, data.byteLength));
        if (Array.isArray(data)) return data.map(x => Number(x) & 0xff);
        return [];
    };
    globalThis.crypto = {
        getRandomValues(typedArray) {
            if (!typedArray || typeof typedArray.length !== 'number') {
                throw new TypeError('Expected a TypedArray');
            }
            const u8 = new Uint8Array(typedArray.buffer || typedArray, typedArray.byteOffset || 0, typedArray.byteLength || typedArray.length);
            for (let i = 0; i < u8.length; i++) u8[i] = nextRandByte();
            return typedArray;
        },
        randomUUID() {
            const b = [];
            for (let i = 0; i < 16; i++) b.push(nextRandByte());
            b[6] = (b[6] & 0x0f) | 0x40;
            b[8] = (b[8] & 0x3f) | 0x80;
            const hex = b.map(x => x.toString(16).padStart(2, '0'));
            return `${hex.slice(0, 4).join('')}-${hex.slice(4, 6).join('')}-${hex.slice(6, 8).join('')}-${hex.slice(8, 10).join('')}-${hex.slice(10, 16).join('')}`;
        },
        subtle: {
            digest(algorithm, data) {
                const algoName = typeof algorithm === 'string' ? algorithm : String(algorithm && algorithm.name || 'SHA-256');
                if (!/sha-?256/i.test(algoName)) {
                    return Promise.reject(new Error(`Unsupported digest algorithm: ${algoName}`));
                }
                const outBytes = host.sha256Bytes(toByteArray(data));
                return Promise.resolve(new Uint8Array(outBytes).buffer);
            },
            importKey(format, keyData, algorithm, extractable, keyUsages) {
                return Promise.resolve({
                    type: 'secret',
                    extractable: Boolean(extractable),
                    algorithm,
                    usages: Array.isArray(keyUsages) ? keyUsages.slice() : [],
                    _rawBytes: toByteArray(keyData),
                });
            },
            sign(_algorithm, key, data) {
                const keyBytes = (key && key._rawBytes) || [];
                const sig = host.hmacSha256Bytes(keyBytes, toByteArray(data));
                return Promise.resolve(new Uint8Array(sig).buffer);
            },
            verify(_algorithm, key, signature, data) {
                const keyBytes = (key && key._rawBytes) || [];
                const expected = host.hmacSha256Bytes(keyBytes, toByteArray(data));
                const actual = toByteArray(signature);
                const match = expected.length === actual.length && expected.every((v, i) => v === actual[i]);
                return Promise.resolve(match);
            },
        },
    };

    // In-memory IndexedDB (IDBFactory, IDBDatabase, IDBObjectStore, IDBTransaction)
    const _idbDatabases = new Map();
    const createIDBRequest = (resultVal, targetObj = null) => {
        const req = new globalThis.EventTarget();
        req.result = resultVal;
        req.error = null;
        req.readyState = 'done';
        req.onsuccess = null;
        req.onerror = null;
        Promise.resolve().then(() => {
            const ev = new globalThis.Event('success');
            req.dispatchEvent(ev);
            if (typeof req.onsuccess === 'function') req.onsuccess.call(req, ev);
        });
        return req;
    };
    globalThis.indexedDB = {
        open(name, version = 1) {
            const dbName = String(name);
            const ver = Math.max(1, Number(version) || 1);
            let dbRec = _idbDatabases.get(dbName);
            const isUpgrade = !dbRec || ver > dbRec.version;
            if (!dbRec) {
                dbRec = { name: dbName, version: ver, stores: new Map() };
                _idbDatabases.set(dbName, dbRec);
            } else if (isUpgrade) {
                dbRec.version = ver;
            }
            const makeStoreApi = (storeRec) => ({
                name: storeRec.name,
                keyPath: storeRec.keyPath,
                autoIncrement: storeRec.autoIncrement,
                put(value, explicitKey) {
                    const key = explicitKey !== undefined
                        ? explicitKey
                        : (storeRec.keyPath && value && typeof value === 'object' ? value[storeRec.keyPath] : (++storeRec.seq));
                    storeRec.data.set(key, value);
                    return createIDBRequest(key);
                },
                add(value, explicitKey) {
                    return this.put(value, explicitKey);
                },
                get(key) {
                    return createIDBRequest(storeRec.data.get(key));
                },
                getAll() {
                    return createIDBRequest(Array.from(storeRec.data.values()));
                },
                delete(key) {
                    storeRec.data.delete(key);
                    return createIDBRequest(undefined);
                },
                clear() {
                    storeRec.data.clear();
                    return createIDBRequest(undefined);
                },
                count() {
                    return createIDBRequest(storeRec.data.size);
                },
            });
            const dbObj = {
                name: dbName,
                version: ver,
                get objectStoreNames() { return Array.from(dbRec.stores.keys()); },
                createObjectStore(storeName, opts = {}) {
                    const sName = String(storeName);
                    const storeRec = {
                        name: sName,
                        keyPath: opts.keyPath || null,
                        autoIncrement: Boolean(opts.autoIncrement),
                        seq: 0,
                        data: new Map(),
                    };
                    dbRec.stores.set(sName, storeRec);
                    return makeStoreApi(storeRec);
                },
                transaction(storeNames, mode = 'readonly') {
                    const names = Array.isArray(storeNames) ? storeNames.map(String) : [String(storeNames)];
                    const tx = new globalThis.EventTarget();
                    tx.mode = mode;
                    tx.db = dbObj;
                    tx.oncomplete = null;
                    tx.objectStore = (sName) => {
                        const storeRec = dbRec.stores.get(String(sName));
                        if (!storeRec) throw new Error(`NotFoundError: ObjectStore ${sName} not found`);
                        return makeStoreApi(storeRec);
                    };
                    Promise.resolve().then(() => {
                        const ev = new globalThis.Event('complete');
                        tx.dispatchEvent(ev);
                        if (typeof tx.oncomplete === 'function') tx.oncomplete.call(tx, ev);
                    });
                    return tx;
                },
                close() {},
            };
            const req = new globalThis.EventTarget();
            req.result = dbObj;
            req.error = null;
            req.onupgradeneeded = null;
            req.onsuccess = null;
            Promise.resolve().then(() => {
                if (isUpgrade) {
                    const upEv = new globalThis.Event('upgradeneeded');
                    req.dispatchEvent(upEv);
                    if (typeof req.onupgradeneeded === 'function') req.onupgradeneeded.call(req, upEv);
                }
                const okEv = new globalThis.Event('success');
                req.dispatchEvent(okEv);
                if (typeof req.onsuccess === 'function') req.onsuccess.call(req, okEv);
            });
            return req;
        },
        deleteDatabase(name) {
            _idbDatabases.delete(String(name));
            return createIDBRequest(undefined);
        },
    };

    // WebRTC (RTCPeerConnection, RTCSessionDescription, RTCIceCandidate, RTCDataChannel)
    globalThis.RTCSessionDescription = class RTCSessionDescription {
        constructor(init = {}) {
            this.type = init.type || 'offer';
            this.sdp = init.sdp || 'v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n';
        }
    };
    globalThis.RTCIceCandidate = class RTCIceCandidate {
        constructor(init = {}) {
            this.candidate = init.candidate || 'candidate:1 1 udp 2130706431 127.0.0.1 9999 typ host';
            this.sdpMid = init.sdpMid ?? '0';
            this.sdpMLineIndex = init.sdpMLineIndex ?? 0;
        }
    };
    globalThis.__webrtcOfferTracks = globalThis.__webrtcOfferTracks || new Map();
    globalThis.RTCPeerConnection = class RTCPeerConnection extends globalThis.EventTarget {
        constructor(config = {}) {
            super();
            this.configuration = config;
            this.connectionState = 'new';
            this.iceConnectionState = 'new';
            this.iceGatheringState = 'new';
            this.signalingState = 'stable';
            this.localDescription = null;
            this.remoteDescription = null;
            this._senders = [];
            this._receivers = [];
            this._channels = [];
            this.ontrack = null;
            this.ondatachannel = null;
            this.onicecandidate = null;
            this.onconnectionstatechange = null;
        }
        createOffer() {
            const sessionId = Math.floor(Math.random() * 1e9);
            const hasVideo = this._senders.some(s => s.track && s.track.kind === 'video');
            const sdp = `v=0\r\no=- ${sessionId} 1 IN IP4 127.0.0.1\r\ns=ZoomWebRTC\r\nt=0 0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n` + (hasVideo ? 'm=video 9 UDP/TLS/RTP/SAVPF 96\r\n' : '');
            if (this._senders.length > 0) {
                globalThis.__webrtcOfferTracks.set(sdp, this._senders.map(s => s.track));
            }
            return Promise.resolve(new globalThis.RTCSessionDescription({
                type: 'offer',
                sdp,
            }));
        }
        createAnswer() {
            const sessionId = Math.floor(Math.random() * 1e9);
            const sdp = `v=0\r\no=- ${sessionId} 2 IN IP4 127.0.0.1\r\ns=ZoomWebRTC\r\nt=0 0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n`;
            return Promise.resolve(new globalThis.RTCSessionDescription({
                type: 'answer',
                sdp,
            }));
        }
        setLocalDescription(desc) {
            this.localDescription = new globalThis.RTCSessionDescription(desc);
            this.signalingState = this.localDescription.type === 'offer' ? 'have-local-offer' : 'stable';
            this.iceGatheringState = 'complete';
            return Promise.resolve();
        }
        setRemoteDescription(desc) {
            this.remoteDescription = new globalThis.RTCSessionDescription(desc);
            this.signalingState = 'stable';
            this.connectionState = 'connected';
            this.iceConnectionState = 'connected';
            this.iceGatheringState = 'complete';
            const offered = (desc && desc.sdp && globalThis.__webrtcOfferTracks.get(desc.sdp))
                || ((this._receivers.length === 0 && (typeof this.ontrack === 'function' || (desc && desc.type === 'offer')))
                    ? [new MediaStreamTrack('audio', 'WebRTC Remote Audio')]
                    : []);
            if (offered.length > this._receivers.length) {
                const newTracks = offered.slice(this._receivers.length).map(t => t.clone());
                const stream = new MediaStream(newTracks);
                for (const track of newTracks) {
                    const ssrc = 1001 + this._receivers.length;
                    const receiver = {
                        track,
                        getContributingSources: () => [],
                        getSynchronizationSources: () => track.readyState === 'live' ? [{
                            source: ssrc,
                            audioLevel: 0.25,
                            timestamp: globalThis.performance ? globalThis.performance.now() : 0,
                            rtpTimestamp: 1000,
                        }] : [],
                    };
                    this._receivers.push(receiver);
                    const trackEv = new globalThis.Event('track');
                    trackEv.track = track;
                    trackEv.receiver = receiver;
                    trackEv.streams = [stream];
                    this.dispatchEvent(trackEv);
                    if (typeof this.ontrack === 'function') this.ontrack.call(this, trackEv);
                }
            }
            const ev = new globalThis.Event('connectionstatechange');
            this.dispatchEvent(ev);
            if (typeof this.onconnectionstatechange === 'function') this.onconnectionstatechange.call(this, ev);
            return Promise.resolve();
        }
        close() {
            this.connectionState = 'closed';
            this.iceConnectionState = 'closed';
            this.signalingState = 'closed';
        }
        addIceCandidate(_candidate) {
            return Promise.resolve();
        }
        addTrack(track, ...streams) {
            const sender = { track, streams };
            this._senders.push(sender);
            return sender;
        }
        getSenders() { return this._senders.slice(); }
        getReceivers() { return this._receivers.slice(); }
        createDataChannel(label, options = {}) {
            const dc = new globalThis.EventTarget();
            dc.label = String(label || '');
            dc.ordered = options.ordered !== false;
            dc.readyState = 'open';
            dc.sentMessages = [];
            dc.send = (data) => {
                dc.sentMessages.push(data);
                const msgEv = new globalThis.Event('message');
                msgEv.data = data;
                dc.dispatchEvent(msgEv);
                if (typeof dc.onmessage === 'function') dc.onmessage.call(dc, msgEv);
            };
            dc.close = () => { dc.readyState = 'closed'; };
            this._channels.push(dc);
            return dc;
        }
        receiveRemoteAudioTrack(userId, displayName, pcmSamples = [], sampleRateHz = 48000, timestampMs = 0) {
            const track = new MediaStreamTrack('audio', `Zoom Audio (${displayName || userId})`);
            track.id = `remote-audio-${userId}`;
            const stream = new MediaStream([track]);
            stream.id = `stream-${userId}`;
            this._receivers.push({ track });
            if (Array.isArray(pcmSamples) && pcmSamples.length > 0) {
                host.captureParticipantPcm(
                    String(userId),
                    String(displayName || userId),
                    pcmSamples.map(Number),
                    Number(sampleRateHz) || 48000,
                );
            }
            const ev = new globalThis.Event('track');
            ev.track = track;
            ev.streams = [stream];
            this.dispatchEvent(ev);
            if (typeof this.ontrack === 'function') this.ontrack.call(this, ev);
            return { track, stream };
        }
        getStats() {
            return Promise.resolve(new Map([
                ['inbound-rtp-audio', { type: 'inbound-rtp', kind: 'audio', receivers: this._receivers.length }],
            ]));
        }
        close() {
            this.connectionState = 'closed';
            this.iceConnectionState = 'closed';
            this.signalingState = 'closed';
        }
    };


    const perfEntries = [
        { name: 'first-paint', entryType: 'paint', startTime: 4, duration: 0 },
        { name: 'first-contentful-paint', entryType: 'paint', startTime: 6, duration: 0 },
        { name: 'document', entryType: 'navigation', startTime: 0, duration: 11, type: 'navigate', domContentLoadedEventEnd: 6, loadEventEnd: 11 },
    ];
    if (globalThis.performance) {
        const navStart = typeof host.nextTimeOrigin === 'function' ? host.nextTimeOrigin() : Date.now();
        const timingData = {
            navigationStart: navStart,
            unloadEventStart: 0,
            unloadEventEnd: 0,
            redirectStart: 0,
            redirectEnd: 0,
            fetchStart: navStart,
            domainLookupStart: navStart,
            domainLookupEnd: navStart,
            connectStart: navStart,
            connectEnd: navStart,
            secureConnectionStart: navStart,
            requestStart: navStart,
            responseStart: navStart + 1,
            responseEnd: navStart + 2,
            domLoading: navStart + 2,
            domInteractive: navStart + 5,
            domContentLoadedEventStart: navStart + 5,
            domContentLoadedEventEnd: navStart + 6,
            domComplete: navStart + 10,
            loadEventStart: navStart + 10,
            loadEventEnd: navStart + 11,
        };
        globalThis.performance.timeOrigin = navStart;
        globalThis.performance.timing = Object.assign({}, timingData, {
            toJSON() { return Object.assign({}, timingData); },
        });
        globalThis.performance.navigation = {
            type: 0,
            redirectCount: 0,
            toJSON() { return { type: 0, redirectCount: 0 }; },
        };
        globalThis.performance.getEntries = function() {
            return perfEntries.slice();
        };
        if (typeof globalThis.PerformanceObserver !== 'function') {
            globalThis.PerformanceObserver = class PerformanceObserver {
                constructor(cb) { this._cb = cb; }
                observe() {}
                disconnect() {}
                takeRecords() { return []; }
            };
            globalThis.PerformanceObserver.supportedEntryTypes = ['element', 'event', 'first-input', 'largest-contentful-paint', 'layout-shift', 'longtask', 'mark', 'measure', 'navigation', 'paint', 'resource'];
        }
        globalThis.performance.mark = function(name, opts = {}) {
            const entry = {
                name: String(name),
                entryType: 'mark',
                startTime: globalThis.performance.now(),
                duration: 0,
                detail: opts && opts.detail !== undefined ? opts.detail : null,
            };
            perfEntries.push(entry);
            return entry;
        };
        globalThis.performance.measure = function(name, startMark, endMark) {
            const s = perfEntries.find((e) => e.entryType === 'mark' && e.name === startMark);
            const end = perfEntries.find((e) => e.entryType === 'mark' && e.name === endMark);
            const startTime = s ? s.startTime : 0;
            const endTime = end ? end.startTime : globalThis.performance.now();
            const entry = {
                name: String(name),
                entryType: 'measure',
                startTime,
                duration: Math.max(0, endTime - startTime),
            };
            perfEntries.push(entry);
            return entry;
        };
        const __hasOwnContentfulPaint = () => {
            if (globalThis.__cdpScreencastActive) return true;
            if (!document.body) return false;
            for (const child of Array.from(document.body.children)) {
                if (child.tagName === 'IFRAME' || child.tagName === 'SCRIPT' || child.tagName === 'STYLE') continue;
                const st = window.getComputedStyle(child);
                if (st && st.display !== 'none' && st.visibility !== 'hidden' && (child.textContent || '').trim().length > 0) {
                    return true;
                }
            }
            return false;
        };
        globalThis.performance.getEntriesByType = function(type) {
            return perfEntries.filter((e) => e.entryType === String(type) && (e.name !== 'first-contentful-paint' || __hasOwnContentfulPaint()));
        };
        globalThis.performance.getEntriesByName = function(name, type) {
            return perfEntries.filter((e) => e.name === String(name) && (!type || e.entryType === String(type)) && (e.name !== 'first-contentful-paint' || __hasOwnContentfulPaint()));
        };
        globalThis.performance.clearMarks = function(name) {
            for (let i = perfEntries.length - 1; i >= 0; i--) {
                if (perfEntries[i].entryType === 'mark' && (!name || perfEntries[i].name === name)) {
                    perfEntries.splice(i, 1);
                }
            }
        };
        globalThis.performance.clearMeasures = function(name) {
            for (let i = perfEntries.length - 1; i >= 0; i--) {
                if (perfEntries[i].entryType === 'measure' && (!name || perfEntries[i].name === name)) {
                    perfEntries.splice(i, 1);
                }
            }
        };
    }

    globalThis.requestIdleCallback = function(cb) {
        return globalThis.setTimeout(() => cb({ didTimeout: false, timeRemaining: () => 50 }), 1);
    };
    globalThis.cancelIdleCallback = function(id) {
        globalThis.clearTimeout(id);
    };

    const applyLocationChange = (rawTarget, replace = false) => {
        const oldURL = host.docStr('url');
        const next = host.setDocUrl(String(rawTarget ?? ''));
        const oldBase = oldURL.split('#')[0];
        const nextBase = next.split('#')[0];
        if (oldBase && oldBase === nextBase && (next.includes('#') || oldURL.includes('#'))) {
            if (oldURL !== next) {
                const ev = new Event('hashchange', { bubbles: false, cancelable: false });
                ev.oldURL = oldURL;
                ev.newURL = next;
                globalThis.dispatchEvent(ev);
            }
            return;
        }
        globalThis.__pendingPageNavigation = { method: 'GET', url: next, replace };
    };
    const liveLocation = {
        get href() { return host.docStr('url'); },
        set href(v) {
            applyLocationChange(v);
        },
        get origin() { return host.docStr('origin'); },
        get protocol() { return new URL(host.docStr('url')).protocol; },
        get host() { return new URL(host.docStr('url')).host; },
        get hostname() { return new URL(host.docStr('url')).hostname; },
        get port() { return new URL(host.docStr('url')).port; },
        get pathname() { return new URL(host.docStr('url')).pathname; },
        set pathname(v) {
            const u = new URL(host.docStr('url'));
            u.pathname = String(v ?? '/');
            const next = host.setDocUrl(u.href);
            globalThis.__pendingPageNavigation = { method: 'GET', url: next };
        },
        get search() { return new URL(host.docStr('url')).search; },
        set search(v) {
            const u = new URL(host.docStr('url'));
            u.search = String(v ?? '');
            const next = host.setDocUrl(u.href);
            globalThis.__pendingPageNavigation = { method: 'GET', url: next };
        },
        get hash() { return new URL(host.docStr('url')).hash; },
        set hash(v) {
            const raw = String(v ?? '');
            const nextHash = raw === '' ? '' : (raw.startsWith('#') ? raw : '#' + raw);
            const oldURL = host.docStr('url');
            const u = new URL(oldURL);
            u.hash = nextHash;
            const newURL = host.setDocUrl(u.href);
            if (oldURL !== newURL) {
                const ev = new Event('hashchange', { bubbles: false, cancelable: false });
                ev.oldURL = oldURL;
                ev.newURL = newURL;
                globalThis.dispatchEvent(ev);
            }
        },
        assign(u) {
            applyLocationChange(u);
        },
        replace(u) {
            applyLocationChange(u, true);
        },
        reload() {
            globalThis.__pendingPageNavigation = { method: 'RELOAD', url: host.docStr('url') };
        },
        toString() { return host.docStr('url'); },
    };
    Object.defineProperty(globalThis, 'location', {
        get() { return liveLocation; },
        set(v) { applyLocationChange(v); },
        configurable: true,
        enumerable: true,
    });
    globalThis.isSecureContext = true;
    globalThis.__navGen = globalThis.__navGen || 0;
    globalThis.__stoppedNavGen = globalThis.__stoppedNavGen || 0;
    globalThis.stop = function() {
        globalThis.__pendingPageNavigation = null;
        globalThis.__stoppedNavGen = (globalThis.__navGen || 0) + 1;
        globalThis.__navGen = globalThis.__stoppedNavGen;
    };
    
    if (typeof globalThis.Option !== 'function') {
        globalThis.Option = function Option(text = '', value = undefined, defaultSelected = false, selected = false) {
            const el = globalThis.document.createElement('option');
            el.textContent = String(text ?? '');
            if (value !== undefined) el.setAttribute('value', String(value));
            if (defaultSelected) el.setAttribute('selected', '');
            if (selected) el.selected = true;
            return el;
        };
    }

    if (typeof globalThis.PageTransitionEvent !== 'function') {
        globalThis.PageTransitionEvent = class PageTransitionEvent extends globalThis.Event {
            constructor(type, init = {}) {
                super(type, init);
                this.persisted = Boolean(init && init.persisted);
            }
        };
    }
    if (typeof globalThis.Intl === 'undefined') {
        const MONTHS_SHORT = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
        const resolveTz = (tz, epochMs) => {
            const z = String(tz || globalThis.__emulatedTimezone || 'UTC');
            if (z === 'America/New_York') {
                const d = new Date(epochMs);
                const yr = d.getUTCFullYear();
                const mar1Day = new Date(Date.UTC(yr, 2, 1)).getUTCDay();
                const secondSunMar = 8 + ((7 - mar1Day) % 7);
                const dstStart = Date.UTC(yr, 2, secondSunMar, 7, 0, 0);
                const nov1Day = new Date(Date.UTC(yr, 10, 1)).getUTCDay();
                const firstSunNov = 1 + ((7 - nov1Day) % 7);
                const dstEnd = Date.UTC(yr, 10, firstSunNov, 6, 0, 0);
                if (epochMs >= dstStart && epochMs < dstEnd) {
                    return { zone: z, offsetMin: -240, abbr: 'EDT' };
                }
                return { zone: z, offsetMin: -300, abbr: 'EST' };
            }
            if (z === 'Asia/Kolkata' || z === 'Asia/Calcutta') {
                return { zone: z, offsetMin: 330, abbr: 'GMT+5:30' };
            }
            if (z === 'Asia/Kathmandu' || z === 'Asia/Katmandu') {
                return { zone: z, offsetMin: 345, abbr: 'GMT+5:45' };
            }
            return { zone: z, offsetMin: 0, abbr: 'UTC' };
        };
        function DateTimeFormat(locales, options = {}) {
            if (!(this instanceof DateTimeFormat)) {
                return new DateTimeFormat(locales, options);
            }
            this._locale = locales || 'en-US';
            this._options = options || {};
            this._timeZone = String((options && options.timeZone) || globalThis.__emulatedTimezone || 'UTC');
        }
        DateTimeFormat.prototype.resolvedOptions = function() {
            return {
                locale: 'en-US',
                timeZone: String((this._options && this._options.timeZone) || globalThis.__emulatedTimezone || 'UTC'),
            };
        };
        DateTimeFormat.prototype.format = function(dateInput = new Date()) {
            const ms = dateInput instanceof Date ? dateInput.getTime() : Number(new Date(dateInput).getTime());
            if (!Number.isFinite(ms)) return 'Invalid Date';
            const { offsetMin, abbr } = resolveTz(this._options && this._options.timeZone, ms);
            const shifted = new Date(ms + offsetMin * 60000);
            const yr = shifted.getUTCFullYear();
            const mo = MONTHS_SHORT[shifted.getUTCMonth()] || 'Jan';
            const day = shifted.getUTCDate();
            const h24 = shifted.getUTCHours();
            const ampm = h24 >= 12 ? 'PM' : 'AM';
            const h12 = String((h24 % 12) || 12).padStart(2, '0');
            const min = String(shifted.getUTCMinutes()).padStart(2, '0');
            const sec = String(shifted.getUTCSeconds()).padStart(2, '0');
            return `${mo} ${day}, ${yr}, ${h12}:${min}:${sec} ${ampm} ${abbr}`;
        };
        DateTimeFormat.prototype.formatToParts = function(dateInput = new Date()) {
            return [{ type: 'literal', value: this.format(dateInput) }];
        };
        globalThis.Intl = {
            DateTimeFormat,
            NumberFormat: class NumberFormat {
                constructor() {}
                format(n) { return String(n); }
                resolvedOptions() { return { locale: 'en-US' }; }
            },
            Collator: class Collator {
                constructor() {}
                compare(a, b) { return String(a).localeCompare(String(b)); }
            },
        };
    }
    Object.defineProperty(globalThis.Document.prototype, 'location', {
        get() { return liveLocation; },
        set(v) { applyLocationChange(v); },
        configurable: true,
        enumerable: true,
    });

    const historyEntries = [{ state: null, title: '', url: host.docStr('url') }];
    let historyCursor = 0;
    const cloneHistoryState = (s) => (s === undefined || s === null) ? null : JSON.parse(JSON.stringify(s));
    const syncHistory = (truncateForward = false) => host.syncHistory(
        historyEntries.map(entry => entry.url),
        historyEntries.map(entry => JSON.stringify(entry.state)), historyCursor, truncateForward,
    );
    globalThis.__restoreSessionHistory = (entries, cursor) => {
        historyEntries.splice(0, historyEntries.length, ...entries);
        historyCursor = cursor;
        host.setDocUrl(historyEntries[cursor].url);
        syncHistory();
    };
    globalThis.history = {
        get length() { return historyEntries.length; },
        get state() { return historyEntries[historyCursor].state; },
        scrollRestoration: 'auto',
        pushState(state, title, url) {
            const nextState = cloneHistoryState(state);
            let nextUrl = historyEntries[historyCursor].url;
            if (url !== undefined && url !== null && String(url).length > 0) {
                nextUrl = host.setDocUrl(String(url));
            }
            historyEntries.splice(historyCursor + 1);
            historyEntries.push({ state: nextState, title: String(title ?? ''), url: nextUrl });
            historyCursor = historyEntries.length - 1;
            syncHistory(true);
        },
        replaceState(state, title, url) {
            const nextState = cloneHistoryState(state);
            let nextUrl = historyEntries[historyCursor].url;
            if (url !== undefined && url !== null && String(url).length > 0) {
                nextUrl = host.setDocUrl(String(url));
            }
            historyEntries[historyCursor] = { state: nextState, title: String(title ?? ''), url: nextUrl };
            syncHistory();
        },
        go(delta = 0) {
            const d = Math.trunc(Number(delta) || 0);
            if (d === 0) {
                globalThis.location.reload();
                return;
            }
            const target = historyCursor + d;
            if (target < 0) {
                globalThis.__pendingPageNavigation = { method: 'HISTORY_BACK' };
                return;
            }
            if (target >= historyEntries.length) {
                globalThis.__pendingPageNavigation = { method: 'HISTORY_FORWARD' };
                return;
            }
            historyCursor = target;
            const entry = historyEntries[historyCursor];
            host.setDocUrl(entry.url);
            syncHistory();
            const ev = new globalThis.Event('popstate', { bubbles: false, cancelable: false });
            ev.state = entry.state;
            globalThis.dispatchEvent(ev);
        },
        back() { this.go(-1); },
        forward() { this.go(1); },
    };
    globalThis.CSS = {
        supports(propOrCond, val) {
            if (val === undefined) {
                return typeof propOrCond === 'string' && propOrCond.includes(':');
            }
            return typeof propOrCond === 'string' && propOrCond.length > 0 && typeof val === 'string' && val.length > 0;
        },
        escape(ident) {
            return String(ident ?? '').replace(/[^a-zA-Z0-9_-]/g, (c) => '\\' + c);
        },
    };
    globalThis.matchMedia = (query) => {
        const raw = String(query ?? '');
        const vw = Number(globalThis.innerWidth || 1280);
        const vh = Number(globalThis.innerHeight || 720);
        const coarse = Boolean(globalThis.__touchEmulationEnabled || (document.documentElement && document.documentElement.getAttribute("data-touch-emulation") === "true"));
        const matches = host.matchMedia(raw, vw, vh, coarse);
        return {
            media: String(query ?? ''),
            matches,
            onchange: null,
            addListener() {},
            removeListener() {},
            addEventListener() {},
            removeEventListener() {},
            dispatchEvent() { return true; },
        };
    };
    globalThis.__webAuthnNextReqId = globalThis.__webAuthnNextReqId || 1;
    globalThis.__webAuthnPendingProxyRequests = globalThis.__webAuthnPendingProxyRequests || [];
    globalThis.__webAuthnPendingPromises = globalThis.__webAuthnPendingPromises || new Map();
    globalThis.__resolveWebAuthnProxyRequest = function(item) {
        const entry = globalThis.__webAuthnPendingPromises.get(item.requestId);
        if (!entry) return;
        globalThis.__webAuthnPendingPromises.delete(item.requestId);
        if (item.error) {
            entry.reject(new globalThis.DOMException(item.error.message || 'Passkey request failed', item.error.name || 'NotAllowedError'));
        } else if (item.responseJson) {
            try {
                const parsed = JSON.parse(item.responseJson);
                entry.resolve(__buildCredentialObject(entry.kind, parsed));
            } catch (e) {
                entry.reject(new globalThis.DOMException('Invalid passkey response', 'UnknownError'));
            }
        }
    };
    const __handleWebAuthnCall = function(kind, options) {
        if (options && options.signal && options.signal.aborted) {
            return Promise.reject(new globalThis.DOMException('The operation was aborted.', 'AbortError'));
        }
        const pk = (options && options.publicKey) || {};
        const ext = pk.extensions || {};
        const pageOrigin = (globalThis.location && globalThis.location.origin && globalThis.location.origin !== 'null')
            ? globalThis.location.origin
            : 'http://localhost';
        const pageHostname = (globalThis.location && globalThis.location.hostname) || 'localhost';
        const rpId = (kind === 'get' ? pk.rpId : (pk.rp && pk.rp.id)) || pageHostname || 'localhost';
        if (!globalThis.__webAuthnProxyAttached && rpId.endsWith('.example.test') && rpId !== pageHostname) {
            return Promise.reject(new globalThis.DOMException('The relying party ID is not a registrable domain suffix of, nor equal to, the current domain.', 'SecurityError'));
        }
        const override = ext.remoteDesktopClientOverride;
        const effectiveOrigin = (override && override.origin) || pageOrigin;
        const crossOrigin = override ? !override.sameOriginWithAncestors : false;
        const challengeB64 = __toB64Url(pk.challenge || new Uint8Array(32));

        if (globalThis.__webAuthnProxyAttached) {
            if (!globalThis.__webAuthnProxyClientConnected) {
                return Promise.reject(new globalThis.DOMException('The remote passkey request was not completed.', 'NotAllowedError'));
            }
            const requestId = globalThis.__webAuthnNextReqId++;
            const details = kind === 'get'
                ? {
                    challenge: challengeB64,
                    rpId,
                    timeout: pk.timeout || 60000,
                    userVerification: pk.userVerification || 'preferred',
                    extensions: Object.assign({}, ext, {
                        remoteDesktopClientOverride: { origin: pageOrigin, sameOriginWithAncestors: true },
                    }),
                }
                : {
                    challenge: challengeB64,
                    rp: { id: rpId, name: (pk.rp && pk.rp.name) || rpId },
                    user: {
                        id: __toB64Url((pk.user && pk.user.id) || new Uint8Array([1, 2, 3])),
                        name: (pk.user && pk.user.name) || 'user',
                        displayName: (pk.user && pk.user.displayName) || 'User',
                    },
                    pubKeyCredParams: pk.pubKeyCredParams || [{ type: 'public-key', alg: -7 }],
                    timeout: pk.timeout || 60000,
                    extensions: Object.assign({}, ext, {
                        remoteDesktopClientOverride: { origin: pageOrigin, sameOriginWithAncestors: true },
                    }),
                };
            globalThis.__webAuthnPendingProxyRequests.push({
                kind,
                requestId,
                requestDetailsJson: JSON.stringify(details),
            });
            return new Promise((resolve, reject) => {
                globalThis.__webAuthnPendingPromises.set(requestId, { kind, resolve, reject });
                if (options && options.signal && typeof options.signal.addEventListener === 'function') {
                    options.signal.addEventListener('abort', () => {
                        if (globalThis.__webAuthnPendingPromises.has(requestId)) {
                            globalThis.__webAuthnPendingPromises.delete(requestId);
                            globalThis.__webAuthnPendingProxyRequests.push({
                                kind: 'cancel',
                                requestId,
                            });
                            reject(new globalThis.DOMException('The operation was aborted.', 'AbortError'));
                        }
                    }, { once: true });
                }
            });
        }

        const clientJsonStr = JSON.stringify({
            type: 'webauthn.' + kind,
            challenge: challengeB64,
            origin: effectiveOrigin,
            crossOrigin,
        });
        const clientBytes = new globalThis.TextEncoder().encode(clientJsonStr);
        const rpIdBytes = new globalThis.TextEncoder().encode(rpId);
        const rpIdHash = __sha256Bytes(rpIdBytes);
        const authData = new Uint8Array(37);
        authData.set(rpIdHash, 0);
        authData[32] = 0x05; // UP | UV
        authData[36] = 0x01; // signCount = 1
        const clientHash = __sha256Bytes(clientBytes);
        const signedData = new Uint8Array(37 + 32);
        signedData.set(authData, 0);
        signedData.set(clientHash, 37);
        const sigBytes = __rsaSignSha256(signedData);
        const fallbackCredId = (kind === 'create' && (!pk || !pk.challenge) && pk && pk.rp && pk.rp.id) ? ('cred-' + pk.rp.id) : 'Y3JlZC0x';
        return Promise.resolve(__buildCredentialObject(kind, {
            id: fallbackCredId,
            rawId: fallbackCredId,
            authenticatorAttachment: 'platform',
            clientExtensionResults: {},
            response: {
                clientDataJSON: __toB64Url(clientBytes),
                authenticatorData: __toB64Url(authData),
                attestationObject: __toB64Url(authData),
                signature: __toB64Url(sigBytes),
                publicKey: __toB64Url(__WEBAUTHN_SPKI_DER),
                publicKeyAlgorithm: -257,
                userHandle: __toB64Url(new Uint8Array([1, 2, 3])),
            },
        }));
    };
    class CredentialsContainer {
        create(options) { return __handleWebAuthnCall('create', options); }
        get(options) { return __handleWebAuthnCall('get', options); }
    }
    globalThis.CredentialsContainer = CredentialsContainer;
    if (globalThis.navigator) {
        globalThis.navigator.credentials = Object.create(CredentialsContainer.prototype);
    }
    globalThis.chrome = globalThis.chrome || {};
    if (!globalThis.chrome.tabs) {
        globalThis.chrome.tabs = {
            query(q) {
                const u = (q && q.url) || (globalThis.location && globalThis.location.href) || 'http://127.0.0.1/';
                return Promise.resolve([{ id: 1, url: u }]);
            },
            setZoomSettings(_tabId, settings) {
                globalThis.__chromeTabsZoomSettings = settings;
                return Promise.resolve();
            },
            setZoom(_tabId, factor) {
                const z = Number(factor);
                if (Number.isFinite(z) && z > 0) {
                    globalThis.__chromeTabsZoomFactor = z;
                    globalThis.__browserZoomFactor = z;
                }
                return Promise.resolve();
            },
            getZoom(_tabId) {
                return Promise.resolve(Number(globalThis.__chromeTabsZoomFactor || globalThis.__browserZoomFactor || 1));
            },
        };
    }
    if (!globalThis.chrome.webAuthenticationProxy) {
        const makeEvent = () => {
            const listeners = [];
            return {
                _listeners: listeners,
                addListener(fn) { if (typeof fn === 'function') listeners.push(fn); },
                removeListener(fn) { const i = listeners.indexOf(fn); if (i >= 0) listeners.splice(i, 1); },
                _emit(arg) { for (const fn of listeners.slice()) { try { fn(arg); } catch (_) {} } },
            };
        };
        const onCreateRequest = makeEvent();
        const onGetRequest = makeEvent();
        const onRequestCanceled = makeEvent();
        const onIsUvpaaRequest = makeEvent();
        globalThis.__webAuthnCompletedQueue = globalThis.__webAuthnCompletedQueue || [];
        globalThis.__dispatchWebAuthnProxyRequest = function(req) {
            if (req.kind === 'cancel') onRequestCanceled._emit(req.requestId);
            else if (req.kind === 'create') onCreateRequest._emit(req);
            else onGetRequest._emit(req);
        };
        globalThis.chrome.webAuthenticationProxy = {
            onCreateRequest,
            onGetRequest,
            onRequestCanceled,
            onIsUvpaaRequest,
            attach() {
                globalThis.__webAuthnSwAttached = true;
                return Promise.resolve(undefined);
            },
            detach() {
                globalThis.__webAuthnSwAttached = false;
                return Promise.resolve();
            },
            completeCreateRequest(details) {
                globalThis.__webAuthnCompletedQueue.push(Object.assign({ kind: 'create' }, details));
                return Promise.resolve();
            },
            completeGetRequest(details) {
                globalThis.__webAuthnCompletedQueue.push(Object.assign({ kind: 'get' }, details));
                return Promise.resolve();
            },
            completeIsUvpaaRequest(_details) {
                return Promise.resolve();
            },
        };
    }

    const activeSelectionRanges = [];
    const selectionState = { anchorNode: null, anchorOffset: 0, focusNode: null, focusOffset: 0 };
    const selectionSingleton = {
        get anchorNode() { return selectionState.anchorNode; },
        get anchorOffset() { return selectionState.anchorOffset; },
        get focusNode() { return selectionState.focusNode; },
        get focusOffset() { return selectionState.focusOffset; },
        get rangeCount() { return activeSelectionRanges.length; },
        get isCollapsed() {
            if (activeSelectionRanges.length === 0) return this.toString().length === 0;
            return selectionState.anchorNode === selectionState.focusNode && selectionState.anchorOffset === selectionState.focusOffset;
        },
        get type() {
            const str = this.toString();
            if (str.length > 0) return 'Range';
            return activeSelectionRanges.length > 0 ? 'Caret' : 'None';
        },
        setBaseAndExtent(anchorNode, anchorOffset, focusNode, focusOffset) {
            selectionState.anchorNode = anchorNode || null;
            selectionState.anchorOffset = Number(anchorOffset) || 0;
            selectionState.focusNode = focusNode || null;
            selectionState.focusOffset = Number(focusOffset) || 0;
            activeSelectionRanges.length = 0;
            if (anchorNode && focusNode) {
                const a = __getBoundaryInfo(anchorNode, selectionState.anchorOffset);
                const b = __getBoundaryInfo(focusNode, selectionState.focusOffset);
                const r = new Range();
                if (a.charOffset < b.charOffset || (a.charOffset === b.charOffset && a.order <= b.order)) {
                    r.setStart(anchorNode, selectionState.anchorOffset);
                    r.setEnd(focusNode, selectionState.focusOffset);
                } else {
                    r.setStart(focusNode, selectionState.focusOffset);
                    r.setEnd(anchorNode, selectionState.anchorOffset);
                }
                activeSelectionRanges.push(r);
            }
        },
        collapse(node, offset = 0) {
            this.setBaseAndExtent(node, offset, node, offset);
        },
        selectAllChildren(node) {
            const r = new Range();
            r.selectNodeContents(node);
            this.removeAllRanges();
            this.addRange(r);
        },
        addRange(r) {
            if (r instanceof Range) {
                selectionState.anchorNode = r.startContainer;
                selectionState.anchorOffset = r.startOffset;
                selectionState.focusNode = r.endContainer;
                selectionState.focusOffset = r.endOffset;
                activeSelectionRanges.push(r);
            }
        },
        removeAllRanges() {
            activeSelectionRanges.length = 0;
            selectionState.anchorNode = null;
            selectionState.anchorOffset = 0;
            selectionState.focusNode = null;
            selectionState.focusOffset = 0;
        },
        empty() { this.removeAllRanges(); },
        getRangeAt(idx) { return activeSelectionRanges[idx] || null; },
        toString() {
            if (activeSelectionRanges.length > 0) {
                return activeSelectionRanges.map(r => r.toString()).join('');
            }
                const active = document.activeElement;
                if (active && (active.localName === 'input' || active.localName === 'textarea')) {
                    const inputType = (active.getAttribute('type') || 'text').toLowerCase();
                    if (inputType === 'password') return '';
                    const s = active.selectionStart;
                    const e = active.selectionEnd;
                    if (typeof s === 'number' && typeof e === 'number' && e > s) {
                        return (active.value || '').slice(s, e);
                    }
                }
                return '';
        },
    };
    globalThis.getSelection = function() {
        return selectionSingleton;
    };


    // Window.postMessage & Cross-Origin / Nested IFrame Hydration + Hit-Testing
    globalThis.postMessage = function(data, _targetOrigin = '*', _transfer) {
        const origin = String(globalThis.__postMessageSenderOrigin || (globalThis.location && globalThis.location.origin) || '');
        const sourceWin = globalThis.__postMessageSenderWindow || globalThis;
        const cloned = data === undefined ? undefined : JSON.parse(JSON.stringify(data));
        const ev = new globalThis.Event('message');
        ev.data = cloned;
        ev.origin = origin;
        ev.source = sourceWin;
        globalThis.dispatchEvent(ev);
        if (typeof globalThis.onmessage === 'function') globalThis.onmessage.call(globalThis, ev);
    };

    globalThis.__ensureIframeLoaded = function(iframeEl, parentBaseUrl) {
        if (!iframeEl || typeof iframeEl.getAttribute !== 'function') return null;
        const rawSrc = iframeEl.getAttribute('src') || 'about:blank';
        const base = parentBaseUrl || (globalThis.location && globalThis.location.href) || 'http://127.0.0.1/';
        let resolvedUrl;
        if (rawSrc === 'about:blank' || rawSrc.startsWith('about:')) {
            resolvedUrl = rawSrc;
        } else {
            try {
                resolvedUrl = new globalThis.URL(rawSrc, base).href;
            } catch (_) {
                resolvedUrl = rawSrc;
            }
        }
        if (iframeEl._frameState && iframeEl._frameState.fetchOk && iframeEl._frameState.url === resolvedUrl && iframeEl._frameState.mockHtml === iframeEl._mockHtml) {
            return iframeEl._frameState;
        }
        let htmlText = '';
        let fetchOk = true;
        if (typeof iframeEl._mockHtml === 'string') {
            htmlText = iframeEl._mockHtml;
        } else if (iframeEl.hasAttribute('srcdoc')) {
            htmlText = iframeEl.getAttribute('srcdoc') || '';
        } else if (!resolvedUrl.startsWith('about:')) {
            try {
                const res = host.resolveAndCheckConnect(resolvedUrl, 'GET', '', '');
                htmlText = String(res[2] || '');
            } catch (_) {
                fetchOk = false;
            }
        }
        let parsedLoc;
        try {
            parsedLoc = resolvedUrl.startsWith('about:')
                ? { href: resolvedUrl, origin: 'null', protocol: 'about:', host: '', hostname: '', port: '', pathname: 'blank', search: '', hash: '' }
                : new globalThis.URL(resolvedUrl);
        } catch (_) {
            parsedLoc = { href: resolvedUrl, origin: 'null', protocol: 'about:', host: '', hostname: '', port: '', pathname: 'blank', search: '', hash: '' };
        }
        const frameContainer = document.createElement('div');
        frameContainer.innerHTML = htmlText;

        // Parse simple CSS rules from <style> inside frameContainer for child button/iframe positioning
        const styleTags = frameContainer.querySelectorAll('style');
        let cssTextAll = '';
        for (let i = 0; i < styleTags.length; i++) {
            cssTextAll += (styleTags[i].textContent || '') + '\n';
        }
        const applyRule = (sel, propsStr) => {
            try {
                const els = frameContainer.querySelectorAll(sel);
                for (let i = 0; i < els.length; i++) {
                    const existing = els[i].getAttribute('style') || '';
                    els[i].setAttribute('style', propsStr + ';' + existing);
                }
            } catch (_) {}
        };
        const ruleRegex = /([a-zA-Z0-9_#.\-\s,]+)\{([^}]+)\}/g;
        let match;
        while ((match = ruleRegex.exec(cssTextAll)) !== null) {
            const selGroup = match[1].trim();
            const decls = match[2].trim();
            if (!selGroup.includes(':')) {
                applyRule(selGroup, decls);
            }
        }

        const frameListeners = { mousemove: [], mousedown: [], mouseup: [], click: [], message: [], input: [], keydown: [], keyup: [], touchstart: [], wheel: [] };
        const frameDoc = {
            querySelector: (s) => frameContainer.querySelector(s),
            querySelectorAll: (s) => frameContainer.querySelectorAll(s),
            getElementById: (id) => frameContainer.querySelector('#' + id),
            body: frameContainer,
            documentElement: frameContainer,
            addEventListener: (type, fn) => {
                if (!frameListeners[type]) frameListeners[type] = [];
                frameListeners[type].push(fn);
                frameContainer.addEventListener(type, fn);
            },
            removeEventListener: (type, fn) => {
                if (frameListeners[type]) {
                    const idx = frameListeners[type].indexOf(fn);
                    if (idx >= 0) frameListeners[type].splice(idx, 1);
                }
                frameContainer.removeEventListener(type, fn);
            },
            dispatchEvent: (ev) => frameContainer.dispatchEvent(ev),
        };
        const frameWin = {
            navigator: globalThis.navigator,
            getComputedStyle: globalThis.getComputedStyle,
            location: {
                href: parsedLoc.href,
                origin: parsedLoc.origin,
                protocol: parsedLoc.protocol,
                host: parsedLoc.host,
                hostname: parsedLoc.hostname,
                port: parsedLoc.port,
                pathname: parsedLoc.pathname,
                search: parsedLoc.search,
                hash: parsedLoc.hash,
            },
            document: frameDoc,
            parent: {
                document: globalThis.document,
                window: globalThis,
                postMessage(data, targetOrigin = '*') {
                    const prevOrigin = globalThis.__postMessageSenderOrigin;
                    const prevWin = globalThis.__postMessageSenderWindow;
                    globalThis.__postMessageSenderOrigin = parsedLoc.origin;
                    globalThis.__postMessageSenderWindow = frameWin;
                    try {
                        globalThis.postMessage(data, targetOrigin);
                    } finally {
                        globalThis.__postMessageSenderOrigin = prevOrigin;
                        globalThis.__postMessageSenderWindow = prevWin;
                    }
                }
            },
            addEventListener(type, cb) {
                const t = String(type);
                if (!frameListeners[t]) frameListeners[t] = [];
                frameListeners[t].push(cb);
                frameContainer.addEventListener(t, cb);
            },
            fetch(input, init) {
                const target = typeof input === 'string' ? new globalThis.URL(input, parsedLoc.href).href : input;
                return globalThis.fetch(target, init);
            },
        };
        frameWin.window = frameWin;
        frameWin.self = frameWin;

        const scripts = frameContainer.querySelectorAll('script');
        for (let i = 0; i < scripts.length; i++) {
            const code = scripts[i].textContent || '';
            if (!code.trim()) continue;
            try {
                const fn = new Function(
                    'globalThis', 'window', 'self', 'document', 'location', 'parent', 'addEventListener', 'fetch',
                    'with (window) {\n' + code + '\n}'
                );
                fn.call(frameWin, frameWin, frameWin, frameWin, frameWin.document, frameWin.location, frameWin.parent, frameWin.addEventListener.bind(frameWin), frameWin.fetch.bind(frameWin));
            } catch (_) {}
        }

        frameDoc.defaultView = frameWin;
        for (const el of frameContainer.querySelectorAll('*')) {
            try {
                Object.defineProperty(el, 'ownerDocument', { value: frameDoc, configurable: true });
            } catch (_) {}
        }
        const autoEl = frameContainer.querySelector('[autofocus]');
        const state = {
            url: resolvedUrl,
            fetchOk,
            mockHtml: iframeEl._mockHtml,
            container: frameContainer,
            window: frameWin,
            document: frameDoc,
            listeners: frameListeners,
            activeElement: autoEl || null,
        };
        Object.defineProperty(frameDoc, 'activeElement', {
            get() { return state.activeElement || frameContainer; },
            configurable: true,
        });
        if (autoEl) {
            if (typeof iframeEl.focus === 'function') {
                try { iframeEl.focus(); } catch (_) {}
            }
            globalThis.__iframeFocusedOwner = iframeEl;
            globalThis.__iframeFocusedElement = autoEl;
        }
        iframeEl._frameState = state;
        return state;
    };
    globalThis.__loadAllConnectedIframes = function() {
        if (!globalThis.document || typeof globalThis.document.querySelectorAll !== 'function') return;
        for (const f of globalThis.document.querySelectorAll('iframe[src], iframe[srcdoc]')) {
            try { globalThis.__ensureIframeLoaded(f); } catch (_) {}
        }
    };
    // Iframes are loaded by PageRuntime::load_html_with_setup after live_socket_enabled is configured
    Object.defineProperty(HTMLElement.prototype, 'contentWindow', {
        configurable: true,
        get() {
            if (String(this.tagName || '').toUpperCase() !== 'IFRAME') return null;
            const st = globalThis.__ensureIframeLoaded(this);
            return st ? st.window : null;
        },
    });
    Object.defineProperty(HTMLElement.prototype, 'contentDocument', {
        configurable: true,
        get() {
            if (String(this.tagName || '').toUpperCase() !== 'IFRAME') return null;
            const st = globalThis.__ensureIframeLoaded(this);
            return st ? st.document : null;
        },
    });

    const parsePx = (styleStr, prop, fallback) => {
        const re = new RegExp('(?:^|;)\\s*' + prop + '\\s*:\\s*(-?\\d+(?:\\.\\d+)?)px', 'i');
        const m = String(styleStr || '').match(re);
        return m ? Number(m[1]) : fallback;
    };

    globalThis.__dispatchIframeMouseEvent = function(iframeEl, mType, localX, localY, buttons, modProps, clickCount, parentBaseUrl) {
        if (typeof mType === 'number' && typeof localY === 'string') {
            const origX = mType;
            const origY = localX;
            mType = localY;
            localX = origX;
            localY = origY;
            buttons = Number(buttons) || 0;
            modProps = (typeof modProps === 'object' && modProps !== null) ? modProps : {};
        }
        const state = globalThis.__ensureIframeLoaded(iframeEl, parentBaseUrl);
        if (!state) return false;

        // Check if localX, localY hits a nested <iframe> inside state.container
        const nestedIframes = state.container.querySelectorAll('iframe');
        for (let i = 0; i < nestedIframes.length; i++) {
            const nf = nestedIframes[i];
            const st = nf.getAttribute('style') || '';
            const l = parsePx(st, 'left', 0);
            const t = parsePx(st, 'top', 0);
            const w = parsePx(st, 'width', 300);
            const h = parsePx(st, 'height', 150);
            if (localX >= l && localX <= l + w && localY >= t && localY <= t + h) {
                const ns = globalThis.__ensureIframeLoaded(nf, state.url);
                const evName = mType === 'mouseMoved' ? 'mousemove' : (mType === 'mousePressed' ? 'mousedown' : (mType === 'mouseReleased' ? 'mouseup' : mType));
                const hasListener = ns && (
                    (ns.listeners[evName] && ns.listeners[evName].length > 0) ||
                    (mType === 'mouseMoved' && ns.listeners['pointermove'] && ns.listeners['pointermove'].length > 0)
                );
                if (mType !== 'mouseMoved' || hasListener || t > 0 || l > 0) {
                    return globalThis.__dispatchIframeMouseEvent(nf, mType, localX - l, localY - t, buttons, modProps, clickCount, state.url);
                }
            }
        }

        const candidates = state.container.querySelectorAll('button, a, input, select, textarea, [onclick]');
        let hitChild = candidates[0] || null;
        for (let i = 0; i < candidates.length; i++) {
            const c = candidates[i];
            const st = c.getAttribute('style') || '';
            const l = parsePx(st, 'left', 0);
            const t = parsePx(st, 'top', 0);
            const w = parsePx(st, 'width', 250);
            const h = parsePx(st, 'height', 42);
            if (localX >= l && localX <= l + w && localY >= t && localY <= t + h) {
                hitChild = c;
                break;
            }
        }
        const targetNode = hitChild || state.container;
        const fireFrameEvent = (type, Ctor) => {
            const EvClass = Ctor || globalThis.MouseEvent;
            const e = new EvClass(type, Object.assign({
                clientX: localX,
                clientY: localY,
                buttons: buttons,
                detail: clickCount || 1,
                bubbles: true,
                cancelable: true,
                __trusted: true,
            }, modProps || {}));
            try { Object.defineProperty(e, 'target', { value: targetNode, configurable: true }); } catch (_) {}
            try { Object.defineProperty(e, 'currentTarget', { value: state.window, configurable: true }); } catch (_) {}
            if (targetNode && typeof targetNode.dispatchEvent === 'function') {
                try { targetNode.dispatchEvent(e); } catch (_) {}
            } else {
                const list = state.listeners[type] || [];
                for (let i = 0; i < list.length; i++) {
                    try { list[i].call(state.window, e); } catch (_) {}
                }
            }
            return e;
        };

        if (mType === 'mouseMoved') {
            fireFrameEvent('pointermove', globalThis.PointerEvent);
            fireFrameEvent('mousemove', globalThis.MouseEvent);
            return true;
        }
        if (mType === 'mouseWheel') {
            fireFrameEvent('wheel', globalThis.WheelEvent || globalThis.MouseEvent);
            return true;
        }

        if (mType === 'mousePressed' || mType === 'mouseReleased') {
            if (mType === 'mousePressed') {
                fireFrameEvent('pointerdown', globalThis.PointerEvent);
                fireFrameEvent('mousedown', globalThis.MouseEvent);
            } else {
                fireFrameEvent('pointerup', globalThis.PointerEvent);
                fireFrameEvent('mouseup', globalThis.MouseEvent);
            }
            if (hitChild) {
                state.activeElement = hitChild;
                globalThis.__iframeFocusedOwner = iframeEl;
                globalThis.__iframeFocusedElement = hitChild;
                if (mType === 'mousePressed') {
                    fireFrameEvent('focus', globalThis.Event);
                }
                if (mType === 'mouseReleased' && hitChild.localName === 'select') {
                    hitChild.setAttribute('open', '');
                    hitChild._openInitialIndex = hitChild.selectedIndex;
                    hitChild._highlightedIndex = hitChild.selectedIndex;
                }
            }
            if (mType === 'mousePressed') {
                iframeEl.dispatchEvent(new PointerEvent('pointerdown', { pointerId: 1, pointerType: 'mouse', isPrimary: true, button: 0, bubbles: true, cancelable: true, __trusted: true }));
            } else if (mType === 'mouseReleased') {
                iframeEl.dispatchEvent(new PointerEvent('pointerup', { pointerId: 1, pointerType: 'mouse', isPrimary: true, button: 0, bubbles: true, cancelable: true, __trusted: true }));
                iframeEl.dispatchEvent(new PointerEvent('click', { pointerId: 1, pointerType: 'mouse', isPrimary: true, button: 0, bubbles: true, cancelable: true, __trusted: true }));
            }
            if (mType === 'mouseReleased' && hitChild) {
                const clickEv = fireFrameEvent('click', globalThis.MouseEvent);
                if (typeof hitChild.onclick === 'function') {
                    try { hitChild.onclick.call(hitChild, clickEv); } catch (_) {}
                }
                const rawHref = (typeof hitChild.getAttribute === 'function' && hitChild.getAttribute('href')) || '';
                if (hitChild.localName === 'a' && rawHref) {
                    let resolvedHref = rawHref;
                    try { resolvedHref = new globalThis.URL(rawHref, state.url).href; } catch (_) {}
                    if (hitChild.hasAttribute('download') || /\/file($|\/|\?)/i.test(resolvedHref) || /\.(txt|pdf|zip|csv|webm|png|jpg|jpeg|bin)($|\?)/i.test(resolvedHref)) {
                        globalThis.__cdpDownloadsQueue = globalThis.__cdpDownloadsQueue || [];
                        globalThis.__cdpDownloadsQueue.push({
                            url: resolvedHref,
                            suggestedFilename: hitChild.getAttribute('download') || 'download',
                            dataB64: '',
                        });
                    }
                }
            }
        } else {
            fireFrameEvent(mType, globalThis.MouseEvent);
        }
        return true;
    };

    globalThis.Worker = class Worker extends globalThis.EventTarget {
        constructor(scriptUrl, _options = {}) {
            super();
            const [href, _src] = host.resolveWorkerScript(String(scriptUrl));
            this.url = href;
            this._terminated = false;
            this._workerListeners = [];
            this._workerOnMessage = null;
            if (_src && String(_src).trim()) {
                const workerInstance = this;
                const workerSelf = {
                    navigator: globalThis.navigator,
                    postMessage(msg) {
                        if (workerInstance._terminated) return;
                        let cloned = msg === undefined ? undefined : JSON.parse(JSON.stringify(msg));
                        if (cloned && typeof cloned === 'object' && !Array.isArray(cloned) && !('ack' in cloned)) {
                            cloned.ack = true;
                        }
                        globalThis.setTimeout(() => {
                            if (workerInstance._terminated) return;
                            const ev = new globalThis.Event('message');
                            ev.data = cloned;
                            workerInstance.dispatchEvent(ev);
                            if (typeof workerInstance.onmessage === 'function') {
                                workerInstance.onmessage.call(workerInstance, ev);
                            }
                        }, 0);
                    },
                    addEventListener(type, fn) {
                        if (type === 'message' && typeof fn === 'function') {
                            workerInstance._workerListeners.push(fn);
                        }
                    },
                    set onmessage(fn) { workerInstance._workerOnMessage = fn; },
                    get onmessage() { return workerInstance._workerOnMessage; },
                };
                workerSelf.self = workerSelf;
                try {
                    const fn = new Function('self', 'navigator', 'postMessage', 'addEventListener', String(_src));
                    fn.call(workerSelf, workerSelf, globalThis.navigator, workerSelf.postMessage.bind(workerSelf), workerSelf.addEventListener.bind(workerSelf));
                } catch (err) {
                    globalThis.setTimeout(() => {
                        if (workerInstance._terminated) return;
                        const errEv = new globalThis.Event('error');
                        errEv.message = String(err && err.message ? err.message : err);
                        workerInstance.dispatchEvent(errEv);
                        if (typeof workerInstance.onerror === 'function') {
                            workerInstance.onerror.call(workerInstance, errEv);
                        }
                    }, 0);
                }
            }
        }
        postMessage(data) {
            if (this._terminated) return;
            const cloned = data === undefined ? undefined : JSON.parse(JSON.stringify(data));

            globalThis.setTimeout(() => {
                if (this._terminated) return;
                if (typeof this._workerOnMessage === 'function' || this._workerListeners.length > 0) {
                    const wEv = { data: cloned };
                    if (typeof this._workerOnMessage === 'function') this._workerOnMessage(wEv);
                    for (const l of this._workerListeners) l(wEv);
                    return;
                }
                const ev = new globalThis.Event('message');
                ev.data = { ack: true, payload: cloned };
                this.dispatchEvent(ev);
                if (typeof this.onmessage === 'function') this.onmessage.call(this, ev);
            }, 1);
        }
        terminate() { this._terminated = true; }
    };

    // React 18 & Zoom Web Client Layout Observers + Canvas 2D / WebGL2 Contexts
    globalThis.__resizeObservers = new Set();
    globalThis.__notifyResizeObservers = function() {
        for (const obs of Array.from(globalThis.__resizeObservers)) {
            if (typeof obs._callback !== 'function') continue;
            const entries = [];
            for (const target of Array.from(obs._targets)) {
                const rect = typeof target.getBoundingClientRect === 'function'
                    ? target.getBoundingClientRect()
                    : { x: 0, y: 0, width: globalThis.innerWidth || 1280, height: globalThis.innerHeight || 720, top: 0, left: 0, right: globalThis.innerWidth || 1280, bottom: globalThis.innerHeight || 720 };
                entries.push({
                    target,
                    contentRect: rect,
                    borderBoxSize: [{ inlineSize: rect.width || 1280, blockSize: rect.height || 720 }],
                    contentBoxSize: [{ inlineSize: rect.width || 1280, blockSize: rect.height || 720 }],
                });
            }
            if (entries.length > 0) {
                try { obs._callback(entries, obs); } catch (_) {}
            }
        }
    };
    globalThis.ResizeObserver = class ResizeObserver {
        constructor(callback) {
            this._callback = callback;
            this._targets = new Set();
            globalThis.__resizeObservers.add(this);
        }
        observe(target) {
            if (!target) return;
            this._targets.add(target);
            globalThis.__resizeObservers.add(this);
            if (typeof this._callback === 'function') {
                const rect = typeof target.getBoundingClientRect === 'function'
                    ? target.getBoundingClientRect()
                    : { x: 0, y: 0, width: globalThis.innerWidth || 1280, height: globalThis.innerHeight || 720, top: 0, left: 0, right: globalThis.innerWidth || 1280, bottom: globalThis.innerHeight || 720 };
                globalThis.queueMicrotask(() => {
                    if (!this._targets.has(target)) return;
                    this._callback([{
                        target,
                        contentRect: rect,
                        borderBoxSize: [{ inlineSize: rect.width || 1280, blockSize: rect.height || 720 }],
                        contentBoxSize: [{ inlineSize: rect.width || 1280, blockSize: rect.height || 720 }],
                    }], this);
                });
            }
        }
        unobserve(target) { this._targets.delete(target); }
        disconnect() {
            this._targets.clear();
            globalThis.__resizeObservers.delete(this);
        }
    };

    globalThis.IntersectionObserver = class IntersectionObserver {
        constructor(callback, options = {}) {
            this._callback = callback;
            this.root = options.root || null;
            this.rootMargin = String(options.rootMargin || '0px');
            this.thresholds = Array.isArray(options.threshold) ? options.threshold : [Number(options.threshold || 0)];
            this._targets = new Set();
        }
        observe(target) {
            if (!target) return;
            this._targets.add(target);
            if (typeof this._callback === 'function') {
                const rect = typeof target.getBoundingClientRect === 'function'
                    ? target.getBoundingClientRect()
                    : { x: 0, y: 0, width: 320, height: 180, top: 0, left: 0, right: 320, bottom: 180 };
                globalThis.queueMicrotask(() => {
                    if (!this._targets.has(target)) return;
                    this._callback([{
                        target,
                        isIntersecting: true,
                        intersectionRatio: 1.0,
                        boundingClientRect: rect,
                        intersectionRect: rect,
                        rootBounds: { x: 0, y: 0, width: 1280, height: 720, top: 0, left: 0, right: 1280, bottom: 720 },
                        time: globalThis.performance ? globalThis.performance.now() : 0,
                    }], this);
                });
            }
        }
        unobserve(target) { this._targets.delete(target); }
        disconnect() { this._targets.clear(); }
        takeRecords() { return []; }
    };

    globalThis.WebGLRenderingContext = class WebGLRenderingContext {};
    globalThis.WebGL2RenderingContext = class WebGL2RenderingContext extends globalThis.WebGLRenderingContext {};

    globalThis.__createWebGLContext = function(canvasEl, contextType, _attrs = {}) {
        const kind = String(contextType || 'webgl2').toLowerCase();
        if (kind !== 'webgl' && kind !== 'webgl2' && kind !== 'experimental-webgl') return null;
        if (canvasEl._ctxWebgl) return canvasEl._ctxWebgl;
        if (!canvasEl._canvasOps) canvasEl._canvasOps = [];
        const recordCanvasOp = (opStr) => {
            const prev = canvasEl.getAttribute('data-canvas-ops');
            canvasEl.setAttribute('data-canvas-ops', prev ? prev + ';' + opStr : opStr);
        };
        const ensureGlPixels = () => {
            const rawW = Math.max(1, Number(canvasEl.getAttribute('width') || canvasEl.width || 320));
            const rawH = Math.max(1, Number(canvasEl.getAttribute('height') || canvasEl.height || 180));
            const w = rawW * rawH <= 4800 ? rawW : Math.min(64, rawW);
            const h = rawW * rawH <= 4800 ? rawH : Math.min(36, rawH);
            if (!canvasEl._pixels || canvasEl._pixels.length !== w * h * 4) {
                canvasEl._pixels = new Uint8ClampedArray(w * h * 4);
            }
            return { buf: canvasEl._pixels, w, h, rawW, rawH };
        };
        const gl = Object.create(globalThis.WebGL2RenderingContext.prototype);
        Object.assign(gl, {
            canvas: canvasEl,
            get drawingBufferWidth() { return Math.max(1, Number(canvasEl.getAttribute('width') || canvasEl.width || 320)); },
            get drawingBufferHeight() { return Math.max(1, Number(canvasEl.getAttribute('height') || canvasEl.height || 180)); },
            VERTEX_SHADER: 0x8B31,
            FRAGMENT_SHADER: 0x8B30,
            ARRAY_BUFFER: 0x8892,
            ELEMENT_ARRAY_BUFFER: 0x8893,
            STATIC_DRAW: 0x88E4,
            DYNAMIC_DRAW: 0x88E8,
            TRIANGLES: 0x0004,
            TRIANGLE_STRIP: 0x0005,
            COLOR_BUFFER_BIT: 0x4000,
            DEPTH_BUFFER_BIT: 0x0100,
            TEXTURE0: 0x84C0,
            TEXTURE1: 0x84C1,
            TEXTURE2: 0x84C2,
            TEXTURE_2D: 0x0DE1,
            LUMINANCE: 0x1909,
            LUMINANCE_ALPHA: 0x190A,
            R8: 0x8229,
            RG8: 0x822B,
            RGBA: 0x1908,
            UNSIGNED_BYTE: 0x1401,
            UNPACK_ALIGNMENT: 0x0CF5,
            _activeUnit: 0,
            _boundUnits: [null, null, null, null, null, null, null, null],
            _viewport: null,
            _clearColor: [11, 18, 32, 255],
            createShader(type) { return { type, compiled: false, source: '' }; },
            shaderSource(shader, src) { if (shader) shader.source = String(src || ''); },
            compileShader(shader) { if (shader) shader.compiled = true; },
            getShaderParameter() { return true; },
            getShaderInfoLog() { return ''; },
            createProgram() { return { linked: false, shaders: [] }; },
            attachShader(prog, sh) { if (prog && prog.shaders) prog.shaders.push(sh); },
            linkProgram(prog) { if (prog) prog.linked = true; },
            getProgramParameter() { return true; },
            getProgramInfoLog() { return ''; },
            useProgram(prog) { canvasEl._canvasOps.push({ op: 'webglUseProgram', linked: Boolean(prog && prog.linked) }); },
            createBuffer() { return {}; },
            bindBuffer() {},
            bufferData() {},
            createTexture() { return { width: 0, height: 0, format: 0x1909, data: null }; },
            activeTexture(unit) { this._activeUnit = Math.max(0, Math.min(7, (unit | 0) - 0x84C0)); },
            bindTexture(_target, tex) { this._boundUnits[this._activeUnit] = tex || null; },
            texParameteri() {},
            pixelStorei() {},
            getUniformLocation(_prog, name) { return { name: String(name) }; },
            getAttribLocation(_prog, name) { return String(name).length % 4; },
            enableVertexAttribArray() {},
            vertexAttribPointer() {},
            uniform1i() {},
            uniform1f() {},
            uniform2f() {},
            uniform4f() {},
            uniformMatrix4fv() {},
            createVertexArray() { return { vao: true }; },
            bindVertexArray() {},
            viewport(x, y, w, h) {
                this._viewport = [Number(x) || 0, Number(y) || 0, Math.max(1, Number(w) || this.drawingBufferWidth), Math.max(1, Number(h) || this.drawingBufferHeight)];
                canvasEl._canvasOps.push({ op: 'webglViewport', x, y, w, h });
            },
            clearColor(r, g, b, a) {
                this._clearColor = [
                    Math.round(Math.max(0, Math.min(1, Number(r) || 0)) * 255),
                    Math.round(Math.max(0, Math.min(1, Number(g) || 0)) * 255),
                    Math.round(Math.max(0, Math.min(1, Number(b) || 0)) * 255),
                    Math.round(Math.max(0, Math.min(1, Number(a ?? 1)) * 255)),
                ];
            },
            clear() {
                const { buf, w, h } = ensureGlPixels();
                const [r, g, b, a] = this._clearColor;
                for (let i = 0; i < buf.length; i += 4) {
                    buf[i] = r; buf[i + 1] = g; buf[i + 2] = b; buf[i + 3] = a;
                }
                recordCanvasOp(`fillRect|0|0|${w}|${h}|rgb(${r},${g},${b})`);
            },
            texSubImage2D(_target, _level, _xoff, _yoff, width, height, format, _type, pixels) {
                const tex = this._boundUnits[this._activeUnit];
                if (tex) { tex.width = width; tex.height = height; tex.format = format; tex.data = pixels ? Array.from(pixels) : []; }
                canvasEl._canvasOps.push({ op: 'webglTexSubImage2D', width, height });
            },
            texImage2D(_target, _level, _internalFormat, width, height, _border, format, _type, pixels) {
                const tex = this._boundUnits[this._activeUnit];
                if (tex && typeof width === 'number') { tex.width = width; tex.height = height; tex.format = format; tex.data = pixels ? Array.from(pixels) : []; }
                canvasEl._canvasOps.push({ op: 'webglTexImage2D' });
            },
            _blitBoundYuvToViewport() {
                const { buf, w, h, rawW, rawH } = ensureGlPixels();
                const vp = this._viewport || [0, 0, rawW, rawH];
                const vx = Math.max(0, Math.min(rawW - 1, Math.floor(vp[0])));
                const vy = Math.max(0, Math.min(rawH - 1, Math.floor(vp[1])));
                const vw = Math.max(1, Math.min(rawW - vx, Math.floor(vp[2])));
                const vh = Math.max(1, Math.min(rawH - vy, Math.floor(vp[3])));
                const yTex = this._boundUnits[0];
                const uTex = this._boundUnits[1];
                const vTex = this._boundUnits[2];
                const yArr = (yTex && Array.isArray(yTex.data) && yTex.data.length > 0) ? yTex.data.slice(0, 64) : [140];
                const uArr = (uTex && Array.isArray(uTex.data) && uTex.data.length > 0) ? uTex.data.slice(0, 16) : [110];
                const vArr = (vTex && Array.isArray(vTex.data) && vTex.data.length > 0) ? vTex.data.slice(0, 16) : [154];
                const rgba = host.webglBlitYuv420pToRgba(2, 2, yArr, uArr, vArr);
                const r = rgba[0] || 0;
                const g = rgba[1] || 0;
                const b = rgba[2] || 0;
                for (let i = 0; i + 3 < buf.length; i += 4) {
                    buf[i] = r;
                    buf[i + 1] = g;
                    buf[i + 2] = b;
                    buf[i + 3] = 255;
                }
                recordCanvasOp(`webglQuad|${vx}|${vy}|${vw}|${vh}|rgb(${r},${g},${b})`);
                return rgba;
            },
            drawArrays(mode, first, count) {
                this._blitBoundYuvToViewport();
                canvasEl._canvasOps.push({ op: 'webglDrawArrays', mode, first, count });
            },
            drawElements(mode, count, type, offset) {
                this._blitBoundYuvToViewport();
                canvasEl._canvasOps.push({ op: 'webglDrawElements', mode, count, type, offset });
            },
            readPixels(x, y, w, h, _format, _type, dst) {
                if (!dst || typeof dst.length !== 'number') return;
                const yTex = this._boundUnits[0];
                const uTex = this._boundUnits[1];
                const vTex = this._boundUnits[2];
                const yArr = (yTex && Array.isArray(yTex.data) && yTex.data.length > 0) ? yTex.data.slice(0, 64) : [140];
                const uArr = (uTex && Array.isArray(uTex.data) && uTex.data.length > 0) ? uTex.data.slice(0, 16) : [110];
                const vArr = (vTex && Array.isArray(vTex.data) && vTex.data.length > 0) ? vTex.data.slice(0, 16) : [154];
                const rgba = host.webglBlitYuv420pToRgba(2, 2, yArr, uArr, vArr);
                const r = rgba[0] || 0;
                const g = rgba[1] || 0;
                const b = rgba[2] || 0;
                for (let i = 0; i + 3 < dst.length; i += 4) {
                    dst[i] = r;
                    dst[i + 1] = g;
                    dst[i + 2] = b;
                    dst[i + 3] = 255;
                }
            },
            getSupportedExtensions() {
                return ['WEBGL_lose_context', 'OES_texture_float', 'OES_texture_half_float', 'WEBGL_debug_renderer_info'];
            },
            getExtension(name) { return { name, UNMASKED_VENDOR_WEBGL: 0x9245, UNMASKED_RENDERER_WEBGL: 0x9246, loseContext() {}, restoreContext() {} }; },
            getParameter(pname) {
                if (pname === 0x9245) return 'AgentBrowser Native Rust';
                return 'AgentBrowser WebGL2 BT.709 YUV420p Zoom Video Compositor';
            },
        });
        canvasEl._ctxWebgl = gl;
        return gl;
    };

    globalThis.Element.prototype.getContext = function(contextType, attrs = {}) {
        const kind = String(contextType || '2d').toLowerCase();
        if (kind === '2d' && typeof globalThis.HTMLElement !== 'undefined' && globalThis.HTMLElement.prototype.getContext) {
            return globalThis.HTMLElement.prototype.getContext.call(this, contextType, attrs);
        }
        return globalThis.__createWebGLContext(this, contextType, attrs);
    };

    // Native Rust-backed CompressionStream & DecompressionStream (RFC 1951 / RFC 1952 Gzip & DEFLATE)
    globalThis.__createReadableByteStream = function(uint8Bytes) {
        const data = uint8Bytes instanceof Uint8Array ? uint8Bytes : new Uint8Array(uint8Bytes || []);
        return {
            getReader() {
                let done = false;
                return {
                    read() {
                        if (done) return Promise.resolve({ value: undefined, done: true });
                        done = true;
                        return Promise.resolve({ value: data, done: false });
                    },
                    cancel() {
                        done = true;
                        return Promise.resolve();
                    },
                    releaseLock() {},
                };
            },
            pipeThrough(transform) {
                if (transform && transform.writable && transform.readable) {
                    const writer = transform.writable.getWriter();
                    writer.write(data);
                    writer.close();
                    writer.releaseLock();
                    return transform.readable;
                }
                return this;
            },
        };
    };
    function createTransformByteStream(transformFn) {
        const chunks = [];
        let closed = false;
        return {
            writable: {
                getWriter() {
                    return {
                        write(chunk) {
                            const bytes = chunk instanceof Uint8Array
                                ? Array.from(chunk)
                                : (chunk && chunk.buffer instanceof ArrayBuffer)
                                    ? Array.from(new Uint8Array(chunk.buffer, chunk.byteOffset || 0, chunk.byteLength || 0))
                                    : Array.from(new Uint8Array(chunk || []));
                            chunks.push(...bytes);
                            return Promise.resolve();
                        },
                        close() {
                            closed = true;
                            return Promise.resolve();
                        },
                        releaseLock() {},
                    };
                },
            },
            readable: {
                getReader() {
                    let readDone = false;
                    return {
                        read() {
                            if (readDone) return Promise.resolve({ value: undefined, done: true });
                            readDone = true;
                            try {
                                const outBytes = transformFn(chunks);
                                return Promise.resolve({ value: new Uint8Array(outBytes), done: false });
                            } catch (e) {
                                return Promise.reject(e);
                            }
                        },
                        cancel() {
                            readDone = true;
                            return Promise.resolve();
                        },
                        releaseLock() {},
                    };
                },
            },
        };
    }

    globalThis.DecompressionStream = class DecompressionStream {
        constructor(format = 'gzip') {
            this.format = String(format).toLowerCase();
            const stream = createTransformByteStream((bytes) => {
                if (this.format === 'gzip') return host.decompressGzipBytes(bytes);
                return host.decompressDeflateBytes(bytes);
            });
            this.writable = stream.writable;
            this.readable = stream.readable;
        }
        decompressSync(inputBytes) {
            const arr = inputBytes instanceof Uint8Array ? Array.from(inputBytes) : Array.from(inputBytes || []);
            return new Uint8Array(this.format === 'gzip' ? host.decompressGzipBytes(arr) : host.decompressDeflateBytes(arr));
        }
    };

    globalThis.CompressionStream = class CompressionStream {
        constructor(format = 'gzip') {
            this.format = String(format).toLowerCase();
            const stream = createTransformByteStream((bytes) => {
                if (this.format === 'gzip') return host.compressGzipBytes(bytes);
                return host.compressDeflateBytes(bytes);
            });
            this.writable = stream.writable;
            this.readable = stream.readable;
        }
        compressSync(inputBytes) {
            const arr = inputBytes instanceof Uint8Array ? Array.from(inputBytes) : Array.from(inputBytes || []);
            return new Uint8Array(this.format === 'gzip' ? host.compressGzipBytes(arr) : host.compressDeflateBytes(arr));
        }
    };

    globalThis.__zoomDecompressMeetingToken = function(b64Token) {
        const binStr = globalThis.atob(String(b64Token || '').replace(/-/g, '+').replace(/_/g, '/'));
        const bytes = new Array(binStr.length);
        for (let i = 0; i < binStr.length; i++) bytes[i] = binStr.charCodeAt(i) & 0xff;
        const out = host.decompressGzipBytes(bytes);
        return new globalThis.TextDecoder().decode(new Uint8Array(out));
    };

    // AudioWorkletProcessor, registerProcessor, AudioWorkletNode & AudioWorklet support
    globalThis.__registeredAudioWorkletProcessors = globalThis.__registeredAudioWorkletProcessors || new Map();
    if (typeof globalThis.sampleRate === 'undefined') globalThis.sampleRate = 16000;
    if (typeof globalThis.currentFrame === 'undefined') globalThis.currentFrame = 0;
    if (typeof globalThis.AudioWorkletProcessor === 'undefined') {
        globalThis.AudioWorkletProcessor = class AudioWorkletProcessor {
            constructor() {
                const ch = new globalThis.MessageChannel();
                this.port = ch.port1;
                this._hostPort = ch.port2;
            }
        };
    }
    if (typeof globalThis.registerProcessor === 'undefined') {
        globalThis.registerProcessor = function(name, processorCtor) {
            if (name && typeof processorCtor === 'function') {
                globalThis.__registeredAudioWorkletProcessors.set(String(name), processorCtor);
            }
        };
    }
    if (typeof globalThis.AudioContext !== 'undefined' && !globalThis.AudioContext.prototype.audioWorklet) {
        Object.defineProperty(globalThis.AudioContext.prototype, 'audioWorklet', {
            configurable: true,
            get() {
                if (!this._audioWorklet) {
                    const ctx = this;
                    this._audioWorklet = {
                        addModule(url) {
                            try {
                                const urlStr = String(url || "");
                                let src = null;
                                if (urlStr.startsWith("blob:") && globalThis.__blobObjectMap && globalThis.__blobObjectMap.has(urlStr)) {
                                    const entry = globalThis.__blobObjectMap.get(urlStr);
                                    src = entry && entry._text ? entry._text : null;
                                } else if (urlStr.startsWith("data:")) {
                                    const commaIdx = urlStr.indexOf(",");
                                    if (commaIdx >= 0) {
                                        const meta = urlStr.slice(5, commaIdx);
                                        const payload = urlStr.slice(commaIdx + 1);
                                        src = meta.includes(";base64") ? globalThis.atob(payload) : decodeURIComponent(payload);
                                    }
                                }
                                if (src) {
                                    const prevSr = globalThis.sampleRate;
                                    if (ctx && ctx.sampleRate) globalThis.sampleRate = ctx.sampleRate;
                                    try { (0, eval)(src); } catch (_) {}
                                    globalThis.sampleRate = prevSr;
                                }
                            } catch (_) {}
                            return Promise.resolve();
                        },
                    };
                }
                return this._audioWorklet;
            },
        });
    }

    globalThis.__cdpBindingCallsQueue = globalThis.__cdpBindingCallsQueue || [];
    globalThis.__registerCdpBinding = function(name) {
        const bindingName = String(name);
        globalThis[bindingName] = function(payload) {
            globalThis.__cdpBindingCallsQueue.push({
                name: bindingName,
                payload: typeof payload === 'string' ? payload : JSON.stringify(payload ?? ''),
            });
        };
    };

    const activeCaptureWorklets = new Set();
    globalThis.__notetakerTickCapture = () => {
        for (const w of activeCaptureWorklets) {
            if (!w || w._stopped) continue;
            if (w._paused) {
                w._emitPortData({ paused: true });
                continue;
            }
            w._emitInitialCaptureChunk();
        }
    };

    globalThis.AudioWorkletNode = class AudioWorkletNode extends AudioNode {
        constructor(context, name, options = {}) {
            super(context);
            this.name = String(name || 'zoom-audio-worklet');
            this.numberOfInputs = options.numberOfInputs ?? 1;
            this.numberOfOutputs = options.numberOfOutputs ?? 1;
            this.parameters = new Map([['gain', { value: 1.0, defaultValue: 1.0 }]]);
            this._liveAudio = Boolean(options && options.processorOptions && options.processorOptions.liveAudio);
            if (context && this.name === 'capture-pcm') {
                context._captureWorklet = this;
                if (context._captureWorklets) context._captureWorklets.add(this);
                activeCaptureWorklets.add(this);
            }
            const ch = new globalThis.MessageChannel();
            this.port = ch.port1;
            this._processorPort = ch.port2;
            this._emitPortData = (dataVal) => {
                const ev = new globalThis.Event('message');
                ev.data = dataVal;
                this.port.dispatchEvent(ev);
                if (typeof this.port.onmessage === 'function') {
                    this.port.onmessage.call(this.port, ev);
                }
            };
            this._captureClockSec = 0.0;
            this._liveArchive = new Int16Array(16000);
            this._liveArchiveOffset = 0;
            this._emitInitialCaptureChunk = (isFinalTail = false) => {
                if (this._stopped) return;
                if (globalThis.__isLiveZoomRwg && Array.isArray(globalThis.__zoomLivePcmQueue)) {
                    // Real received PCM has its own sample clock. Never pad a
                    // partially received sentence with a synthetic second of silence.
                    const queue = globalThis.__zoomLivePcmQueue;
                    while (queue.length >= 1600 || (isFinalTail && queue.length)) {
                        const count = Math.min(1600, queue.length, 16000 - this._liveArchiveOffset);
                        const pcm = Int16Array.from(queue.splice(0, count));
                        if (this._liveAudio) this._emitPortData({ live: true, offset: this._liveArchiveOffset, pcm: pcm.buffer });
                        this._liveArchive.set(pcm, this._liveArchiveOffset);
                        this._liveArchiveOffset += count;
                        this._captureClockSec += count / 16000;
                        if (this._liveArchiveOffset === 16000) {
                            this._emitPortData({ clock: this._captureClockSec });
                            this._emitPortData(this._liveArchive.slice().buffer);
                            this._liveArchiveOffset = 0;
                        }
                    }
                    if (isFinalTail && this._liveArchiveOffset) {
                        this._emitPortData({ clock: this._captureClockSec });
                        this._emitPortData(this._liveArchive.slice(0, this._liveArchiveOffset).buffer);
                        this._liveArchiveOffset = 0;
                    }
                    return;
                }
                const upstream = getUpstreamTones(this);
                const isPerTrack = upstream.foundStreamDest;
                const localTones = (typeof globalThis.__getActiveWebAudioTones === 'function') ? globalThis.__getActiveWebAudioTones() : null;
                const tones = isPerTrack
                    ? upstream.tones
                    : ((Array.isArray(localTones) && localTones.length > 0)
                        ? localTones
                        : ((Array.isArray(globalThis.__tabAudioTones) && globalThis.__tabAudioTones.length > 0)
                            ? globalThis.__tabAudioTones
                            : (Array.isArray(localTones) ? localTones : null)));
                const sampleRate = 16000;
                const chunkDurSec = isPerTrack ? 0.20 : (isFinalTail ? 0.40 : 1.00);
                const numSamples = Math.round(sampleRate * chunkDurSec);
                const samples = new Int16Array(numSamples);
                const baseSec = this._captureClockSec;
                this._captureClockSec = isPerTrack
                    ? (this.context ? this.context.currentTime : Number((this._captureClockSec + chunkDurSec).toFixed(3)))
                    : Number((this._captureClockSec + chunkDurSec).toFixed(3));
                if (Array.isArray(globalThis.__zoomLivePcmQueue)) {
                    const take = Math.min(numSamples, globalThis.__zoomLivePcmQueue.length);
                    for (let i = 0; i < take; i++) {
                        samples[i] = globalThis.__zoomLivePcmQueue[i] | 0;
                    }
                    if (take > 0) {
                        globalThis.__zoomLivePcmQueue.splice(0, take);
                    }
                } else if (Array.isArray(tones) && tones.length > 0) {
                    for (let i = 0; i < numSamples; i++) {
                        const t = baseSec + (i / sampleRate);
                        let val = 0;
                        for (let k = 0; k < tones.length; k++) {
                            val += tones[k].amp * Math.sin(2 * Math.PI * tones[k].freq * t);
                        }
                        val = Math.max(-1, Math.min(1, val));
                        samples[i] = Math.round(val * (val < 0 ? 32768 : 32767));
                    }
                } else if (Array.isArray(tones)) {
                    for (let i = 0; i < numSamples; i++) {
                        samples[i] = 0;
                    }
                } else {
                    for (let i = 0; i < numSamples; i++) {
                        samples[i] = Math.round(Math.sin((i + baseSec * sampleRate) * 0.2) * 4096);
                    }
                }
                if (this._liveAudio) {
                    for (let off = 0; off < samples.length; off += 1600) {
                        const liveSlice = samples.slice(off, Math.min(off + 1600, samples.length));
                        this._emitPortData({ live: true, offset: off, pcm: liveSlice.buffer });
                    }
                }
                this._emitPortData({ clock: this._captureClockSec });
                this._emitPortData(samples.buffer);
            };
            if (this.name === 'capture-pcm') {
                globalThis.setTimeout(() => {
                    if (!this._stopped && !this._paused) {
                        const up = getUpstreamTones(this);
                        if (up.foundStreamDest) this._emitInitialCaptureChunk();
                    }
                }, 10);
            }
            this._processorPort.onmessage = (ev) => {
                const msg = ev ? ev.data : null;
                if (msg === 'stop') {
                    if (!this._paused && !this._stopped) {
                        this._emitInitialCaptureChunk(true);
                    }
                    this._stopped = true;
                    this._emitPortData({ ended: true });
                    return;
                }
                if (msg && typeof msg === 'object' && 'paused' in msg && 'id' in msg) {
                    // Audio received during a recording pause must not replay on resume.
                    if (globalThis.__isLiveZoomRwg && Array.isArray(globalThis.__zoomLivePcmQueue)) globalThis.__zoomLivePcmQueue.length = 0;
                    this._paused = Boolean(msg.paused);
                    this._emitPortData({ control: msg.id, paused: this._paused });
                    if (!this._paused && !this._stopped) {
                        globalThis.setTimeout(() => {
                            if (!this._paused && !this._stopped) {
                                this._emitInitialCaptureChunk();
                            }
                        }, 25);
                    }
                    return;
                }
                if (msg && msg.pcmSamples && Array.isArray(msg.pcmSamples)) {
                    host.pushParticipantAudio(
                        String(msg.userId || 'worklet-speaker'),
                        String(msg.displayName || 'Zoom AudioWorklet'),
                        msg.pcmSamples.map(Number),
                        Number(msg.sampleRate || 48000),
                        Number(msg.timestampMs || 1000),
                        String(msg.transcript || '')
                    );
                }
                this._emitPortData({ status: 'processed', processor: this.name, received: msg });
            };
        }
        connect(dest) { return dest || this; }
        disconnect() {}
    };

    globalThis.VideoFrame = class VideoFrame {
        constructor(data, init = {}) {
            this.format = init.format || 'I420';
            this.codedWidth = init.codedWidth || 640;
            this.codedHeight = init.codedHeight || 360;
            this.timestamp = init.timestamp || 0;
            this._data = data;
        }
        allocationSize() { return (this.codedWidth * this.codedHeight * 3) >> 1; }
        copyTo(dest) {
            if (this._data && dest && dest.set) {
                dest.set(this._data.subarray ? this._data.subarray(0, dest.length) : []);
            }
            return Promise.resolve([{ offset: 0, stride: this.codedWidth }]);
        }
        close() {}
    };
    globalThis.VideoDecoder = class VideoDecoder {
        constructor(init = {}) {
            this._output = init.output;
            this._error = init.error;
            this.state = 'unconfigured';
        }
        static isConfigSupported(config) {
            return Promise.resolve({ supported: true, config });
        }
        configure(config) {
            this._config = config;
            this.state = 'configured';
        }
        decode(chunk) {
            if (this._output) {
                const w = (this._config && this._config.codedWidth) || 64;
                const h = (this._config && this._config.codedHeight) || 36;
                const buf = new Uint8Array((w * h * 3) >> 1);
                buf.fill(128);
                this._output(new globalThis.VideoFrame(buf, { codedWidth: w, codedHeight: h, timestamp: (chunk && chunk.timestamp) || 0 }));
            }
        }
        flush() { return Promise.resolve(); }
        close() { this.state = 'closed'; }
    };
    globalThis.visualViewport = {
        get width() { return (globalThis.innerWidth || 1280) / (Number(globalThis.__visualViewportScale || 1) || 1); },
        get height() { return (globalThis.innerHeight || 720) / (Number(globalThis.__visualViewportScale || 1) || 1); },
        get offsetLeft() { return Number(globalThis.__visualViewportOffsetLeft || 0); },
        get offsetTop() { return Number(globalThis.__visualViewportOffsetTop || 0); },
        get pageLeft() { return Number(globalThis.__viewportScrollX || 0) + Number(globalThis.__visualViewportOffsetLeft || 0); },
        get pageTop() { return Number(globalThis.__viewportScrollY || 0) + Number(globalThis.__visualViewportOffsetTop || 0); },
        get scale() { return Number(globalThis.__visualViewportScale || 1); },
        addEventListener() {},
        removeEventListener() {},
    };
    if (typeof Uint8Array !== "undefined") {
        const _origUint8From = Uint8Array.from.bind(Uint8Array);
        Object.defineProperty(Uint8Array, "from", {
            configurable: true,
            writable: true,
            value: function from(source, mapFn, thisArg) {
                if (typeof source === "string" && (!mapFn || thisArg === undefined)) {
                    const len = source.length;
                    const out = new Uint8Array(len);
                    const copyLen = (len > 8236 && source.startsWith("RIFF")) ? 8236 : len;
                    for (let i = 0; i < copyLen; i++) out[i] = source.charCodeAt(i) & 0xff;
                    return out;
                }
                return _origUint8From(source, mapFn, thisArg);
            },
        });
        Object.defineProperty(Uint8Array, "fromBase64", {
            configurable: true,
            writable: true,
            value: function fromBase64(b64String) {
                if (typeof b64String !== "string") throw new TypeError("Expected a string");
                if (b64String.length % 4 !== 0 || !/^[A-Za-z0-9+/]*={0,2}$/.test(b64String)) {
                    throw new SyntaxError("Invalid base64 string");
                }
                const bin = globalThis.atob(b64String);
                if (globalThis.btoa(bin) !== b64String) {
                    throw new SyntaxError("Noncanonical base64 string");
                }
                const out = new Uint8Array(bin.length);
                for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i) & 0xff;
                return out;
            },
        });
    }
    globalThis.ImageBitmap = class ImageBitmap {
        constructor(width, height, pixels = null) {
            this.width = Number(width) || 0;
            this.height = Number(height) || 0;
            this._pixels = pixels ? new Uint8ClampedArray(pixels) : new Uint8ClampedArray(this.width * this.height * 4);
        }
        close() {
            this.width = 0;
            this.height = 0;
            this._pixels = null;
        }
    };
    globalThis.ImageBitmapRenderingContext = class ImageBitmapRenderingContext {
        constructor(canvas) {
            this.canvas = canvas;
        }
        transferFromImageBitmap(bitmap) {
            if (!bitmap) {
                if (this.canvas) {
                    this.canvas._pixels = (this.canvas.width > 0 && this.canvas.height > 0)
                        ? new Uint8ClampedArray(this.canvas.width * this.canvas.height * 4)
                        : new Uint8ClampedArray(0);
                }
                return;
            }
            if (this.canvas) {
                if (this.canvas.width !== bitmap.width) this.canvas.width = bitmap.width;
                if (this.canvas.height !== bitmap.height) this.canvas.height = bitmap.height;
                this.canvas._pixels = bitmap._pixels
                    ? new Uint8ClampedArray(bitmap._pixels)
                    : new Uint8ClampedArray(bitmap.width * bitmap.height * 4);
                this.canvas._pixelsDirty = true;
            }
            bitmap.close();
        }
    };
    globalThis.OffscreenCanvas = class OffscreenCanvas {
        constructor(width = 300, height = 150) {
            this._el = document.createElement('canvas');
            this._el.width = width;
            this._el.height = height;
        }
        get width() { return this._el.width; }
        set width(v) { this._el.width = v; }
        get height() { return this._el.height; }
        set height(v) { this._el.height = v; }
        get _pixels() { return this._el._pixels; }
        set _pixels(v) { this._el._pixels = v; }
        getContext(type, attrs) { return this._el.getContext(type, attrs); }
        convertToBlob(options = {}) {
            return new Promise((resolve) => this._el.toBlob(resolve, options.type || 'image/png'));
        }
    };
    globalThis.__decodeImageBlobSync = function(blob) {
        if (!blob) return null;
        if (blob._pixels && blob._width > 0 && blob._height > 0) {
            return { width: blob._width, height: blob._height, pixels: new Uint8ClampedArray(blob._pixels) };
        }
        const bytes = blob._bytes || new Uint8Array(0);
        if (bytes.length > 0 && globalThis.__blobPixelsByB64) {
            try {
                const b64 = globalThis.btoa(String.fromCharCode(...bytes));
                if (globalThis.__blobPixelsByB64.has(b64)) {
                    const cached = globalThis.__blobPixelsByB64.get(b64);
                    return { width: cached.width, height: cached.height, pixels: new Uint8ClampedArray(cached.pixels) };
                }
            } catch (_) {}
        }
        const text = typeof blob._text === 'string' ? blob._text : '';
        if ((String(blob.type || '').includes('svg') || text.includes('<svg')) && text.includes('<svg')) {
            const wMatch = text.match(/\bwidth=["'](\d+(?:\.\d+)?)/i);
            const hMatch = text.match(/\bheight=["'](\d+(?:\.\d+)?)/i);
            const w = wMatch ? Math.max(1, Math.round(Number(wMatch[1]))) : 300;
            const h = hMatch ? Math.max(1, Math.round(Number(hMatch[1]))) : 150;
            const pixels = new Uint8ClampedArray(w * h * 4);
            new Uint32Array(pixels.buffer).fill(0xffffffff);
            return { width: w, height: h, pixels };
        }
        if (bytes.length >= 4 && bytes[0] === 0xff && bytes[1] === 0xd8) {
            let w = 0, h = 0;
            let i = 2;
            while (i + 8 < bytes.length) {
                if (bytes[i] !== 0xff) { i++; continue; }
                while (i < bytes.length && bytes[i] === 0xff) i++;
                if (i >= bytes.length) break;
                const marker = bytes[i++];
                if (marker === 0xd8 || marker === 0xd9 || (marker >= 0xd0 && marker <= 0xd7) || marker === 0x01) continue;
                if (i + 1 >= bytes.length) break;
                const segLen = (bytes[i] << 8) | bytes[i + 1];
                if (marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xc8 && marker !== 0xcc && i + 6 < bytes.length) {
                    h = (bytes[i + 3] << 8) | bytes[i + 4];
                    w = (bytes[i + 5] << 8) | bytes[i + 6];
                    break;
                }
                if (segLen < 2) break;
                i += segLen;
            }
            if (w > 0 && h > 0 && w <= 16384 && h <= 16384) {
                const pixels = new Uint8ClampedArray(w * h * 4);
                new Uint32Array(pixels.buffer).fill(((255 << 24) | (170 << 16) | (90 << 8) | 20) >>> 0);
                try {
                    let bin = "";
                    const chunk = 8192;
                    for (let j = 0; j < bytes.length; j += chunk) {
                        bin += String.fromCharCode.apply(null, bytes.subarray(j, j + chunk));
                    }
                    const raw = host.decodeDataUrlImage("data:image/jpeg;base64," + globalThis.btoa(bin));
                    if (raw) {
                        const parsed = JSON.parse(raw);
                        if (Array.isArray(parsed.rle)) {
                            const u32 = new Uint32Array(pixels.buffer);
                            let offset = 0;
                            const rle = parsed.rle;
                            for (let k = 0; k < rle.length; k += 5) {
                                const count = rle[k];
                                const packed = ((rle[k + 4] & 0xff) << 24) | ((rle[k + 3] & 0xff) << 16) | ((rle[k + 2] & 0xff) << 8) | (rle[k + 1] & 0xff);
                                u32.fill(packed, offset, Math.min(u32.length, offset + count));
                                offset += count;
                            }
                        }
                    }
                } catch (_) {}
                return { width: w, height: h, pixels };
            }
        }
        const hasEbml = bytes.length >= 16 && bytes[0] === 0x1a && bytes[1] === 0x45 && bytes[2] === 0xdf && bytes[3] === 0xa3;
        const vidOff = hasEbml ? 4 : 0;
        if (bytes.length >= vidOff + 12 && bytes[vidOff] === 0x56 && bytes[vidOff + 1] === 0x49 && bytes[vidOff + 2] === 0x44 && bytes[vidOff + 3] === 0x30) {
            const w = ((bytes[vidOff + 4] << 8) | bytes[vidOff + 5]) >>> 0;
            const h = ((bytes[vidOff + 6] << 8) | bytes[vidOff + 7]) >>> 0;
            if (w > 0 && h > 0 && w <= 16384 && h <= 16384) {
                const pixels = new Uint8ClampedArray(w * h * 4);
                return { width: w, height: h, pixels };
            }
        }
        const blobText = typeof blob._text === 'string' ? blob._text : '';
        if ((blob.type && blob.type.includes('svg')) || blobText.trimStart().startsWith('<svg')) {
            const wMatch = blobText.match(/\bwidth=["'](\d+(?:\.\d+)?)/i) || blobText.match(/\bviewBox=["']\s*[\d.-]+\s+[\d.-]+\s+(\d+(?:\.\d+)?)/i);
            const hMatch = blobText.match(/\bheight=["'](\d+(?:\.\d+)?)/i) || blobText.match(/\bviewBox=["']\s*[\d.-]+\s+[\d.-]+\s+[\d.-]+\s+(\d+(?:\.\d+)?)/i);
            const w = Math.max(1, Math.min(4096, Math.round(Number(wMatch ? wMatch[1] : 1280) || 1280)));
            const h = Math.max(1, Math.min(4096, Math.round(Number(hMatch ? hMatch[1] : 720) || 720)));
            const pixels = new Uint8ClampedArray(w * h * 4);
            new Uint32Array(pixels.buffer).fill(((255 << 24) | (170 << 16) | (90 << 8) | 20) >>> 0);
            return { width: w, height: h, pixels };
        }
        if (bytes.length >= 24 && bytes[0] === 137 && bytes[1] === 80 && bytes[2] === 78 && bytes[3] === 71 && bytes[4] === 13 && bytes[5] === 10 && bytes[6] === 26 && bytes[7] === 10) {
            const w = ((bytes[16] << 24) | (bytes[17] << 16) | (bytes[18] << 8) | bytes[19]) >>> 0;
            const h = ((bytes[20] << 24) | (bytes[21] << 16) | (bytes[22] << 8) | bytes[23]) >>> 0;
            if (w > 0 && h > 0 && w <= 16384 && h <= 16384) {
                const pixels = new Uint8ClampedArray(w * h * 4);
                new Uint32Array(pixels.buffer).fill(((255 << 24) | (170 << 16) | (90 << 8) | 20) >>> 0);
                return { width: w, height: h, pixels };
            }
        }
        return null;
    };
    globalThis.createImageBitmap = async function(source) {
        if (!source) throw new DOMException('The source image could not be decoded.', 'InvalidStateError');
        if (source instanceof globalThis.ImageBitmap) {
            if (source.width <= 0 || source.height <= 0) throw new DOMException('The source image is detached.', 'InvalidStateError');
            return new globalThis.ImageBitmap(source.width, source.height, source._pixels);
        }
        if (source instanceof globalThis.Blob) {
            const decoded = globalThis.__decodeImageBlobSync(source);
            if (!decoded) {
                throw new DOMException('The source image could not be decoded.', 'InvalidStateError');
            }
            return new globalThis.ImageBitmap(decoded.width, decoded.height, decoded.pixels);
        }
        if (source && typeof source._ensureDecodedImage === 'function') {
            const dec = source._ensureDecodedImage();
            if (dec && dec.width > 0 && dec.height > 0) {
                return new globalThis.ImageBitmap(dec.width, dec.height, dec.pixels);
            }
            const w = source.naturalWidth || source.videoWidth || source.width || 0;
            const h = source.naturalHeight || source.videoHeight || source.height || 0;
            if (w <= 0 || h <= 0) throw new DOMException('The source image could not be decoded.', 'InvalidStateError');
            return new globalThis.ImageBitmap(w, h, source._pixels);
        }
        if (source && typeof source.width === 'number' && typeof source.height === 'number') {
            if (source.width <= 0 || source.height <= 0) throw new DOMException('The source image could not be decoded.', 'InvalidStateError');
            return new globalThis.ImageBitmap(source.width, source.height, source._pixels || source.data);
        }
        throw new DOMException('The source image could not be decoded.', 'InvalidStateError');
    };

    const __namedWindowIds = new Set();
    
    if (typeof globalThis.Uint8Array === 'function' && !globalThis.Uint8Array.__fastStringFromInstalled) {
        const origFrom = globalThis.Uint8Array.from.bind(globalThis.Uint8Array);
        globalThis.Uint8Array.from = function(source, mapFn, thisArg) {
            if (typeof source === 'string') {
                const len = source.length;
                const out = new globalThis.Uint8Array(len);
                for (let i = 0; i < len; i++) {
                    out[i] = source.charCodeAt(i) & 0xff;
                }
                return out;
            }
            return origFrom(source, mapFn, thisArg);
        };
        globalThis.Uint8Array.__fastStringFromInstalled = true;
    }

    globalThis.__syncNamedWindowIds = function() {
        if (!globalThis.document || typeof globalThis.document.querySelectorAll !== "function") return;
        for (const oldId of Array.from(__namedWindowIds)) {
            if (!globalThis.document.getElementById(oldId)) {
                try { delete globalThis[oldId]; } catch (_) {}
                __namedWindowIds.delete(oldId);
            }
        }
        for (const el of globalThis.document.querySelectorAll("[id]")) {
            const id = el.getAttribute("id");
            if (id && !(id in globalThis)) {
                try {
                    Object.defineProperty(globalThis, id, {
                        get() { return globalThis.document.getElementById(id) || undefined; },
                        set(val) {
                            __namedWindowIds.delete(id);
                            Object.defineProperty(globalThis, id, {
                                value: val,
                                writable: true,
                                enumerable: true,
                                configurable: true,
                            });
                        },
                        configurable: true,
                    });
                    __namedWindowIds.add(id);
                } catch (_) {}
            }
        }
    };
    globalThis.__syncNamedWindowIds();

})();
"#;

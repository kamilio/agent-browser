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
}

impl DomState {
    pub fn new(tree: DocumentTree) -> Self {
        Self {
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
        }
    }

    pub fn close(&mut self) {
        self.events.close();
        self.tree.close();
        self.cookies.clear();
        self.modules.clear();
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
            let next_due = self.now_ms.saturating_add(interval.max(1));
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
            let dom = state_rc.borrow();
            if dom.is_closed() {
                return Err(Exception::throw_message(ctx, "Document is closed"));
            }
            dom.modules.get(name).cloned().ok_or_else(|| {
                Exception::throw_message(ctx, &format!("Module not found: {name}"))
            })?
        };
        if source.len() > self.source_bytes_limit {
            return Err(Exception::throw_message(
                ctx,
                "Module exceeds the source byte limit",
            ));
        }
        Module::declare(ctx.clone(), name, source)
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

pub fn install_dom_bindings(ctx: &Ctx<'_>, state: Rc<RefCell<DomState>>) -> JsResult<()> {
    let globals = ctx.globals();
    let host = Object::new(ctx.clone())?;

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

    // 12b. Image Data-URL decoder for HTMLImageElement & Canvas drawImage
    host.set(
        "decodeDataUrlImage",
        Function::new(ctx.clone(), |data_url: String| -> Option<String> {
            let decoded = agent_browser_layout::decode_data_url_image(&data_url).ok()?;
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
        })?,
    )?;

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
                      rquickjs::function::Opt(body_opt): rquickjs::function::Opt<String>|
                      -> JsResult<Vec<String>> {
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
                    if let Some(resp) = dom.virtual_responses.get(&href) {
                        Ok(vec![
                            href,
                            resp.status.to_string(),
                            resp.body.clone(),
                            cookie_hdr,
                        ])
                    } else {
                        if dom.live_socket_enabled {
                            use agent_browser_net::{HttpTransport, LiveSocketTransport};
                            let method = method_opt.unwrap_or_else(|| "GET".to_owned());
                            let body_str = body_opt.unwrap_or_default();
                            let mut headers = Vec::new();
                            if !cookie_hdr.is_empty() {
                                headers.push(("Cookie".to_owned(), cookie_hdr.clone()));
                            }
                            if !body_str.is_empty() {
                                headers.push((
                                    "Content-Type".to_owned(),
                                    "application/json".to_owned(),
                                ));
                            }
                            let body_slice = if body_str.is_empty() {
                                None
                            } else {
                                Some(body_str.as_bytes())
                            };
                            let mut transport = LiveSocketTransport::default();
                            let exchange = transport
                                .send(&method, &resolved, &headers, body_slice)
                                .map_err(|e| throw_net_err(&ctx, e))?;
                            let resp_body = String::from_utf8_lossy(&exchange.body).into_owned();
                            Ok(vec![
                                href,
                                exchange.status.to_string(),
                                resp_body,
                                cookie_hdr,
                            ])
                        } else {
                            Ok(vec![href, "200".to_owned(), String::new(), cookie_hdr])
                        }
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
                move |ctx: Ctx<'_>, raw_id: i64| -> JsResult<Vec<f64>> {
                    let dom = st.borrow();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    let id = NodeId(raw_id as u64);
                    let layout = LayoutTree::compute(&dom.tree, 1280.0, 720.0);
                    let r = layout.rect_of(id);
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
                    let dom = st.borrow();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    let id = NodeId(raw_id as u64);
                    let layout = LayoutTree::compute(&dom.tree, 1280.0, 720.0);
                    Ok(layout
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
                    let dom = st.borrow();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    let layout = LayoutTree::compute(&dom.tree, 1280.0, 720.0);
                    Ok(layout
                        .element_from_point(x as f32, y as f32)
                        .map_or(0, |id| id.0 as i64))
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
                    let dom = st.borrow();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    let id = NodeId(raw_id as u64);
                    let layout = LayoutTree::compute(&dom.tree, 1280.0, 720.0);
                    Ok(extract_visible_text_from_node(&dom.tree, &layout, id))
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
        Function::new(ctx.clone(), |data: Vec<u8>| -> Vec<u8> {
            if data.len() >= 6 && (data[0] == 0x78) {
                agent_browser_media::decompress_deflate(&data[2..data.len().saturating_sub(4)])
                    .or_else(|_| agent_browser_media::decompress_deflate(&data))
                    .unwrap_or_default()
            } else {
                agent_browser_media::decompress_deflate(&data)
                    .or_else(|_| agent_browser_media::decompress_gzip(&data))
                    .unwrap_or_default()
            }
        })?,
    )?;
    host.set(
        "compressGzipBytes",
        Function::new(ctx.clone(), |data: Vec<u8>| -> Vec<u8> {
            agent_browser_media::encode_gzip_stored(&data)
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
            for (k, v) in &node.attributes {
                dst.set_attribute(el, k, v)?;
            }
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
            return { capture: optionsOrCapture, once: false, passive: false };
        }
        if (optionsOrCapture && typeof optionsOrCapture === 'object') {
            return {
                capture: Boolean(optionsOrCapture.capture),
                once: Boolean(optionsOrCapture.once),
                passive: Boolean(optionsOrCapture.passive),
            };
        }
        return { capture: false, once: false, passive: false };
    }

    class Event {
        constructor(type, init = {}) {
            if (typeof type !== 'string' || type.length === 0 || type.length > 256) {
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
                canceled: false,
                stopped: false,
                immediate: false,
                passive: false,
                isTrusted: false,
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

    class CustomEvent extends Event {
        constructor(type, init = {}) {
            super(type, init);
        }
        get detail() { return this[EV_STATE].detail; }
    }

    const JS_LISTENERS = Symbol('jsListeners');
    class EventTarget {
        addEventListener(type, listener, options) {
            if (!listener) return;
            const targetId = this === globalThis ? 0 : this[ID];
            const opts = parseOptions(options);
            if (targetId === undefined) {
                if (!this[JS_LISTENERS]) this[JS_LISTENERS] = new Map();
                const t = String(type);
                const list = this[JS_LISTENERS].get(t) || [];
                if (!list.some(e => e.listener === listener && e.capture === opts.capture)) {
                    list.push({ listener, capture: opts.capture, once: opts.once, passive: opts.passive });
                    this[JS_LISTENERS].set(t, list);
                }
                return;
            }
            const key = getCallbackKey(listener);
            if (!key) return;
            host.addListener(targetId, String(type), key, opts.capture, opts.once, opts.passive);
        }
        removeEventListener(type, listener, options) {
            if (!listener) return;
            const targetId = this === globalThis ? 0 : this[ID];
            const opts = parseOptions(options);
            if (targetId === undefined) {
                if (!this[JS_LISTENERS]) return;
                const t = String(type);
                const list = this[JS_LISTENERS].get(t);
                if (!list) return;
                this[JS_LISTENERS].set(t, list.filter(e => !(e.listener === listener && e.capture === opts.capture)));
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
            const targetId = this === globalThis ? 0 : this[ID];
            if (targetId === undefined) {
                const st = event[EV_STATE];
                st.target = this;
                st.currentTarget = this;
                st.eventPhase = 2;
                if (this[JS_LISTENERS]) {
                    const list = (this[JS_LISTENERS].get(event.type) || []).slice();
                    for (const entry of list) {
                        if (st.stopImmediate) break;
                        if (entry.once) {
                            this.removeEventListener(event.type, entry.listener, { capture: entry.capture });
                        }
                        if (typeof entry.listener === 'function') {
                            entry.listener.call(this, event);
                        } else if (entry.listener && typeof entry.listener.handleEvent === 'function') {
                            entry.listener.handleEvent(event);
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

        let firstError = null;
        let hasError = false;
        try {
            outer: for (const [stepTargetId, phase] of steps) {
                if (st.stopped) break;
                const currentTargetObj = resolveTargetObject(stepTargetId);
                st.currentTarget = currentTargetObj;
                st.eventPhase = phase;

                if (phase === 2 || phase === 3) {
                    const mapKey = `${stepTargetId}:${st.type}`;
                    let inlineFn = inlineHandlers.get(mapKey);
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
                            if (!hasError) { hasError = true; firstError = err; }
                            break outer;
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
                        if (!hasError) { hasError = true; firstError = err; }
                        break outer;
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
        if (hasError) throw firstError;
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
            host.setContent(this[ID], 'setText', val === null || val === undefined ? '' : String(val), '');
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
        contains(other) {
            if (!other || typeof other !== 'object' || !(ID in other)) return false;
            return host.contains(this[ID], other[ID]);
        }
        appendChild(child) {
            if (!child || !(ID in child)) throw new TypeError('Expected a DOM Node');
            host.mutateTree('append', this[ID], child[ID], 0);
            return child;
        }
        insertBefore(child, refNode = null) {
            if (!child || !(ID in child)) throw new TypeError('Expected a DOM Node');
            const refId = refNode && (ID in refNode) ? refNode[ID] : 0;
            host.mutateTree('insertBefore', this[ID], child[ID], refId);
            return child;
        }
        removeChild(child) {
            if (!child || !(ID in child)) throw new TypeError('Expected a DOM Node');
            host.mutateTree('removeChild', this[ID], child[ID], 0);
            return child;
        }
        replaceChild(newChild, oldChild) {
            if (!newChild || !(ID in newChild) || !oldChild || !(ID in oldChild)) {
                throw new TypeError('Expected DOM Nodes');
            }
            host.mutateTree('replaceChild', this[ID], newChild[ID], oldChild[ID]);
            return oldChild;
        }
        cloneNode(deep = false) {
            return wrapNode(host.cloneNode(this[ID], Boolean(deep)));
        }
    }

    class CharacterData extends Node {
        get data() { return host.getContent(this[ID], 'getData'); }
        set data(v) { host.setContent(this[ID], 'setData', String(v ?? ''), ''); }
        get length() { return this.data.length; }
        remove() { host.mutateTree('removeSelf', 0, this[ID], 0); }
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
            Object.defineProperty(frag, 'innerHTML', {
                get() {
                    return Array.from(this.childNodes).map(n => n.outerHTML || n.textContent || '').join('');
                },
                set(html) {
                    while (this.firstChild) this.removeChild(this.firstChild);
                    const parsed = host.parseHtmlToFragment(String(html ?? ''));
                    const wrapped = globalThis.__agentBrowserWrapNode(parsed);
                    const body = wrapped.querySelector('body') || wrapped;
                    for (const child of Array.from(body.childNodes)) {
                        this.appendChild(child);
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
            const root = this.getRootNode();
            const hostEl = root && root.host;
            if (!hostEl) return [];
            const slotName = this.getAttribute('name') || '';
            return Array.from(hostEl.childNodes).filter(n => {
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
        set innerHTML(v) { host.setContent(this[ID], 'setInnerHTML', String(v ?? ''), ''); }
        get outerHTML() { return host.getContent(this[ID], 'getOuterHTML'); }
        set outerHTML(v) { host.setContent(this[ID], 'setOuterHTML', String(v ?? ''), ''); }
        insertAdjacentHTML(pos, html) {
            host.setContent(this[ID], 'insertAdjacentHTML', String(pos), String(html ?? ''));
        }
        getAttribute(name) {
            const val = host.getAttr(this[ID], String(name));
            return val === undefined ? null : val;
        }
        setAttribute(name, value) { host.setAttr(this[ID], String(name), String(value)); }
        removeAttribute(name) { host.removeAttr(this[ID], String(name)); }
        hasAttribute(name) { return host.hasAttr(this[ID], String(name)); }
        getAttributeNames() { return host.attrNames(this[ID]); }
        matches(sel) { return host.matchesSelector(this[ID], String(sel)); }
        closest(sel) { return wrapNode(host.queryOne(this[ID], 'closest', String(sel))); }
        querySelector(sel) { return wrapNode(host.queryOne(this[ID], 'querySelector', String(sel))); }
        querySelectorAll(sel) { return host.queryList(this[ID], 'querySelectorAll', String(sel)).map(wrapNode); }
        getElementsByTagName(tag) { return host.queryList(this[ID], 'getElementsByTagName', String(tag)).map(wrapNode); }
        getElementsByClassName(cls) { return host.queryList(this[ID], 'getElementsByClassName', String(cls)).map(wrapNode); }
        get innerText() { return host.getInnerText(this[ID]); }
        set innerText(val) { this.textContent = val; }
        getBoundingClientRect() {
            const [x, y, width, height] = host.getBoxRect(this[ID]);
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
        get clientWidth() { return Math.round(host.getBoxRect(this[ID])[2]); }
        get clientHeight() { return Math.round(host.getBoxRect(this[ID])[3]); }
        get scrollWidth() { return Math.max(this.clientWidth, Number(this._scrollWidth || 0)); }
        get scrollHeight() { return Math.max(this.clientHeight, Number(this._scrollHeight || 0)); }
        get scrollTop() { return Number(this._scrollTop || 0); }
        set scrollTop(v) { this._scrollTop = Math.max(0, Number(v) || 0); }
        get scrollLeft() { return Number(this._scrollLeft || 0); }
        set scrollLeft(v) { this._scrollLeft = Math.max(0, Number(v) || 0); }
        scrollTo(xOrOpts, y) {
            if (typeof xOrOpts === 'object' && xOrOpts !== null) {
                if (xOrOpts.left !== undefined) this.scrollLeft = xOrOpts.left;
                if (xOrOpts.top !== undefined) this.scrollTop = xOrOpts.top;
            } else {
                this.scrollLeft = xOrOpts;
                this.scrollTop = y;
            }
        }
        scrollBy(dxOrOpts, dy) {
            if (typeof dxOrOpts === 'object' && dxOrOpts !== null) {
                this.scrollLeft += Number(dxOrOpts.left || 0);
                this.scrollTop += Number(dxOrOpts.top || 0);
            } else {
                this.scrollLeft += Number(dxOrOpts || 0);
                this.scrollTop += Number(dy || 0);
            }
        }
        scrollIntoView() {}
        remove() { host.mutateTree('removeSelf', 0, this[ID], 0); }
        append(...nodes) {
            for (const n of nodes) {
                const child = typeof n === 'object' && n !== null && (ID in n)
                    ? n
                    : wrapNode(host.createNode('text', String(n), ''));
                this.appendChild(child);
            }
        }
    }

    class HTMLElement extends Element {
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
            if (v) this.setAttribute('disabled', '');
            else this.removeAttribute('disabled');
        }
        get value() { return host.getControlValue(this[ID]); }
        set value(v) { host.setControlValue(this[ID], String(v ?? '')); }
        get checked() { return host.getControlFlag(this[ID], 'checked'); }
        set checked(v) { host.setControlFlag(this[ID], 'checked', Boolean(v)); }
        get selected() { return host.getControlFlag(this[ID], 'selected'); }
        set selected(v) { host.setControlFlag(this[ID], 'selected', Boolean(v)); }
        get options() {
            if (this.localName !== 'select') return [];
            return this.querySelectorAll('option');
        }
        get selectedIndex() {
            if (this.localName !== 'select') return -1;
            const opts = this.options;
            for (let i = 0; i < opts.length; i++) {
                if (opts[i].selected) return i;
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
                host.setControlValue(this[ID], chosen.getAttribute('value') ?? chosen.textContent ?? '');
            }
        }
        get name() { return this.getAttribute('name') ?? ''; }
        set name(v) { this.setAttribute('name', String(v)); }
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
        focus() { host.setControlFlag(this[ID], 'focus', true); }
        blur() { host.setControlFlag(this[ID], 'blur', false); }
        get open() { return this.hasAttribute('open'); }
        set open(v) {
            if (v) this.setAttribute('open', '');
            else this.removeAttribute('open');
        }
        show() {
            this.setAttribute('open', '');
        }
        showModal() {
            this.setAttribute('open', '');
        }
        close(returnValue) {
            if (returnValue !== undefined) {
                this.returnValue = String(returnValue);
            }
            this.removeAttribute('open');
            this.dispatchEvent(new Event('close', { bubbles: false, cancelable: false }));
        }
        _ensureDecodedImage() {
            if (this.tagName !== 'IMG') return null;
            const srcAttr = this.getAttribute('src') || '';
            if (!srcAttr.startsWith('data:')) return null;
            if (this._decodedSrc === srcAttr && this._decodedImage) return this._decodedImage;
            const raw = host.decodeDataUrlImage(srcAttr);
            if (!raw) return null;
            try {
                const parsed = JSON.parse(raw);
                this._decodedSrc = srcAttr;
                this._decodedImage = parsed;
                this.setAttribute('data-natural-width', String(parsed.width));
                this.setAttribute('data-natural-height', String(parsed.height));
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
            return Promise.resolve();
        }
        get width() {
            if (this.tagName === 'IMG') {
                const attrW = this.getAttribute('width');
                if (attrW !== null) return Number(attrW) || 0;
                return this.naturalWidth;
            }
            const w = Number(this.getAttribute('width') ?? 300);
            return Number.isFinite(w) && w > 0 ? w : 300;
        }
        set width(v) { this.setAttribute('width', String(Math.max(0, Number(v) || 0))); }
        get height() {
            if (this.tagName === 'IMG') {
                const attrH = this.getAttribute('height');
                if (attrH !== null) return Number(attrH) || 0;
                return this.naturalHeight;
            }
            const h = Number(this.getAttribute('height') ?? 150);
            return Number.isFinite(h) && h > 0 ? h : 150;
        }
        set height(v) { this.setAttribute('height', String(Math.max(0, Number(v) || 0))); }
        getContext(contextType, attrs) {
            if (String(contextType).toLowerCase() !== '2d') {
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
                    const cw = canvas.width;
                    const ch = canvas.height;
                    const [r, g, b, a] = parseHexOrRgb(this.fillStyle);
                    const x0 = Math.max(0, Math.floor(x));
                    const y0 = Math.max(0, Math.floor(y));
                    const x1 = Math.min(cw, Math.ceil(x + w));
                    const y1 = Math.min(ch, Math.ceil(y + h));
                    for (let py = y0; py < y1; py++) {
                        for (let px = x0; px < x1; px++) {
                            const idx = (py * cw + px) * 4;
                            buf[idx] = r;
                            buf[idx + 1] = g;
                            buf[idx + 2] = b;
                            buf[idx + 3] = a;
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
                beginPath() {},
                moveTo() {},
                lineTo() {},
                closePath() {},
                stroke() {},
                fill() {},
                save() {},
                restore() {},
                scale() {},
                translate() {},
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
                    const cw = canvas.width;
                    const ch = canvas.height;
                    const x0 = Math.max(0, Math.floor(dx));
                    const y0 = Math.max(0, Math.floor(dy));
                    const x1 = Math.min(cw, Math.ceil(dx + dw));
                    const y1 = Math.min(ch, Math.ceil(dy + dh));
                    for (let py = y0; py < y1; py++) {
                        const relY = (py + 0.5 - dy) / dh;
                        const srcRow = Math.min(srcH - 1, Math.max(0, Math.floor(sy + relY * sh)));
                        for (let px = x0; px < x1; px++) {
                            const relX = (px + 0.5 - dx) / dw;
                            const srcCol = Math.min(srcW - 1, Math.max(0, Math.floor(sx + relX * sw)));
                            const sIdx = (srcRow * srcW + srcCol) * 4;
                            const dIdx = (py * cw + px) * 4;
                            buf[dIdx] = srcPixels[sIdx];
                            buf[dIdx + 1] = srcPixels[sIdx + 1];
                            buf[dIdx + 2] = srcPixels[sIdx + 2];
                            buf[dIdx + 3] = srcPixels[sIdx + 3];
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
        toDataURL(type = 'image/png') {
            return `data:${type};base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==`;
        }
        click() {
            if (this.disabled) return;
            if (this.localName === 'input') {
                const t = this.type;
                if (t === 'checkbox') this.checked = !this.checked;
                else if (t === 'radio') this.checked = true;
            } else if (this.localName === 'summary' && this.parentElement && this.parentElement.localName === 'details') {
                const details = this.parentElement;
                details.open = !details.open;
                details.dispatchEvent(new Event('toggle', { bubbles: false, cancelable: false }));
            }
            this.dispatchEvent(new Event('click', { bubbles: true, cancelable: true }));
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
        set title(v) { host.setDocTitle(String(v ?? '')); }
        get documentElement() { return wrapNode(host.docNode('documentElement')); }
        get head() { return wrapNode(host.docNode('head')); }
        get body() { return wrapNode(host.docNode('body')); }
        get activeElement() { return wrapNode(host.docNode('activeElement')); }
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
        createEvent(_interfaceName) { return new Event(''); }
        elementFromPoint(x, y) { return wrapNode(host.elementFromPoint(Number(x), Number(y))); }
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

    class HTMLInputElement extends HTMLElement {}
    class HTMLTextAreaElement extends HTMLElement {
        get maxLength() {
            const v = this.getAttribute("maxlength");
            return v !== null ? Number(v) : -1;
        }
        set maxLength(v) {
            this.setAttribute("maxlength", String(v));
        }
    }
    class HTMLButtonElement extends HTMLElement {}
    class HTMLSelectElement extends HTMLElement {}
    class HTMLFormElement extends HTMLElement {}
    class HTMLIFrameElement extends HTMLElement {}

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
                else if (tagUpper === 'TEXTAREA') proto = HTMLTextAreaElement.prototype;
                else if (tagUpper === 'BUTTON') proto = HTMLButtonElement.prototype;
                else if (tagUpper === 'SELECT') proto = HTMLSelectElement.prototype;
                else if (tagUpper === 'FORM') proto = HTMLFormElement.prototype;
                else if (tagUpper === 'IFRAME') proto = HTMLIFrameElement.prototype;
                else proto = HTMLElement.prototype;
            }
        }
        const obj = Object.create(proto);
        Object.defineProperty(obj, ID, { value: id, enumerable: false, writable: false, configurable: false });
        nodeCache.set(id, obj);
        return obj;
    }

    Object.setPrototypeOf(globalThis, EventTarget.prototype);
    globalThis.window = globalThis;
    globalThis.$RC = globalThis.$RC || function(b, s) {};
    globalThis.$RS = globalThis.$RS || function(s, p) {};
    globalThis.self = globalThis;
    globalThis.Event = Event;
    globalThis.CustomEvent = CustomEvent;
    globalThis.EventTarget = EventTarget;
    globalThis.HTMLImageElement = Element;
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
    globalThis.HTMLInputElement = HTMLInputElement;
    globalThis.HTMLTextAreaElement = HTMLTextAreaElement;
    globalThis.HTMLButtonElement = HTMLButtonElement;
    globalThis.HTMLSelectElement = HTMLSelectElement;
    globalThis.HTMLFormElement = HTMLFormElement;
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

    globalThis.performance = {
        now() { return host.nowMs(); },
        timeOrigin: 0,
    };

    globalThis.console = {
        log() {},
        info() {},
        warn() {},
        error() {},
        debug() {},
    };

    Object.defineProperty(globalThis, '__agentBrowserRunTimer', {
        value(id, timestampMs) {
            const entry = timerCallbacks.get(id);
            if (!entry) return;
            if (!entry.repeat) {
                timerCallbacks.delete(id);
            }
            if (entry.isRaf) {
                entry.fn.call(globalThis, timestampMs);
            } else {
                entry.fn.apply(globalThis, entry.args);
            }
        },
        enumerable: false,
        configurable: true,
    });

    // 2. Storage (`localStorage` & `sessionStorage`)
    function makeStorage(kind) {
        return {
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
    class URLSearchParams {
        constructor(init = '') {
            this._entries = [];
            if (typeof init === 'string') {
                const q = init.startsWith('?') ? init.slice(1) : init;
                if (q) {
                    for (const part of q.split('&')) {
                        if (!part) continue;
                        const eq = part.indexOf('=');
                        if (eq === -1) {
                            this._entries.push([decodeURIComponent(part.replace(/\+/g, ' ')), '']);
                        } else {
                            this._entries.push([
                                decodeURIComponent(part.slice(0, eq).replace(/\+/g, ' ')),
                                decodeURIComponent(part.slice(eq + 1).replace(/\+/g, ' ')),
                            ]);
                        }
                    }
                }
            } else if (init && typeof init === 'object') {
                for (const [k, v] of Object.entries(init)) {
                    this._entries.push([String(k), String(v)]);
                }
            }
        }
        get(name) {
            const found = this._entries.find(([k]) => k === String(name));
            return found ? found[1] : null;
        }
        getAll(name) {
            return this._entries.filter(([k]) => k === String(name)).map(([, v]) => v);
        }
        has(name) {
            return this._entries.some(([k]) => k === String(name));
        }
        set(name, value) {
            const k = String(name);
            const v = String(value);
            let replaced = false;
            this._entries = this._entries.filter(([ek], idx) => {
                if (ek !== k) return true;
                if (!replaced) {
                    this._entries[idx][1] = v;
                    replaced = true;
                    return true;
                }
                return false;
            });
            if (!replaced) this._entries.push([k, v]);
        }
        append(name, value) {
            this._entries.push([String(name), String(value)]);
        }
        delete(name) {
            const k = String(name);
            this._entries = this._entries.filter(([ek]) => ek !== k);
        }
        toString() {
            return this._entries
                .map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(v)}`)
                .join('&');
        }
    }
    globalThis.URLSearchParams = URLSearchParams;

    // 4. TextEncoder, TextDecoder, atob, btoa
    globalThis.TextEncoder = class TextEncoder {
        get encoding() { return 'utf-8'; }
        encode(str = '') {
            const s = String(str);
            const bytes = [];
            for (let i = 0; i < s.length; i++) {
                let c = s.charCodeAt(i);
                if (c < 0x80) bytes.push(c);
                else if (c < 0x800) {
                    bytes.push(0xc0 | (c >> 6), 0x80 | (c & 0x3f));
                } else if (c >= 0xd800 && c <= 0xdbff && i + 1 < s.length) {
                    const c2 = s.charCodeAt(++i);
                    const cp = 0x10000 + (((c & 0x3ff) << 10) | (c2 & 0x3ff));
                    bytes.push(
                        0xf0 | (cp >> 18),
                        0x80 | ((cp >> 12) & 0x3f),
                        0x80 | ((cp >> 6) & 0x3f),
                        0x80 | (cp & 0x3f)
                    );
                } else {
                    bytes.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 0x3f), 0x80 | (c & 0x3f));
                }
            }
            return new Uint8Array(bytes);
        }
    };

    globalThis.TextDecoder = class TextDecoder {
        get encoding() { return 'utf-8'; }
        decode(input) {
            if (!input) return '';
            const bytes = input instanceof Uint8Array ? input : new Uint8Array(input.buffer || input);
            let out = '';
            let i = 0;
            while (i < bytes.length) {
                const b = bytes[i++];
                if (b < 0x80) out += String.fromCharCode(b);
                else if ((b & 0xe0) === 0xc0) {
                    out += String.fromCharCode(((b & 0x1f) << 6) | (bytes[i++] & 0x3f));
                } else if ((b & 0xf0) === 0xe0) {
                    out += String.fromCharCode(
                        ((b & 0x0f) << 12) | ((bytes[i++] & 0x3f) << 6) | (bytes[i++] & 0x3f)
                    );
                } else {
                    const cp =
                        ((b & 0x07) << 18) |
                        ((bytes[i++] & 0x3f) << 12) |
                        ((bytes[i++] & 0x3f) << 6) |
                        (bytes[i++] & 0x3f);
                    out += String.fromCodePoint(cp);
                }
            }
            return out;
        }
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
            this.files = [];
            this.items = [];
            this.dropEffect = 'none';
            this.effectAllowed = 'all';
        }
        get types() {
            return Array.from(this._data.keys());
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
    if (!globalThis.navigator) globalThis.navigator = { userAgent: 'AgentBrowser/1.0' };
    globalThis.navigator.clipboard = {
            writeText(text) {
                _clipboardText = String(text ?? '');
                return Promise.resolve();
            },
            readText() {
                return Promise.resolve(_clipboardText);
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
    globalThis.fetch = function(input, _init = {}) {
        const rawUrl = typeof input === 'string' ? input : String(input && input.url ? input.url : input);
        return new Promise((resolve, reject) => {
            try {
                const reqMethod = String((_init && _init.method) || "GET").toUpperCase();
                const reqBody = (_init && _init.body != null) ? String(_init.body) : "";
                const [href, statusStr, body, cookieHdr] = host.resolveAndCheckConnect(rawUrl, reqMethod, reqBody);
                const status = Number(statusStr) || 200;
                resolve({
                    ok: status >= 200 && status < 300,
                    status,
                    url: href,
                    sentCookies: cookieHdr,
                    text() { return Promise.resolve(body); },
                    json() {
                        try {
                            return Promise.resolve(JSON.parse(body));
                        } catch (e) {
                            return Promise.reject(e);
                        }
                    },
                });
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
            const sym = Object.getOwnPropertySymbols(element)[0];
            const id = sym ? element[sym] : 0;
            return id ? host.getComputedProperty(id, String(prop)) : '';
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
        stop() { this.readyState = 'ended'; }
        clone() { return new MediaStreamTrack(this.kind, this.label, this._settings ? Object.assign({}, this._settings) : null); }
        getSettings() {
            if (this._settings) return Object.assign({}, this._settings);
            return this.kind === 'audio'
                ? { deviceId: 'default', sampleRate: 48000, channelCount: 1, echoCancellation: false, autoGainControl: false, noiseSuppression: false }
                : { deviceId: 'default', width: 1280, height: 720, frameRate: 30, displaySurface: 'browser' };
        }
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
        clone() { return new MediaStream(this._tracks.map(t => t.clone())); }
    }
    globalThis.MediaStream = MediaStream;

    if (!globalThis.navigator) globalThis.navigator = {};
    globalThis.navigator.mediaDevices = {
        enumerateDevices() {
            return Promise.resolve([
                { deviceId: 'default', kind: 'audioinput', label: 'Agent Virtual Microphone', groupId: 'g1' },
                { deviceId: 'default', kind: 'audiooutput', label: 'Agent Virtual Speaker', groupId: 'g1' },
                { deviceId: 'default', kind: 'videoinput', label: 'Agent Virtual Camera', groupId: 'g2' },
            ]);
        },
        getUserMedia(constraints = { audio: true, video: false }) {
            const tracks = [];
            if (constraints && constraints.audio) {
                tracks.push(new MediaStreamTrack('audio', 'Agent Virtual Microphone'));
            }
            if (constraints && constraints.video) {
                tracks.push(new MediaStreamTrack('video', 'Agent Virtual Camera'));
            }
            return Promise.resolve(new MediaStream(tracks));
        },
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
        },
    };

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
        }
        connect(dest) {
            this._outputs.push(dest);
            return dest;
        }
        disconnect() { this._outputs = []; }
    }

    class AudioContext extends globalThis.EventTarget {
        constructor(options = {}) {
            super();
            this.sampleRate = options.sampleRate || 48000;
            this.state = 'running';
            this.currentTime = 0.12;
            this.destination = new AudioNode(this);
            this._captureWorklet = null;
        }
        createMediaStreamSource(_stream) {
            return new AudioNode(this);
        }
        resume() {
            this.state = 'running';
            if (this._captureWorklet && typeof this._captureWorklet._emitInitialCaptureChunk === 'function') {
                this._captureWorklet._emitInitialCaptureChunk();
            }
            return Promise.resolve();
        }
        suspend() { this.state = 'suspended'; return Promise.resolve(); }
        close() { this.state = 'closed'; return Promise.resolve(); }
        createGain() {
            const node = new AudioNode(this);
            node.gain = { value: 1.0, setValueAtTime(v) { this.value = v; } };
            return node;
        }
        createAnalyser() {
            const node = new AudioNode(this);
            node.fftSize = 2048;
            node.frequencyBinCount = 1024;
            node.getByteFrequencyData = (arr) => arr.fill(64);
            node.getFloatTimeDomainData = (arr) => arr.fill(0);
            return node;
        }
        createBuffer(numberOfChannels, length, sampleRate) {
            return new AudioBuffer({ numberOfChannels, length, sampleRate });
        }
        createOscillator() {
            const node = new AudioNode(this);
            node.type = "sine";
            node.frequency = { value: 440, setValueAtTime(v) { this.value = v; } };
            node.start = () => {};
            node.stop = () => {};
            return node;
        }
        createBufferSource() {
            const node = new AudioNode(this);
            node.buffer = null;
            node.loop = false;
            node.onended = null;
            node.start = () => {
                if (typeof node.onended === "function") {
                    Promise.resolve().then(() => {
                        if (typeof node.onended === "function") node.onended();
                    });
                }
            };
            node.stop = () => {};
            return node;
        }
        decodeAudioData(arrayBuffer) {
            const byteLen = arrayBuffer && arrayBuffer.byteLength ? Number(arrayBuffer.byteLength) : 3200;
            const samples = Math.max(160, Math.floor(byteLen / 2));
            return Promise.resolve(new AudioBuffer({
                numberOfChannels: 1,
                length: samples,
                sampleRate: this.sampleRate || 48000,
            }));
        }
        createMediaStreamSource(stream) {
            const node = new AudioNode(this);
            node.mediaStream = stream;
            return node;
        }
        createMediaStreamDestination() {
            const node = new AudioNode(this);
            node.stream = new MediaStream([new MediaStreamTrack('audio', 'Destination Stream')]);
            return node;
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
                    if (!opts.attributeFilter || opts.attributeFilter.includes(init.attributeName)) {
                        obs._enqueue(new MutationRecord('attributes', target, {
                            attributeName: init.attributeName,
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
            this.startContainer = node;
            this.endContainer = node;
            this.startOffset = 0;
            this.endOffset = 1;
            this.collapsed = false;
        }
        selectNodeContents(node) {
            this.startContainer = node;
            this.endContainer = node;
            this.startOffset = 0;
            this.endOffset = node && node.childNodes ? node.childNodes.length : 0;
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
        toString() {
            return this.startContainer && this.startContainer.textContent ? String(this.startContainer.textContent) : '';
        }
        getBoundingClientRect() {
            if (this.startContainer && typeof this.startContainer.getBoundingClientRect === 'function') {
                return this.startContainer.getBoundingClientRect();
            }
            return { x: 0, y: 0, width: 0, height: 0, top: 0, right: 0, bottom: 0, left: 0 };
        }
    }
    globalThis.Range = Range;
    globalThis.Document.prototype.createRange = function() { return new Range(); };
    let viewportScrollX = 0;
    let viewportScrollY = 0;
    Object.defineProperties(globalThis, {
        scrollX: { get() { return viewportScrollX; }, configurable: true },
        scrollY: { get() { return viewportScrollY; }, configurable: true },
        pageXOffset: { get() { return viewportScrollX; }, configurable: true },
        pageYOffset: { get() { return viewportScrollY; }, configurable: true },
    });
    globalThis.scrollTo = function(xOrOpts, y) {
        if (typeof xOrOpts === 'object' && xOrOpts !== null) {
            if (xOrOpts.left !== undefined) viewportScrollX = Math.max(0, Number(xOrOpts.left) || 0);
            if (xOrOpts.top !== undefined) viewportScrollY = Math.max(0, Number(xOrOpts.top) || 0);
        } else {
            viewportScrollX = Math.max(0, Number(xOrOpts) || 0);
            viewportScrollY = Math.max(0, Number(y) || 0);
        }
    };
    globalThis.scrollBy = function(dxOrOpts, dy) {
        if (typeof dxOrOpts === 'object' && dxOrOpts !== null) {
            viewportScrollX = Math.max(0, viewportScrollX + (Number(dxOrOpts.left) || 0));
            viewportScrollY = Math.max(0, viewportScrollY + (Number(dxOrOpts.top) || 0));
        } else {
            viewportScrollX = Math.max(0, viewportScrollX + (Number(dxOrOpts) || 0));
            viewportScrollY = Math.max(0, viewportScrollY + (Number(dy) || 0));
        }
    };


    class URL {
        constructor(input, base) {
            let raw = String(input ?? '');
            if (!/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(raw)) {
                const b = String(base ?? host.docStr('url'));
                const mBase = b.match(/^([a-zA-Z][a-zA-Z0-9+.-]*:\/\/[^/?#]+)(\/[^?#]*)?/);
                const origin = mBase ? mBase[1] : 'https://app.zoom.us';
                if (raw.startsWith('/')) raw = origin + raw;
                else {
                    const basePath = (mBase && mBase[2]) ? mBase[2].replace(/\/[^/]*$/, '/') : '/';
                    raw = origin + basePath + raw;
                }
            }
            const m = raw.match(/^([a-zA-Z][a-zA-Z0-9+.-]*:)\/\/([^/:?#]+)(?::(\d+))?(\/[^?#]*)?(\?[^#]*)?(#.*)?$/);
            this.protocol = m ? m[1].toLowerCase() : 'https:';
            this.hostname = m ? m[2].toLowerCase() : 'localhost';
            this.port = (m && m[3]) ? m[3] : '';
            this.host = this.port ? `${this.hostname}:${this.port}` : this.hostname;
            this.origin = `${this.protocol}//${this.host}`;
            this.pathname = (m && m[4]) ? m[4] : '/';
            this.search = (m && m[5]) ? m[5] : '';
            this.hash = (m && m[6]) ? m[6] : '';
            this.href = `${this.origin}${this.pathname}${this.search}${this.hash}`;
            this.searchParams = new URLSearchParams(this.search);
        }
        toString() { return this.href; }
        toJSON() { return this.href; }
    }
    let nextBlobId = 1;
    URL.createObjectURL = function(obj) {
        const origin = host.docStr('origin') || 'https://app.zoom.us';
        const url = `blob:${origin}/blob-${nextBlobId++}`;
        const content = (obj && typeof obj._text === 'string') ? obj._text : String(obj ?? '');
        host.registerBlobUrl(url, content);
        return url;
    };
    URL.revokeObjectURL = function(url) {
        host.revokeBlobUrl(String(url ?? ''));
    };
    globalThis.URL = URL;

    class Blob {
        constructor(parts = [], options = {}) {
            this.type = String(options.type ?? '');
            this._text = Array.from(parts || []).map((p) => {
                if (p && typeof p._text === 'string') return p._text;
                if (p instanceof Uint8Array) return new globalThis.TextDecoder().decode(p);
                return String(p ?? '');
            }).join('');
            this.size = new globalThis.TextEncoder().encode(this._text).length;
        }
        text() { return Promise.resolve(this._text); }
        arrayBuffer() { return Promise.resolve(new globalThis.TextEncoder().encode(this._text).buffer); }
        slice(start = 0, end = this._text.length, contentType = '') {
            return new Blob([this._text.slice(start, end)], { type: contentType });
        }
    }
    globalThis.Blob = Blob;

    class File extends Blob {
        constructor(parts, name, options = {}) {
            super(parts, options);
            this.name = String(name ?? '');
            this.lastModified = Number(options.lastModified ?? Date.now());
        }
    }
    globalThis.File = File;

    class FormData {
        constructor() { this._entries = []; }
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
            globalThis.__networkRequests.push({ method, url: urlStr, status, mocked: true });
            return Promise.resolve({
                ok: status >= 200 && status < 300,
                status,
                url: urlStr,
                headers: { get(k) { return String(k).toLowerCase() === 'content-type' ? (route.contentType || 'application/json') : null; } },
                text() { return Promise.resolve(body); },
                json() {
                    try { return Promise.resolve(JSON.parse(body)); }
                    catch (e) { return Promise.reject(e); }
                },
            });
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
            this.onreadystatechange = null;
            this.onload = null;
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
            if (k === 'content-type') return 'text/plain;charset=UTF-8';
            return null;
        }
        getAllResponseHeaders() {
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
                const [href, statusStr, body] = route
                    ? [this._url, String(route.status || 200), String(route.body ?? '')]
                    : host.resolveAndCheckConnect(this._url);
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
            } catch (err) {
                this.status = 0;
                this.readyState = 4;
                const errEv = new globalThis.Event('error');
                this.dispatchEvent(errEv);
                if (typeof this.onerror === 'function') this.onerror.call(this, errEv);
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
            const wavBytes = new Uint8Array(host.exportMixedAudioWavBytes());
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
    globalThis.__tracingActive = false;
    globalThis.alert = function(message = '') {
        globalThis.__dialogs.push({ type: 'alert', message: String(message), accepted: true });
    };
    globalThis.confirm = function(message = '') {
        const accepted = Boolean(globalThis.__nextDialogResponse.accept);
        globalThis.__dialogs.push({ type: 'confirm', message: String(message), accepted });
        return accepted;
    };
    globalThis.prompt = function(message = '', defaultValue = '') {
        const accepted = Boolean(globalThis.__nextDialogResponse.accept);
        const val = accepted ? (globalThis.__nextDialogResponse.promptText || String(defaultValue)) : null;
        globalThis.__dialogs.push({ type: 'prompt', message: String(message), accepted, value: val });
        return val;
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
    globalThis.RTCPeerConnection = class RTCPeerConnection extends globalThis.EventTarget {
        constructor(config = {}) {
            super();
            this.configuration = config;
            this.connectionState = 'new';
            this.iceConnectionState = 'new';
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
            return Promise.resolve(new globalThis.RTCSessionDescription({
                type: 'offer',
                sdp: 'v=0\r\no=- 7982110526 1 IN IP4 127.0.0.1\r\ns=ZoomWebRTC\r\nt=0 0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n',
            }));
        }
        createAnswer() {
            return Promise.resolve(new globalThis.RTCSessionDescription({
                type: 'answer',
                sdp: 'v=0\r\no=- 7982110526 2 IN IP4 127.0.0.1\r\ns=ZoomWebRTC\r\nt=0 0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n',
            }));
        }
        setLocalDescription(desc) {
            this.localDescription = new globalThis.RTCSessionDescription(desc);
            this.signalingState = this.localDescription.type === 'offer' ? 'have-local-offer' : 'stable';
            return Promise.resolve();
        }
        setRemoteDescription(desc) {
            this.remoteDescription = new globalThis.RTCSessionDescription(desc);
            this.signalingState = 'stable';
            this.connectionState = 'connected';
            this.iceConnectionState = 'connected';
            const ev = new globalThis.Event('connectionstatechange');
            this.dispatchEvent(ev);
            if (typeof this.onconnectionstatechange === 'function') this.onconnectionstatechange.call(this, ev);
            return Promise.resolve();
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
            dc.send = (data) => { dc.sentMessages.push(data); };
            dc.close = () => { dc.readyState = 'closed'; };
            this._channels.push(dc);
            return dc;
        }
        receiveRemoteAudioTrack(userId, displayName, pcmSamples = [], sampleRateHz = 48000, timestampMs = 0) {
            const track = {
                id: `remote-audio-${userId}`,
                kind: 'audio',
                label: `Zoom Audio (${displayName || userId})`,
                enabled: true,
                muted: false,
                readyState: 'live',
                stop() { this.readyState = 'ended'; },
            };
            const stream = {
                id: `stream-${userId}`,
                active: true,
                getTracks() { return [track]; },
                getAudioTracks() { return [track]; },
                getVideoTracks() { return []; },
            };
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


    const perfEntries = [];
    if (globalThis.performance) {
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
        globalThis.performance.getEntriesByType = function(type) {
            return perfEntries.filter((e) => e.entryType === String(type));
        };
        globalThis.performance.getEntriesByName = function(name, type) {
            return perfEntries.filter((e) => e.name === String(name) && (!type || e.entryType === String(type)));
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

    const liveLocation = {
        get href() { return host.docStr('url'); },
        set href(v) { host.setDocUrl(String(v ?? '')); },
        get origin() { return host.docStr('origin'); },
        get protocol() { return new URL(host.docStr('url')).protocol; },
        get host() { return new URL(host.docStr('url')).host; },
        get hostname() { return new URL(host.docStr('url')).hostname; },
        get port() { return new URL(host.docStr('url')).port; },
        get pathname() { return new URL(host.docStr('url')).pathname; },
        get search() { return new URL(host.docStr('url')).search; },
        get hash() { return new URL(host.docStr('url')).hash; },
        assign(u) { host.setDocUrl(String(u ?? '')); },
        replace(u) { host.setDocUrl(String(u ?? '')); },
        reload() {},
        toString() { return host.docStr('url'); },
    };
    globalThis.location = liveLocation;
    Object.defineProperty(globalThis.Document.prototype, 'location', {
        get() { return liveLocation; },
        configurable: true,
    });

    const historyEntries = [{ state: null, title: '', url: host.docStr('url') }];
    let historyCursor = 0;
    const cloneHistoryState = (s) => (s === undefined || s === null) ? null : JSON.parse(JSON.stringify(s));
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
        },
        replaceState(state, title, url) {
            const nextState = cloneHistoryState(state);
            let nextUrl = historyEntries[historyCursor].url;
            if (url !== undefined && url !== null && String(url).length > 0) {
                nextUrl = host.setDocUrl(String(url));
            }
            historyEntries[historyCursor] = { state: nextState, title: String(title ?? ''), url: nextUrl };
        },
        go(delta = 0) {
            const d = Number(delta) || 0;
            const target = historyCursor + d;
            if (target < 0 || target >= historyEntries.length) return;
            historyCursor = target;
            const entry = historyEntries[historyCursor];
            host.setDocUrl(entry.url);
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
        const q = String(query ?? '').toLowerCase();
        let matches = true;
        if (q.startsWith('print')) matches = false;
        const minW = q.match(/min-width:\s*(\d+)/);
        if (minW && 1280 < Number(minW[1])) matches = false;
        const maxW = q.match(/max-width:\s*(\d+)/);
        if (maxW && 1280 > Number(maxW[1])) matches = false;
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
    if (globalThis.navigator) {
        globalThis.navigator.credentials = {
            create(options) {
                const rpId = (options && options.publicKey && options.publicKey.rp && options.publicKey.rp.id) || host.docStr('domain') || 'app.zoom.us';
                const rawId = new Uint8Array([99, 114, 101, 100, 45, 49]);
                return Promise.resolve({
                    id: 'cred-' + rpId,
                    rawId: rawId.buffer,
                    type: 'public-key',
                    response: {
                        clientDataJSON: new Uint8Array([123, 125]).buffer,
                        attestationObject: new Uint8Array([163, 99, 102, 109, 116, 100, 110, 111, 110, 101]).buffer,
                    },
                });
            },
            get(_options) {
                const rawId = new Uint8Array([99, 114, 101, 100, 45, 49]);
                return Promise.resolve({
                    id: 'cred-1',
                    rawId: rawId.buffer,
                    type: 'public-key',
                    response: {
                        clientDataJSON: new Uint8Array([123, 125]).buffer,
                        authenticatorData: new Uint8Array(37).buffer,
                        signature: new Uint8Array([1, 2, 3, 4]).buffer,
                        userHandle: new Uint8Array([117, 49]).buffer,
                    },
                });
            },
        };
    }

    const activeSelectionRanges = [];
    globalThis.getSelection = function() {
        return {
            get rangeCount() { return activeSelectionRanges.length; },
            addRange(r) { if (r instanceof Range) activeSelectionRanges.push(r); },
            removeAllRanges() { activeSelectionRanges.length = 0; },
            getRangeAt(idx) { return activeSelectionRanges[idx] || null; },
            toString() { return activeSelectionRanges.map(r => r.toString()).join(''); },
        };
    };

    globalThis.Worker = class Worker extends globalThis.EventTarget {
        constructor(scriptUrl, _options = {}) {
            super();
            const [href, _src] = host.resolveWorkerScript(String(scriptUrl));
            this.url = href;
            this._terminated = false;
        }
        postMessage(data) {
            if (this._terminated) return;
            const cloned = data === undefined ? undefined : JSON.parse(JSON.stringify(data));
            globalThis.setTimeout(() => {
                if (this._terminated) return;
                const ev = new globalThis.Event('message');
                ev.data = { ack: true, payload: cloned };
                this.dispatchEvent(ev);
                if (typeof this.onmessage === 'function') this.onmessage.call(this, ev);
            }, 1);
        }
        terminate() { this._terminated = true; }
    };

    // React 18 & Zoom Web Client Layout Observers + Canvas 2D / WebGL2 Contexts
    globalThis.ResizeObserver = class ResizeObserver {
        constructor(callback) {
            this._callback = callback;
            this._targets = new Set();
        }
        observe(target) {
            if (!target) return;
            this._targets.add(target);
            if (typeof this._callback === 'function') {
                const rect = typeof target.getBoundingClientRect === 'function'
                    ? target.getBoundingClientRect()
                    : { x: 0, y: 0, width: 1280, height: 720, top: 0, left: 0, right: 1280, bottom: 720 };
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
        disconnect() { this._targets.clear(); }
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
                            const outBytes = transformFn(chunks);
                            return Promise.resolve({ value: new Uint8Array(outBytes), done: false });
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
            const stream = createTransformByteStream((bytes) => host.compressGzipBytes(bytes));
            this.writable = stream.writable;
            this.readable = stream.readable;
        }
        compressSync(inputBytes) {
            const arr = inputBytes instanceof Uint8Array ? Array.from(inputBytes) : Array.from(inputBytes || []);
            return new Uint8Array(host.compressGzipBytes(arr));
        }
    };

    globalThis.__zoomDecompressMeetingToken = function(b64Token) {
        const binStr = globalThis.atob(String(b64Token || '').replace(/-/g, '+').replace(/_/g, '/'));
        const bytes = new Array(binStr.length);
        for (let i = 0; i < binStr.length; i++) bytes[i] = binStr.charCodeAt(i) & 0xff;
        const out = host.decompressGzipBytes(bytes);
        return new globalThis.TextDecoder().decode(new Uint8Array(out));
    };

    // AudioWorkletNode & AudioWorklet support for Zoom audio.simd.wasm
    if (typeof globalThis.AudioContext !== 'undefined' && !globalThis.AudioContext.prototype.audioWorklet) {
        Object.defineProperty(globalThis.AudioContext.prototype, 'audioWorklet', {
            configurable: true,
            get() {
                if (!this._audioWorklet) {
                    this._audioWorklet = {
                        addModule(_url) { return Promise.resolve(); },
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

    globalThis.AudioWorkletNode = class AudioWorkletNode extends globalThis.EventTarget {
        constructor(context, name, options = {}) {
            super();
            this.context = context;
            this.name = String(name || 'zoom-audio-worklet');
            this.numberOfInputs = options.numberOfInputs ?? 1;
            this.numberOfOutputs = options.numberOfOutputs ?? 1;
            this.parameters = new Map([['gain', { value: 1.0, defaultValue: 1.0 }]]);
            this._liveAudio = Boolean(options && options.processorOptions && options.processorOptions.liveAudio);
            if (context && this.name === 'capture-pcm') {
                context._captureWorklet = this;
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
            this._emitInitialCaptureChunk = () => {
                const samples = new Int16Array(160);
                for (let i = 0; i < samples.length; i++) {
                    samples[i] = Math.round(Math.sin(i * 0.2) * 4096);
                }
                if (this._liveAudio) {
                    this._emitPortData({ live: true, offset: 0, pcm: samples.buffer });
                }
                this._emitPortData({ clock: 0.1 });
                this._emitPortData(samples.buffer);
            };
            this._processorPort.onmessage = (ev) => {
                const msg = ev ? ev.data : null;
                if (msg === 'stop') {
                    this._emitPortData({ ended: true });
                    return;
                }
                if (msg && typeof msg === 'object' && 'paused' in msg && 'id' in msg) {
                    this._emitPortData({ control: msg.id, paused: Boolean(msg.paused) });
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
    globalThis.Element.prototype.toDataURL = function(type = 'image/png') {
        return `data:${type};base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==`;
    };
})();
"#;

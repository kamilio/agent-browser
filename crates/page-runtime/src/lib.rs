//! The Rust browser's QuickJS page-script runtime, DOM bindings, ES module loader,
//! network/CSP/cookie enforcement, and deterministic timer/event-loop scheduler.

mod async_fetch;
mod canvas_font;
mod canvas_metrics;
mod canvas_pixels;
mod canvas_state;
mod canvas_text;
pub mod dom_bridge;
mod form_data;
mod script_cache;
mod software_authenticator;
mod stylesheets;
mod video_color;
pub mod wasm_runtime;
pub use wasm_runtime::{
    WASM_PAGE_SIZE, WasmExportKind, WasmFuncBody, WasmFuncType, WasmImportedFunc,
    WasmModuleInterpreter, WasmVal, ZOOM_AV_OPUS_DECODER_WASM, ZOOM_SFRAME_E2EE_TRANSFORM_WASM,
    ZOOM_SIMD_DOT_AUDIO_VAD_WASM, ZOOM_SIMD_YUV_AND_OPUS_WASM,
    decode_zoom_rwg_audio_packet_via_wasm,
};

pub use agent_browser_dom::{
    BrowserEvent, DocumentEvents, DocumentLimits, DocumentQueries, DocumentTree, DomError,
    EventPhase, EventTargetId, ListenerOptions, NodeId, NodeKind, NodeReference,
    parse_html_document, serialize_html,
};
pub use agent_browser_layout::{
    AccessibilityNode, FormSubmission, LayoutTree, PageSnapshot, Rect, extract_markdown,
    extract_visible_text, serialize_form,
};
pub use agent_browser_media::{AudioSegment, ParticipantAudioHub, ParticipantAudioStats};
pub use agent_browser_net::{ContentSecurityPolicy, CookieJar, NetError, NetworkPolicy, ParsedUrl};
use dom_bridge::{
    DomState, PageModuleLoader, PageModuleResolver, VirtualResponse, install_dom_bindings,
};
use rquickjs::{
    CatchResultExt, Context, Function, Persistent, Runtime, Value, context::EvalOptions,
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    fmt::{self, Display},
    rc::Rc,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub(crate) fn live_script_cache() -> &'static Mutex<script_cache::LiveScriptCache> {
    static CACHE: OnceLock<Mutex<script_cache::LiveScriptCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(script_cache::LiveScriptCache::default()))
}

pub fn live_script_cache_for_debug() -> Result<HashMap<String, String>, String> {
    live_script_cache()
        .lock()
        .map(|g| g.snapshot())
        .map_err(|e| e.to_string())
}

/// Explicit embedding limits; these are not SafeJS steps or data units.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub memory_bytes: usize,
    pub stack_bytes: usize,
    pub source_bytes: usize,
}

/// Cancellation is permanent for a page and may be requested from another thread.
#[derive(Clone, Default)]
pub struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum RuntimeError {
    InvalidLimits,
    SourceTooLarge,
    Closed,
    Cancelled,
    TimedOut,
    Dom(DomError),
    Net(NetError),
    Engine(String),
    JavaScript(String),
}

impl From<DomError> for RuntimeError {
    fn from(err: DomError) -> Self {
        match err {
            DomError::Closed => Self::Closed,
            other => Self::Dom(other),
        }
    }
}

impl From<NetError> for RuntimeError {
    fn from(err: NetError) -> Self {
        Self::Net(err)
    }
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLimits => f.write_str("Runtime limits must be nonzero"),
            Self::SourceTooLarge => f.write_str("Script exceeds the source byte limit"),
            Self::Closed => f.write_str("Page runtime is closed"),
            Self::Cancelled => f.write_str("Page execution was cancelled"),
            Self::TimedOut => f.write_str("Page execution exceeded its deadline"),
            Self::Dom(err) => Display::fmt(err, f),
            Self::Net(err) => Display::fmt(err, f),
            Self::Engine(message) | Self::JavaScript(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for RuntimeError {}

struct Engine {
    run_timer: Option<Persistent<Function<'static>>>,
    // Release the context before its owning runtime.
    context: Context,
    runtime: Runtime,
}

/// Performance and caching telemetry for QuickJS-NG (`rquickjs`) script execution.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScriptExecutionMetrics {
    pub scripts_evaluated: u64,
    /// Repeated fingerprints among the most recent 4,096 distinct scripts.
    pub script_cache_hits: u64,
    pub total_eval_micros: u64,
}

fn fnv1a_hash_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[repr(C)]
struct JsRuntimeMallocPrefix {
    mf: rquickjs::qjs::JSMallocFunctions,
    malloc_count: usize,
    malloc_size: usize,
    malloc_limit: usize,
}

fn runtime_malloc_size(ctx: &rquickjs::Ctx<'_>, expected_limit: usize) -> Option<usize> {
    runtime_malloc_state(ctx, expected_limit).map(|(used, _)| used)
}

fn runtime_malloc_state(ctx: &rquickjs::Ctx<'_>, expected_limit: usize) -> Option<(usize, usize)> {
    unsafe {
        let rt = rquickjs::qjs::JS_GetRuntime(ctx.as_raw().as_ptr());
        if rt.is_null() {
            return None;
        }
        let prefix = &*(rt as *const JsRuntimeMallocPrefix);
        if prefix.malloc_limit > 0
            && prefix.malloc_limit <= expected_limit
            && prefix.malloc_size <= expected_limit.saturating_mul(2)
        {
            Some((prefix.malloc_size, prefix.malloc_limit))
        } else {
            None
        }
    }
}

struct ScopedMemoryLimit<'a> {
    runtime: &'a Runtime,
    active_limit: &'a Cell<usize>,
    restore_bytes: usize,
}

impl<'a> ScopedMemoryLimit<'a> {
    fn new(
        runtime: &'a Runtime,
        active_limit: &'a Cell<usize>,
        scoped_bytes: usize,
        allow_raise: bool,
    ) -> Self {
        let prev = active_limit.get();
        let effective = if allow_raise {
            scoped_bytes
        } else {
            scoped_bytes.min(prev)
        };
        active_limit.set(effective);
        runtime.set_memory_limit(effective);
        Self {
            runtime,
            active_limit,
            restore_bytes: prev,
        }
    }
}

impl Drop for ScopedMemoryLimit<'_> {
    fn drop(&mut self) {
        self.active_limit.set(self.restore_bytes);
        self.runtime.set_memory_limit(self.restore_bytes);
    }
}

#[cfg(test)]
mod script_metrics_tests {
    use super::*;

    #[test]
    fn continuously_changing_audio_scripts_do_not_grow_metrics_without_bound() {
        let page = PageRuntime::new(Limits {
            memory_bytes: 16 * 1024 * 1024,
            stack_bytes: 512 * 1024,
            source_bytes: 1024 * 1024,
        })
        .unwrap();
        page.evaluate_script("globalThis.pcm = []").unwrap();
        for sample in 0..20_000 {
            page.evaluate_script(&format!("pcm.push({sample}); pcm.length = 0"))
                .unwrap();
        }
        assert!(page.seen_script_hashes.borrow().len() <= 4096);
        let before = page.script_metrics();
        // Repetition still contributes to the counter after a long session.
        page.evaluate_script("pcm.length").unwrap();
        page.evaluate_script("pcm.length").unwrap();
        let after = page.script_metrics();
        assert_eq!(after.scripts_evaluated - before.scripts_evaluated, 2);
        assert_eq!(after.script_cache_hits - before.script_cache_hits, 1);
    }
}

/// A single-thread-owned page. Only its cancellation handle crosses threads.
pub struct PageRuntime {
    engine: Option<Engine>,
    dom: Option<Rc<RefCell<DomState>>>,
    module_slot: Rc<RefCell<Option<Rc<RefCell<DomState>>>>>,
    limits: Limits,
    active_memory_limit: Cell<usize>,
    cancellation: Cancellation,
    deadline: Rc<Cell<Option<Instant>>>,
    metrics: RefCell<ScriptExecutionMetrics>,
    seen_script_hashes: RefCell<std::collections::BTreeSet<u64>>,
    script_hash_order: RefCell<VecDeque<u64>>,
}

pub(crate) fn is_non_essential_tracker_script(src: &str) -> bool {
    let s = src.to_ascii_lowercase();
    [
        "googletagmanager.com",
        "google-analytics.com",
        "doubleclick.net",
        "cookielaw.org",
        "onetrust.com",
        "ada.support",
        "quantummetric.com",
        "qualtrics.com",
        "clarity.ms",
        "hotjar.com",
        "sentry.io",
        "datadoghq.com",
        "newrelic.com",
        "connect.facebook.net",
        "bat.bing.com",
        "/optimizely/",
        "fingerprintjs",
        "events.framer.com",
        "framerusercontent.com/sites/",
        "plausible.io/js/",
        "cdn.segment.com",
        "ketchcdn.com",
        "ketchjs.com",
        "datadome.co",
        "speedcurve.com",
        "ml314.com",
        "media.net",
        "criteo.net",
        "amazon-adsystem.com",
        "adsafeprotected.com",
        "doubleverify.com",
        "jwplayer.com",
        "jwpcdn.com",
        "d.email.forbes.com",
        "browserrap.min.js",
        "adobedtm.com",
        "/utag.js",
        "/akam/",
        "ads.blogherads.com",
        "adlightning.com",
        "adsrvr.org",
        "parsely.com",
        "pmc-adm-v2",
        "pmc-onetrust",
        "pmc-piano",
        "pmc-comscore",
        "pmc-google-universal-analytics",
        "getadmiral.com",
        "go-mpulse.net",
        "mpulse.net",
        "privacy-mgmt.com",
        "futurecdn.net",
        "fwcdn3.com",
        "hawk.",
        "viafoura",
        "html-load.com",
        "mrf.io",
        "dotmetrics.net",
        "debugbear.com",
        "rocket-loader",
        "fullcircle.js",
    ]
    .iter()
    .any(|pat| s.contains(pat))
}

#[derive(Clone, Copy)]
enum ScriptErrors<'a> {
    Propagate,
    Report,
    ExternalClassic(&'a str),
    Muted,
}

pub struct NavigationHistory {
    pub revision: u64,
    pub entries: Vec<(String, String)>,
    pub cursor: usize,
    pub truncate_forward: bool,
}

impl PageRuntime {
    /// Transfer changed history metadata without reentering page JavaScript.
    pub fn take_navigation_history(
        &mut self,
        known_revision: Option<u64>,
    ) -> Result<Option<NavigationHistory>, RuntimeError> {
        self.with_dom_mut(|dom| {
            if known_revision == Some(dom.navigation_history_revision) {
                return None;
            }
            Some(NavigationHistory {
                revision: dom.navigation_history_revision,
                entries: dom.navigation_history.clone(),
                cursor: dom.navigation_history_cursor,
                truncate_forward: std::mem::take(&mut dom.navigation_history_truncates_forward),
            })
        })
    }

    /// Create a bare JavaScript runtime without browser or DOM host capabilities.
    pub fn new(limits: Limits) -> Result<Self, RuntimeError> {
        if limits.memory_bytes == 0 || limits.stack_bytes == 0 || limits.source_bytes == 0 {
            return Err(RuntimeError::InvalidLimits);
        }
        let runtime = Runtime::new().map_err(|error| RuntimeError::Engine(error.to_string()))?;
        runtime.set_memory_limit(limits.memory_bytes);
        runtime.set_max_stack_size(limits.stack_bytes);
        let module_slot: Rc<RefCell<Option<Rc<RefCell<DomState>>>>> = Rc::new(RefCell::new(None));
        runtime.set_loader(
            PageModuleResolver {
                last_url: None,
                slot: module_slot.clone(),
            },
            PageModuleLoader {
                slot: module_slot.clone(),
                source_bytes_limit: limits.source_bytes,
            },
        );
        let context =
            Context::full(&runtime).map_err(|error| RuntimeError::Engine(error.to_string()))?;
        let cancellation = Cancellation::default();
        let deadline = Rc::new(Cell::new(None::<Instant>));
        let interrupt_cancel = cancellation.clone();
        let interrupt_deadline = deadline.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || {
            interrupt_cancel.is_cancelled()
                || interrupt_deadline
                    .get()
                    .is_some_and(|end| Instant::now() >= end)
        })));
        Ok(Self {
            engine: Some(Engine {
                run_timer: None,
                context,
                runtime,
            }),
            dom: None,
            module_slot,
            limits,
            active_memory_limit: Cell::new(limits.memory_bytes),
            cancellation,
            deadline,
            metrics: RefCell::new(ScriptExecutionMetrics::default()),
            seen_script_hashes: RefCell::new(std::collections::BTreeSet::new()),
            script_hash_order: RefCell::new(VecDeque::new()),
        })
    }

    /// Create a page runtime attached to a Rust-owned `DocumentTree`.
    pub fn with_document(limits: Limits, tree: DocumentTree) -> Result<Self, RuntimeError> {
        let mut page = Self::new(limits)?;
        let dom_state = Rc::new(RefCell::new(DomState::new(tree)));
        *page.module_slot.borrow_mut() = Some(dom_state.clone());
        let engine = page.engine.as_mut().ok_or(RuntimeError::Closed)?;
        engine.run_timer = Some(engine.context.with(|ctx| {
            install_dom_bindings(&ctx, dom_state.clone(), limits.source_bytes)
                .catch(&ctx)
                .map_err(|err| RuntimeError::Engine(err.to_string()))?;
            let globals = ctx.globals();
            let run: Function = globals
                .get("__agentBrowserRunTimer")
                .catch(&ctx)
                .map_err(|err| RuntimeError::Engine(err.to_string()))?;
            globals
                .remove("__agentBrowserRunTimer")
                .catch(&ctx)
                .map_err(|err| RuntimeError::Engine(err.to_string()))?;
            Ok::<_, RuntimeError>(Persistent::save(&ctx, run))
        })?);
        page.dom = Some(dom_state);
        Ok(page)
    }

    /// Attach a trusted signer. The provider owns consent and user verification;
    /// web content cannot replace the provider or enable verification itself.
    pub fn set_passkey_provider(
        &mut self,
        provider: Rc<dyn agent_browser_net::authenticator::PasskeyProvider>,
    ) -> Result<(), RuntimeError> {
        self.with_dom_mut(|dom| dom.authenticator = Some(provider))
    }

    /// Parse an HTML document and create a page runtime attached to its `DocumentTree`.
    pub fn from_html(
        limits: Limits,
        html: &str,
        url: &str,
        dom_limits: Option<DocumentLimits>,
    ) -> Result<Self, RuntimeError> {
        let tree = parse_html_document(html, url, dom_limits)?;
        Self::with_document(limits, tree)
    }

    /// Parse an HTML document, attach DOM bindings, apply `<meta http-equiv="Content-Security-Policy">`
    /// and `<script type="importmap">`, execute connected classic and module `<script>` elements
    /// in parser order (with deferred scripts last), and dispatch `DOMContentLoaded` and `load`.
    pub fn load_html(
        limits: Limits,
        html: &str,
        url: &str,
        dom_limits: Option<DocumentLimits>,
        timeout: Duration,
    ) -> Result<Self, RuntimeError> {
        Self::load_html_with_setup(limits, html, url, dom_limits, timeout, |_| Ok(()))
    }

    pub fn load_html_with_setup(
        limits: Limits,
        html: &str,
        url: &str,
        dom_limits: Option<DocumentLimits>,
        timeout: Duration,
        setup: impl FnOnce(&mut Self) -> Result<(), RuntimeError>,
    ) -> Result<Self, RuntimeError> {
        Self::load_document_with_setup(limits, html, url, "text/html", dom_limits, timeout, setup)
    }

    /// Load decoded HTML or XML with the same stylesheet, script and lifecycle handling.
    pub fn load_document_with_setup(
        limits: Limits,
        markup: &str,
        url: &str,
        content_type: &str,
        dom_limits: Option<DocumentLimits>,
        timeout: Duration,
        setup: impl FnOnce(&mut Self) -> Result<(), RuntimeError>,
    ) -> Result<Self, RuntimeError> {
        let mut ids = Vec::new();
        let tree = if content_type == "text/html" {
            agent_browser_dom::html::parse_html_document_with_policy_steps(
                markup, url, dom_limits, &mut ids,
            )?
        } else {
            let mut tree = agent_browser_dom::parse_xml_document(markup, url, dom_limits)?;
            tree.content_type = content_type.to_owned().into();
            let mut stack = vec![tree.root()];
            while let Some(id) = stack.pop() {
                let node = tree.get(id)?;
                if node.tag_name == "script"
                    && matches!(
                        node.namespace_uri.as_deref(),
                        Some(agent_browser_dom::HTML_NAMESPACE | agent_browser_dom::SVG_NAMESPACE)
                    )
                {
                    ids.push(id);
                }
                stack.extend(node.children.iter().rev().copied());
            }
            tree
        };
        let parsed_revision = tree.revision();
        let mut page = Self::with_document(limits, tree)?;
        let source_url = page.with_tree(|tree| tree.url().map(str::to_owned))??;
        setup(&mut page)?;
        let stylesheet_events =
            page.with_dom_mut(|dom| dom.load_linked_stylesheets(limits.source_bytes, timeout))??;

        // Collect scripts in document tree order
        #[derive(Debug)]
        enum ScriptItem {
            ImportMap(NodeId, String, Option<String>),
            Classic {
                node_id: NodeId,
                src: Option<String>,
                nonce: Option<String>,
                credentials: agent_browser_net::FetchCredentials,
                code: String,
            },
            Module {
                node_id: NodeId,
                src: Option<String>,
                nonce: Option<String>,
                credentials: agent_browser_net::FetchCredentials,
                code: String,
            },
        }

        let (scripts, mut pending_body, mut policies) = page.with_dom_mut(|dom| {
            let mut policies = VecDeque::new();
            let tree = &mut dom.tree;
            let mut sync_list = Vec::new();
            let mut defer_list = Vec::new();
            let body = tree.body().ok().flatten().filter(|&id| {
                tree.get(id).is_ok_and(|node| {
                    node.attributes
                        .iter()
                        .any(|(name, _)| name.starts_with("on"))
                })
            });
            let mut body_at = None;
            let setup_changed_tree = tree.revision() != parsed_revision;
            for id in ids {
                if setup_changed_tree && !tree.is_connected(id) {
                    continue;
                }
                if body_at.is_none() && body.is_some_and(|body| tree.contains(body, id)) {
                    body_at = Some(sync_list.len());
                }
                if let Ok(node) = tree.get(id) {
                    if node.tag_name == "meta" {
                        if let Some(content) = node.get_attribute("content") {
                            policies.push_back((sync_list.len(), content.to_owned()));
                        }
                        continue;
                    }
                    let attr = |name| {
                        node.attribute_index_ns(None, name)
                            .map(|i| node.attributes[i].1.as_str())
                    };
                    let src = node.script_src();
                    let code = tree.child_text_content(id).unwrap_or_default();
                    if src.is_none() && code.is_empty() {
                        dom.unstarted_scripts.insert(id);
                        continue;
                    }
                    let Some(kind) = script_kind(node) else {
                        continue;
                    };
                    let skip = kind == ScriptKind::Classic && skip_classic_script(node);
                    if !skip && kind != ScriptKind::SpeculationRules {
                        let nonce = attr("nonce").map(str::to_owned);
                        let credentials = dom_bridge::script_credentials(attr("crossorigin"));
                        let is_deferred =
                            src.is_some() && (attr("defer").is_some() || attr("async").is_some());
                        let src = src.map(str::to_owned);
                        if kind == ScriptKind::ImportMap {
                            sync_list.push(ScriptItem::ImportMap(id, code, nonce));
                        } else if kind == ScriptKind::Module {
                            defer_list.push(ScriptItem::Module {
                                node_id: id,
                                src,
                                nonce,
                                credentials,
                                code,
                            });
                        } else {
                            let item = ScriptItem::Classic {
                                node_id: id,
                                src,
                                nonce,
                                credentials,
                                code,
                            };
                            if is_deferred {
                                defer_list.push(item);
                            } else {
                                sync_list.push(item);
                            }
                        }
                    }
                    tree.set_force_async(id, false)
                        .expect("script is in the document tree");
                }
            }
            let pending_body = body.map(|id| (body_at.unwrap_or(sync_list.len()), id));
            sync_list.extend(defer_list);
            (sync_list, pending_body, policies)
        })?;

        // Classic and deferred scripts run in different orders. Bind each debug
        // filename to its parser position before running the scripts.
        page.with_dom_mut(|dom| {
            for (i, item) in scripts.iter().enumerate() {
                let node_id = match item {
                    ScriptItem::Classic {
                        node_id, src: None, ..
                    }
                    | ScriptItem::Module {
                        node_id, src: None, ..
                    } => *node_id,
                    _ => continue,
                };
                if let Some(position) = dom.tree.script_position(node_id) {
                    dom.inline_script_positions.push((i + 1, position));
                }
            }
        })?;
        let is_live_socket = page.with_dom(|dom| dom.live_socket_enabled)?;
        let script_budget_start = std::time::Instant::now();
        if is_live_socket {
            if page.limits.memory_bytes >= 48 * 1024 * 1024
                && let Some(ref eng) = page.engine
            {
                let load_cap = page.limits.memory_bytes / 2;
                page.active_memory_limit.set(load_cap);
                eng.runtime.set_memory_limit(load_cap);
            }
            let _ = page.with_dom_mut(|dom| {
                dom.live_load_deadline = Some(script_budget_start + timeout);
            });
            let _ = page.evaluate(
                "if (typeof globalThis.__captureSsrState === 'function') globalThis.__captureSsrState();",
                "capture_ssr.js",
                Duration::from_millis(100).min(timeout),
            );
        }
        let install_body_handlers = |page: &mut Self, body: NodeId| {
            page.evaluate(
                &format!("__agentBrowserInstallBodyHandlers({})", body.0),
                "body-handlers.js",
                timeout,
            )
        };
        for (idx, item) in scripts.into_iter().enumerate() {
            while policies.front().is_some_and(|(at, _)| *at <= idx) {
                let (_, value) = policies.pop_front().unwrap();
                page.update_csp(|csp| csp.add_policy(&value))?;
            }
            if let Some((_, body)) = pending_body.take_if(|(at, _)| *at == idx) {
                install_body_handlers(&mut page, body)?;
            }
            if is_live_socket {
                if script_budget_start.elapsed() >= timeout {
                    break;
                }
                if page
                    .js_memory_used_bytes()
                    .is_some_and(|u| u >= page.limits.memory_bytes / 2)
                {
                    break;
                }
                let has_pending_nav = page
                    .evaluate_to_string(
                        "String(Boolean(globalThis.__pendingPageNavigation && globalThis.__pendingPageNavigation.url))",
                        "check-loc.js",
                        Duration::from_millis(1000),
                    )
                    .unwrap_or_default();
                if has_pending_nav == "true" {
                    break;
                }
            }
            match item {
                ScriptItem::ImportMap(node_id, json_text, nonce) => {
                    if !page.with_dom_mut(|dom| {
                        dom.check_inline_script(
                            dom.tree.root(),
                            node_id,
                            nonce.as_deref(),
                            &json_text,
                        )
                    })?? {
                        continue;
                    }
                    if let Err(err) = page.parse_and_register_import_map(&json_text)
                        && !is_live_socket
                    {
                        return Err(err);
                    }
                }
                ScriptItem::Classic {
                    node_id,
                    src,
                    nonce,
                    credentials,
                    code,
                } => {
                    if let Some(src_spec) = src {
                        if is_live_socket && is_non_essential_tracker_script(&src_spec) {
                            let _ = page.dispatch_event(
                                EventTargetId::Node(node_id),
                                "load",
                                false,
                                false,
                                Duration::from_millis(50),
                            );
                            continue;
                        }
                        if is_live_socket && script_budget_start.elapsed() >= timeout {
                            continue;
                        }
                        match page.resolve_and_load_script(
                            node_id,
                            &src_spec,
                            nonce.as_deref(),
                            None,
                        ) {
                            Ok(Some((resolved_href, ext_code, muted))) => {
                                let eval_timeout = if is_live_socket {
                                    timeout.saturating_sub(script_budget_start.elapsed())
                                } else {
                                    timeout
                                };
                                if is_live_socket && eval_timeout.is_zero() {
                                    break;
                                }
                                if let Err(err) = page.evaluate_with_reporting(
                                    &ext_code,
                                    &resolved_href,
                                    eval_timeout,
                                    match muted {
                                        Some(true) => ScriptErrors::Muted,
                                        Some(false) => ScriptErrors::Report,
                                        None => ScriptErrors::ExternalClassic(&resolved_href),
                                    },
                                    Some((node_id, &(credentials, nonce))),
                                ) && !is_live_socket
                                {
                                    return Err(err);
                                }
                                let load_evt_timeout = if is_live_socket {
                                    timeout.saturating_sub(script_budget_start.elapsed())
                                } else {
                                    timeout
                                };
                                let _ = page.dispatch_event(
                                    EventTargetId::Node(node_id),
                                    "load",
                                    false,
                                    false,
                                    load_evt_timeout,
                                );
                            }
                            Ok(None) => unreachable!("classic scripts are never skipped"),
                            Err(RuntimeError::Net(err))
                                if !matches!(err, NetError::ResourceLimit(_)) =>
                            {
                                page.dispatch_event(
                                    EventTargetId::Node(node_id),
                                    "error",
                                    false,
                                    false,
                                    timeout,
                                )?;
                            }
                            Err(err) => return Err(err),
                        }
                    } else if !code.trim().is_empty() {
                        if is_live_socket {
                            if idx > 0 && script_budget_start.elapsed() >= timeout {
                                break;
                            }
                            if code.contains("!(function(h,_name,a,H,v)")
                                || code.contains("getadmiral.com")
                                || code.contains("Disable Your Adblocker")
                                || code.contains("html-load.com")
                            {
                                continue;
                            }
                        }
                        let allowed = page.with_dom_mut(|dom| {
                            dom.check_inline_script(
                                dom.tree.root(),
                                node_id,
                                nonce.as_deref(),
                                &code,
                            )
                        })??;
                        if !allowed {
                            continue;
                        }
                        let filename = format!("{source_url}#inline-script-{}", idx + 1);
                        let eval_timeout = if is_live_socket {
                            timeout.saturating_sub(script_budget_start.elapsed())
                        } else {
                            timeout
                        };
                        if !is_live_socket {
                            let set_src_js =
                                format!("globalThis.__currentInlineScriptSource = {:?};", code);
                            let _ = page.evaluate(
                                &set_src_js,
                                "set-inline-src.js",
                                Duration::from_millis(100),
                            );
                        }
                        let eval_res = page.evaluate_with_reporting(
                            &code,
                            &filename,
                            eval_timeout,
                            ScriptErrors::Report,
                            Some((node_id, &(credentials, nonce))),
                        );
                        if !is_live_socket {
                            let _ = page.evaluate(
                                "globalThis.__currentInlineScriptSource = null;",
                                "clear-inline-src.js",
                                Duration::from_millis(100),
                            );
                        }
                        if let Err(err) = eval_res
                            && !is_live_socket
                        {
                            return Err(err);
                        }
                    }
                }
                ScriptItem::Module {
                    node_id,
                    src,
                    nonce,
                    credentials,
                    code,
                } => {
                    if let Some(src_spec) = src {
                        if is_live_socket
                            && (is_non_essential_tracker_script(&src_spec)
                                || script_budget_start.elapsed() >= timeout)
                        {
                            continue;
                        }
                        match page.resolve_and_load_script(
                            node_id,
                            &src_spec,
                            nonce.as_deref(),
                            Some(credentials),
                        ) {
                            Ok(script) => {
                                let eval_timeout = if is_live_socket {
                                    timeout.saturating_sub(script_budget_start.elapsed())
                                } else {
                                    timeout
                                };
                                if is_live_socket && eval_timeout.is_zero() {
                                    break;
                                }
                                let fetched = if let Some((href, source, _)) = script {
                                    match page.evaluate_module_with_reporting(
                                        &source,
                                        &href,
                                        eval_timeout,
                                        Some((credentials, nonce)),
                                    ) {
                                        Ok(fetched) => fetched,
                                        Err(err) if !is_live_socket => return Err(err),
                                        Err(_) => continue,
                                    }
                                } else {
                                    true // An already evaluated module still fires load.
                                };
                                let load_evt_timeout = if is_live_socket {
                                    timeout.saturating_sub(script_budget_start.elapsed())
                                } else {
                                    timeout
                                };
                                let _ = page.dispatch_event(
                                    EventTargetId::Node(node_id),
                                    if fetched { "load" } else { "error" },
                                    false,
                                    false,
                                    load_evt_timeout,
                                );
                            }
                            Err(RuntimeError::Net(err))
                                if !matches!(err, NetError::ResourceLimit(_)) =>
                            {
                                page.dispatch_event(
                                    EventTargetId::Node(node_id),
                                    "error",
                                    false,
                                    false,
                                    timeout,
                                )?;
                            }
                            Err(err) => return Err(err),
                        }
                    } else if !code.trim().is_empty() {
                        if is_live_socket && script_budget_start.elapsed() >= timeout {
                            break;
                        }
                        let allowed = page.with_dom_mut(|dom| {
                            dom.check_inline_script(
                                dom.tree.root(),
                                node_id,
                                nonce.as_deref(),
                                &code,
                            )
                        })??;
                        if !allowed {
                            continue;
                        }
                        let mod_url = format!("<inline-module-{}>", idx + 1);
                        page.with_dom_mut(|dom| -> Result<(), DomError> {
                            dom.module_bases
                                .insert(mod_url.clone(), dom.document_base()?.into_owned());
                            Ok(())
                        })??;
                        let eval_timeout = if is_live_socket {
                            timeout.saturating_sub(script_budget_start.elapsed())
                        } else {
                            timeout
                        };
                        match page.evaluate_module_with_reporting(
                            &code,
                            &mod_url,
                            eval_timeout,
                            Some((credentials, nonce)),
                        ) {
                            Ok(false) => {
                                page.dispatch_event(
                                    EventTargetId::Node(node_id),
                                    "error",
                                    false,
                                    false,
                                    timeout,
                                )?;
                            }
                            Err(err) if !is_live_socket => return Err(err),
                            _ => {}
                        }
                    }
                }
            }
        }
        if is_live_socket {
            let _ = page.with_dom_mut(|dom| {
                dom.live_load_deadline = Some(std::time::Instant::now() + timeout);
            });
        }

        // Live script budgets may stop execution, but the document was still parsed.
        for (_, value) in policies {
            page.update_csp(|csp| csp.add_policy(&value))?;
        }

        if let Some((_, body)) = pending_body {
            install_body_handlers(&mut page, body)?;
        }

        let _ = page.evaluate(
            "if (typeof globalThis.__hydrateFaceplateElements === 'function') globalThis.__hydrateFaceplateElements(); if (typeof globalThis.__loadAllConnectedIframes === 'function') globalThis.__loadAllConnectedIframes();",
            "load_iframes.js",
            Duration::from_millis(300).min(timeout),
        );
        for (id, loaded) in stylesheet_events {
            let _ = page.dispatch_event(
                EventTargetId::Node(id),
                if loaded { "load" } else { "error" },
                false,
                false,
                timeout,
            );
        }
        let doc_root = page.with_tree(|tree| tree.root())?;
        if let Err(err) = page.dispatch_event(
            EventTargetId::Node(doc_root),
            "DOMContentLoaded",
            true,
            false,
            timeout,
        ) && !is_live_socket
        {
            return Err(err);
        }
        if page.with_dom_mut(|dom| {
            dom.load_waiting_for_scripts = !dom.pending_scripts.is_empty();
            !dom.load_waiting_for_scripts
        })? && let Err(err) =
            page.dispatch_event(EventTargetId::Window, "load", false, false, timeout)
            && !is_live_socket
        {
            return Err(err);
        }
        let _ = page.advance_timers(Duration::from_millis(50), timeout);
        if is_live_socket {
            if let Some(ref eng) = page.engine {
                page.active_memory_limit.set(page.limits.memory_bytes);
                eng.runtime.set_memory_limit(page.limits.memory_bytes);
                eng.runtime.run_gc();
            }
            let _ = page.with_dom_mut(|dom| {
                dom.live_load_deadline = None;
            });
        }
        let _ = page.evaluate(
            r#"globalThis.__initialPageLoadDone = true;
            try { delete document.readyState; } catch (_) {}
            try { Object.defineProperty(document, 'readyState', { get() { return 'complete'; }, configurable: true }); } catch (_) {}
            try { Object.defineProperty(Document.prototype, 'readyState', { get() { return 'complete'; }, configurable: true }); } catch (_) {}
            if (typeof globalThis.__hydrateFaceplateElements === 'function') globalThis.__hydrateFaceplateElements();
            if (typeof globalThis.__restoreSsrStateIfWiped === 'function') globalThis.__restoreSsrStateIfWiped();
            if (globalThis.__pendingPageNavigation && /^https?:\/\/([a-z0-9-]+\.)?reddit\.com\/login/i.test(String((globalThis.location && globalThis.location.href) || '')) && String(globalThis.__pendingPageNavigation.method || 'GET').toUpperCase() === 'GET') {
                globalThis.__pendingPageNavigation = null;
            }"#,
            "hydrate_faceplate.js",
            Duration::from_millis(200).min(timeout),
        );
        // Keep the same tree for this runtime's lifetime. Page scripts may
        // replace server-rendered controls; reparsing here would invalidate
        // their retained node wrappers and silently discard client state.
        if page.is_closed() {
            return Err(RuntimeError::Closed);
        }
        Ok(page)
    }

    pub fn cancellation(&self) -> Cancellation {
        self.cancellation.clone()
    }

    pub fn is_closed(&self) -> bool {
        self.engine.is_none()
    }

    fn invalidate_range_text(&self) {
        if let (Some(dom), Some(engine)) = (&self.dom, &self.engine)
            && let Some(check) = dom.borrow_mut().range_text_check.take()
        {
            engine.context.with(|ctx| {
                // This private object has a writable own data property and belongs to this context.
                check.restore(&ctx).unwrap().set("length", -1).unwrap();
            });
        }
    }

    pub fn close_document(&mut self) {
        self.invalidate_range_text();
        if let Some(ref dom) = self.dom {
            dom.borrow_mut().close();
        }
    }

    /// Idempotently release page state, DOM handles, event listeners, modules, timers, and all queued jobs.
    pub fn close(&mut self) {
        if let Some(ref dom) = self.dom {
            dom.borrow_mut().close();
        }
        *self.module_slot.borrow_mut() = None;
        self.dom = None;
        self.engine.take();
        self.deadline.set(None);
    }

    fn with_dom<R>(&self, f: impl FnOnce(&DomState) -> R) -> Result<R, RuntimeError> {
        let dom = self.dom.as_ref().ok_or(RuntimeError::Closed)?;
        let borrow = dom.borrow();
        if borrow.is_closed() {
            return Err(RuntimeError::Closed);
        }
        Ok(f(&borrow))
    }

    fn with_dom_mut<R>(&mut self, f: impl FnOnce(&mut DomState) -> R) -> Result<R, RuntimeError> {
        let dom = self.dom.as_ref().ok_or(RuntimeError::Closed)?;
        let mut borrow = dom.borrow_mut();
        if borrow.is_closed() {
            return Err(RuntimeError::Closed);
        }
        Ok(f(&mut borrow))
    }

    pub fn with_audio_hub<R>(
        &self,
        f: impl FnOnce(&ParticipantAudioHub) -> R,
    ) -> Result<R, RuntimeError> {
        self.with_dom(|dom| f(&dom.audio_hub))
    }

    pub fn with_audio_hub_mut<R>(
        &mut self,
        f: impl FnOnce(&mut ParticipantAudioHub) -> R,
    ) -> Result<R, RuntimeError> {
        self.with_dom_mut(|dom| f(&mut dom.audio_hub))
    }

    pub fn with_tree<R>(&self, f: impl FnOnce(&DocumentTree) -> R) -> Result<R, RuntimeError> {
        self.with_dom(|dom| f(&dom.tree))
    }

    /// Read a layout cached by DOM revision and viewport without changing the
    /// page's JavaScript viewport. Rendering transforms must use a cloned layout.
    pub fn with_layout<R>(
        &self,
        width: f32,
        height: f32,
        f: impl FnOnce(&DocumentTree, &LayoutTree) -> R,
    ) -> Result<R, RuntimeError> {
        let dom = self.dom.as_ref().ok_or(RuntimeError::Closed)?;
        let mut dom = dom.borrow_mut();
        if dom.is_closed() {
            return Err(RuntimeError::Closed);
        }
        dom.layout_for_viewport(width, height);
        let layout = &dom.cached_layout.as_ref().unwrap().3;
        Ok(f(&dom.tree, layout))
    }

    pub fn with_tree_mut<R>(
        &mut self,
        f: impl FnOnce(&mut DocumentTree) -> R,
    ) -> Result<R, RuntimeError> {
        self.invalidate_range_text();
        self.with_dom_mut(|dom| f(&mut dom.tree))
    }

    pub fn set_live_socket_enabled(&mut self, enabled: bool) -> Result<(), RuntimeError> {
        self.with_dom_mut(|dom| {
            dom.live_socket_enabled = enabled;
            if enabled {
                dom.network_policy.block_private_hosts = false;
                dom.network_policy.require_secure_subresources_on_https = false;
            }
        })
    }

    pub fn set_csp_header(&mut self, header_value: &str) -> Result<(), RuntimeError> {
        self.update_csp(|csp| csp.add_policy_header(header_value))
    }

    fn update_csp(
        &mut self,
        update: impl FnOnce(&mut ContentSecurityPolicy),
    ) -> Result<(), RuntimeError> {
        let blocked = self.with_dom_mut(|dom| {
            let was_allowed = dom.csp.allows_eval();
            update(&mut dom.csp);
            was_allowed && !dom.csp.allows_eval()
        })?;
        if blocked {
            let state = self.dom.as_ref().ok_or(RuntimeError::Closed)?.clone();
            self.engine
                .as_ref()
                .ok_or(RuntimeError::Closed)?
                .context
                .with(|ctx| {
                    dom_bridge::block_eval(&ctx, state)
                        .catch(&ctx)
                        .map_err(|error| RuntimeError::JavaScript(error.to_string()))
                })?;
        }
        Ok(())
    }

    pub fn set_cookie_jar(&mut self, jar: CookieJar) -> Result<(), RuntimeError> {
        self.with_dom_mut(|dom| {
            dom.cookies = jar;
        })
    }

    pub fn cookie_jar(&self) -> Result<CookieJar, RuntimeError> {
        self.with_dom(|dom| dom.cookies.clone())
    }

    #[allow(
        clippy::type_complexity,
        reason = "Return the existing local/session storage maps without a wrapper"
    )]
    pub fn export_web_storage(
        &self,
    ) -> Result<
        (
            std::collections::BTreeMap<String, String>,
            std::collections::BTreeMap<String, String>,
        ),
        RuntimeError,
    > {
        self.with_dom(|dom| (dom.local_storage.clone(), dom.session_storage.clone()))
    }

    pub fn import_web_storage(
        &mut self,
        local: std::collections::BTreeMap<String, String>,
        session: std::collections::BTreeMap<String, String>,
    ) -> Result<(), RuntimeError> {
        self.with_dom_mut(|dom| {
            dom.local_storage = local;
            dom.session_storage = session;
        })
    }

    pub fn set_cookie_from_header(&mut self, set_cookie_header: &str) -> Result<(), RuntimeError> {
        self.with_dom_mut(|dom| -> Result<(), NetError> {
            let doc_url = dom.document_parsed_url()?;
            let now = dom.now_ms;
            dom.cookies
                .set_from_header(&doc_url, set_cookie_header, now)
        })?
        .map_err(RuntimeError::from)
    }

    pub fn register_module(&mut self, url: &str, source: &str) -> Result<(), RuntimeError> {
        if source.len() > self.limits.source_bytes {
            return Err(RuntimeError::SourceTooLarge);
        }
        self.with_dom_mut(|dom| -> Result<(), NetError> {
            let doc_url = dom.document_parsed_url()?;
            let resolved = doc_url.resolve(url)?;
            dom.modules.insert(resolved.href(), source.to_owned());
            Ok(())
        })?
        .map_err(RuntimeError::from)
    }

    pub fn register_import_map_entry(
        &mut self,
        specifier: &str,
        target_url: &str,
    ) -> Result<(), RuntimeError> {
        self.with_dom_mut(|dom| -> Result<(), DomError> {
            let base = dom.document_base()?.into_owned();
            dom.add_import_entry(&base, None, specifier, Some(target_url));
            Ok(())
        })??;
        Ok(())
    }

    /// First offline fetch or module load for which no resource was registered.
    pub fn first_missing_offline_resource(&self) -> Result<Option<String>, RuntimeError> {
        self.with_dom(|dom| dom.first_missing_offline_resource.clone())
    }

    pub fn register_virtual_response(
        &mut self,
        url: &str,
        status: u16,
        body: impl AsRef<[u8]>,
    ) -> Result<(), RuntimeError> {
        self.register_virtual_response_with_headers(url, status, Vec::new(), body)
    }

    pub fn register_virtual_response_with_headers(
        &mut self,
        url: &str,
        status: u16,
        headers: Vec<(String, String)>,
        body: impl AsRef<[u8]>,
    ) -> Result<(), RuntimeError> {
        self.with_dom_mut(|dom| -> Result<(), NetError> {
            let doc_url = dom.document_parsed_url()?;
            let resolved = doc_url.resolve(url)?;
            dom.virtual_responses.insert(
                resolved.href(),
                VirtualResponse {
                    status,
                    headers,
                    body: body.as_ref().to_vec(),
                },
            );
            Ok(())
        })?
        .map_err(RuntimeError::from)
    }

    #[allow(
        clippy::type_complexity,
        reason = "QuickJS decodes the JavaScript scope/key/target tuples directly"
    )]
    fn parse_and_register_import_map(&mut self, json_text: &str) -> Result<(), RuntimeError> {
        let engine = self.engine.as_ref().ok_or(RuntimeError::Closed)?;
        let entries: Vec<rquickjs::prelude::List<(Option<String>, String, Option<String>)>> = engine.context.with(|ctx| {
            let parse_fn: Function = ctx
                .eval(
                    r#"(raw) => {
                        const obj = JSON.parse(raw);
                        const entries = [];
                        const record = value => value !== null && typeof value === 'object' && !Array.isArray(value);
                        if (!record(obj)) return [];
                        function add(scope, map) {
                            if (!record(map)) return false;
                            for (const [key, value] of Object.entries(map))
                                entries.push([scope, key, typeof value === 'string' ? value : null]);
                            return true;
                        }
                        if (Object.hasOwn(obj, 'imports') && !add(null, obj.imports)) return [];
                        if (Object.hasOwn(obj, 'scopes')) {
                            if (!record(obj.scopes)) return [];
                            for (const [scope, map] of Object.entries(obj.scopes))
                                if (!add(scope, map)) return [];
                        }
                        return entries;
                    }"#,
                )
                .catch(&ctx)
                .map_err(|e| RuntimeError::JavaScript(e.to_string()))?;
            parse_fn
                .call((json_text,))
                .catch(&ctx)
                .map_err(|e| RuntimeError::JavaScript(e.to_string()))
        })?;
        self.with_dom_mut(|dom| -> Result<(), DomError> {
            let base = dom.document_base()?.into_owned();
            for rquickjs::prelude::List((scope, key, target)) in entries {
                dom.add_import_entry(&base, scope.as_deref(), &key, target.as_deref());
            }
            Ok(())
        })??;
        Ok(())
    }

    fn resolve_and_load_script(
        &mut self,
        node_id: NodeId,
        specifier: &str,
        nonce: Option<&str>,
        credentials: Option<agent_browser_net::FetchCredentials>,
    ) -> Result<Option<(String, String, Option<bool>)>, RuntimeError> {
        let module = credentials.is_some();
        let limit = self.limits.source_bytes;
        self.with_dom_mut(|dom| {
            let doc_url = dom.document_parsed_url()?;
            let base = dom
                .document_base()
                .map_err(|e| NetError::InvalidUrl(e.to_string()))?;
            let url = ada_url::Url::parse(specifier, Some(&base))
                .map_err(|e| NetError::InvalidUrl(e.to_string()))?;
            let timeout = || {
                dom.live_load_deadline
                    .map(|d| {
                        d.saturating_duration_since(Instant::now())
                            .min(Duration::from_millis(500))
                    })
                    .unwrap_or(Duration::from_millis(500))
            };
            if !module
                && !dom.virtual_responses.is_empty()
                && matches!(url.protocol(), "http:" | "https:")
                && dom
                    .virtual_responses
                    .contains_key(url.href().split('#').next().unwrap())
            {
                let loaded = dom.fetch_registered_classic(
                    node_id,
                    doc_url,
                    url.href().to_owned(),
                    limit,
                    timeout(),
                )?;
                return Ok(Some((loaded.url, loaded.code, Some(loaded.muted))));
            }
            let resolved = ParsedUrl::parse(url.href())?;
            if !matches!(resolved.scheme.as_str(), "blob" | "data") {
                dom.network_policy.check_subresource(&doc_url, &resolved)?;
            }
            dom.csp.allows_script_url(&doc_url, &resolved, nonce)?;
            let href = url.href().to_owned();
            if module && dom.evaluated_modules.contains(&href) {
                return Ok(None);
            }
            if resolved.scheme == "data" {
                let source = data_script_source(&href, module, limit, None, encoding_rs::UTF_8)?;
                return Ok(Some((href, source, None)));
            }
            if resolved.scheme == "blob" {
                let code = if module {
                    dom.blob_module_source(&href, limit)?
                } else {
                    dom.script_source(&href).ok_or_else(|| {
                        NetError::InvalidUrl("Revoked or unknown Blob script URL".into())
                    })?
                };
                return Ok(Some((href, code, None)));
            }
            if let Some(credentials) = credentials {
                let code =
                    dom.fetch_http_module(&href, nonce, credentials, limit, timeout(), false)?;
                return Ok(Some((href, code, None)));
            }
            if let Some(code) = dom.script_source(&href) {
                return Ok(Some((href, code, None)));
            }
            if dom.live_socket_enabled {
                if let Ok(cache) = live_script_cache().lock()
                    && let Some((cached, crossed_origin)) = cache.get(&href).cloned()
                {
                    dom.remember_script(href.clone(), cached.clone(), crossed_origin);
                    return Ok(Some((href, cached, None)));
                }
                if dom
                    .live_load_deadline
                    .is_some_and(|dl| std::time::Instant::now() >= dl)
                {
                    return Err(NetError::InvalidUrl(format!(
                        "Failed to load module script: {href} (live load deadline exceeded)"
                    )));
                }
                let script_timeout = dom
                    .live_load_deadline
                    .map(|dl| {
                        dl.saturating_duration_since(std::time::Instant::now())
                            .min(Duration::from_millis(500))
                    })
                    .unwrap_or(Duration::from_millis(500));
                let client = agent_browser_net::HttpClient::new_local_dev();
                let mut transport = agent_browser_net::LiveSocketTransport::new(script_timeout);
                let headers = vec![
                    ("Accept".to_owned(), "*/*".to_owned()),
                    ("Referer".to_owned(), doc_url.href()),
                ];
                if let Ok(resp) = client.fetch(
                    &mut transport,
                    &mut dom.cookies,
                    "GET",
                    &href,
                    headers,
                    None,
                    0,
                ) && (200..300).contains(&resp.status)
                {
                    let crossed_origin = resp.redirected_across_origins();
                    let body = resp.body_text();
                    if let Ok(mut cache) = live_script_cache().lock() {
                        cache.insert(href.clone(), body.clone(), crossed_origin);
                    }
                    dom.remember_script(href.clone(), body.clone(), crossed_origin);
                    return Ok(Some((href, body, None)));
                }
            }
            if !dom.live_socket_enabled {
                dom.first_missing_offline_resource
                    .get_or_insert_with(|| href.clone());
            }
            Err(NetError::InvalidUrl(format!(
                "External script not found: {href}"
            )))
        })?
        .map_err(RuntimeError::from)
    }

    pub fn layout_tree(&self) -> Result<LayoutTree, RuntimeError> {
        self.with_layout(1280.0, 720.0, |_, layout| layout.clone())
    }

    pub fn snapshot(&self) -> Result<PageSnapshot, RuntimeError> {
        self.with_layout(1280.0, 720.0, PageSnapshot::build)
    }

    pub fn extract_visible_text(&self) -> Result<String, RuntimeError> {
        self.with_layout(1280.0, 720.0, extract_visible_text)
    }

    pub fn extract_markdown(&self) -> Result<String, RuntimeError> {
        self.with_layout(1280.0, 720.0, extract_markdown)
    }

    pub fn resolve_locator(
        &self,
        locator: &agent_browser_layout::TargetLocator,
    ) -> Result<Vec<NodeId>, RuntimeError> {
        self.with_tree(|tree| {
            let layout = LayoutTree::compute(tree, 1280.0, 720.0);
            agent_browser_layout::resolve_target_locator(tree, &layout, locator)
                .map_err(RuntimeError::JavaScript)
        })?
    }

    pub fn extract_tables(
        &self,
    ) -> Result<Vec<agent_browser_layout::ExtractedTable>, RuntimeError> {
        self.with_tree(|tree| {
            let layout = LayoutTree::compute(tree, 1280.0, 720.0);
            agent_browser_layout::extract_tables(tree, &layout)
        })
    }

    pub fn query_selector(&self, selector: &str) -> Result<Option<NodeId>, RuntimeError> {
        self.with_tree(|tree| DocumentQueries::query_selector(tree, tree.root(), selector))?
            .map_err(RuntimeError::from)
    }

    pub fn query_selector_all(&self, selector: &str) -> Result<Vec<NodeId>, RuntimeError> {
        self.with_tree(|tree| DocumentQueries::query_selector_all(tree, tree.root(), selector))?
            .map_err(RuntimeError::from)
    }

    pub fn get_element_by_id(&self, id: &str) -> Result<Option<NodeId>, RuntimeError> {
        self.with_tree(|tree| DocumentQueries::get_element_by_id(tree, tree.root(), id))?
            .map_err(RuntimeError::from)
    }

    fn maybe_close_on_stop(&mut self, error: &RuntimeError) {
        let is_live = self
            .dom
            .as_ref()
            .is_some_and(|d| d.borrow().live_socket_enabled);
        if !is_live || !matches!(error, RuntimeError::TimedOut) {
            self.close();
        }
    }

    /// Execute a classic script, drain Promise jobs, and stringify its completion value.
    pub fn evaluate_to_string(
        &mut self,
        source: &str,
        filename: &str,
        timeout: Duration,
    ) -> Result<String, RuntimeError> {
        self.evaluate_result(source, filename, timeout, None)
    }

    /// Evaluate a host-supplied script and pass its completion value to a
    /// JavaScript handler before draining Promise jobs. Both scripts enter the
    /// engine directly, without calling the page's global `eval` function.
    pub fn evaluate_with_handler(
        &mut self,
        source: &str,
        filename: &str,
        timeout: Duration,
        handler: &str,
    ) -> Result<(), RuntimeError> {
        self.evaluate_result(source, filename, timeout, Some(handler))
            .map(|_| ())
    }

    fn evaluate_result(
        &mut self,
        source: &str,
        filename: &str,
        timeout: Duration,
        handler: Option<&str>,
    ) -> Result<String, RuntimeError> {
        if self.is_closed() {
            return Err(RuntimeError::Closed);
        }
        if self.cancellation.is_cancelled() {
            self.close();
            return Err(RuntimeError::Cancelled);
        }
        if source.len().saturating_add(handler.map_or(0, str::len)) > self.limits.source_bytes {
            return Err(RuntimeError::SourceTooLarge);
        }
        let end = Instant::now()
            .checked_add(timeout)
            .ok_or(RuntimeError::InvalidLimits)?;
        self.deadline.set(Some(end));
        let set_live_dl = self.dom.as_ref().is_some_and(|d| {
            let mut b = d.borrow_mut();
            if b.live_socket_enabled && b.live_load_deadline.is_none() {
                b.live_load_deadline = Some(end);
                true
            } else {
                false
            }
        });
        let result = self.execute_result(source, filename, handler);
        if set_live_dl && let Some(ref d) = self.dom {
            d.borrow_mut().live_load_deadline = None;
        }
        let stopped = self.stop_reason();
        self.deadline.set(None);
        if let Some(error) = stopped {
            self.maybe_close_on_stop(&error);
            return Err(error);
        }
        result
    }

    /// Execute a classic script, discard its return value, and drain Promise jobs.
    pub fn evaluate(
        &mut self,
        source: &str,
        filename: &str,
        timeout: Duration,
    ) -> Result<(), RuntimeError> {
        self.evaluate_with_reporting(source, filename, timeout, ScriptErrors::Propagate, None)
    }

    fn evaluate_with_reporting(
        &mut self,
        source: &str,
        filename: &str,
        timeout: Duration,
        errors: ScriptErrors<'_>,
        script: Option<(NodeId, &dom_bridge::ScriptFetchOptions)>,
    ) -> Result<(), RuntimeError> {
        if self.is_closed() {
            return Err(RuntimeError::Closed);
        }
        if self.cancellation.is_cancelled() {
            self.close();
            return Err(RuntimeError::Cancelled);
        }
        if source.len() > self.limits.source_bytes {
            return Err(RuntimeError::SourceTooLarge);
        }
        let end = Instant::now()
            .checked_add(timeout)
            .ok_or(RuntimeError::InvalidLimits)?;
        self.deadline.set(Some(end));
        let set_live_dl = self.dom.as_ref().is_some_and(|d| {
            let mut b = d.borrow_mut();
            if b.live_socket_enabled && b.live_load_deadline.is_none() {
                b.live_load_deadline = Some(end);
                true
            } else {
                false
            }
        });
        let result = self.execute(source, filename, errors, script);
        if set_live_dl && let Some(ref d) = self.dom {
            d.borrow_mut().live_load_deadline = None;
        }
        let stopped = self.stop_reason();
        self.deadline.set(None);
        if let Some(error) = stopped {
            self.maybe_close_on_stop(&error);
            return Err(error);
        }
        result
    }

    /// Evaluate an ES6 module (`import`/`export`), resolve its evaluation promise, and drain Promise jobs.
    pub fn evaluate_module(
        &mut self,
        source: &str,
        module_url: &str,
        timeout: Duration,
    ) -> Result<(), RuntimeError> {
        self.evaluate_module_with_reporting(source, module_url, timeout, None)
            .map(|_| ())
    }

    fn evaluate_module_with_reporting(
        &mut self,
        source: &str,
        module_url: &str,
        timeout: Duration,
        graph_options: Option<dom_bridge::ScriptFetchOptions>,
    ) -> Result<bool, RuntimeError> {
        if self.is_closed() {
            return Err(RuntimeError::Closed);
        }
        if self.cancellation.is_cancelled() {
            self.close();
            return Err(RuntimeError::Cancelled);
        }
        if source.len() > self.limits.source_bytes {
            return Err(RuntimeError::SourceTooLarge);
        }
        let end = Instant::now()
            .checked_add(timeout)
            .ok_or(RuntimeError::InvalidLimits)?;
        self.deadline.set(Some(end));
        let set_live_dl = self.dom.as_ref().is_some_and(|d| {
            let mut b = d.borrow_mut();
            if b.live_socket_enabled && b.live_load_deadline.is_none() {
                b.live_load_deadline = Some(end);
                true
            } else {
                false
            }
        });
        let result = self.execute_module_internal(source, module_url, graph_options);
        if set_live_dl && let Some(ref d) = self.dom {
            d.borrow_mut().live_load_deadline = None;
        }
        let stopped = self.stop_reason();
        self.deadline.set(None);
        if let Some(error) = stopped {
            self.maybe_close_on_stop(&error);
            return Err(error);
        }
        result
    }

    /// Advance the page's virtual timer clock by `by` and fire all due `setTimeout`,
    /// `setInterval`, and `requestAnimationFrame` callbacks in chronological order,
    /// running a microtask checkpoint after each callback.
    pub fn advance_timers(
        &mut self,
        by: Duration,
        timeout: Duration,
    ) -> Result<usize, RuntimeError> {
        if self.is_closed() {
            return Err(RuntimeError::Closed);
        }
        if self.cancellation.is_cancelled() {
            self.close();
            return Err(RuntimeError::Cancelled);
        }
        let end = Instant::now()
            .checked_add(timeout)
            .ok_or(RuntimeError::InvalidLimits)?;
        self.deadline.set(Some(end));
        let set_live_dl = self.dom.as_ref().is_some_and(|d| {
            let mut b = d.borrow_mut();
            if b.live_socket_enabled && b.live_load_deadline.is_none() {
                b.live_load_deadline = Some(end);
                true
            } else {
                false
            }
        });
        let result = self.execute_timers_until(by);
        if set_live_dl && let Some(ref d) = self.dom {
            d.borrow_mut().live_load_deadline = None;
        }
        let stopped = self.stop_reason();
        self.deadline.set(None);
        if let Some(error) = stopped {
            self.maybe_close_on_stop(&error);
            return Err(error);
        }
        result
    }

    /// Dispatch a DOM event from the host, running a microtask checkpoint after each listener.
    pub fn dispatch_event(
        &mut self,
        target: EventTargetId,
        type_name: &str,
        bubbles: bool,
        cancelable: bool,
        timeout: Duration,
    ) -> Result<bool, RuntimeError> {
        if self.is_closed() {
            return Err(RuntimeError::Closed);
        }
        if self.cancellation.is_cancelled() {
            self.close();
            return Err(RuntimeError::Cancelled);
        }
        let end = Instant::now()
            .checked_add(timeout)
            .ok_or(RuntimeError::InvalidLimits)?;
        self.deadline.set(Some(end));
        let set_live_dl = self.dom.as_ref().is_some_and(|d| {
            let mut b = d.borrow_mut();
            if b.live_socket_enabled && b.live_load_deadline.is_none() {
                b.live_load_deadline = Some(end);
                true
            } else {
                false
            }
        });
        let result = self.execute_host_dispatch(target, type_name, bubbles, cancelable);
        if set_live_dl && let Some(ref d) = self.dom {
            d.borrow_mut().live_load_deadline = None;
        }
        let stopped = self.stop_reason();
        self.deadline.set(None);
        if let Some(error) = stopped {
            self.maybe_close_on_stop(&error);
            return Err(error);
        }
        result
    }

    pub fn click(&mut self, element: NodeId, timeout: Duration) -> Result<bool, RuntimeError> {
        let disabled = self.with_tree(|tree| tree.is_disabled(element))?;
        if disabled {
            return Ok(false);
        }
        let mut toggled_details: Option<NodeId> = None;
        self.with_tree_mut(|tree| -> Result<(), DomError> {
            let _ = tree.set_active_element(Some(element));
            let node = tree.get(element)?;
            if node.is_html_element() && node.tag_name == "input" {
                let input_type = node
                    .get_attribute("type")
                    .unwrap_or("text")
                    .to_ascii_lowercase();
                if input_type == "checkbox" {
                    let prev = tree.control_checked(element)?;
                    tree.set_control_checked(element, !prev)?;
                } else if input_type == "radio" {
                    tree.set_control_checked(element, true)?;
                }
            } else if node.is_html_element()
                && node.tag_name == "summary"
                && let Some(parent_id) = node.parent
                && let Ok(parent_node) = tree.get(parent_id)
                && parent_node.is_html_element()
                && parent_node.tag_name == "details"
            {
                if parent_node.get_attribute("open").is_some() {
                    tree.remove_attribute(parent_id, "open")?;
                } else {
                    tree.set_attribute(parent_id, "open", "")?;
                }
                toggled_details = Some(parent_id);
            }
            Ok(())
        })??;
        let res =
            self.dispatch_event(EventTargetId::Node(element), "click", true, true, timeout)?;
        let final_res = if res {
            self.evaluate_to_string(&format!(r#"(() => {{
                const el = __ab_getNodeById({});
                if (!el || !['button','input'].includes(el.localName) || !['submit','image'].includes(el.type) || !el.form) return 'true';
                const form = el.form;
                let submitted;
                const capture = event => {{ submitted = event; }};
                form.addEventListener('submit', capture, true);
                try {{ form.requestSubmit(el); }} finally {{ form.removeEventListener('submit', capture, true); }}
                return submitted && !submitted.defaultPrevented ? 'true' : 'false';
            }})()"#, element.0), "click-submit.js", timeout)? == "true"
        } else {
            false
        };
        if let Some(details_id) = toggled_details {
            let _ = self.dispatch_event(
                EventTargetId::Node(details_id),
                "toggle",
                false,
                false,
                timeout,
            );
        }
        Ok(final_res)
    }

    pub fn set_input_value(
        &mut self,
        element: NodeId,
        value: &str,
        timeout: Duration,
    ) -> Result<(), RuntimeError> {
        let prev_value = self.with_tree(|tree| tree.control_value(element).unwrap_or_default())?;
        self.with_tree_mut(|tree| -> Result<(), DomError> {
            if tree.is_disabled(element) || tree.is_inert(element) {
                return Err(DomError::InvalidInput(
                    "Cannot set input value on a disabled or inert control".to_owned(),
                ));
            }
            let node = tree.get(element)?;
            if matches!(node.tag_name.as_str(), "input" | "textarea")
                && node.get_attribute("readonly").is_some()
            {
                return Err(DomError::InvalidInput(
                    "Cannot fill a readonly control".to_owned(),
                ));
            }
            tree.set_active_element(Some(element))?;
            let is_editable = tree.is_content_editable(element);
            let tag = tree.get(element)?.tag_name.clone();
            if is_editable && !matches!(tag.as_str(), "input" | "textarea" | "select") {
                tree.set_text_content(element, value)?;
            } else if matches!(tag.as_str(), "input" | "textarea") {
                let node = tree.get(element)?;
                let mut end = value.len();
                if node.has_text_length_limits()
                    && let Some(mut remaining) = node.control_length_limit("maxlength")
                {
                    for (index, c) in value.char_indices() {
                        if c.len_utf16() > remaining {
                            end = index;
                            break;
                        }
                        remaining -= c.len_utf16();
                    }
                }
                tree.change_control_value(element, &value[..end], true)?;
            } else {
                tree.set_control_value(element, value)?;
                let _ = tree.set_attribute(element, "value", value);
            }
            Ok(())
        })??;
        let escaped_prev = prev_value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r");
        let _ = self.evaluate(
            &format!(
                "(() => {{ const el = typeof __ab_getNodeById === 'function' ? __ab_getNodeById({}) : null; if (el && el._valueTracker && typeof el._valueTracker.setValue === 'function') {{ el._valueTracker.setValue(\"{}\" ); }} }})()",
                element.0,
                escaped_prev
            ),
            "sync-value-tracker.js",
            timeout,
        );
        self.dispatch_event(EventTargetId::Node(element), "input", true, false, timeout)?;
        self.dispatch_event(EventTargetId::Node(element), "change", true, false, timeout)?;
        if self.with_dom(|d| d.live_socket_enabled).unwrap_or(false) {
            let _ = self.advance_timers(Duration::from_millis(600), timeout);
        }
        Ok(())
    }

    fn stop_reason(&self) -> Option<RuntimeError> {
        if self.cancellation.is_cancelled() {
            Some(RuntimeError::Cancelled)
        } else if self.deadline.get().is_some_and(|end| Instant::now() >= end) {
            Some(RuntimeError::TimedOut)
        } else {
            None
        }
    }

    pub fn js_memory_used_bytes(&self) -> Option<usize> {
        let engine = self.engine.as_ref()?;
        engine
            .context
            .with(|ctx| runtime_malloc_size(&ctx, self.limits.memory_bytes))
    }

    fn ensure_eval_headroom(
        &self,
        _engine: &Engine,
        ctx: &rquickjs::Ctx<'_>,
        source_len: usize,
    ) -> Result<(), RuntimeError> {
        let Some((used, active_limit)) = runtime_malloc_state(ctx, self.limits.memory_bytes) else {
            return Ok(());
        };
        let min_headroom = source_len
            .saturating_mul(4)
            .saturating_add(131_072)
            .min(active_limit / 8);
        let proactive_gc = active_limit >= 32 * 1024 * 1024 && used >= active_limit * 2 / 3;
        if proactive_gc || used.saturating_add(min_headroom) >= active_limit {
            unsafe {
                let rt = rquickjs::qjs::JS_GetRuntime(ctx.as_raw().as_ptr());
                if !rt.is_null() {
                    rquickjs::qjs::JS_RunGC(rt);
                }
            }
            if let Some((used_after_gc, _)) = runtime_malloc_state(ctx, self.limits.memory_bytes) {
                if active_limit >= 32 * 1024 * 1024 {
                    unsafe {
                        let rt = rquickjs::qjs::JS_GetRuntime(ctx.as_raw().as_ptr());
                        if !rt.is_null() {
                            let next_thresh = used_after_gc
                                .saturating_add(4 * 1024 * 1024)
                                .min(active_limit.saturating_sub(2 * 1024 * 1024));
                            rquickjs::qjs::JS_SetGCThreshold(rt, next_thresh as _);
                        }
                    }
                }
                if used_after_gc.saturating_add(min_headroom) >= active_limit {
                    return Err(RuntimeError::JavaScript(
                        "InternalError: out of memory".to_owned(),
                    ));
                }
            }
        }
        Ok(())
    }

    fn map_js_error(
        &self,
        ctx: &rquickjs::Ctx<'_>,
        error: rquickjs::CaughtError<'_>,
    ) -> RuntimeError {
        if let Some(reason) = self.stop_reason() {
            return reason;
        }
        let msg = error.to_string();
        if msg.contains(r#"Null"null""#)
            && runtime_malloc_state(ctx, self.limits.memory_bytes)
                .is_some_and(|(used, active_limit)| used.saturating_add(65_536) >= active_limit)
        {
            return RuntimeError::JavaScript("InternalError: out of memory".to_owned());
        }
        RuntimeError::JavaScript(msg)
    }

    fn drain_jobs(&self, engine: &Engine) -> Result<(), RuntimeError> {
        let is_live_socket = self
            .dom
            .as_ref()
            .is_some_and(|d| d.borrow().live_socket_enabled);
        let _scoped_job_mem = if is_live_socket && self.limits.memory_bytes >= 48 * 1024 * 1024 {
            Some(ScopedMemoryLimit::new(
                &engine.runtime,
                &self.active_memory_limit,
                self.limits.memory_bytes * 2 / 3,
                false,
            ))
        } else {
            None
        };
        let mut first_err: Option<RuntimeError> = None;
        let mut jobs_executed = 0usize;
        loop {
            if is_live_socket && jobs_executed >= 512 {
                let saved = self.deadline.replace(Some(Instant::now()));
                for _ in 0..512 {
                    if matches!(engine.runtime.execute_pending_job(), Ok(false)) {
                        break;
                    }
                }
                self.deadline.set(saved);
                return Ok(());
            }
            if let Some(error) = self.stop_reason() {
                if is_live_socket {
                    let saved = self.deadline.replace(Some(Instant::now()));
                    for _ in 0..512 {
                        if matches!(engine.runtime.execute_pending_job(), Ok(false)) {
                            break;
                        }
                    }
                    self.deadline.set(saved);
                }
                return Err(error);
            }
            match engine.runtime.execute_pending_job() {
                Ok(false) => {
                    if let Some(err) = first_err
                        && !is_live_socket
                    {
                        return Err(err);
                    }
                    return Ok(());
                }
                Ok(true) => {
                    jobs_executed += 1;
                }
                Err(error) => {
                    jobs_executed += 1;
                    let err = error.0.with(|ctx| {
                        let caught =
                            rquickjs::CaughtError::from_error(&ctx, rquickjs::Error::Exception);
                        self.map_js_error(&ctx, caught)
                    });
                    if self.stop_reason().is_some() {
                        if is_live_socket {
                            let saved = self.deadline.replace(Some(Instant::now()));
                            for _ in 0..256 {
                                if matches!(engine.runtime.execute_pending_job(), Ok(false)) {
                                    break;
                                }
                            }
                            self.deadline.set(saved);
                        }
                        return Err(err);
                    }
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
    }

    pub fn script_metrics(&self) -> ScriptExecutionMetrics {
        *self.metrics.borrow()
    }

    fn record_script_fingerprint(&self, source: &str) {
        let digest = fnv1a_hash_64(source.as_bytes());
        let mut metrics = self.metrics.borrow_mut();
        metrics.scripts_evaluated += 1;
        let mut seen = self.seen_script_hashes.borrow_mut();
        if seen.contains(&digest) {
            metrics.script_cache_hits += 1;
            return;
        }
        // Live PCM injection changes source text continuously. Performance
        // bookkeeping must not retain an unlimited history outside the JS heap.
        let mut order = self.script_hash_order.borrow_mut();
        if order.len() == 4096 {
            seen.remove(&order.pop_front().unwrap());
        }
        seen.insert(digest);
        order.push_back(digest);
    }

    pub fn viewport_render_metrics(&self) -> (f64, f64, f64, f64, f64, f64) {
        let Some(ref engine) = self.engine else {
            return (0.0, 0.0, 0.0, 0.0, 1.0, 1.0);
        };
        engine.context.with(|ctx| {
            let globals = ctx.globals();
            let read_num = |key: &str, default: f64| -> f64 {
                globals
                    .get::<_, f64>(key)
                    .ok()
                    .filter(|v| v.is_finite())
                    .unwrap_or(default)
            };
            let sx = read_num("__viewportScrollX", 0.0);
            let sy = read_num("__viewportScrollY", 0.0);
            let vvx = read_num("__visualViewportOffsetLeft", 0.0);
            let vvy = read_num("__visualViewportOffsetTop", 0.0);
            let vvs = {
                let s = read_num("__visualViewportScale", 1.0);
                if s > 0.0 { s.max(0.1) } else { 1.0 }
            };
            let zoom = {
                let z = read_num("__browserZoomFactor", 1.0);
                if z > 0.0 { z.max(0.1) } else { 1.0 }
            };
            (sx, sy, vvx, vvy, vvs, zoom)
        })
    }

    pub fn evaluate_script(&self, source: &str) -> Result<String, RuntimeError> {
        if self.is_closed() {
            return Err(RuntimeError::Closed);
        }
        if self.cancellation.is_cancelled() {
            return Err(RuntimeError::Cancelled);
        }
        if source.len() > self.limits.source_bytes {
            return Err(RuntimeError::SourceTooLarge);
        }
        let is_live = self
            .dom
            .as_ref()
            .is_some_and(|d| d.borrow().live_socket_enabled);
        let timeout = if is_live {
            Duration::from_millis(250)
        } else {
            Duration::from_secs(5)
        };
        let end = Instant::now()
            .checked_add(timeout)
            .ok_or(RuntimeError::InvalidLimits)?;
        let prev_deadline = self.deadline.get();
        if prev_deadline.is_none() {
            self.deadline.set(Some(end));
        }
        let set_live_dl = self.dom.as_ref().is_some_and(|d| {
            let mut b = d.borrow_mut();
            if b.live_socket_enabled && b.live_load_deadline.is_none() {
                b.live_load_deadline = Some(end);
                true
            } else {
                false
            }
        });
        let result = self.execute_result(source, "inline.js", None);
        if set_live_dl && let Some(ref d) = self.dom {
            d.borrow_mut().live_load_deadline = None;
        }
        if prev_deadline.is_none() {
            self.deadline.set(None);
        }
        result
    }

    fn execute_result(
        &self,
        source: &str,
        filename: &str,
        handler: Option<&str>,
    ) -> Result<String, RuntimeError> {
        if let Some(error) = self.stop_reason() {
            return Err(error);
        }
        let start_t = Instant::now();
        self.record_script_fingerprint(source);
        let engine = self.engine.as_ref().ok_or(RuntimeError::Closed)?;
        let script_result: Result<String, RuntimeError> = engine.context.with(|ctx| {
            self.ensure_eval_headroom(
                engine,
                &ctx,
                source.len().saturating_add(handler.map_or(0, str::len)),
            )?;
            let callback: Option<Function> = match handler {
                Some(handler) => Some(
                    ctx.eval(handler)
                        .catch(&ctx)
                        .map_err(|error| self.map_js_error(&ctx, error))?,
                ),
                None => None,
            };
            let mut options = EvalOptions::default();
            options.strict = false;
            options.filename = Some(filename.to_owned());
            let val: rquickjs::Value = ctx
                .eval_with_options(source, options)
                .catch(&ctx)
                .map_err(|error| self.map_js_error(&ctx, error))?;
            if let Some(callback) = callback {
                callback
                    .call::<_, ()>((val,))
                    .catch(&ctx)
                    .map_err(|error| self.map_js_error(&ctx, error))?;
                return Ok(String::new());
            }
            if val.is_undefined() {
                return Ok("undefined".to_owned());
            }
            if val.is_null() {
                return Ok("null".to_owned());
            }
            if let Some(b) = val.as_bool() {
                return Ok(if b { "true".to_owned() } else { "false".to_owned() });
            }
            if let Some(i) = val.as_int() {
                return Ok(i.to_string());
            }
            if let Some(s) = val.as_string()
                && let Ok(rust_str) = s.to_string() {
                    return Ok(rust_str);
                }
            let stringify: Function = match ctx.globals().get("__agentBrowserStringifyVal") {
                Ok(f) => f,
                Err(_) => {
                    self.ensure_eval_headroom(engine, &ctx, 128)?;
                    let f: Function = ctx
                        .eval("(v) => { try { const j = JSON.stringify(v); return j !== undefined ? j : String(v); } catch (_) { return String(v); } }")
                        .catch(&ctx)
                        .map_err(|e| self.map_js_error(&ctx, e))?;
                    let _ = ctx.globals().set("__agentBrowserStringifyVal", f.clone());
                    f
                }
            };
            stringify
                .call((val,))
                .catch(&ctx)
                .map_err(|e| self.map_js_error(&ctx, e))
        });
        let drain_result = self.drain_jobs(engine);
        self.metrics.borrow_mut().total_eval_micros += start_t.elapsed().as_micros() as u64;
        let out = script_result?;
        drain_result?;
        Ok(out)
    }

    fn execute(
        &self,
        source: &str,
        filename: &str,
        errors: ScriptErrors<'_>,
        script: Option<(NodeId, &dom_bridge::ScriptFetchOptions)>,
    ) -> Result<(), RuntimeError> {
        if let Some(error) = self.stop_reason() {
            return Err(error);
        }
        let start_t = Instant::now();
        self.record_script_fingerprint(source);
        let engine = self.engine.as_ref().ok_or(RuntimeError::Closed)?;
        let is_live_socket = self
            .dom
            .as_ref()
            .is_some_and(|d| d.borrow().live_socket_enabled);
        let _scoped_mem = if is_live_socket
            && self.limits.memory_bytes >= 48 * 1024 * 1024
            && filename == "cdp_mouse.js"
        {
            Some(ScopedMemoryLimit::new(
                &engine.runtime,
                &self.active_memory_limit,
                self.limits.memory_bytes.saturating_sub(12 * 1024 * 1024),
                false,
            ))
        } else {
            None
        };
        let script_state = script.and_then(|(id, _)| {
            self.dom
                .as_ref()
                .map(|dom| (dom, dom.borrow_mut().current_script.replace(id)))
        });
        let script_result = engine.context.with(|ctx| {
            self.ensure_eval_headroom(engine, &ctx, source.len())?;
            let mut options = EvalOptions::default();
            options.strict = false;
            options.filename = Some(filename.to_owned());
            match dom_bridge::compile_with_fetch_options(&ctx, script.map(|(_, opts)| opts), || {
                match ctx.eval_with_options::<(), _>(source, options) {
                    // A percent-decoded URL can contain NUL inside a JS literal or comment.
                    // rquickjs rejects it before evaluation; QuickJS accepts a counted buffer.
                    Err(rquickjs::Error::InvalidString(e)) => {
                        use rquickjs::qjs;
                        let filename = std::ffi::CString::new(filename)?;
                        let mut bytes = e.into_vec();
                        let len = bytes.len();
                        bytes.push(0);
                        unsafe {
                            let raw = ctx.as_raw().as_ptr();
                            let value = qjs::JS_Eval(
                                raw,
                                bytes.as_ptr().cast(),
                                len as _,
                                filename.as_ptr(),
                                qjs::JS_EVAL_TYPE_GLOBAL as _,
                            );
                            if qjs::JS_IsException(value) {
                                Err(rquickjs::Error::Exception)
                            } else {
                                qjs::JS_FreeValue(raw, value);
                                Ok(())
                            }
                        }
                    }
                    result => result,
                }
            }) {
                Ok(()) => Ok(()),
                Err(error) => self.script_exception(&ctx, error, errors),
            }
        });
        let drain_res = self.drain_jobs(engine);
        if let Some((dom, outer)) = script_state {
            dom.borrow_mut().current_script = outer;
        }
        self.metrics.borrow_mut().total_eval_micros += start_t.elapsed().as_micros() as u64;
        drain_res?;
        script_result
    }

    fn script_exception<'js>(
        &self,
        ctx: &rquickjs::Ctx<'js>,
        error: rquickjs::Error,
        errors: ScriptErrors<'_>,
    ) -> Result<(), RuntimeError> {
        if let Some(reason) = self.stop_reason() {
            return Err(reason);
        }
        if !matches!(errors, ScriptErrors::Propagate) && matches!(error, rquickjs::Error::Exception)
        {
            let dom = self.dom.as_ref().ok_or(RuntimeError::Closed)?.borrow();
            let muted = matches!(errors, ScriptErrors::Muted)
                || matches!(errors, ScriptErrors::ExternalClassic(src) if dom.muted_script_errors(src));
            // Consume the exception even when decoding its location fails.
            let location = if muted {
                Ok(None)
            } else {
                dom.error_location(ctx, rquickjs::qjs::JS_EXCEPTION)
            };
            drop(dom);
            let thrown = ctx.catch();
            if thrown.is_object()
                && ctx
                    .globals()
                    .get::<_, Value>("__pendingDialog")
                    .is_ok_and(|dialog| dialog == thrown)
            {
                return Ok(());
            }
            let location = location.map_err(|e| RuntimeError::Engine(e.to_string()))?;
            let value = if muted {
                Value::new_null(ctx.clone())
            } else {
                thrown
            };
            return ctx
                .globals()
                .get::<_, Function>("__agentBrowserReportError")
                .and_then(|report| report.call::<_, ()>((value, location, muted)))
                .catch(ctx)
                .map_err(|error| self.map_js_error(ctx, error));
        }
        let error = rquickjs::CaughtError::from_error(ctx, error);
        Err(self.map_js_error(ctx, error))
    }

    fn execute_module_internal(
        &self,
        source: &str,
        module_url: &str,
        graph_options: Option<dom_bridge::ScriptFetchOptions>,
    ) -> Result<bool, RuntimeError> {
        if let Some(error) = self.stop_reason() {
            return Err(error);
        }
        let report_to_window = graph_options.is_some();
        let external = if let Some(dom_rc) = &self.dom {
            let mut dom = dom_rc.borrow_mut();
            // Only source acquisition during this synchronous graph walk can fail the element.
            // Rejections from evaluation (including await import()) remain script exceptions.
            dom.module_fetch_failed.set(false);
            if module_url.starts_with('<') && dom.module_bases.contains_key(module_url) {
                false
            } else {
                // Only completed, successful entries can skip the engine entirely.
                if dom.evaluated_modules.contains(module_url) {
                    return Ok(true);
                }
                if !report_to_window {
                    dom.modules
                        .entry(module_url.to_owned())
                        .or_insert_with(|| source.to_owned());
                }
                true
            }
        } else {
            false
        };
        let engine = self.engine.as_ref().ok_or(RuntimeError::Closed)?;
        let mut fetched = true;
        let promise_res = engine.context.with(|ctx| -> Result<_, RuntimeError> {
            self.ensure_eval_headroom(engine, &ctx, source.len())?;
            let compiled = (|| -> rquickjs::Result<_> {
                let cached = if external {
                    let name = std::ffi::CString::new(module_url)?;
                    // QuickJS returns an owned evaluation promise, an exception, or undefined on a miss.
                    let value = unsafe {
                        Value::from_raw(
                            ctx.clone(),
                            rquickjs::qjs::JS_EvalCachedModule(
                                ctx.as_raw().as_ptr(),
                                name.as_ptr(),
                            ),
                        )
                    };
                    if value.is_exception() {
                        return Err(rquickjs::Error::Exception);
                    }
                    value.into_promise()
                } else {
                    None
                };
                let promise = if let Some(promise) = cached {
                    promise
                } else {
                    let module = dom_bridge::compile_with_fetch_options(
                        &ctx,
                        graph_options.as_ref(),
                        || dom_bridge::declare_module(&ctx, module_url, source),
                    )?;
                    // As in the loader, only source with an import keyword can access import.meta.
                    if source.contains("import") {
                        if let Some(dom) = &self.dom {
                            let state = dom.borrow();
                            let url = state
                                .module_bases
                                .get(module_url)
                                .map_or(module_url, String::as_str);
                            dom_bridge::set_module_meta(&ctx, &module, url, dom)?;
                        } else {
                            module.meta()?.set("url", module_url)?;
                        }
                    }
                    module.eval()?.1
                };
                let resolved = promise.state() == rquickjs::promise::PromiseState::Resolved;
                if external
                    && resolved
                    && let Some(dom) = &self.dom
                {
                    dom.borrow_mut()
                        .evaluated_modules
                        .insert(module_url.to_owned());
                }
                if !report_to_window {
                    return Ok(Some(Persistent::save(&ctx, promise)));
                }
                if !resolved {
                    let report: Function = ctx.globals().get("__agentBrowserReportError")?;
                    // Observe even a top-level await that rejects in a later task.
                    // The intrinsic ignores page overrides of then and Symbol.species.
                    let reaction = unsafe {
                        Value::from_raw(
                            ctx.clone(),
                            rquickjs::qjs::JS_PromiseThen(
                                ctx.as_raw().as_ptr(),
                                promise.as_raw(),
                                rquickjs::qjs::JS_UNDEFINED,
                                report.as_raw(),
                            ),
                        )
                    };
                    if reaction.is_exception() {
                        return Err(rquickjs::Error::Exception);
                    }
                }
                Ok(None)
            })();
            match compiled {
                Ok(promise) => Ok(promise),
                Err(rquickjs::Error::Exception)
                    if report_to_window
                        && self
                            .dom
                            .as_ref()
                            .is_some_and(|dom| dom.borrow().module_fetch_failed.get()) =>
                {
                    ctx.catch();
                    fetched = false;
                    Ok(None)
                }
                Err(error) => {
                    self.script_exception(
                        &ctx,
                        error,
                        if report_to_window {
                            ScriptErrors::Report
                        } else {
                            ScriptErrors::Propagate
                        },
                    )?;
                    Ok(None)
                }
            }
        });
        self.drain_jobs(engine)?;
        let Some(promise) = promise_res? else {
            return Ok(fetched);
        };
        engine.context.with(|ctx| {
            let promise = promise
                .restore(&ctx)
                .map_err(|e| RuntimeError::Engine(e.to_string()))?;
            if let Some(Err(error)) = promise.result::<Value<'_>>() {
                self.script_exception(&ctx, error, ScriptErrors::Propagate)?;
            }
            Ok(true)
        })
    }

    fn execute_timers_until(&self, by: Duration) -> Result<usize, RuntimeError> {
        let engine = self.engine.as_ref().ok_or(RuntimeError::Closed)?;
        let run_timer = engine.run_timer.as_ref().ok_or(RuntimeError::Closed)?;
        let dom = self.dom.as_ref().ok_or(RuntimeError::Closed)?;
        let is_live_socket = dom.borrow().live_socket_enabled;
        let _scoped_timer_mem = if is_live_socket && self.limits.memory_bytes >= 48 * 1024 * 1024 {
            Some(ScopedMemoryLimit::new(
                &engine.runtime,
                &self.active_memory_limit,
                self.limits.memory_bytes / 2,
                false,
            ))
        } else {
            None
        };
        let target_ms = {
            let borrow = dom.borrow();
            if borrow.is_closed() {
                return Err(RuntimeError::Closed);
            }
            borrow.now_ms.saturating_add(by.as_millis() as u64)
        };
        let mut fired = 0usize;
        let mut first_err: Option<RuntimeError> = None;
        loop {
            if fired >= 144 {
                break;
            }
            if let Some(error) = self.stop_reason() {
                let mut borrow = dom.borrow_mut();
                if !borrow.is_closed() {
                    borrow.now_ms = target_ms;
                }
                return Err(error);
            }
            let low_timer_headroom = is_live_socket
                && self.limits.memory_bytes >= 48 * 1024 * 1024
                && self
                    .js_memory_used_bytes()
                    .is_some_and(|u| u >= self.limits.memory_bytes * 2 / 3);
            if low_timer_headroom {
                engine.runtime.run_gc();
            }
            let only_raf_due_to_mem = low_timer_headroom
                && self
                    .js_memory_used_bytes()
                    .is_some_and(|u| u >= self.limits.memory_bytes * 2 / 3);
            let script = {
                let mut state = dom.borrow_mut();
                if state.pending_scripts.is_empty() {
                    None
                } else {
                    state.next_script(self.limits.source_bytes)
                }
            };
            if let Some((id, kind, loaded)) = script {
                fired += 1;
                let event = if let Some(script) = loaded {
                    match kind {
                        dom_bridge::PreparedKind::Classic => {
                            let errors = if script.muted {
                                ScriptErrors::Muted
                            } else {
                                ScriptErrors::Report
                            };
                            self.execute(
                                &script.code,
                                &script.url,
                                errors,
                                Some((id, &script.fetch_options)),
                            )?;
                            "load"
                        }
                        dom_bridge::PreparedKind::ExternalModule
                        | dom_bridge::PreparedKind::InlineModule => {
                            if !self.execute_module_internal(
                                &script.code,
                                &script.url,
                                Some(script.fetch_options),
                            )? {
                                "error"
                            } else if kind == dom_bridge::PreparedKind::InlineModule {
                                continue;
                            } else {
                                "load"
                            }
                        }
                    }
                } else {
                    "error"
                };
                self.execute_host_dispatch(EventTargetId::Node(id), event, false, false)?;
                self.drain_jobs(engine)?;
                continue;
            }
            let load = {
                let mut state = dom.borrow_mut();
                state.pending_scripts.is_empty()
                    && std::mem::take(&mut state.load_waiting_for_scripts)
            };
            if load {
                self.execute_host_dispatch(EventTargetId::Window, "load", false, false)?;
                self.drain_jobs(engine)?;
                continue;
            }
            let next_timer = {
                let mut borrow = dom.borrow_mut();
                if borrow.is_closed() {
                    return Err(RuntimeError::Closed);
                }
                if fired >= 128 || only_raf_due_to_mem {
                    borrow.pop_next_due_raf_timer(target_ms)
                } else if is_live_socket && by <= Duration::from_millis(64) {
                    borrow
                        .pop_next_due_raf_timer(target_ms)
                        .or_else(|| borrow.pop_next_due_timer(target_ms))
                } else {
                    borrow.pop_next_due_timer(target_ms)
                }
            };
            let Some(timer) = next_timer else {
                break;
            };
            fired += 1;
            let navigation = dom.borrow_mut().take_javascript_navigation(timer.id)?;
            if let Some((source, filename)) = navigation {
                self.execute(&source, &filename, ScriptErrors::Report, None)?;
                continue;
            }
            let timer_start = Instant::now();
            let _raf_mem_guard =
                if is_live_socket && self.limits.memory_bytes >= 48 * 1024 * 1024 && timer.is_raf {
                    Some(ScopedMemoryLimit::new(
                        &engine.runtime,
                        &self.active_memory_limit,
                        self.limits.memory_bytes * 5 / 8,
                        true,
                    ))
                } else {
                    None
                };
            let call_res = engine.context.with(|ctx| {
                let run_fn = run_timer
                    .clone()
                    .restore(&ctx)
                    .map_err(|e| RuntimeError::Engine(e.to_string()))?;
                let revision = dom.borrow().tree.revision() as f64;
                run_fn
                    .call::<_, ()>((timer.id as i64, timer.due_ms as f64, revision))
                    .catch(&ctx)
                    .map_err(|e| self.map_js_error(&ctx, e))
            });
            if let Err(err) = call_res {
                if is_live_socket && timer.interval_ms.is_some() {
                    let mut borrow = dom.borrow_mut();
                    if !borrow.is_closed() {
                        borrow.cancel_timer(timer.id);
                    }
                }
                if self.stop_reason().is_some() {
                    let mut borrow = dom.borrow_mut();
                    if !borrow.is_closed() {
                        if is_live_socket && timer.interval_ms.is_some() {
                            borrow.cancel_timer(timer.id);
                        }
                        borrow.now_ms = target_ms;
                    }
                    return Err(err);
                }
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
            if let Err(err) = self.drain_jobs(engine) {
                if self.stop_reason().is_some() {
                    let mut borrow = dom.borrow_mut();
                    if !borrow.is_closed() {
                        if is_live_socket && timer.interval_ms.is_some() {
                            borrow.cancel_timer(timer.id);
                        }
                        borrow.now_ms = target_ms;
                    }
                    return Err(err);
                }
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
            if is_live_socket
                && timer.interval_ms.is_some()
                && timer_start.elapsed() >= Duration::from_millis(120)
            {
                let mut borrow = dom.borrow_mut();
                if !borrow.is_closed() {
                    borrow.cancel_timer(timer.id);
                }
            }
        }
        {
            let mut borrow = dom.borrow_mut();
            if !borrow.is_closed() {
                borrow.now_ms = target_ms;
            }
        }
        if let Some(err) = first_err
            && !is_live_socket
        {
            return Err(err);
        }
        Ok(fired)
    }

    fn execute_host_dispatch(
        &self,
        target: EventTargetId,
        type_name: &str,
        bubbles: bool,
        cancelable: bool,
    ) -> Result<bool, RuntimeError> {
        if let Some(error) = self.stop_reason() {
            return Err(error);
        }
        let engine = self.engine.as_ref().ok_or(RuntimeError::Closed)?;
        let dom = self.dom.as_ref().ok_or(RuntimeError::Closed)?;
        let is_live_socket = dom.borrow().live_socket_enabled;
        let _scoped_dispatch_mem = if is_live_socket && self.limits.memory_bytes >= 48 * 1024 * 1024
        {
            Some(ScopedMemoryLimit::new(
                &engine.runtime,
                &self.active_memory_limit,
                self.limits.memory_bytes * 3 / 4,
                false,
            ))
        } else {
            None
        };
        let (path, no_listeners) = {
            let borrow = dom.borrow();
            (
                borrow
                    .events
                    .compute_path(&borrow.tree, target, type_name)?,
                borrow.events.listener_count() == 0,
            )
        };
        let encode_target = |t: EventTargetId| -> i64 {
            match t {
                EventTargetId::Window => 0,
                EventTargetId::Node(NodeId(id)) => id as i64,
            }
        };
        let raw_path: Vec<i64> = path.iter().copied().map(encode_target).collect();
        let target_raw = encode_target(target);

        let persistent_ev = engine.context.with(|ctx| {
            let begin: Function = ctx
                .globals()
                .get("__agentBrowserBeginHostDispatch")
                .catch(&ctx)
                .map_err(|e| RuntimeError::JavaScript(e.to_string()))?;
            let ev: Value = begin
                .call((
                    target_raw,
                    type_name,
                    bubbles,
                    cancelable,
                    raw_path,
                    no_listeners,
                ))
                .catch(&ctx)
                .map_err(|e| {
                    self.stop_reason()
                        .unwrap_or_else(|| RuntimeError::JavaScript(e.to_string()))
                })?;
            Ok::<_, RuntimeError>((!ev.is_null()).then(|| Persistent::save(&ctx, ev)))
        })?;

        let Some(persistent_ev) = persistent_ev else {
            self.drain_jobs(engine)?;
            return Ok(true);
        };

        let mut first_error: Option<RuntimeError> = None;

        'outer: for (step_target, pass, phase) in DocumentEvents::dispatch_steps(&path, bubbles) {
            let phase_code = phase as u8;
            if let Some(error) = self.stop_reason() {
                first_error = Some(error);
                break;
            }
            if dom.borrow().is_closed() {
                first_error = Some(RuntimeError::Closed);
                break;
            }
            let snapshot = dom
                .borrow()
                .events
                .snapshot_listeners(step_target, type_name, pass);
            if pass == EventPhase::Capturing && snapshot.is_empty() {
                continue;
            }
            let (stopped, immediate_stopped) = engine.context.with(|ctx| {
                let ev = persistent_ev
                    .clone()
                    .restore(&ctx)
                    .map_err(|e| RuntimeError::Engine(e.to_string()))?;
                let step_state: Function = ctx
                    .globals()
                    .get("__agentBrowserStepState")
                    .catch(&ctx)
                    .map_err(|e| RuntimeError::JavaScript(e.to_string()))?;
                let st: Vec<bool> = step_state
                    .call((ev,))
                    .catch(&ctx)
                    .map_err(|e| RuntimeError::JavaScript(e.to_string()))?;
                Ok::<_, RuntimeError>((st[0], st[1]))
            })?;
            if stopped {
                break;
            }

            let step_raw = encode_target(step_target);
            if pass == EventPhase::Bubbling {
                let inline_res = engine.context.with(|ctx| {
                    let ev = persistent_ev
                        .clone()
                        .restore(&ctx)
                        .map_err(|e| RuntimeError::Engine(e.to_string()))?;
                    let invoke_inline: Function = ctx
                        .globals()
                        .get("__agentBrowserInvokeHostInline")
                        .catch(&ctx)
                        .map_err(|e| RuntimeError::JavaScript(e.to_string()))?;
                    invoke_inline
                        .call::<_, ()>((ev, step_raw, phase_code))
                        .catch(&ctx)
                        .map_err(|e| {
                            self.stop_reason()
                                .unwrap_or_else(|| RuntimeError::JavaScript(e.to_string()))
                        })
                });
                if let Err(err) = inline_res {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                    if self.stop_reason().is_some() {
                        break 'outer;
                    }
                }
                if let Err(err) = self.drain_jobs(engine) {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                    if self.stop_reason().is_some() {
                        break 'outer;
                    }
                }
            }

            if immediate_stopped {
                continue;
            }

            for listener in snapshot {
                if let Some(error) = self.stop_reason() {
                    first_error = Some(error);
                    break 'outer;
                }
                let (_, imm) = engine.context.with(|ctx| {
                    let ev = persistent_ev
                        .clone()
                        .restore(&ctx)
                        .map_err(|e| RuntimeError::Engine(e.to_string()))?;
                    let step_state: Function = ctx
                        .globals()
                        .get("__agentBrowserStepState")
                        .catch(&ctx)
                        .map_err(|e| RuntimeError::JavaScript(e.to_string()))?;
                    let st: Vec<bool> = step_state
                        .call((ev,))
                        .catch(&ctx)
                        .map_err(|e| RuntimeError::JavaScript(e.to_string()))?;
                    Ok::<_, RuntimeError>((st[0], st[1]))
                })?;
                if imm {
                    break;
                }
                let active = {
                    let mut borrow = dom.borrow_mut();
                    if borrow.is_closed() {
                        first_error = Some(RuntimeError::Closed);
                        break 'outer;
                    }
                    let a = borrow.events.is_listener_active(step_target, listener.id);
                    if a && listener.options.once {
                        borrow
                            .events
                            .remove_listener_by_id(step_target, listener.id);
                    }
                    a
                };
                if !active {
                    continue;
                }
                let call_res = engine.context.with(|ctx| {
                    let ev = persistent_ev
                        .clone()
                        .restore(&ctx)
                        .map_err(|e| RuntimeError::Engine(e.to_string()))?;
                    let invoke_fn: Function = ctx
                        .globals()
                        .get("__agentBrowserInvokeHostListener")
                        .catch(&ctx)
                        .map_err(|e| RuntimeError::JavaScript(e.to_string()))?;
                    invoke_fn
                        .call::<_, ()>((
                            ev,
                            step_raw,
                            phase_code,
                            listener.callback_key as i64,
                            listener.options.passive,
                        ))
                        .catch(&ctx)
                        .map_err(|e| {
                            self.stop_reason()
                                .unwrap_or_else(|| RuntimeError::JavaScript(e.to_string()))
                        })
                });
                if let Err(err) = call_res {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                    if self.stop_reason().is_some() {
                        break 'outer;
                    }
                }
                if let Err(err) = self.drain_jobs(engine) {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                    if self.stop_reason().is_some() {
                        break 'outer;
                    }
                }
            }
        }

        let not_canceled = engine.context.with(|ctx| {
            let ev = persistent_ev
                .restore(&ctx)
                .map_err(|e| RuntimeError::Engine(e.to_string()))?;
            let end_fn: Function = ctx
                .globals()
                .get("__agentBrowserEndHostDispatch")
                .catch(&ctx)
                .map_err(|e| RuntimeError::JavaScript(e.to_string()))?;
            end_fn
                .call::<_, bool>((ev,))
                .catch(&ctx)
                .map_err(|e| RuntimeError::JavaScript(e.to_string()))
        })?;

        if let Some(err) = first_error {
            return Err(err);
        }
        Ok(not_canceled)
    }
}

impl Drop for PageRuntime {
    fn drop(&mut self) {
        self.close();
    }
}

/// Canonical WASM metering import module name (`src/wasm-metering.ts`).
pub const WASM_METER_MODULE: &str = "agent_browser_meter_v1";

/// Validates the 8-byte WebAssembly binary magic and version 1 header (`\0asm\x01\0\0\0`) (`src/wasm-metering.ts`).
pub fn validate_wasm_magic_header(bytes: &[u8]) -> Result<(), &'static str> {
    if bytes.len() > 1_048_576 {
        return Err("Unsupported or malformed WASM metering input");
    }
    if bytes.len() < 8 || &bytes[..8] != b"\0asm\x01\0\0\0" {
        return Err("Unsupported or malformed WASM metering input");
    }
    Ok(())
}

/// Page MediaStream track/stream quotas (`src/page-media-streams.ts`, `src/page-media.ts`, `src/page-storage.ts`).
pub const PAGE_MEDIA_STREAM_MAX_TRACKS: usize = 128;
pub const PAGE_MEDIA_STREAM_MAX_STREAMS: usize = 128;
pub const PAGE_MEDIA_STREAM_MAX_SOURCES: usize = 16;
pub const PAGE_MEDIA_STREAM_MAX_TRACKS_PER_STREAM: usize = 64;

pub fn validate_page_audio_source_settings(
    sample_rate: u32,
    channels: u8,
    tracks_in_stream: usize,
) -> Result<(u32, u8), &'static str> {
    if !(8_000..=96_000).contains(&sample_rate) || !matches!(channels, 1 | 2) {
        return Err("Invalid page audio source settings");
    }
    if tracks_in_stream > PAGE_MEDIA_STREAM_MAX_TRACKS_PER_STREAM {
        return Err("MediaStream track limit exceeded");
    }
    Ok((sample_rate, channels))
}

/// Page DOM method prototypes (`src/page-dom-methods.ts`) and event constructor quotas (`src/page-event-constructors.ts`).
pub const PAGE_DOM_METHODS_BOOTSTRAP_GLOBAL: &str = "__agentBrowserDomMethods";
pub const PAGE_DOM_PROTOTYPE_NAMES: [&str; 11] = [
    "Node",
    "Element",
    "HTMLElement",
    "HTMLFormElement",
    "SVGElement",
    "Document",
    "DocumentFragment",
    "DocumentType",
    "CharacterData",
    "Text",
    "Comment",
];
pub const PAGE_EVENT_CONSTRUCTOR_MAX_EVENTS: usize = 1_024;
pub const PAGE_EVENT_CONSTRUCTOR_MAX_DISPATCHES: usize = 8_192;
pub const PAGE_EVENT_CONSTRUCTOR_MAX_BINDINGS: usize = 4_096;

pub fn validate_page_event_constructor_limits(
    events: usize,
    dispatches: usize,
    bindings: usize,
) -> Result<(usize, usize, usize), &'static str> {
    if events > PAGE_EVENT_CONSTRUCTOR_MAX_EVENTS
        || dispatches > PAGE_EVENT_CONSTRUCTOR_MAX_DISPATCHES
        || bindings > PAGE_EVENT_CONSTRUCTOR_MAX_BINDINGS
    {
        return Err("Page event constructor limit exceeded");
    }
    Ok((events, dispatches, bindings))
}

/// Window global bridge aliases (`src/page-window-global.ts`) and network ES module MIME types (`src/page-network-modules.ts`).
pub const PAGE_WINDOW_GLOBAL_BRIDGE_NAME: &str = "__agentBrowserWindowGlobal";
pub const PAGE_WINDOW_GLOBAL_ALIASES: [&str; 4] = ["window", "self", "top", "parent"];
pub const PAGE_NETWORK_MODULE_MAX_FETCHES: usize = 128;
pub const PAGE_NETWORK_MODULE_MAX_ACTIVE_FETCHES: usize = 4;
pub const PAGE_NETWORK_MODULE_MAX_RESPONSE_BYTES: usize = 1_048_576;

fn data_script_source(
    url: &str,
    module: bool,
    limit: usize,
    integrity: Option<&agent_browser_net::IntegrityMetadata>,
    fallback: &'static encoding_rs::Encoding,
) -> Result<String, NetError> {
    use data_url::forgiving_base64::DecodeError;

    let data = data_url::DataUrl::process(url)
        .map_err(|_| NetError::InvalidUrl("Invalid script data URL".into()))?;
    let mime = data.mime_type();
    if matches!(mime.type_.as_str(), "audio" | "image" | "video")
        || mime.matches("text", "csv")
        || (module && !is_javascript_module_mime_type(&format!("{}/{}", mime.type_, mime.subtype)))
    {
        return Err(NetError::InvalidUrl("Blocked script MIME type".into()));
    }
    let mut bytes = Vec::new();
    data.decode(|chunk| {
        if chunk.len() > limit - bytes.len() {
            return Err(NetError::ResourceLimit(
                "Script exceeds the source byte limit".into(),
            ));
        }
        bytes.extend_from_slice(chunk);
        Ok(())
    })
    .map_err(|err| match err {
        DecodeError::WriteError(err) => err,
        DecodeError::InvalidBase64(_) => NetError::InvalidUrl("Invalid base64 script".into()),
    })?;
    if let Some(hash) = integrity
        && !agent_browser_net::verify_integrity(&bytes, hash, limit).unwrap_or(false)
    {
        return Err(NetError::InvalidUrl("Script integrity mismatch".into()));
    }
    let source = if module {
        encoding_rs::UTF_8.decode_with_bom_removal(&bytes).0
    } else {
        let encoding = mime
            .get_parameter("charset")
            .and_then(|label| encoding_rs::Encoding::for_label(label.as_bytes()))
            .unwrap_or(fallback);
        encoding.decode(&bytes).0
    };
    if source.len() > limit {
        return Err(NetError::ResourceLimit(
            "Script exceeds the source byte limit".into(),
        ));
    }
    Ok(source.into_owned())
}

#[derive(PartialEq, Eq)]
enum ScriptKind {
    Classic,
    Module,
    ImportMap,
    SpeculationRules,
}

fn has_script_text(tree: &DocumentTree, node: &agent_browser_dom::DocumentNode) -> bool {
    node.children.iter().any(|&id| {
        tree.get(id)
            .is_ok_and(|child| child.kind.is_text() && !child.data.is_empty())
    })
}

fn skip_classic_script(node: &agent_browser_dom::DocumentNode) -> bool {
    if !node.is_html_element() || node.attributes.is_empty() {
        return false;
    }
    let attr = |name| {
        node.attribute_index_ns(None, name)
            .map(|i| node.attributes[i].1.as_str())
    };
    if attr("nomodule").is_some() {
        return true;
    }
    let Some(event) = attr("event") else {
        return false;
    };
    let Some(target) = attr("for") else {
        return false;
    };
    let whitespace = [' ', '\t', '\n', '\x0c', '\r'];
    let event = event.trim_matches(whitespace);
    !target
        .trim_matches(whitespace)
        .eq_ignore_ascii_case("window")
        || !(event.eq_ignore_ascii_case("onload") || event.eq_ignore_ascii_case("onload()"))
}

fn script_kind(node: &agent_browser_dom::DocumentNode) -> Option<ScriptKind> {
    let attr = |name| {
        node.attribute_index_ns(None, name)
            .map(|i| node.attributes[i].1.as_str())
    };
    let ty = match attr("type") {
        Some("") => return Some(ScriptKind::Classic),
        Some(ty) if ty.eq_ignore_ascii_case("module") => return Some(ScriptKind::Module),
        Some(ty) if ty.eq_ignore_ascii_case("importmap") => return Some(ScriptKind::ImportMap),
        Some(ty) if ty.eq_ignore_ascii_case("speculationrules") => {
            return Some(ScriptKind::SpeculationRules);
        }
        Some(ty) => ty
            .trim_matches([' ', '\t', '\n', '\x0c', '\r'])
            .to_ascii_lowercase(),
        None => {
            if node.namespace_uri.as_deref() == Some(agent_browser_dom::HTML_NAMESPACE)
                && let Some(lang) = attr("language").filter(|s| !s.is_empty())
            {
                format!("text/{}", lang.to_ascii_lowercase())
            } else {
                return Some(ScriptKind::Classic);
            }
        }
    };
    javascript_mime_essence(&ty).then_some(ScriptKind::Classic)
}

#[must_use]
pub fn is_javascript_module_mime_type(mime: &str) -> bool {
    javascript_mime_essence(&mime.trim().to_ascii_lowercase())
}

fn javascript_mime_essence(mime: &str) -> bool {
    matches!(
        mime,
        "application/ecmascript"
            | "application/javascript"
            | "application/x-ecmascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "text/javascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
            | "text/x-ecmascript"
            | "text/x-javascript"
    )
}

/// Tracks synchronous WebAssembly call stack depth and enforces owned boundaries (`src/wasm-metering.ts`).
#[derive(Debug, Default)]
pub struct WasmCallDepth {
    depth: usize,
    boundaries: Vec<usize>,
    max_depth: usize,
}

impl WasmCallDepth {
    #[must_use]
    pub const fn new(max_depth: usize) -> Self {
        Self {
            depth: 0,
            boundaries: Vec::new(),
            max_depth,
        }
    }

    #[must_use]
    pub const fn depth(&self) -> usize {
        self.depth
    }

    pub fn enter(&mut self) -> Result<(), &'static str> {
        if self.boundaries.is_empty() {
            return Err("Unowned WASM entry");
        }
        if self.depth >= self.max_depth {
            return Err("WASM call depth limit exceeded");
        }
        self.depth += 1;
        Ok(())
    }

    pub fn leave(&mut self) -> Result<(), &'static str> {
        let Some(&base) = self.boundaries.last() else {
            return Err("Unbalanced WASM depth");
        };
        if self.depth <= base {
            return Err("Unbalanced WASM depth");
        }
        self.depth -= 1;
        Ok(())
    }

    pub fn run<R>(&mut self, operation: impl FnOnce(&mut Self) -> R) -> R {
        let base = self.depth;
        self.boundaries.push(base);
        let result = operation(self);
        self.depth = base;
        self.boundaries.pop();
        result
    }
}

/// SafeJS release evidence check labels (`src/safejs-release-evidence.ts`).
pub const SAFEJS_CORE_EVIDENCE_LABELS: &[&str] = &[
    "Realm-owned host aliases preserve identity and indexed reads",
    "Indexed capabilities remain live across evaluations",
    "Named writes reach native storage",
    "Named deletion reaches native storage",
    "Native named updates are visible without replacing the host object",
    "Named mutation cannot overwrite fixed members",
    "Explicit nested operations finish before the next guest statement",
    "Repeated close runs extension cleanup exactly once",
    "Closed realms reject further evaluation",
];

pub const SAFEJS_PAGE_EVIDENCE_LABELS: &[&str] = &[
    "Released extension setup preserves document, Window and owned console identity",
    "Owned console methods beyond the builtin sink remain available",
    "The shared console journal receives calls through the owned global",
    "Native label-targeted fill runs the released interpreter input handler",
    "Native click runs the released callback and updates the same document",
    "Retained timer arguments preserve guest identity, primitives and Window receiver",
    "Session-owned storage and history globals are declared and live",
    "Callback prefix cancellation prevents default without awaiting its pending async tail",
    "Reload closes the old extension owner while preserving session storage",
    "All released page owners close with no pending callbacks or timers",
];

pub const SAFEJS_MODULE_EVIDENCE_LABELS: &[&str] = &[
    "HTML module load completes without errors",
    "Inline modules mutate the native DOM in distinct scopes",
    "External entry imports its dependency",
    "Duplicate external entry evaluates and fetches once",
    "Modules keep document.currentScript null",
    "Thrown module error is surfaced without success",
    "All fixture owners close",
];

pub fn validate_safejs_release_evidence_labels(
    core: &[&str],
    page: &[&str],
    module: &[&str],
) -> Result<(), &'static str> {
    if !SAFEJS_CORE_EVIDENCE_LABELS
        .iter()
        .all(|required| core.contains(required))
    {
        return Err("Missing required SafeJS core evidence label");
    }
    if !SAFEJS_PAGE_EVIDENCE_LABELS
        .iter()
        .all(|required| page.contains(required))
    {
        return Err("Missing required SafeJS page evidence label");
    }
    if !SAFEJS_MODULE_EVIDENCE_LABELS
        .iter()
        .all(|required| module.contains(required))
    {
        return Err("Missing required SafeJS module evidence label");
    }
    Ok(())
}

/// Page runtime adapter and script budget profiles (`src/page-runtime-selection.ts`, `src/safejs.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageRuntimeAdapter {
    Legacy,
    Extension,
}

pub fn validate_page_runtime_adapter(
    value: Option<&str>,
) -> Result<PageRuntimeAdapter, &'static str> {
    match value.unwrap_or("legacy") {
        "legacy" => Ok(PageRuntimeAdapter::Legacy),
        "extension" => Ok(PageRuntimeAdapter::Extension),
        _ => Err("Invalid page runtime adapter"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptBudgetProfile {
    BoundedV1,
    LargeSourceV1,
    ApplicationV1,
    ApplicationUnicodeV1,
    ApplicationMediaV1,
}

pub fn resolve_script_budget_profile(
    profile: &str,
) -> Result<(ScriptBudgetProfile, usize), &'static str> {
    match profile {
        "bounded-v1" => Ok((ScriptBudgetProfile::BoundedV1, 262_144)),
        "large-source-v1" => Ok((ScriptBudgetProfile::LargeSourceV1, 1_048_576)),
        "application-v1" => Ok((ScriptBudgetProfile::ApplicationV1, 2_097_152)),
        "application-unicode-v1" => Ok((ScriptBudgetProfile::ApplicationUnicodeV1, 4_194_304)),
        "application-media-v1" => Ok((ScriptBudgetProfile::ApplicationMediaV1, 8_388_608)),
        _ => Err("Invalid script budget profile"),
    }
}

/// User timing, performance clock, idle callbacks, and abort signal limits (`src/page-user-timing.ts`, `src/page-performance.ts`, `src/page-idle-callbacks.ts`, `src/page-abort-signals.ts`).
pub const USER_TIMING_MAX_ENTRIES: usize = 256;
pub const USER_TIMING_MAX_CREATED: usize = 1024;
pub const USER_TIMING_MAX_NAME_CODE_UNITS: usize = 1024;
pub const USER_TIMING_MAX_DETAIL_BYTES: usize = 8192;
pub const PAGE_CLOCK_PRECISION_MS: f64 = 0.1;

pub const IDLE_CALLBACK_MAX_ACTIVE: usize = 128;
pub const IDLE_CALLBACK_MAX_SCHEDULED: usize = 4096;
pub const IDLE_CALLBACK_MAX_CALLBACKS: usize = 1024;
pub const IDLE_CALLBACK_MAX_PENDING_CALLBACKS: usize = 128;

pub const PAGE_ABORT_SIGNAL_MAX_SIGNALS: usize = 256;
pub const PAGE_ABORT_SIGNAL_MAX_SUBSCRIPTIONS: usize = 1024;

pub const LEGACY_NAVIGATION_TIMING_NAMES: &[&str] = &[
    "navigationStart",
    "unloadEventStart",
    "unloadEventEnd",
    "redirectStart",
    "redirectEnd",
    "fetchStart",
    "domainLookupStart",
    "domainLookupEnd",
    "connectStart",
    "connectEnd",
    "secureConnectionStart",
    "requestStart",
    "responseStart",
    "responseEnd",
    "domLoading",
    "domInteractive",
    "domContentLoadedEventStart",
    "domContentLoadedEventEnd",
    "domComplete",
    "loadEventStart",
    "loadEventEnd",
];

pub fn is_legacy_navigation_timing_name(name: &str) -> bool {
    LEGACY_NAVIGATION_TIMING_NAMES.contains(&name)
}

pub fn coarsen_page_clock_ms(value: f64) -> Result<f64, &'static str> {
    if !value.is_finite() {
        return Err("Invalid page clock reading");
    }
    let result = (value * 10.0).floor() / 10.0;
    if !result.is_finite() {
        return Err("Invalid page clock reading");
    }
    Ok(result)
}

pub fn normalize_idle_callback_timeout(value: Option<f64>) -> u32 {
    let Some(v) = value else {
        return 0;
    };
    if !v.is_finite() {
        return 0;
    }
    let truncated = v.trunc() as i128;
    let rem = ((truncated % 4_294_967_296) + 4_294_967_296) % 4_294_967_296;
    rem as u32
}

pub fn validate_page_abort_signal_limits(
    max_signals: Option<usize>,
    max_subscriptions: Option<usize>,
) -> Result<(usize, usize), &'static str> {
    let sigs = max_signals.unwrap_or(PAGE_ABORT_SIGNAL_MAX_SIGNALS);
    let subs = max_subscriptions.unwrap_or(PAGE_ABORT_SIGNAL_MAX_SUBSCRIPTIONS);
    if sigs == 0 || sigs > PAGE_ABORT_SIGNAL_MAX_SIGNALS * 16 {
        return Err("Invalid abort signal limit");
    }
    if subs == 0 || subs > PAGE_ABORT_SIGNAL_MAX_SUBSCRIPTIONS * 16 {
        return Err("Invalid abort subscription limit");
    }
    Ok((sigs, subs))
}

/// Animation frame, blob, console, timer, scroll, traversal, URL, worker, WebSocket, XHR, and media-device rules (`src/page-*.ts`).
pub const ANIMATION_FRAME_MAX_ACTIVE: usize = 128;
pub const ANIMATION_FRAME_MAX_SCHEDULED: usize = 4096;
pub const ANIMATION_FRAME_MAX_CALLBACKS: usize = 1024;
pub const ANIMATION_FRAME_MAX_PENDING_CALLBACKS: usize = 128;
pub const ANIMATION_FRAME_INTERVAL_MS: f64 = 1000.0 / 60.0;

pub fn normalize_animation_frame_handle(value: f64) -> u32 {
    normalize_idle_callback_timeout(Some(value))
}

pub const PAGE_BLOB_MAX_BLOBS: usize = 128;
pub const PAGE_BLOB_MAX_PARTS: usize = 256;
pub const PAGE_BLOB_MAX_BYTES: usize = 2_097_152;
pub const PAGE_BLOB_MAX_RETAINED_BYTES: usize = 4_194_304;
pub const PAGE_BLOB_MAX_OBJECT_URLS: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleLevel {
    Debug,
    Log,
    Info,
    Warning,
    Error,
}

pub fn console_level_rank(level: &str) -> Result<(ConsoleLevel, u8), &'static str> {
    match level {
        "debug" => Ok((ConsoleLevel::Debug, 0)),
        "log" => Ok((ConsoleLevel::Log, 1)),
        "info" => Ok((ConsoleLevel::Info, 1)),
        "warning" => Ok((ConsoleLevel::Warning, 2)),
        "error" => Ok((ConsoleLevel::Error, 3)),
        _ => Err("Invalid console level"),
    }
}

pub const CONSOLE_DEFAULT_MAX_ENTRIES: usize = 256;
pub const CONSOLE_MAX_ENTRIES: usize = 1024;
pub const CONSOLE_DEFAULT_MAX_CODE_UNITS: usize = 65_536;
pub const CONSOLE_MAX_CODE_UNITS: usize = 262_144;

pub fn validate_console_limits(
    max_entries: Option<usize>,
    max_code_units: Option<usize>,
    max_entry_code_units: Option<usize>,
) -> Result<(usize, usize, usize), &'static str> {
    let entries = max_entries.unwrap_or(CONSOLE_DEFAULT_MAX_ENTRIES);
    let units = max_code_units.unwrap_or(CONSOLE_DEFAULT_MAX_CODE_UNITS);
    let entry_units = max_entry_code_units.unwrap_or(4096);
    if entries == 0 || entries > CONSOLE_MAX_ENTRIES {
        return Err("Invalid console limit");
    }
    if units == 0 || units > CONSOLE_MAX_CODE_UNITS {
        return Err("Invalid console limit");
    }
    if entry_units == 0 || entry_units > 16_384 {
        return Err("Invalid console limit");
    }
    if entry_units > units {
        return Err("Console entry limit exceeds retention limit");
    }
    Ok((entries, units, entry_units))
}

pub const PAGE_TIMER_MAX_ACTIVE: usize = 128;
pub const PAGE_TIMER_MAX_SCHEDULED: usize = 4096;
pub const PAGE_TIMER_MAX_CALLBACKS: usize = 1024;
pub const PAGE_TIMER_MAX_ARGUMENTS: usize = 32;

pub fn validate_page_timer_limits(
    max_active: Option<usize>,
    max_scheduled: Option<usize>,
) -> Result<(usize, usize), &'static str> {
    let active = max_active.unwrap_or(PAGE_TIMER_MAX_ACTIVE);
    let scheduled = max_scheduled.unwrap_or(PAGE_TIMER_MAX_SCHEDULED);
    if active == 0 || active > PAGE_TIMER_MAX_ACTIVE * 16 {
        return Err("Invalid page timer limits");
    }
    if scheduled == 0 || scheduled > PAGE_TIMER_MAX_SCHEDULED * 16 {
        return Err("Invalid page timer limits");
    }
    Ok((active, scheduled))
}

pub const PAGE_SCROLL_MAX_REQUESTS: usize = 4096;
pub const PAGE_SCROLL_MAX_EVENTS: usize = 4096;

pub fn normalize_scroll_coordinate(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

pub fn validate_scroll_behavior(behavior: Option<&str>) -> Result<&'static str, &'static str> {
    match behavior.unwrap_or("auto") {
        "auto" => Ok("auto"),
        "instant" => Ok("instant"),
        "smooth" => Err("Smooth scrolling is not implemented"),
        _ => Err("Invalid scroll behavior"),
    }
}

pub const PAGE_TRAVERSAL_MAX_PENDING: usize = 8;
pub const PAGE_TRAVERSAL_MAX_REQUESTS: usize = 256;

pub fn validate_page_traversal_delta(delta: i64) -> Result<i32, &'static str> {
    i32::try_from(delta).map_err(|_| "Invalid page traversal delta")
}

pub fn validate_page_navigation_url(url: &str) -> Result<&str, &'static str> {
    if url.len() > 16_384 {
        return Err("Invalid page navigation");
    }
    Ok(url)
}

pub const PAGE_URL_MAX_URLS: usize = 128;
pub const PAGE_URL_MAX_SEARCH_PARAMS: usize = 256;
pub const PAGE_URL_MAX_INPUT_CODE_UNITS: usize = 16_384;
pub const PAGE_URL_MAX_WORK: usize = 2_000_000;

pub const PAGE_WORKER_MAX_ACTIVE: usize = 4;
pub const PAGE_WORKER_MAX_CREATED: usize = 16;
pub const PAGE_WORKER_MAX_MESSAGES: usize = 4096;
pub const PAGE_WORKER_BINARY_MAX_MESSAGE_BYTES: usize = 1_048_576;

pub const PAGE_WEBSOCKET_CHECK_LABELS: &[&str] = &[
    "Guest constructor, Window identity and readonly constants",
    "Invalid URLs and protocols fail before transport effects",
    "Connecting state, URL, origin and offered protocol propagation",
    "Open event receiver, target and ready state",
    "Text send reaches the in-memory connection",
    "Text message data, origin and event receiver",
    "Typed-array views and ArrayBuffer sends copy guest bytes",
    "ArrayBuffer receive copies transport bytes",
    "Listener ordering, once, deduplication and removal",
    "Close validation and open-to-closed transition",
    "Connecting close cancels and cleans a late connection",
    "Bootstrap authority is one-shot and not exposed on instances",
    "Document cleanup suppresses already queued message callbacks",
    "Realm cleanup aborts the connection without post-close callbacks",
    "All fixture owners and in-memory resources finish cleanup",
];

pub const PAGE_XHR_MAX_OBJECTS: usize = 64;
pub const PAGE_XHR_MAX_HEADERS: usize = 128;
pub const PAGE_XHR_MAX_HEADER_BYTES: usize = 16_384;
pub const PAGE_XHR_MAX_TIMEOUT_MS: usize = 5000;

pub const FORBIDDEN_XHR_HEADERS: &[&str] = &[
    "accept-charset",
    "accept-encoding",
    "access-control-request-headers",
    "access-control-request-method",
    "connection",
    "content-length",
    "cookie",
    "cookie2",
    "date",
    "dnt",
    "expect",
    "host",
    "keep-alive",
    "origin",
    "referer",
    "set-cookie",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "via",
];

pub fn is_forbidden_xhr_header(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    FORBIDDEN_XHR_HEADERS.contains(&lower.as_str())
}

pub fn supports_page_media_devices(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.starts_with("https://") {
        return trimmed.len() > "https://".len();
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host = if authority.starts_with('[') {
            authority
                .find(']')
                .map(|idx| &authority[..=idx])
                .unwrap_or(authority)
        } else {
            authority.split(':').next().unwrap_or(authority)
        };
        let host_lower = host.to_ascii_lowercase();
        if host_lower == "localhost" || host_lower.ends_with(".localhost") || host_lower == "[::1]"
        {
            return true;
        }
        if let Some(suffix) = host_lower.strip_prefix("127.") {
            let parts: Vec<&str> = suffix.split('.').collect();
            return parts.len() == 3
                && parts
                    .iter()
                    .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
        }
    }
    false
}

/// Script blank frames, CSP policy nonces, loading options, node iterators, and storage index coercion (`src/script-*.ts`).
pub const BLANK_FRAME_MAX_ATTEMPTS: usize = 16;
pub const SCRIPT_CSP_MAX_HEADER_FIELDS: usize = 64;
pub const SCRIPT_CSP_MAX_POLICY_CODE_UNITS: usize = 32_768;
pub const SCRIPT_CSP_MAX_POLICIES: usize = 64;
pub const SCRIPT_CSP_MAX_DIRECTIVES: usize = 1024;
pub const SCRIPT_CSP_MAX_SOURCES: usize = 4096;
pub const NODE_ITERATOR_MAX_CREATED: usize = 256;
pub const NODE_ITERATOR_MAX_WORK: usize = 100_000;

pub fn is_valid_script_csp_nonce(nonce: &str) -> bool {
    if nonce.is_empty() || nonce.len() > 1024 {
        return false;
    }
    let trimmed = nonce
        .strip_suffix("==")
        .unwrap_or_else(|| nonce.strip_suffix('=').unwrap_or(nonce));
    !trimmed.is_empty()
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'_' | b'-'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptLoadingLimits {
    pub max_scripts: usize,
    pub max_external: usize,
    pub max_source_bytes: usize,
    pub navigation_timeout_ms: usize,
}

pub fn validate_script_loading_options(
    max_scripts: Option<usize>,
    max_external: Option<usize>,
    max_source_bytes: Option<usize>,
    navigation_timeout_ms: Option<usize>,
) -> Result<ScriptLoadingLimits, &'static str> {
    let scripts = max_scripts.unwrap_or(256);
    let external = max_external.unwrap_or(64);
    let source_bytes = max_source_bytes.unwrap_or(8_388_608);
    let timeout = navigation_timeout_ms.unwrap_or(300_000);
    if scripts == 0 || scripts > 256 {
        return Err("Invalid script loading options");
    }
    if external == 0 || external > 64 {
        return Err("Invalid script loading options");
    }
    if source_bytes == 0 || source_bytes > 8_388_608 {
        return Err("Invalid script loading options");
    }
    if timeout == 0 || timeout > 300_000 {
        return Err("Invalid script loading options");
    }
    Ok(ScriptLoadingLimits {
        max_scripts: scripts,
        max_external: external,
        max_source_bytes: source_bytes,
        navigation_timeout_ms: timeout,
    })
}

pub fn normalize_storage_key_index(value: f64) -> u32 {
    normalize_idle_callback_timeout(Some(value))
}

/// Page focus binding limits (`src/page-focus.ts`), screen properties (`src/page-screen.ts`),
/// and consented passkey exclusion errors (`src/passkey-exclusion-error.ts`).
pub const PAGE_FOCUS_MAX_BINDINGS: usize = 4_096;
pub const PAGE_SCREEN_COLOR_DEPTH: u32 = 24;
pub const PAGE_SCREEN_PROPERTIES: [&str; 6] = [
    "width",
    "height",
    "availWidth",
    "availHeight",
    "colorDepth",
    "pixelDepth",
];

pub fn validate_page_focus_max_bindings(
    max_bindings: Option<usize>,
) -> Result<usize, &'static str> {
    let max = max_bindings.unwrap_or(PAGE_FOCUS_MAX_BINDINGS);
    if max == 0 || max > PAGE_FOCUS_MAX_BINDINGS {
        return Err("Invalid page focus bridge");
    }
    Ok(max)
}

pub fn resolve_page_screen_property(
    property: &str,
    viewport_width: u32,
    viewport_height: u32,
) -> Option<u32> {
    match property {
        "width" | "availWidth" => Some(viewport_width),
        "height" | "availHeight" => Some(viewport_height),
        "colorDepth" | "pixelDepth" => Some(PAGE_SCREEN_COLOR_DEPTH),
        _ => None,
    }
}

pub fn create_consented_passkey_exclusion_error() -> (&'static str, &'static str) {
    (
        "InvalidStateError",
        "Ephemeral authenticator operation denied",
    )
}

/// Node WASM call, memory, and module admission bounds (`src/node-wasm-calls.ts`, `src/node-wasm-memories.ts`, `src/node-wasm-modules.ts`).
pub const WASM_CALL_MAX_CONCURRENT: usize = 64;
pub const WASM_CALL_MAX_ARGUMENTS: usize = 4_096;
pub const WASM_MEMORY_PAGE_BYTES: usize = 65_536;
pub const WASM_MEMORY_MAX_MEMORIES: usize = 8;
pub const WASM_MEMORY_MAX_PAGES: usize = 2_048;
pub const WASM_MEMORY_MAX_GROW_CALLS: usize = 4_096;
pub const WASM_MODULE_MAX_MODULES: usize = 8;
pub const WASM_MODULE_MAX_IMPORTS: usize = 256;
pub const WASM_MODULE_MAX_EXPORTS: usize = 4_096;
pub const WASM_MODULE_MAX_PARAMETERS: usize = 64;
pub const WASM_MODULE_MAX_RESULTS: usize = 16;

pub fn validate_wasm_memory_pages(
    initial: usize,
    maximum: Option<usize>,
) -> Result<(usize, usize), &'static str> {
    let max = maximum.unwrap_or(WASM_MEMORY_MAX_PAGES);
    if initial > max {
        return Err("WASM memory minimum exceeds maximum");
    }
    if max > WASM_MEMORY_MAX_PAGES {
        return Err("WASM memory limit exceeded");
    }
    Ok((initial, max))
}

#[must_use]
pub fn is_wasm_numeric_valtype(valtype: u8) -> bool {
    matches!(valtype, 0x7c..=0x7f)
}

/// Page WASM bridge limits (`src/page-wasm.ts`), Web Audio constructors (`src/page-web-audio.ts`),
/// and passkey outer options (`src/page-passkeys.ts`).
pub const PAGE_WASM_MAX_SOURCE_BYTES: usize = 1_048_576;
pub const PAGE_WEB_AUDIO_MAX_CONTEXTS: usize = 4;
pub const PAGE_WEB_AUDIO_BOOTSTRAP_GLOBAL: &str = "__agentBrowserWebAudioBootstrap";
pub const PAGE_AUDIO_CONSTRUCTOR_NAMES: [&str; 8] = [
    "AudioContext",
    "AudioNode",
    "AudioParam",
    "OscillatorNode",
    "GainNode",
    "MediaStreamAudioDestinationNode",
    "AudioBuffer",
    "AudioBufferSourceNode",
];

pub fn validate_page_wasm_source_bytes(byte_length: usize) -> Result<usize, &'static str> {
    if byte_length > PAGE_WASM_MAX_SOURCE_BYTES {
        return Err("WASM source byte limit exceeded");
    }
    Ok(byte_length)
}

#[must_use]
pub fn is_supported_page_wasm_export_kind(kind: &str) -> bool {
    matches!(kind, "function" | "memory")
}

pub fn validate_page_passkey_outer_options(
    has_public_key: bool,
    mediation: Option<&str>,
) -> Result<(), &'static str> {
    if !has_public_key {
        return Err("Invalid passkey options");
    }
    if let Some(m) = mediation
        && !matches!(m, "optional" | "required")
    {
        return Err("Passkey requirement is not supported");
    }
    Ok(())
}

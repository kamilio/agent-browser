//! QuickJS <-> Rust DOM, Network/CSP/Cookies, ES6 Module Loader, and Event Loop bridge.

#[path = "document_stream.rs"]
mod document_stream;
#[path = "fetch_upload.rs"]
mod fetch_upload;
#[path = "inserted_scripts.rs"]
mod inserted_scripts;
pub(crate) use inserted_scripts::PreparedKind;

use agent_browser_dom::{
    DocumentEvents, DocumentQueries, DocumentTree, DomError, EventPhase, EventTargetId,
    ListenerOptions, NodeId, insert_adjacent_html, parse_html_document, set_inner_html,
    set_outer_html,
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
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
};

#[derive(Debug)]
struct FrameTimerScope {
    containers: Vec<(NodeId, NodeId)>,
    checked: std::cell::Cell<Option<(u64, bool)>>,
}

impl FrameTimerScope {
    fn connected(&self, tree: &DocumentTree) -> bool {
        let revision = tree.revision();
        if let Some((previous, active)) = self.checked.get()
            && previous == revision
        {
            return active;
        }
        let active = self
            .containers
            .iter()
            .all(|&(owner, element)| tree.contains(owner, element));
        self.checked.set(Some((revision, active)));
        active
    }
}

#[derive(Clone, Debug)]
pub struct ScheduledTimer {
    pub id: u64,
    pub due_ms: u64,
    pub interval_ms: Option<u64>,
    pub is_raf: bool,
}

#[derive(Clone)]
enum ViolationSource {
    ScriptElement,
    Navigation(String),
    Handler(String),
    Eval(String),
}

struct JavascriptNavigation {
    url: String,
    element: NodeId,
    location: (String, i32, i32),
}

struct ScriptViolation {
    doc: NodeId,
    element: NodeId,
    policy: std::sync::Arc<str>,
    source: ViolationSource,
    sample: String,
    position: (usize, usize),
    url: String,
}

fn strip_csp_url(input: &str, source_file: bool) -> String {
    ada_url::Url::parse(input, None)
        .ok()
        .map(|mut url| match url.protocol() {
            "http:" | "https:" | "ws:" | "wss:" => {
                let _ = url.set_username(Some(""));
                let _ = url.set_password(Some(""));
                url.set_hash(None);
                if source_file {
                    url.set_search(None);
                }
                url.href().to_owned()
            }
            _ => url.protocol().trim_end_matches(':').to_owned(),
        })
        .unwrap_or_default()
}

#[derive(Clone, Debug)]
pub struct VirtualResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

pub(crate) fn b64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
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

impl VirtualResponse {
    fn fetch_result(&self, url: String, cookies: String) -> Vec<String> {
        let headers = self
            .headers
            .iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect::<Vec<_>>()
            .join("\n");
        fetch_result(url, cookies, self.status, &self.body, headers)
    }
}

fn fetch_result(
    url: String,
    cookies: String,
    status: u16,
    body: &[u8],
    headers: String,
) -> Vec<String> {
    let text = String::from_utf8_lossy(body);
    let encoded = matches!(text, std::borrow::Cow::Owned(_)).then(|| b64_encode(body));
    let mut result = vec![url, status.to_string(), text.into_owned(), cookies];
    if headers.is_empty() {
        result.extend(encoded);
    } else {
        result.push(encoded.unwrap_or_default());
        result.push(headers);
    }
    result
}

// Fetch's single byte range permits only HTTP spaces and tabs around delimiters.
fn blob_range(header: &str, len: usize) -> Option<std::ops::Range<usize>> {
    let (unit, value) = header.split_once('=')?;
    if unit.trim_matches([' ', '\t']) != "bytes" {
        return None;
    }
    let (first, last) = value.split_once('-')?;
    let first = first.trim_matches([' ', '\t']);
    let last = last.trim_matches([' ', '\t']);
    let decimal = |s: &str| {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<usize>().unwrap_or(usize::MAX))
    };
    let (start, end) = if first.is_empty() {
        (len.saturating_sub(decimal(last)?), len)
    } else {
        let end = if last.is_empty() {
            len
        } else {
            decimal(last)?.saturating_add(1).min(len)
        };
        (decimal(first)?, end)
    };
    (start < end).then_some(start..end)
}

struct BlobUrl {
    bytes: Vec<u8>,
    mime: String,
}

impl BlobUrl {
    fn module_source(&self, limit: usize) -> Result<String, NetError> {
        if !crate::is_javascript_module_mime_type(self.mime.split(';').next().unwrap_or("")) {
            return Err(NetError::InvalidUrl(
                "Blob module requires a JavaScript MIME type".into(),
            ));
        }
        if self.bytes.len() > limit {
            return Err(NetError::ResourceLimit(
                "Module exceeds the source byte limit".into(),
            ));
        }
        Ok(self.script_text())
    }

    fn script_text(&self) -> String {
        let bytes = self
            .bytes
            .strip_prefix(b"\xef\xbb\xbf")
            .unwrap_or(&self.bytes);
        // QuickJS appends a NUL when compiling the source.
        let mut source = Vec::with_capacity(bytes.len() + 1);
        source.extend_from_slice(bytes);
        String::from_utf8(source)
            .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
    }

    fn fetch(
        &self,
        ctx: &Ctx<'_>,
        url: String,
        method: &str,
        range: Option<&str>,
    ) -> JsResult<Vec<String>> {
        if method != "GET" {
            return Err(Exception::throw_type(ctx, "Blob URLs require GET"));
        }
        let bytes = &self.bytes;
        let len = bytes.len();
        let mut headers = format!("content-type: {}", self.mime);
        let (status, body) = if let Some(value) = range {
            let range = blob_range(value, len)
                .ok_or_else(|| Exception::throw_type(ctx, "Invalid blob range"))?;
            headers.push_str(&format!(
                "\ncontent-range: bytes {}-{}/{len}",
                range.start,
                range.end - 1
            ));
            (206, &bytes[range])
        } else {
            (200, bytes.as_slice())
        };
        headers.push_str(&format!("\ncontent-length: {}", body.len()));
        Ok(fetch_result(url, String::new(), status, body, headers))
    }
}

pub struct DomState {
    pub(crate) range_text_check: Option<rquickjs::Persistent<Object<'static>>>,
    pub(crate) async_fetch: crate::async_fetch::AsyncFetchResponses,
    pub tree: DocumentTree,
    pub events: DocumentEvents,
    pub cookies: CookieJar,
    pub csp: ContentSecurityPolicy,
    frame_policies: HashMap<NodeId, ContentSecurityPolicy>,
    script_violations: HashMap<u64, ScriptViolation>,
    javascript_navigations: HashMap<u64, JavascriptNavigation>,
    pub network_policy: NetworkPolicy,
    pub modules: HashMap<String, String>,
    classic_sources: HashMap<String, String>,
    module_http_requests: usize,
    pub import_map: HashMap<String, String>,
    scoped_imports: BTreeMap<String, HashMap<String, String>>,
    pub(crate) source_url: String,
    pub(crate) authenticator: Option<Rc<dyn agent_browser_net::authenticator::PasskeyProvider>>,
    cross_origin_redirects: std::collections::HashSet<String>,
    pub(crate) unstarted_scripts: HashSet<NodeId>,
    pub(crate) pending_scripts: Vec<inserted_scripts::PendingScript>,
    pub(crate) load_waiting_for_scripts: bool,
    pub(crate) current_script: Option<NodeId>,
    pub(crate) inline_script_positions: Vec<(usize, (usize, usize))>,
    pub(crate) module_bases: HashMap<String, String>,
    blob_urls: HashMap<String, Rc<BlobUrl>>,
    pub virtual_responses: HashMap<String, VirtualResponse>,
    pub(crate) module_fetch_failed: std::cell::Cell<bool>,
    pub(crate) first_missing_offline_resource: Option<String>,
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
    pub live_load_deadline: Option<std::time::Instant>,
    pub viewport_width: f32,
    pub viewport_height: f32,
    pub evaluated_modules: std::collections::BTreeSet<String>,
    pub cached_layout: Option<(u64, u32, u32, LayoutTree)>,
    pub cached_node_style: Option<(u64, u32, u32, NodeId, agent_browser_layout::ComputedStyle)>,
    pub navigation_history: Vec<(String, String)>,
    pub navigation_history_cursor: usize,
    pub navigation_history_revision: u64,
    pub navigation_history_truncates_forward: bool,
    pub wasm_instances: BTreeMap<u32, crate::wasm_runtime::WasmModuleInterpreter>,
    pub next_wasm_instance_id: u32,
}

impl DomState {
    fn module_fetch_error(&self, ctx: &Ctx<'_>, message: &str) -> JsError {
        self.module_fetch_failed.set(true);
        Exception::throw_type(ctx, message)
    }

    pub(crate) fn blob_module_source(&self, url: &str, limit: usize) -> Result<String, NetError> {
        let key = url.split('#').next().unwrap_or(url);
        let blob = self
            .blob_urls
            .get(key)
            .ok_or_else(|| NetError::InvalidUrl("Revoked or unknown Blob module URL".into()))?;
        blob.module_source(limit)
    }

    pub(crate) fn script_source(&self, url: &str) -> Option<String> {
        if url.starts_with("blob:") {
            self.blob_urls
                .get(url.split('#').next().unwrap_or(url))
                .map(|blob| blob.script_text())
        } else {
            self.modules
                .get(url)
                .or_else(|| self.classic_sources.get(url))
                .cloned()
        }
    }

    pub(crate) fn remember_script(&mut self, url: String, source: String, crossed_origin: bool) {
        if crossed_origin {
            self.cross_origin_redirects.insert(url.clone());
        } else {
            self.cross_origin_redirects.remove(&url);
        }
        self.classic_sources.insert(url, source);
    }

    pub(crate) fn muted_script_errors(&self, src: &str) -> bool {
        if self.cross_origin_redirects.contains(src) {
            return true;
        }
        // Blob sources come from this document's object URL store. Fetch also
        // returns a basic response for data URLs.
        if src.starts_with("blob:") || src.starts_with("data:") {
            return false;
        }
        let Ok(doc) = ada_url::Url::parse(&self.source_url, None) else {
            return true;
        };
        let Ok(script) = ada_url::Url::parse(src, None) else {
            return true;
        };
        let origin = doc.origin();
        origin.as_str() == "null" || origin != script.origin()
    }

    pub(crate) fn error_location(
        &self,
        ctx: &Ctx<'_>,
        error: rquickjs::qjs::JSValue,
    ) -> JsResult<Option<rquickjs::convert::List<(String, i32, i32)>>> {
        let (mut line, mut column) = (0, 0);
        // The engine returns an owned filename string, or undefined for an unknown location.
        let filename = unsafe {
            rquickjs::Value::from_raw(
                ctx.clone(),
                rquickjs::qjs::JS_GetErrorLocation(
                    ctx.as_raw().as_ptr(),
                    error,
                    &mut line,
                    &mut column,
                ),
            )
        };
        self.map_script_location(filename, line, column)
    }

    fn binding_location(&self, ctx: &Ctx<'_>) -> JsResult<(String, i32, i32)> {
        let (mut line, mut column) = (0, 0);
        let filename = unsafe {
            rquickjs::Value::from_raw(
                ctx.clone(),
                rquickjs::qjs::JS_GetBindingCallerLocationOutside(
                    ctx.as_raw().as_ptr(),
                    c"agent-browser:page-init".as_ptr(),
                    &mut line,
                    &mut column,
                ),
            )
        };
        Ok(self
            .map_script_location(filename, line, column)?
            .map(|loc| loc.0)
            .unwrap_or_default())
    }

    fn map_script_location(
        &self,
        filename: rquickjs::Value<'_>,
        mut line: i32,
        mut column: i32,
    ) -> JsResult<Option<rquickjs::convert::List<(String, i32, i32)>>> {
        if filename.is_exception() {
            return Err(JsError::Exception);
        }
        let Some(filename) = filename.as_string() else {
            return Ok(None);
        };
        let mut filename = filename.to_string()?;
        if filename.starts_with("<inserted-module-") && self.module_bases.contains_key(&filename) {
            filename.clone_from(&self.source_url);
        }
        let index = filename
            .strip_prefix("<inline-module-")
            .and_then(|s| s.strip_suffix('>'))
            .or_else(|| {
                filename
                    .strip_prefix(self.source_url.as_str())?
                    .strip_prefix("#inline-script-")
            })
            .and_then(|s| s.parse::<usize>().ok());
        if let Some(index) = index
            && let Ok(i) = self
                .inline_script_positions
                .binary_search_by_key(&index, |s| s.0)
        {
            let (start_line, start_column) = self.inline_script_positions[i].1;
            if line == 1 {
                column += start_column as i32 - 1;
            }
            line += start_line as i32 - 1;
            filename.clone_from(&self.source_url);
        }
        Ok(Some(rquickjs::convert::List((filename, line, column))))
    }

    pub fn new(tree: DocumentTree) -> Self {
        let initial_url = tree.url().unwrap_or("about:blank").to_owned();
        Self {
            range_text_check: None,
            async_fetch: crate::async_fetch::AsyncFetchResponses::default(),
            tree,
            events: DocumentEvents::new(true, 4096),
            cookies: CookieJar::default(),
            csp: ContentSecurityPolicy::new(),
            frame_policies: HashMap::new(),
            script_violations: HashMap::new(),
            javascript_navigations: HashMap::new(),
            network_policy: NetworkPolicy::default(),
            modules: HashMap::new(),
            classic_sources: HashMap::new(),
            module_http_requests: 0,
            import_map: HashMap::new(),
            scoped_imports: BTreeMap::new(),
            source_url: initial_url.clone(),
            authenticator: None,
            cross_origin_redirects: Default::default(),
            unstarted_scripts: HashSet::new(),
            pending_scripts: Vec::new(),
            load_waiting_for_scripts: false,
            current_script: None,
            inline_script_positions: Vec::new(),
            module_bases: HashMap::new(),
            blob_urls: HashMap::new(),
            virtual_responses: HashMap::new(),
            module_fetch_failed: Default::default(),
            first_missing_offline_resource: None,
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
            live_load_deadline: None,
            viewport_width: 1280.0,
            viewport_height: 720.0,
            evaluated_modules: std::collections::BTreeSet::new(),
            cached_layout: None,
            cached_node_style: None,
            navigation_history: vec![(initial_url, "null".to_owned())],
            navigation_history_cursor: 0,
            navigation_history_revision: 0,
            navigation_history_truncates_forward: false,
            wasm_instances: BTreeMap::new(),
            next_wasm_instance_id: 1,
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

    pub fn computed_property(&mut self, id: NodeId, prop: &str) -> String {
        if matches!(prop, "width" | "height") {
            // Used sizes need layout. Do not compute an individual style first:
            // layout already resolves it, including flex sizing and constraints.
            let layout = self.layout();
            let Some(style) = layout.style_of(id) else {
                return String::new();
            };
            if matches!(
                style.display,
                agent_browser_layout::Display::None | agent_browser_layout::Display::Inline
            ) || style.has_zero_scale_transform()
            {
                // These cases have no usable layout box in the current renderer.
                // Preserve their computed declaration instead of exposing zero.
                return style.get_property_value(prop);
            }
            let Some(rect) = layout.boxes.get(&id) else {
                return style.get_property_value(prop);
            };
            let (size, edges) = if prop == "width" {
                (
                    rect.width,
                    style.padding.horizontal() + style.border.horizontal(),
                )
            } else {
                (
                    rect.height,
                    style.padding.vertical() + style.border.vertical(),
                )
            };
            return format!(
                "{}px",
                (size - if style.border_box { 0. } else { edges }).max(0.)
            );
        }
        let rev = self.tree.revision();
        let vw_bits = self.viewport_width.to_bits();
        let vh_bits = self.viewport_height.to_bits();
        if let Some((r, w, h, ref layout)) = self.cached_layout
            && r == rev
            && w == vw_bits
            && h == vh_bits
        {
            layout
                .style_of(id)
                .map_or_else(String::new, |style| style.get_property_value(prop))
        } else if let Some((r, w, h, nid, ref style)) = self.cached_node_style
            && r == rev
            && w == vw_bits
            && h == vh_bits
            && nid == id
        {
            style.get_property_value(prop)
        } else if let Some(style) = agent_browser_layout::compute_style_for_node_with_viewport(
            &self.tree,
            id,
            self.viewport_width,
            self.viewport_height,
        ) {
            let out = style.get_property_value(prop);
            self.cached_node_style = Some((rev, vw_bits, vh_bits, id, style));
            out
        } else {
            String::new()
        }
    }

    pub fn close(&mut self) {
        self.async_fetch.close();
        self.range_text_check = None;
        self.events.close();
        self.tree.close();
        self.cookies.clear();
        self.frame_policies.clear();
        self.script_violations.clear();
        self.javascript_navigations.clear();
        self.modules.clear();
        self.classic_sources.clear();
        self.cross_origin_redirects.clear();
        self.evaluated_modules.clear();
        self.import_map.clear();
        self.scoped_imports.clear();
        self.module_bases.clear();
        self.unstarted_scripts.clear();
        self.pending_scripts.clear();
        self.load_waiting_for_scripts = false;
        self.inline_script_positions.clear();
        self.wasm_instances.clear();
        self.blob_urls.clear();
        self.virtual_responses.clear();
        self.local_storage.clear();
        self.session_storage.clear();
        self.timer_queue.clear();
        self.timer_index.clear();
        self.cached_layout = None;
        self.cached_node_style = None;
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

    pub(crate) fn document_base(&self) -> Result<std::borrow::Cow<'_, str>, DomError> {
        self.base_for_document(self.tree.root())
    }

    fn base_for_document(&self, doc: NodeId) -> Result<std::borrow::Cow<'_, str>, DomError> {
        let url = self.tree.document_url(doc)?;
        Ok(self
            .tree
            .first_base_href_in(doc)
            .and_then(|href| ada_url::Url::parse(href, Some(url)).ok())
            .filter(|base| {
                !matches!(base.protocol(), "data:" | "javascript:")
                    && self.csp.allows_base_url(url, base.href())
            })
            .map_or_else(|| url.into(), |base| base.href().to_owned().into()))
    }

    pub(crate) fn add_import_entry(
        &mut self,
        base: &str,
        scope: Option<&str>,
        key: &str,
        target: Option<&str>,
    ) {
        if key.is_empty() {
            return;
        }
        let map = if let Some(scope) = scope {
            let Ok(scope) = ada_url::Url::parse(scope, Some(base)) else {
                return;
            };
            self.scoped_imports
                .entry(scope.href().to_owned())
                .or_default()
        } else {
            &mut self.import_map
        };
        let normalized = specifier_url(key, base);
        // No URL serializes to an empty string; it marks an entry that blocks resolution.
        let address = target
            .and_then(|s| specifier_url(s, base))
            .filter(|url| !key.ends_with('/') || url.href().ends_with('/'));
        map.insert(
            normalized.as_ref().map_or(key, |url| url.href()).to_owned(),
            address.map_or_else(String::new, |url| url.href().to_owned()),
        );
    }

    fn resolve_module_specifier(
        &self,
        base: &str,
        name: &str,
        url: Option<&ada_url::Url>,
    ) -> Result<String, NetError> {
        if self.is_closed() {
            return Err(NetError::InvalidUrl("Document is closed".to_owned()));
        }
        let key = url.as_ref().map_or(name, |url| url.href());
        let invalid = || NetError::InvalidUrl(format!("Cannot resolve module specifier {name:?}"));
        for map in self
            .scoped_imports
            .iter()
            .rev()
            .filter(|(scope, _)| {
                base == scope.as_str() || (scope.ends_with('/') && base.starts_with(scope.as_str()))
            })
            .map(|(_, map)| map)
            .chain(std::iter::once(&self.import_map))
        {
            if let Some(address) = map.get(key) {
                return if address.is_empty() {
                    Err(invalid())
                } else {
                    Ok(address.clone())
                };
            }
            if !map.is_empty()
                && url
                    .as_ref()
                    .is_none_or(|url| url.scheme_type() != ada_url::SchemeType::NotSpecial)
            {
                for (i, _) in key.rmatch_indices('/') {
                    if let Some(address) = map.get(&key[..=i]) {
                        return ada_url::Url::parse(&key[i + 1..], Some(address))
                            .ok()
                            .filter(|url| !address.is_empty() && url.href().starts_with(address))
                            .map(|url| url.href().to_owned())
                            .ok_or_else(invalid);
                    }
                }
            }
        }
        url.map(|url| url.href().to_owned()).ok_or_else(invalid)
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
            if self.live_socket_enabled {
                if let Some((&far_key, _)) = self
                    .timer_queue
                    .iter()
                    .rev()
                    .find(|(_, t)| !t.is_raf && self.timer_index.contains_key(&t.id))
                    .or_else(|| {
                        self.timer_queue
                            .iter()
                            .rev()
                            .find(|(_, t)| self.timer_index.contains_key(&t.id))
                    })
                    && let Some(removed) = self.timer_queue.remove(&far_key)
                {
                    self.timer_index.remove(&removed.id);
                }
            } else {
                return Err(DomError::ResourceLimit(
                    "Active timer limit exceeded".to_owned(),
                ));
            }
        }
        let key = self.enqueue_task(delay_ms, interval_ms, is_raf);
        self.timer_index.insert(key.1, key);
        Ok(key.1)
    }

    fn cancel_javascript_navigations(&mut self) {
        if !self.javascript_navigations.is_empty() {
            self.timer_queue
                .retain(|(_, id), _| !self.javascript_navigations.contains_key(id));
            self.javascript_navigations.clear();
        }
    }

    pub(super) fn take_javascript_navigation(
        &mut self,
        id: u64,
    ) -> Result<Option<(String, String)>, DomError> {
        if self.javascript_navigations.is_empty() {
            return Ok(None);
        }
        let Some(nav) = self.javascript_navigations.remove(&id) else {
            return Ok(None);
        };
        let doc = self.tree.root();
        let mut violations = Vec::new();
        if !self
            .csp
            .check_javascript_url(&nav.url, |p, sample| violations.push((p.clone(), sample)))
        {
            let (file, line, column) = nav.location;
            self.queue_inline_violations(
                doc,
                nav.element,
                &nav.url,
                violations,
                (line.max(0) as usize, column.max(0) as usize),
                ViolationSource::Navigation(strip_csp_url(&file, true)),
            )?;
            return Ok(None);
        }
        if !self.csp.permits_javascript_url_sink() {
            return Ok(None);
        }
        let source = percent_encoding::percent_decode_str(&nav.url["javascript:".len()..])
            .decode_utf8_lossy()
            .into_owned();
        Ok(Some((source, self.tree.document_url(doc)?.to_owned())))
    }

    fn script_policy(&self, doc: NodeId) -> Option<&ContentSecurityPolicy> {
        if doc == self.tree.root() {
            Some(&self.csp)
        } else {
            self.frame_policies.get(&doc)
        }
    }

    pub(crate) fn check_inline_script(
        &mut self,
        doc: NodeId,
        element: NodeId,
        nonce: Option<&str>,
        code: &str,
    ) -> Result<bool, DomError> {
        let Some(policy) = self.script_policy(doc) else {
            return Ok(true);
        };
        if policy.is_empty() {
            return Ok(true);
        }
        let mut violations = Vec::new();
        let allowed = policy.check_inline_script_source(nonce, code, |policy, sample| {
            violations.push((policy.clone(), sample));
        });
        if allowed {
            return Ok(true);
        }
        let position = self.tree.script_position(element).unwrap_or_default();
        self.queue_inline_violations(
            doc,
            element,
            code,
            violations,
            position,
            ViolationSource::ScriptElement,
        )?;
        Ok(false)
    }

    fn queue_inline_violations(
        &mut self,
        doc: NodeId,
        element: NodeId,
        code: &str,
        violations: Vec<(std::sync::Arc<str>, bool)>,
        position: (usize, usize),
        source: ViolationSource,
    ) -> Result<(), DomError> {
        if self.script_violations.len() + violations.len() > self.max_timers {
            return Err(DomError::ResourceLimit(
                "Pending CSP violation limit exceeded".into(),
            ));
        }
        let url = self
            .tree
            .document_url(doc)
            .ok()
            .map(|url| strip_csp_url(url, false))
            .unwrap_or_default();
        for (policy, include_sample) in violations {
            let key = self.enqueue_task(0, None, false);
            self.script_violations.insert(
                key.1,
                ScriptViolation {
                    doc,
                    element,
                    policy,
                    position,
                    url: url.clone(),
                    source: source.clone(),
                    sample: if include_sample {
                        code.chars().take(40).collect()
                    } else {
                        String::new()
                    },
                },
            );
        }
        Ok(())
    }

    fn allocate_task_id(&mut self) -> u64 {
        let id = self.next_timer_id;
        self.next_timer_id += 1;
        id
    }

    fn enqueue_task(
        &mut self,
        delay_ms: u64,
        interval_ms: Option<u64>,
        is_raf: bool,
    ) -> (u64, u64) {
        let id = self.allocate_task_id();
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
        key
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
        let first = self.timer_queue.first_entry()?;
        if first.key().0 > target_ms {
            return None;
        }
        let timer = first.remove();
        self.timer_index.remove(&timer.id);
        self.now_ms = self.now_ms.max(timer.due_ms);
        if let Some(interval) = timer.interval_ms {
            let step = interval.max(1);
            let mut next_due = self.now_ms.saturating_add(step);
            if self.live_socket_enabled
                && target_ms.saturating_sub(next_due) > step.saturating_mul(2)
            {
                next_due = target_ms.saturating_add(step);
            }
            let next_key = (next_due, timer.id);
            let mut next_timer = timer.clone();
            next_timer.due_ms = next_due;
            self.timer_queue.insert(next_key, next_timer);
            self.timer_index.insert(timer.id, next_key);
        }
        Some(timer)
    }

    pub fn pop_next_due_raf_timer(&mut self, target_ms: u64) -> Option<ScheduledTimer> {
        let raf_key = self
            .timer_queue
            .iter()
            .take_while(|(k, _)| k.0 <= target_ms)
            .find(|(_, t)| t.is_raf)
            .map(|(&k, _)| k)?;
        let timer = self.timer_queue.remove(&raf_key)?;
        self.timer_index.remove(&timer.id);
        self.now_ms = self.now_ms.max(timer.due_ms);
        Some(timer)
    }
}

// The job owns an Rc to native bytes; it has no JS references or lifetime to trace.
struct ImportBlob(Rc<BlobUrl>);

unsafe impl<'js> rquickjs::JsLifetime<'js> for ImportBlob {
    type Changed<'to> = ImportBlob;
}
impl<'js> rquickjs::class::Trace<'js> for ImportBlob {
    fn trace<'a>(&self, _: rquickjs::class::Tracer<'a, 'js>) {}
}
impl<'js> rquickjs::class::JsClass<'js> for ImportBlob {
    const NAME: &'static str = "ImportBlob";
    type Mutable = rquickjs::class::Readable;
    fn constructor(_: &Ctx<'js>) -> JsResult<Option<rquickjs::function::Constructor<'js>>> {
        Ok(None)
    }
}

fn specifier_url(name: &str, base: &str) -> Option<ada_url::Url> {
    let relative = name.starts_with('/') || name.starts_with("./") || name.starts_with("../");
    ada_url::Url::parse(name, relative.then_some(base)).ok()
}

pub(crate) type ScriptFetchOptions = (agent_browser_net::FetchCredentials, Option<String>);

pub(crate) fn script_credentials(attr: Option<&str>) -> agent_browser_net::FetchCredentials {
    if attr.is_some_and(|value| value.eq_ignore_ascii_case("use-credentials")) {
        agent_browser_net::FetchCredentials::Include
    } else {
        agent_browser_net::FetchCredentials::SameOrigin
    }
}

// One interned atom carries the credentials flag and nonce with the compiled script.
// The default needs no atom. Only host code can create or read this metadata.
pub(crate) fn compile_with_fetch_options<T>(
    ctx: &Ctx<'_>,
    options: Option<&ScriptFetchOptions>,
    compile: impl FnOnce() -> JsResult<T>,
) -> JsResult<T> {
    use rquickjs::qjs;
    let Some((credentials, nonce)) = options else {
        return compile();
    };
    let include = *credentials == agent_browser_net::FetchCredentials::Include;
    let nonce = nonce.as_deref().unwrap_or("");
    if !include && nonce.is_empty() {
        return compile();
    }
    let mut key = String::with_capacity(nonce.len() + 1);
    key.push(if include { '+' } else { '-' });
    key.push_str(nonce);
    let raw = ctx.as_raw().as_ptr();
    unsafe {
        let atom = qjs::JS_NewAtomLen(raw, key.as_ptr().cast(), key.len() as _);
        if atom == 0 {
            return Err(JsError::Exception);
        }
        qjs::JS_SetNextScriptFetchOptions(raw, atom);
        let result = compile();
        qjs::JS_SetNextScriptFetchOptions(raw, 0);
        qjs::JS_FreeAtom(raw, atom);
        result
    }
}

fn import_fetch_options(ctx: &Ctx<'_>) -> JsResult<ScriptFetchOptions> {
    use agent_browser_net::FetchCredentials;
    use rquickjs::qjs;
    let raw = ctx.as_raw().as_ptr();
    let atom = unsafe { qjs::JS_GetImportFetchOptions(raw) };
    if atom == 0 {
        return Ok((FetchCredentials::SameOrigin, None));
    }
    let value = unsafe { rquickjs::Value::from_raw(ctx.clone(), qjs::JS_AtomToString(raw, atom)) };
    let key = value.as_string().ok_or(JsError::Exception)?.to_string()?;
    let credentials = if key.starts_with('+') {
        FetchCredentials::Include
    } else {
        FetchCredentials::SameOrigin
    };
    Ok((
        credentials,
        key.get(1..).filter(|n| !n.is_empty()).map(str::to_owned),
    ))
}

// rquickjs uses CString for source, but JavaScript permits NUL in literals and
// comments. Let QuickJS parse those buffers using its explicit length argument.
pub(crate) fn declare_module<'js>(
    ctx: &Ctx<'js>,
    name: &str,
    source: impl Into<Vec<u8>>,
) -> JsResult<Module<'js, Declared>> {
    use rquickjs::qjs;
    match Module::declare(ctx.clone(), name, source) {
        Err(JsError::InvalidString(e)) if !name.as_bytes().contains(&0) => {
            thread_local! { static SOURCE: std::cell::Cell<Vec<u8>> = const { std::cell::Cell::new(Vec::new()) }; }
            unsafe extern "C" fn compile(
                ctx: *mut qjs::JSContext,
                name: *const qjs::c_char,
            ) -> *mut qjs::JSModuleDef {
                // Take before compiling: resolution can recursively declare another module.
                let bytes = SOURCE.take();
                let flags = qjs::JS_EVAL_TYPE_MODULE
                    | qjs::JS_EVAL_FLAG_STRICT
                    | qjs::JS_EVAL_FLAG_COMPILE_ONLY;
                let value = unsafe {
                    qjs::JS_Eval(
                        ctx,
                        bytes.as_ptr().cast(),
                        (bytes.len() - 1) as _,
                        name,
                        flags as _,
                    )
                };
                if unsafe { qjs::JS_IsException(value) } {
                    std::ptr::null_mut()
                } else {
                    unsafe { qjs::JS_VALUE_GET_PTR(value).cast() }
                }
            }
            let mut bytes = e.into_vec();
            bytes.push(0);
            SOURCE.set(bytes);
            // from_load_fn calls compile synchronously and owns its returned module.
            unsafe { Module::from_load_fn(ctx.clone(), name, compile) }
        }
        result => result,
    }
}

pub(crate) fn set_module_meta<'js>(
    ctx: &Ctx<'js>,
    module: &Module<'js, Declared>,
    url: &str,
    dom: &Rc<RefCell<DomState>>,
) -> JsResult<()> {
    let meta = module.meta()?;
    meta.set("url", url)?;
    let base = url.to_owned();
    let dom = Rc::downgrade(dom);
    let resolve = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, name: rquickjs::function::Opt<rquickjs::Coerced<String>>| {
            let name = name.0.as_ref().map_or("undefined", |s| s.0.as_str());
            let dom = dom
                .upgrade()
                .ok_or_else(|| Exception::throw_type(&ctx, "Document is closed"))?;
            let resolved = dom.borrow().resolve_module_specifier(
                &base,
                name,
                specifier_url(name, &base).as_ref(),
            );
            resolved.map_err(|err| Exception::throw_type(&ctx, &err.to_string()))
        },
    )?
    .with_name("resolve")?
    .with_length(1)?;
    meta.set("resolve", resolve)
}

pub struct PageModuleResolver {
    pub slot: Rc<RefCell<Option<Rc<RefCell<DomState>>>>>,
    pub last_url: Option<(String, String, ada_url::Url)>,
}

impl Resolver for PageModuleResolver {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        attributes: Option<ImportAttributes<'js>>,
    ) -> JsResult<String> {
        let Some(ref state_rc) = *self.slot.borrow() else {
            return Err(Exception::throw_message(
                ctx,
                "ES modules are disabled on a bare runtime",
            ));
        };
        let dom = state_rc.borrow();
        let base = dom
            .module_bases
            .get(base)
            .map(String::as_str)
            .unwrap_or(base);
        let base = if base.contains(':') {
            base
        } else {
            dom.tree.url().unwrap_or(base)
        };
        if self
            .last_url
            .as_ref()
            .is_none_or(|(b, n, _)| n != name || b != base)
        {
            self.last_url =
                specifier_url(name, base).map(|url| (base.to_owned(), name.to_owned(), url));
        }
        let href = dom
            .resolve_module_specifier(base, name, self.last_url.as_ref().map(|(_, _, url)| url))
            .map_err(|e| Exception::throw_type(ctx, &e.to_string()))?;
        if let Some(attributes) = attributes
            && let Some(kind) = attributes.get_type()?
        {
            return Err(Exception::throw_type(
                ctx,
                &format!("Unsupported module type: {kind}"),
            ));
        }
        let blob = href.starts_with("blob:");
        let local = blob || href.starts_with("data:");
        if !local || !dom.csp.is_empty() {
            (|| -> Result<(), NetError> {
                let doc_url = dom.document_parsed_url()?;
                let resolved = ParsedUrl::parse(&href)?;
                if !local {
                    dom.network_policy.check_subresource(&doc_url, &resolved)?;
                }
                if !dom.csp.is_empty() {
                    let (_, nonce) = import_fetch_options(ctx).map_err(|_| {
                        NetError::ResourceLimit("Cannot read module fetch options".into())
                    })?;
                    dom.csp
                        .allows_script_url(&doc_url, &resolved, nonce.as_deref())?;
                }
                Ok(())
            })()
            .map_err(|e| dom.module_fetch_error(ctx, &e.to_string()))?;
        }
        if blob {
            // Only a dynamic root has a slot. QuickJS owns its value through the queued load.
            let slot = unsafe { rquickjs::qjs::JS_GetModuleRequestDataSlot(ctx.as_raw().as_ptr()) };
            if !slot.is_null() {
                let key = href.split('#').next().unwrap_or(&href);
                if let Some(blob) = dom.blob_urls.get(key) {
                    let snapshot =
                        rquickjs::Class::instance(ctx.clone(), ImportBlob(blob.clone()))?;
                    // The engine provides an empty owned slot in this context.
                    unsafe {
                        *slot = rquickjs::qjs::JS_DupValue(ctx.as_raw().as_ptr(), snapshot.as_raw())
                    };
                }
            }
        }
        Ok(href)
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
            if name.starts_with("blob:") {
                let slot =
                    unsafe { rquickjs::qjs::JS_GetModuleRequestDataSlot(ctx.as_raw().as_ptr()) };
                if slot.is_null() {
                    dom.blob_module_source(name, self.source_bytes_limit)
                        .map_err(|e| dom.module_fetch_error(ctx, &e.to_string()))?
                } else {
                    // The value was captured by the normalizer, never supplied by page code.
                    let data = unsafe {
                        rquickjs::Value::from_raw(
                            ctx.clone(),
                            rquickjs::qjs::JS_DupValue(ctx.as_raw().as_ptr(), *slot),
                        )
                    };
                    if data.is_undefined() {
                        return Err(
                            dom.module_fetch_error(ctx, "Revoked or unknown Blob module URL")
                        );
                    }
                    let snapshot = rquickjs::Class::<ImportBlob>::from_value(&data)?;
                    snapshot
                        .borrow()
                        .0
                        .module_source(self.source_bytes_limit)
                        .map_err(|e| dom.module_fetch_error(ctx, &e.to_string()))?
                }
            } else if name.starts_with("data:") {
                crate::data_script_source(
                    name,
                    true,
                    self.source_bytes_limit,
                    None,
                    encoding_rs::UTF_8,
                )
                .map_err(|e| dom.module_fetch_error(ctx, &e.to_string()))?
            } else {
                let timeout = dom
                    .live_load_deadline
                    .map(|d| {
                        d.saturating_duration_since(std::time::Instant::now())
                            .min(std::time::Duration::from_millis(500))
                    })
                    .unwrap_or(std::time::Duration::from_millis(500));
                let (credentials, nonce) = import_fetch_options(ctx)?;
                dom.fetch_http_module(
                    name,
                    nonce.as_deref(),
                    credentials,
                    self.source_bytes_limit,
                    timeout,
                    true,
                )
                .map_err(|e| dom.module_fetch_error(ctx, &e.to_string()))?
            }
        };
        if source.len() > self.source_bytes_limit {
            return Err(state_rc
                .borrow()
                .module_fetch_error(ctx, "Module exceeds the source byte limit"));
        }
        // Only the literal import keyword can access module metadata.
        let uses_import = source.contains("import");
        let raw = ctx.as_raw().as_ptr();
        // The engine owns the referrer's atom throughout this loader callback.
        let module = unsafe {
            rquickjs::qjs::JS_SetNextScriptFetchOptions(
                raw,
                rquickjs::qjs::JS_GetImportFetchOptions(raw),
            );
            let result = declare_module(ctx, name, source);
            rquickjs::qjs::JS_SetNextScriptFetchOptions(raw, 0);
            result?
        };
        if uses_import {
            let state = state_rc.borrow();
            let base = state.module_bases.get(name).map_or(name, String::as_str);
            set_module_meta(ctx, &module, base, state_rc)?;
        }
        Ok(module)
    }
}

fn throw_dom_err(ctx: &Ctx<'_>, err: DomError) -> JsError {
    match err {
        DomError::InvalidState(msg) => Exception::throw_dom(ctx, "InvalidStateError", &msg),
        DomError::IndexSize(msg) => Exception::throw_dom(ctx, "IndexSizeError", &msg),
        DomError::Namespace(msg) => Exception::throw_dom(ctx, "NamespaceError", &msg),
        DomError::HierarchyRequest(msg) => Exception::throw_dom(ctx, "HierarchyRequestError", &msg),
        DomError::NotFound(msg) => Exception::throw_dom(ctx, "NotFoundError", &msg),
        DomError::SyntaxError(msg) => Exception::throw_dom(ctx, "SyntaxError", &msg),
        other => Exception::throw_message(ctx, &other.to_string()),
    }
}

// QuickJS returns WTF-8 for an unpaired surrogate. Keep that exceptional case
// in UTF-16 without converting ordinary browser strings twice.
fn string_units(ctx: &Ctx<'_>, text: &rquickjs::String<'_>) -> JsResult<Vec<u16>> {
    unsafe {
        let mut len = 0;
        let raw =
            rquickjs::qjs::JS_ToCStringLenUTF16(ctx.as_raw().as_ptr(), &mut len, text.as_raw());
        if raw.is_null() {
            return Err(JsError::Exception);
        }
        let units = std::slice::from_raw_parts(raw, len as usize).to_vec();
        rquickjs::qjs::JS_FreeCStringUTF16(ctx.as_raw().as_ptr(), raw);
        Ok(units)
    }
}

fn js_utf16<'js>(ctx: Ctx<'js>, units: &[u16]) -> JsResult<rquickjs::Value<'js>> {
    // QuickJS copies the slice into its own string.
    unsafe {
        let raw = rquickjs::qjs::JS_NewStringUTF16(
            ctx.as_raw().as_ptr(),
            units.as_ptr(),
            units.len() as _,
        );
        if rquickjs::qjs::JS_IsException(raw) {
            return Err(JsError::Exception);
        }
        Ok(rquickjs::Value::from_raw(ctx, raw))
    }
}

fn css_property_name<'js>(
    ctx: Ctx<'js>,
    name: rquickjs::String<'js>,
) -> JsResult<rquickjs::Value<'js>> {
    let buffer = name.clone().to_cstring()?;
    // This borrowed QuickJS buffer may contain WTF-8. Lowercase names and
    // custom properties keep the original JS string, including its code units.
    let bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), buffer.len()) };
    if bytes.starts_with(b"--") {
        return Ok(name.into_value());
    }
    let uppercase = bytes.iter().filter(|b| b.is_ascii_uppercase()).count();
    if uppercase == 0 {
        return Ok(name.into_value());
    }
    if bytes.is_ascii() {
        let mut out = Vec::with_capacity(bytes.len() + uppercase);
        for &byte in bytes {
            if byte.is_ascii_uppercase() {
                out.push(b'-');
            }
            out.push(byte.to_ascii_lowercase());
        }
        return Ok(
            rquickjs::String::from_str(ctx, std::str::from_utf8(&out).unwrap())?.into_value(),
        );
    }
    let units = string_units(&ctx, &name)?;
    let mut out = Vec::with_capacity(units.len() + uppercase);
    for unit in units {
        if (u16::from(b'A')..=u16::from(b'Z')).contains(&unit) {
            out.push(u16::from(b'-'));
            out.push(unit + u16::from(b'a' - b'A'));
        } else {
            out.push(unit);
        }
    }
    js_utf16(ctx, &out)
}

fn css_custom_property_value<'js>(
    ctx: Ctx<'js>,
    value: rquickjs::String<'js>,
) -> JsResult<Option<rquickjs::Value<'js>>> {
    match value.to_string() {
        Ok(source) => agent_browser_layout::custom_property_value(&source)
            .map(|parsed| rquickjs::String::from_str(ctx, &parsed).map(|s| s.into_value()))
            .transpose(),
        Err(JsError::Utf8(_)) => {
            let units = string_units(&ctx, &value)?;
            let source = String::from_utf16_lossy(&units);
            match agent_browser_layout::custom_property_value(&source) {
                None => Ok(None),
                Some(std::borrow::Cow::Owned(keyword)) =>
                    rquickjs::String::from_str(ctx, &keyword).map(|s| Some(s.into_value())),
                Some(std::borrow::Cow::Borrowed(parsed)) => {
                    // Replacement characters preserve each lone surrogate's
                    // UTF-16 length. Apply the parsed slice to the original units.
                    let start = parsed.as_ptr() as usize - source.as_ptr() as usize;
                    let first = source[..start].encode_utf16().count();
                    let end = first + parsed.encode_utf16().count();
                    js_utf16(ctx, &units[first..end]).map(Some)
                }
            }
        }
        Err(error) => Err(error),
    }
}

fn js_attribute<'js>(
    ctx: &Ctx<'js>,
    tree: &DocumentTree,
    node: &agent_browser_dom::DocumentNode,
    index: usize,
) -> JsResult<rquickjs::Value<'js>> {
    if let Some(units) = tree.attribute_unpaired_units(node.id, index) {
        js_utf16(ctx.clone(), units)
    } else {
        Ok(rquickjs::String::from_str(ctx.clone(), &node.attributes[index].1)?.into_value())
    }
}

fn set_js_attribute<'js>(
    ctx: &Ctx<'js>,
    tree: &mut DocumentTree,
    id: NodeId,
    ns: Option<&str>,
    name: &str,
    value: rquickjs::String<'js>,
    namespaced: bool,
) -> JsResult<()> {
    let buffer = value.clone().to_cstring()?;
    // Keep the QuickJS buffer alive for the native write. It can contain WTF-8.
    let bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), buffer.len()) };
    match std::str::from_utf8(bytes) {
        Ok(value) if namespaced => tree.set_attribute_ns(id, ns, name, value),
        Ok(value) => tree.set_attribute(id, name, value),
        Err(_) if namespaced => {
            tree.set_attribute_ns_utf16(id, ns, name, &string_units(ctx, &value)?)
        }
        Err(_) => tree.set_attribute_utf16(id, name, &string_units(ctx, &value)?),
    }
    .map_err(|e| match e {
        DomError::InvalidInput(msg) => Exception::throw_dom(ctx, "InvalidCharacterError", &msg),
        other => throw_dom_err(ctx, other),
    })
}

fn js_node_data<'js>(
    ctx: Ctx<'js>,
    tree: &DocumentTree,
    id: NodeId,
) -> JsResult<rquickjs::Value<'js>> {
    if let Some(units) = tree.unpaired_data(id) {
        return js_utf16(ctx, units);
    }
    let node = tree.get(id).map_err(|e| throw_dom_err(&ctx, e))?;
    Ok(rquickjs::String::from_str(ctx, &node.data)?.into_value())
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

fn decode_svg_pixels<'js>(
    ctx: Ctx<'js>,
    bytes: rquickjs::TypedArray<'js, u8>,
) -> JsResult<Option<Object<'js>>> {
    // No JS executes while the decoder borrows the view.
    let Some(bytes) = (unsafe { bytes.as_bytes() }) else {
        return Ok(None);
    };
    let Ok(image) = agent_browser_layout::decode_svg_image(bytes) else {
        return Ok(None);
    };
    let object = Object::new(ctx.clone())?;
    object.set("width", image.width)?;
    object.set("height", image.height)?;
    object.set(
        "pixels",
        rquickjs::TypedArray::new(ctx, image.framebuffer.pixels.into_flattened())?,
    )?;
    Ok(Some(object))
}

fn decode_png_pixels(
    bytes: rquickjs::TypedArray<'_, u8>,
    output: rquickjs::TypedArray<'_, u8>,
) -> bool {
    let (Some(src), Some(dst)) = (bytes.as_raw(), output.as_raw()) else {
        return false;
    };
    // The JS caller allocates the full output under its page memory limit.
    // Validate the IHDR against that allocation before invoking the decoder.
    let image = {
        let src = unsafe { src.as_ref() };
        if src.len() < 24 || &src[8..16] != b"\0\0\0\rIHDR" {
            return false;
        }
        let w = u32::from_be_bytes(src[16..20].try_into().unwrap());
        let h = u32::from_be_bytes(src[20..24].try_into().unwrap());
        if (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(4))
            != Some(dst.len())
        {
            return false;
        }
        agent_browser_layout::decode_png(src)
    };
    let Ok(image) = image else { return false };
    // The source borrow has ended and neither typed array can detach during
    // the copy: no JavaScript is called while borrowing either view.
    let rgba = image.framebuffer.pixels.as_flattened();
    if dst.len() != rgba.len() {
        return false;
    }
    unsafe { &mut *dst.as_ptr() }.copy_from_slice(rgba);
    true
}

fn encode_target_id(target: EventTargetId) -> i64 {
    match target {
        EventTargetId::Window => 0,
        EventTargetId::Node(NodeId(id)) => id as i64,
    }
}

fn decode_jpeg_pixels<'js>(ctx: Ctx<'js>, bytes: &[u8]) -> JsResult<Option<Object<'js>>> {
    let Ok(header) = terminal_png_rust::image_header::jpeg(bytes) else {
        return Ok(None);
    };
    let Some(size) = (header.width as usize)
        .checked_mul(header.height as usize)
        .and_then(|n| n.checked_mul(4))
    else {
        return Ok(None);
    };
    let Ok(image) = terminal_png_rust::jpeg::decode(bytes, size) else {
        return Ok(None);
    };
    let object = Object::new(ctx.clone())?;
    object.set("width", image.width)?;
    object.set("height", image.height)?;
    object.set(
        "pixels",
        rquickjs::TypedArray::new(ctx, image.pixels.into_flattened())?,
    )?;
    Ok(Some(object))
}

// Transfer decoded pixels directly. Run-length JSON capped at 10,000 runs
// truncated ordinary photos, and JS base64 scans stalled the page's media tasks.
fn decode_data_url_pixels<'js>(ctx: Ctx<'js>, url: String) -> JsResult<Option<Object<'js>>> {
    let Ok(data) = data_url::DataUrl::process(&url) else {
        return Ok(None);
    };
    let Ok((bytes, _)) = data.decode_to_vec() else {
        return Ok(None);
    };
    if bytes.starts_with(b"\xff\xd8\xff") {
        let Ok(header) = terminal_png_rust::image_header::jpeg(&bytes) else {
            return Ok(None);
        };
        let object = Object::new(ctx.clone())?;
        object.set("width", header.width)?;
        object.set("height", header.height)?;
        object.set("jpeg", rquickjs::TypedArray::new(ctx, bytes)?)?;
        return Ok(Some(object));
    }
    let Ok(decoded) = agent_browser_layout::decode_image(&bytes, None) else {
        return Ok(None);
    };
    let object = Object::new(ctx.clone())?;
    object.set("width", decoded.width)?;
    object.set("height", decoded.height)?;
    let bytes: Vec<u8> = decoded.framebuffer.pixels.into_iter().flatten().collect();
    object.set("pixels", rquickjs::TypedArray::<u8>::new(ctx, bytes)?)?;
    Ok(Some(object))
}

// Store the resulting strings in QuickJS so retained URLs count against the page heap.
fn parse_page_url<'js>(
    ctx: Ctx<'js>,
    input: rquickjs::String<'js>,
    base: Option<String>,
    field: rquickjs::function::Opt<String>,
    value: rquickjs::function::Opt<String>,
) -> JsResult<Option<Object<'js>>> {
    let input = match input.to_string() {
        Ok(text) => text,
        Err(JsError::Utf8(_)) => String::from_utf16_lossy(&string_units(&ctx, &input)?),
        Err(error) => return Err(error),
    };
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

// Use the engine's internal class, without invoking Proxy traps or Symbol.toStringTag.
fn request_body_bytes(body: Option<rquickjs::Value<'_>>) -> JsResult<Option<Vec<u8>>> {
    let Some(body) = body.filter(|v| !v.is_undefined() && !v.is_null()) else {
        return Ok(None);
    };
    if let Some(text) = body.as_string() {
        return Ok(Some(text.to_string()?.into_bytes()));
    }
    let bytes = rquickjs::TypedArray::<u8>::from_value(body)?;
    // Copy the private Uint8Array snapshot before any JS can run again.
    Ok(Some(
        unsafe { bytes.as_bytes() }.unwrap_or_default().to_vec(),
    ))
}

fn clone_view_length<'js>(ctx: Ctx<'js>, view: Object<'js>) -> JsResult<rquickjs::Value<'js>> {
    unsafe {
        let length =
            rquickjs::qjs::JS_GetArrayBufferViewCloneLength(ctx.as_raw().as_ptr(), view.as_raw());
        if rquickjs::qjs::JS_IsException(length) {
            return Err(JsError::Exception);
        }
        Ok(rquickjs::Value::from_raw(ctx, length))
    }
}

fn clone_class<'js>(ctx: Ctx<'js>, object: Object<'js>) -> JsResult<rquickjs::Value<'js>> {
    use rquickjs::qjs;
    let raw = ctx.as_raw().as_ptr();
    unsafe {
        if qjs::JS_IsProxy(object.as_raw()) {
            return Ok(rquickjs::String::from_str(ctx, "Proxy")?.into_value());
        }
        let atom =
            qjs::JS_GetClassName(qjs::JS_GetRuntime(raw), qjs::JS_GetClassID(object.as_raw()));
        let value = qjs::JS_AtomToValue(raw, atom);
        qjs::JS_FreeAtom(raw, atom);
        if qjs::JS_IsException(value) {
            return Err(JsError::Exception);
        }
        Ok(rquickjs::Value::from_raw(ctx, value))
    }
}

// Deserialization creates an Error without capturing the receiver's stack or running its formatter.
fn new_cloned_error<'js>(
    ctx: Ctx<'js>,
    source: Exception<'js>,
    prototype: Object<'js>,
) -> JsResult<rquickjs::Value<'js>> {
    use rquickjs::qjs;
    unsafe {
        let value = qjs::JS_CloneErrorStack(
            ctx.as_raw().as_ptr(),
            source.as_object().as_raw(),
            prototype.as_raw(),
        );
        if qjs::JS_IsException(value) {
            return Err(JsError::Exception);
        }
        Ok(rquickjs::Value::from_raw(ctx, value))
    }
}

// Plain messages containing only primitive data can be copied without a graph table.
// Inspect descriptors so falling back to the graph algorithm never runs a getter twice.
fn clone_flat_record<'js>(
    ctx: Ctx<'js>,
    input: Object<'js>,
    prototype: Object<'js>,
) -> JsResult<Option<Object<'js>>> {
    use rquickjs::qjs;
    let raw = ctx.as_raw().as_ptr();
    unsafe {
        if qjs::JS_GetClassID(input.as_raw()) != qjs::JS_GetClassID(prototype.as_raw())
            || input.get_prototype().is_some_and(|p| p != prototype)
        {
            return Ok(None);
        }
        let copy = Object::new(ctx.clone())?;
        let mut names = std::ptr::null_mut();
        let mut len = 0;
        if qjs::JS_GetOwnPropertyNames(
            raw,
            &mut names,
            &mut len,
            input.as_raw(),
            (qjs::JS_GPN_ENUM_ONLY | qjs::JS_GPN_STRING_MASK) as i32,
        ) < 0
        {
            return Err(JsError::Exception);
        }
        let mut result = Ok(Some(copy.clone()));
        for i in 0..len {
            let key = (*names.add(i as usize)).atom;
            let mut desc = std::mem::MaybeUninit::uninit();
            if qjs::JS_GetOwnProperty(raw, desc.as_mut_ptr(), input.as_raw(), key) != 1 {
                result = Err(JsError::Exception);
                break;
            }
            let desc = desc.assume_init();
            qjs::JS_FreeValue(raw, desc.getter);
            qjs::JS_FreeValue(raw, desc.setter);
            if desc.flags & qjs::JS_PROP_GETSET as i32 != 0
                || qjs::JS_IsObject(desc.value)
                || qjs::JS_IsSymbol(desc.value)
            {
                qjs::JS_FreeValue(raw, desc.value);
                result = Ok(None);
                break;
            }
            // DefinePropertyValue consumes the descriptor's owned value, including on error.
            if qjs::JS_DefinePropertyValue(
                raw,
                copy.as_raw(),
                key,
                desc.value,
                qjs::JS_PROP_C_W_E as i32,
            ) < 0
            {
                result = Err(JsError::Exception);
                break;
            }
        }
        qjs::JS_FreePropertyEnum(raw, names, len);
        result
    }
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
            if stream && !malformed {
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

#[inline]
fn child_mutation_work(
    dom: &DomState,
    pid: NodeId,
    cid: NodeId,
    removing: bool,
) -> Result<(Vec<u64>, Vec<u64>), DomError> {
    let mut scripts = Vec::new();
    let mut frames = Vec::new();
    let node = dom.tree.get(cid)?;
    let pending_scripts = !removing && !dom.unstarted_scripts.is_empty();
    if (pending_scripts || node.tag_name == "iframe" || !node.children.is_empty())
        && (removing || dom.tree.contains(dom.tree.node_document(pid), pid))
    {
        let mut stack = Vec::new();
        let mut next = Some(node);
        while let Some(node) = next {
            if node.tag_name == "iframe" && node.is_html_element() {
                frames.push(node.id.0);
            } else if pending_scripts && dom.unstarted_scripts.contains(&node.id) {
                scripts.push(node.id.0);
            }
            stack.extend(node.children.iter().rev().copied());
            next = stack.pop().map(|id| dom.tree.get(id)).transpose()?;
        }
        if pending_scripts && dom.unstarted_scripts.contains(&pid) {
            scripts.push(pid.0);
        }
    }
    Ok((scripts, frames))
}

fn parse_scripted_frame<'js>(
    state: &Rc<RefCell<DomState>>,
    ctx: &Ctx<'js>,
    markup: &str,
    url: &str,
    inherited_from: Option<NodeId>,
    headers: Option<&str>,
    source_limit: usize,
) -> JsResult<(NodeId, Option<Function<'js>>)> {
    let mut dom = state.borrow_mut();
    let (doc, steps) = dom
        .tree
        .parse_frame_html_with_policy_steps(markup, url)
        .map_err(|e| throw_dom_err(ctx, e))?;
    let mut policy = inherited_from
        .and_then(|owner| {
            if owner == dom.tree.root() {
                Some(&dom.csp)
            } else {
                dom.frame_policies.get(&owner)
            }
        })
        .cloned()
        .unwrap_or_default();
    for (key, value) in headers
        .into_iter()
        .flat_map(str::lines)
        .filter_map(|s| s.split_once(':'))
    {
        if key.eq_ignore_ascii_case("content-security-policy") {
            policy.add_policy_header(value);
        }
    }
    if !policy.is_empty() {
        dom.frame_policies.insert(doc, policy);
    }
    if steps.is_empty() {
        return Ok((doc, None));
    }
    // The previous script can see and mutate the prebuilt tree. Snapshot the
    // parsed policy text before page code runs, and release it with the parser.
    let mut metas = HashMap::new();
    for &id in &steps {
        let node = dom.tree.get(id).map_err(|e| throw_dom_err(ctx, e))?;
        if node.tag_name == "meta" {
            metas.insert(id, node.get_attribute("content").unwrap_or("").to_owned());
        }
    }
    drop(dom);
    let state = state.clone();
    let mut steps = steps.into_iter();
    let next = Function::new(
        ctx.clone(),
        rquickjs::function::MutFn::new(move |ctx: Ctx<'_>| {
            let mut dom = state.borrow_mut();
            for id in steps.by_ref() {
                if let Some(value) = metas.remove(&id) {
                    dom.frame_policies
                        .entry(doc)
                        .or_default()
                        .add_policy(&value);
                    continue;
                }
                let node = dom.tree.get(id).map_err(|e| throw_dom_err(&ctx, e))?;
                if !dom.tree.contains(doc, id)
                    || node.script_src().is_some()
                    || crate::script_kind(node) != Some(crate::ScriptKind::Classic)
                    || crate::skip_classic_script(node)
                {
                    continue;
                }
                let code = dom
                    .tree
                    .child_text_content(id)
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                if !code.is_empty() && code.len() <= source_limit {
                    if dom.frame_policies.contains_key(&doc) {
                        let nonce =
                            inserted_scripts::script_attribute(node, "nonce").map(str::to_owned);
                        if !dom
                            .check_inline_script(doc, id, nonce.as_deref(), &code)
                            .map_err(|e| throw_dom_err(&ctx, e))?
                        {
                            continue;
                        }
                    }
                    return Ok::<_, JsError>(Some(code));
                }
            }
            Ok(None)
        }),
    )?;
    Ok((doc, Some(next)))
}

fn eval_reporter<'js>(
    ctx: &Ctx<'js>,
    state: Rc<RefCell<DomState>>,
    doc: NodeId,
) -> JsResult<Function<'js>> {
    Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>,
              source: rquickjs::String<'js>,
              filename: rquickjs::Value<'js>,
              line: i32,
              column: i32| {
            let mut dom = state.borrow_mut();
            let policy = if doc == dom.tree.root() {
                &dom.csp
            } else if let Some(policy) = dom.frame_policies.get(&doc) {
                policy
            } else {
                return Ok(());
            };
            let mut violations = Vec::new();
            policy.report_eval(|p, sample| violations.push((p.clone(), sample)));
            let sample = if violations.iter().any(|(_, include)| *include) {
                match source.to_string() {
                    Ok(s) => s,
                    Err(JsError::Utf8(_)) => {
                        String::from_utf16_lossy(&string_units(&ctx, &source)?)
                    }
                    Err(e) => return Err(e),
                }
            } else {
                String::new()
            };
            let (file, line, column) = dom
                .map_script_location(filename, line, column)?
                .map(|loc| loc.0)
                .unwrap_or_default();
            dom.queue_inline_violations(
                doc,
                doc,
                &sample,
                violations,
                (line.max(0) as usize, column.max(0) as usize),
                ViolationSource::Eval(strip_csp_url(&file, true)),
            )
            .map_err(|e| throw_dom_err(&ctx, e))
        },
    )
}

pub(crate) fn block_eval<'js>(ctx: &Ctx<'js>, state: Rc<RefCell<DomState>>) -> JsResult<()> {
    let doc = state.borrow().tree.root();
    let reporter = eval_reporter(ctx, state, doc);
    // Deny compilation even if the context cannot allocate the reporting callback.
    unsafe {
        rquickjs::qjs::JS_SetEvalReporter(
            ctx.as_raw().as_ptr(),
            reporter
                .as_ref()
                .map_or(rquickjs::qjs::JS_NULL, |f| f.as_raw()),
        );
    }
    reporter.map(|_| ())
}

pub fn install_dom_bindings<'js>(
    ctx: &Ctx<'js>,
    state: Rc<RefCell<DomState>>,
    source_limit: usize,
) -> JsResult<()> {
    // The engine checks keys during parsing for static imports and after reading
    // all option values for dynamic imports, before resolving either request.
    if unsafe {
        rquickjs::qjs::JS_EnableWebModuleMap(ctx.as_raw().as_ptr());
        rquickjs::qjs::JS_SetSupportedImportAttribute(ctx.as_raw().as_ptr(), c"type".as_ptr())
    } < 0
    {
        return Err(JsError::Exception);
    }
    let globals = ctx.globals();
    let host = Object::new(ctx.clone())?;
    crate::canvas_metrics::install(ctx, &host)?;
    if unsafe {
        rquickjs::qjs::JS_InstallWasmMemoryBuffers(
            ctx.as_raw().as_ptr(),
            host.as_raw(),
            DEFAULT_MAX_WASM_MEMORY_PAGES as i32,
        )
    } < 0
    {
        return Err(JsError::Exception);
    }
    document_stream::install(ctx, &host, state.clone(), source_limit)?;
    crate::software_authenticator::install(ctx, &host, state.clone())?;
    let error_state = state.clone();
    host.set(
        "errorDetails",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, error: rquickjs::Value<'js>, caller: bool| {
                use rquickjs::qjs;
                let dom = error_state.borrow();
                let (file, line, column) = match dom.error_location(&ctx, error.as_raw())? {
                    Some(location) => location.0,
                    None if caller => dom.binding_location(&ctx)?,
                    None => Default::default(),
                };
                let mut message = rquickjs::Value::new_undefined(ctx.clone());
                // Native Error instances cannot be proxies. Read only their own data
                // property, without invoking accessors or converting its value.
                if unsafe { qjs::JS_IsError(error.as_raw()) } {
                    let raw = ctx.as_raw().as_ptr();
                    let mut desc = std::mem::MaybeUninit::uninit();
                    match unsafe {
                        qjs::JS_GetOwnProperty(
                            raw,
                            desc.as_mut_ptr(),
                            error.as_raw(),
                            qjs::JS_ATOM_message as _,
                        )
                    } {
                        -1 => return Err(JsError::Exception),
                        1 => unsafe {
                            let desc = desc.assume_init();
                            qjs::JS_FreeValue(raw, desc.getter);
                            qjs::JS_FreeValue(raw, desc.setter);
                            message = rquickjs::Value::from_raw(ctx.clone(), desc.value);
                        },
                        _ => {}
                    }
                }
                Ok::<_, JsError>(rquickjs::convert::List((file, line, column, message)))
            },
        )?,
    )?;

    host.set(
        "parseXhrMime",
        Function::new(ctx.clone(), |raw: String| -> Option<Vec<String>> {
            let mime = raw.parse::<data_url::mime::Mime>().ok()?;
            let mut parts = vec![mime.to_string()];
            parts.extend(mime.get_parameter("charset").map(str::to_owned));
            Some(parts)
        })?,
    )?;
    host.set(
        "decodeXhrText",
        Function::new(
            ctx.clone(),
            |view: rquickjs::TypedArray<'_, u8>, label: Option<String>| {
                // No calls into JS while borrowing the response bytes.
                let bytes = unsafe { view.as_bytes() }.unwrap_or_default();
                if let Some(label) = label {
                    encoding_rs::Encoding::for_label(label.as_bytes())
                        .unwrap_or(encoding_rs::UTF_8)
                        .decode(bytes)
                        .0
                        .into_owned()
                } else {
                    agent_browser_dom::decode_document(bytes, None, false, None)
                        .0
                        .into_owned()
                }
            },
        )?,
    )?;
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
    host.set(
        "cloneFlatRecord",
        Function::new(ctx.clone(), clone_flat_record)?,
    )?;
    host.set("cloneClass", Function::new(ctx.clone(), clone_class)?)?;
    host.set(
        "newClonedError",
        Function::new(ctx.clone(), new_cloned_error)?,
    )?;
    host.set(
        "cloneViewLength",
        Function::new(ctx.clone(), clone_view_length)?,
    )?;
    host.set("forbiddenXhrHeaders", crate::FORBIDDEN_XHR_HEADERS.to_vec())?;
    host.set("encodeUTF8", Function::new(ctx.clone(), text_encoder)?)?;
    host.set(
        "encodeBase64",
        Function::new(ctx.clone(), |bytes: rquickjs::TypedArray<'_, u8>| {
            // No JS executes while the encoder reads the backing bytes.
            unsafe { bytes.as_bytes() }.map(b64_encode)
        })?,
    )?;
    host.set("textDecoder", Function::new(ctx.clone(), text_decoder)?)?;
    host.set("parseURL", Function::new(ctx.clone(), parse_page_url)?)?;
    host.set(
        "fetchBodyBytes",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, encoded: String| {
            let bytes = agent_browser_layout::decode_base64(&encoded)
                .map_err(|e| Exception::throw_type(&ctx, &e))?;
            rquickjs::TypedArray::new(ctx, bytes)
        })?,
    )?;
    host.set(
        "decodeFormData",
        Function::new(ctx.clone(), crate::form_data::decode)?,
    )?;
    host.set(
        "multipartBoundary",
        Function::new(ctx.clone(), |ctx: Ctx<'_>| {
            let mut bytes = [0; 16];
            getrandom::fill(&mut bytes)
                .map_err(|e| Exception::throw_message(&ctx, &e.to_string()))?;
            Ok::<_, rquickjs::Error>(format!("{:032x}", u128::from_ne_bytes(bytes)))
        })?,
    )?;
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
            "nodeType",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: u64| {
                st.borrow()
                    .tree
                    .get(NodeId(id))
                    .map(|n| n.kind.node_type())
                    .map_err(|e| throw_dom_err(&ctx, e))
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "nodeInfo",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: i64| -> JsResult<_> {
                let dom = st.borrow();
                let node = dom
                    .tree
                    .get(NodeId(id as u64))
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                // Most wrappers need only an HTML element's original local name.
                if node.is_html_element() {
                    return Ok(rquickjs::String::from_str(ctx, &node.tag_name)?.into_value());
                }
                let info = (
                    node.kind.node_type(),
                    node.tag_name.clone(),
                    node.namespace_uri.clone(),
                );
                drop(dom);
                rquickjs::IntoJs::into_js(rquickjs::prelude::List(info), &ctx)
            })?,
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
                            || a.prefixed_name != b.prefixed_name
                            || a.tag_name != b.tag_name
                            || a.namespace_uri != b.namespace_uri
                            || a.data != b.data
                            || dom.tree.unpaired_data(left) != dom.tree.unpaired_data(right)
                            || a.doctype != b.doctype
                            || a.attributes.len() != b.attributes.len()
                            || a.attributes.iter().enumerate().any(|(index, (_, value))| {
                                let other = b.attribute_index_ns(
                                    a.attribute_namespace(index),
                                    a.attribute_local_name(index),
                                );
                                other.is_none_or(|other| {
                                    b.attributes[other].1 != *value
                                        || dom.tree.attribute_unpaired_units(left, index)
                                            != dom.tree.attribute_unpaired_units(right, other)
                                })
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
                        "baseURI" => dom
                            .document_base()
                            .map(|base| base.into_owned())
                            .map_err(|e| throw_dom_err(&ctx, e)),
                        "url" => Ok(url.to_owned()),
                        "origin" => Ok(dom.tree.document_origin()),
                        "domain" => Ok(dom.tree.document_domain()),
                        "encoding" => Ok(dom.tree.encoding.to_owned()),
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
                        "currentScript" => dom.current_script,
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
            "createDataNode",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      kind: u8,
                      text: rquickjs::String<'_>,
                      target: rquickjs::function::Opt<String>| {
                    let mut dom = st.borrow_mut();
                    let (data, units) = match text.to_string() {
                        Ok(data) => (data, None),
                        Err(JsError::Utf8(_)) => {
                            let units = string_units(&ctx, &text)?;
                            (String::from_utf16_lossy(&units), Some(units))
                        }
                        Err(err) => return Err(err),
                    };
                    let id = match kind {
                        3 => dom.tree.create_text(&data),
                        4 => dom.tree.create_cdata(&data),
                        7 => dom.tree.create_processing_instruction(
                            target.0.as_deref().unwrap_or(""),
                            &data,
                        ),
                        8 => dom.tree.create_comment(&data),
                        _ => {
                            return Err(Exception::throw_type(
                                &ctx,
                                "Invalid character data node type",
                            ));
                        }
                    }
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                    if let Some(units) = units {
                        dom.tree
                            .set_data_utf16(id, units)
                            .map_err(|e| throw_dom_err(&ctx, e))?;
                    }
                    Ok(id.0)
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "createElement",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, name: String| {
                let script = name.eq_ignore_ascii_case("script");
                let mut dom = st.borrow_mut();
                let id = dom.tree.create_element(name).map_err(|e| match e {
                    DomError::InvalidInput(msg) => {
                        Exception::throw_dom(&ctx, "InvalidCharacterError", &msg)
                    }
                    other => throw_dom_err(&ctx, other),
                })?;
                if script {
                    dom.unstarted_scripts.insert(id);
                }
                Ok::<_, JsError>(id.0)
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "nodeBaseURI",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64| {
                let dom = st.borrow();
                let url = dom
                    .base_for_document(dom.tree.node_document(NodeId(id)))
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                rquickjs::String::from_str(ctx, &url)
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "setNodeDocument",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: u64, doc: u64| {
                st.borrow_mut()
                    .tree
                    .set_node_document(NodeId(id), NodeId(doc))
                    .map_err(|e| throw_dom_err(&ctx, e))
            })?,
        )?;
        let st = state.clone();
        host.set(
            "createDoctype",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, name: String, public: String, system: String| {
                    st.borrow_mut()
                        .tree
                        .create_doctype(&name, &public, &system)
                        .map(|id| id.0)
                        .map_err(|e| throw_dom_err(&ctx, e))
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "createNode",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, kind: String, arg1: String, arg2: String| -> JsResult<i64> {
                    let mut dom = st.borrow_mut();
                    let id = match kind.as_str() {
                        "document" => dom.tree.create_document(arg1 == "text/html"),
                        "xmlElement" => dom
                            .tree
                            .create_xml_element((!arg1.is_empty()).then_some(arg1.as_str()), &arg2),
                        "elementNS" => {
                            let ns = if arg1.is_empty() {
                                None
                            } else {
                                Some(arg1.as_str())
                            };
                            dom.tree.create_element_ns(ns, &arg2)
                        }
                        "fragment" => dom.tree.create_fragment(),
                        _ => Err(DomError::InvalidInput("Invalid createNode kind".to_owned())),
                    }
                    .map_err(|e| match (kind.as_str(), e) {
                        ("elementNS" | "xmlElement", DomError::InvalidInput(msg)) => {
                            Exception::throw_dom(&ctx, "InvalidCharacterError", &msg)
                        }
                        (_, other) => throw_dom_err(&ctx, other),
                    })?;
                    if (kind == "element" && arg1.eq_ignore_ascii_case("script"))
                        || (kind == "elementNS"
                            && arg2
                                .split_once(':')
                                .map_or(arg2.as_str(), |(_, local)| local)
                                == "script"
                            && matches!(
                                arg1.as_str(),
                                agent_browser_dom::HTML_NAMESPACE
                                    | agent_browser_dom::SVG_NAMESPACE
                            ))
                    {
                        dom.unstarted_scripts.insert(id);
                    }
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
            "nextTraversalNode",
            Function::new(ctx.clone(), move |root: u64, id: u64, descend: bool| {
                st.borrow()
                    .tree
                    .next_traversal_node(NodeId(root), NodeId(id), descend)
                    .map_or(0, |node| node.0)
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "createNodeIterator",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, root: u64, mask: u32| {
                let cursor = st
                    .borrow_mut()
                    .tree
                    .create_node_iterator(NodeId(root))
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                let st = st.clone();
                Function::new(
                    ctx,
                    move |op: String,
                          filter: rquickjs::function::Opt<Function<'_>>|
                          -> JsResult<u64> {
                        match op.as_str() {
                            "reference" => return Ok(cursor.reference().0),
                            "before" => return Ok(u64::from(cursor.before())),
                            _ => {}
                        }
                        cursor.begin();
                        loop {
                            let node = cursor.advance(&st.borrow().tree, op == "next", mask);
                            let Some(node) = node else { return Ok(0) };
                            // Never hold a tree borrow across a page callback: it may remove this node.
                            if let Some(ref filter) = filter.0
                                && !filter.call::<_, bool>((node.0,))?
                            {
                                continue;
                            }
                            cursor.accept();
                            return Ok(node.0);
                        }
                    },
                )
            })?,
        )?;
    }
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
                        "ownerDocument" => dom.tree.get(nid).map(|node| {
                            (node.kind != agent_browser_dom::NodeKind::Document)
                                .then_some(dom.tree.node_document(nid))
                        }),
                        "body" => dom.tree.document_body(nid),
                        "doctype" | "documentElement" => dom.tree.get(nid).map(|node| {
                            let kind = if op == "doctype" {
                                agent_browser_dom::NodeKind::Doctype
                            } else {
                                agent_browser_dom::NodeKind::Element
                            };
                            node.children
                                .iter()
                                .copied()
                                .find(|&id| dom.tree.get(id).is_ok_and(|n| n.kind == kind))
                        }),
                        "parentNode" => dom.tree.parent_of(nid),
                        "parentElement" => dom.tree.parent_element_of(nid),
                        "templateContent" => dom.tree.template_content(nid),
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
            "checkJavascriptNavigation",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      id: u64,
                      url: String,
                      current: rquickjs::function::Opt<bool>| {
                    let mut dom = st.borrow_mut();
                    let element = NodeId(id);
                    let doc = dom.tree.node_document(element);
                    let mut execute_here = current.0 == Some(true) && doc == dom.tree.root();
                    if execute_here && element != doc {
                        let node = dom.tree.get(element).map_err(|e| throw_dom_err(&ctx, e))?;
                        if !node.is_html_element()
                            || !matches!(node.tag_name.as_str(), "a" | "area")
                            || (node.tag_name == "area" && !dom.tree.is_connected(element))
                        {
                            return Ok(false);
                        }
                        let target = node
                            .attribute_index_ns(None, "target")
                            .map(|i| node.attributes[i].1.as_str())
                            .or_else(|| dom.tree.first_base_attribute_in(doc, "target"))
                            .unwrap_or("");
                        execute_here = target.is_empty()
                            || ["_self", "_parent", "_top"]
                                .iter()
                                .any(|t| target.eq_ignore_ascii_case(t));
                    }
                    let Some(policy) = dom.script_policy(doc) else {
                        return Ok(true);
                    };
                    let mut violations = Vec::new();
                    let allowed = policy.check_javascript_url(&url, |p, sample| {
                        violations.push((p.clone(), sample))
                    });
                    if !allowed {
                        let (file, line, column) = dom.binding_location(&ctx)?;
                        dom.queue_inline_violations(
                            doc,
                            element,
                            &url,
                            violations,
                            (line.max(0) as usize, column.max(0) as usize),
                            ViolationSource::Navigation(strip_csp_url(&file, true)),
                        )
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    }
                    if allowed && execute_here {
                        // Check, decode and execute the same serialized URL. A frame or
                        // popup must never fall back to execution in this window.
                        let Ok(parsed) = ada_url::Url::parse(&url, None) else {
                            return Ok(false);
                        };
                        if parsed.protocol() != "javascript:" || parsed.href() != url {
                            return Ok(false);
                        }
                        if dom.javascript_navigations.len() >= dom.max_timers
                            || dom
                                .javascript_navigations
                                .values()
                                .map(|n| n.url.len())
                                .sum::<usize>()
                                .saturating_add(url.len())
                                > source_limit
                        {
                            return Err(throw_dom_err(
                                &ctx,
                                DomError::ResourceLimit(
                                    "Pending JavaScript navigation limit exceeded".into(),
                                ),
                            ));
                        }
                        let location = dom.binding_location(&ctx)?;
                        let key = dom.enqueue_task(0, None, false);
                        dom.javascript_navigations.insert(
                            key.1,
                            JavascriptNavigation {
                                url,
                                element,
                                location,
                            },
                        );
                    }
                    Ok::<_, JsError>(allowed)
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "canReuseMainFrame",
            Function::new(ctx.clone(), move |id: u64| {
                let dom = st.borrow();
                let id = NodeId(id);
                dom.tree
                    .get(id)
                    .is_ok_and(|node| !node.has_attribute("sandbox"))
                    && dom.tree.is_connected(id)
            })?,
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
                    Ok(dom.tree.contains(dom.tree.node_document(nid), nid))
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "comparePosition",
            Function::new(ctx.clone(), move |reference: u64, other: u64| {
                agent_browser_dom::compare_document_position(
                    &st.borrow().tree,
                    NodeId(reference),
                    NodeId(other),
                )
            })?,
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
    for op in [
        "append",
        "insertBefore",
        "removeChild",
        "removeSelf",
        "replaceChild",
    ] {
        let st = state.clone();
        host.set(
            op,
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, parent: i64, child: i64, ref_node: i64| -> JsResult<_> {
                    let mut dom = st.borrow_mut();
                    let pid = NodeId(parent as u64);
                    let cid = NodeId(child as u64);
                    // Fragment insertion empties the fragment. Collect the post-insertion
                    // work before moving it; run it only after the mutation succeeds.
                    let (scripts, frames) =
                        child_mutation_work(&dom, pid, cid, op == "removeChild")
                            .map_err(|e| throw_dom_err(&ctx, e))?;
                    match op {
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
                            if dom
                                .tree
                                .parent_of(cid)
                                .map_err(|e| throw_dom_err(&ctx, e))?
                                != Some(pid)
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
                        _ => unreachable!(),
                    }
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok((!scripts.is_empty() || !frames.is_empty())
                        .then_some(rquickjs::convert::List((scripts, frames))))
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "replaceChildren",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, parent: u64, child: u64| {
                let mut dom = st.borrow_mut();
                let parent = NodeId(parent);
                let child = (child != 0).then_some(NodeId(child));
                if child.is_none()
                    && dom
                        .tree
                        .children_of(parent)
                        .map_err(|e| throw_dom_err(&ctx, e))?
                        .is_empty()
                {
                    return Ok(None);
                }
                let (scripts, frames) = match child {
                    Some(id) => child_mutation_work(&dom, parent, id, false)
                        .map_err(|e| throw_dom_err(&ctx, e))?,
                    None => Default::default(),
                };
                let mut detached = Vec::new();
                for &old in dom
                    .tree
                    .children_of(parent)
                    .map_err(|e| throw_dom_err(&ctx, e))?
                {
                    let (_, old_frames) = child_mutation_work(&dom, parent, old, true)
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    detached.extend(old_frames);
                }
                dom.tree
                    .replace_children(parent, child)
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                Ok::<_, JsError>(
                    (!scripts.is_empty() || !frames.is_empty() || !detached.is_empty())
                        .then_some(rquickjs::convert::List((scripts, frames, detached))),
                )
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "prepareScripts",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, scripts: Vec<u64>| -> JsResult<()> {
                    for raw in scripts {
                        let id = NodeId(raw);
                        let mut dom = st.borrow_mut();
                        if !dom.tree.is_connected(id) || !dom.unstarted_scripts.contains(&id) {
                            continue;
                        }
                        let node = dom.tree.get(id).map_err(|e| throw_dom_err(&ctx, e))?;
                        let attr = |name| inserted_scripts::script_attribute(node, name);
                        let src = node.script_src();
                        let kind = crate::script_kind(node);
                        let module = kind == Some(crate::ScriptKind::Module);
                        if !module && kind != Some(crate::ScriptKind::Classic) {
                            continue;
                        }
                        if !module && crate::skip_classic_script(node) {
                            if src.is_some() || crate::has_script_text(&dom.tree, node) {
                                dom.unstarted_scripts.remove(&id);
                            }
                            continue;
                        }
                        if src.is_some() {
                            dom.queue_script(id, module, None, source_limit)
                                .map_err(|e| throw_dom_err(&ctx, e))?;
                            dom.unstarted_scripts.remove(&id);
                            continue;
                        }
                        let fetch_options = (
                            script_credentials(attr("crossorigin")),
                            attr("nonce").map(str::to_owned),
                        );
                        let code = dom
                            .tree
                            .child_text_content(id)
                            .map_err(|e| throw_dom_err(&ctx, e))?;
                        if code.is_empty() {
                            continue;
                        }
                        let doc = dom.tree.node_document(id);
                        let allowed = code.len() <= source_limit
                            && dom
                                .check_inline_script(doc, id, fetch_options.1.as_deref(), &code)
                                .map_err(|e| throw_dom_err(&ctx, e))?;
                        dom.unstarted_scripts.remove(&id);
                        if !allowed {
                            continue;
                        }
                        if module {
                            dom.queue_script(id, true, Some(code), source_limit)
                                .map_err(|e| throw_dom_err(&ctx, e))?;
                            continue;
                        }
                        let mut options = rquickjs::context::EvalOptions::default();
                        options.strict = false;
                        options.filename = Some(
                            dom.tree
                                .url()
                                .map_err(|e| throw_dom_err(&ctx, e))?
                                .to_owned(),
                        );
                        let outer = dom.current_script.replace(id);
                        drop(dom);
                        let result = (|| -> JsResult<()> {
                            if let Err(error) =
                                compile_with_fetch_options(&ctx, Some(&fetch_options), || {
                                    ctx.eval_with_options::<(), _>(code, options)
                                })
                            {
                                if !matches!(error, JsError::Exception) {
                                    return Err(error);
                                }
                                let thrown = ctx.catch();
                                ctx.globals()
                                    .get::<_, Function>("__agentBrowserReportError")?
                                    .call::<_, ()>((thrown,))?;
                            }
                            Ok(())
                        })();
                        st.borrow_mut().current_script = outer;
                        result?;
                    }
                    Ok(())
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "createCanvas",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, width: u32, height: u32| {
                let mut dom = st.borrow_mut();
                let id = dom
                    .tree
                    .create_element("canvas")
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                dom.tree
                    .set_attribute(id, "width", &width.to_string())
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                dom.tree
                    .set_attribute(id, "height", &height.to_string())
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                Ok::<_, JsError>(id.0)
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "canvasSize",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: i64| {
                let dom = st.borrow();
                let node = dom
                    .tree
                    .get(NodeId(id as u64))
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                let dimension = |name| {
                    node.attribute_index_ns(None, name)
                        .map(|i| node.attributes[i].1.as_str())
                };
                Ok::<_, rquickjs::Error>(rquickjs::convert::List(
                    agent_browser_dom::resolve_canvas_intrinsic_size(
                        dimension("width"),
                        dimension("height"),
                    ),
                ))
            })?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "setShadowParent",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: u64, parent: u64| {
                st.borrow_mut()
                    .tree
                    .set_shadow_parent(NodeId(id), (parent != 0).then_some(NodeId(parent)))
                    .map_err(|e| throw_dom_err(&ctx, e))
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "setManualSlotAssignment",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: u64| {
                st.borrow_mut()
                    .tree
                    .set_manual_slot_assignment(NodeId(id))
                    .map_err(|e| throw_dom_err(&ctx, e))
            })?,
        )?;
        let st = state.clone();
        host.set(
            "assignSlot",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: u64, nodes: Vec<u64>| {
                    st.borrow_mut()
                        .tree
                        .assign_slot(NodeId(id), nodes.into_iter().map(NodeId).collect())
                        .map_err(|e| throw_dom_err(&ctx, e))
                },
            )?,
        )?;
        let st = state.clone();
        host.set(
            "assignedNodes",
            Function::new(ctx.clone(), move |id: u64| {
                st.borrow()
                    .tree
                    .assigned_nodes(NodeId(id))
                    .into_iter()
                    .map(|id| id.0)
                    .collect::<Vec<_>>()
            })?,
        )?;
        let st = state.clone();
        host.set(
            "shadowChildren",
            Function::new(ctx.clone(), move |id: u64| {
                st.borrow()
                    .tree
                    .shadow_children(NodeId(id))
                    .into_iter()
                    .map(|id| id.0)
                    .collect::<Vec<_>>()
            })?,
        )?;
    }

    // 6. Attributes
    {
        let st = state.clone();
        host.set(
            "isCanvasDimensionAttribute",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: u64, name: String| {
                let dom = st.borrow();
                let node = dom
                    .tree
                    .get(NodeId(id))
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                Ok::<_, JsError>(node.attribute_index(&name).is_some_and(|i| {
                    node.attribute_namespace(i).is_none()
                        && matches!(node.attribute_local_name(i), "width" | "height")
                }))
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "getAttr",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: i64, name: String| {
                let dom = st.borrow();
                let node = dom
                    .tree
                    .get(NodeId(id as u64))
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                node.attribute_index(&name)
                    .map(|i| js_attribute(&ctx, &dom.tree, node, i))
                    .transpose()
            })?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "checkInlineHandler",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: u64, name: String| {
                let mut dom = st.borrow_mut();
                let element = NodeId(id);
                let doc = dom.tree.node_document(element);
                let policy = if doc == dom.tree.root() {
                    Some(&dom.csp)
                } else {
                    dom.frame_policies.get(&doc)
                };
                let mut violations = Vec::new();
                if let Some(policy) = policy {
                    policy.report_inline_handler(|p, sample| violations.push((p.clone(), sample)));
                }
                if violations.is_empty() {
                    return Ok(doc == dom.tree.root() || dom.csp.allows_inline_handler());
                }
                let node = dom.tree.get(element).map_err(|e| throw_dom_err(&ctx, e))?;
                if !matches!(
                    node.namespace_uri.as_deref(),
                    Some(agent_browser_dom::HTML_NAMESPACE | agent_browser_dom::SVG_NAMESPACE)
                ) {
                    return Ok(false);
                }
                let Some(index) = node.attribute_index_ns(None, &name) else {
                    return Ok(false);
                };
                let sample = if violations.iter().any(|(_, include)| *include) {
                    node.attributes[index]
                        .1
                        .chars()
                        .take(40)
                        .collect::<String>()
                } else {
                    String::new()
                };
                let (file, line, column) = dom.binding_location(&ctx)?;
                dom.queue_inline_violations(
                    doc,
                    element,
                    &sample,
                    violations,
                    (line.max(0) as usize, column.max(0) as usize),
                    ViolationSource::Handler(strip_csp_url(&file, true)),
                )
                .map_err(|e| throw_dom_err(&ctx, e))?;
                Ok::<_, JsError>(false)
            })?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "inlineHandlerSource",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, element: u64, name: rquickjs::String<'js>| {
                    let dom = st.borrow();
                    let id = NodeId(element);
                    let node = dom.tree.get(id).map_err(|e| throw_dom_err(&ctx, e))?;
                    if node.attributes.is_empty() {
                        return Ok(None);
                    }
                    let Some(index) = node.attribute_index_ns(None, &name.to_string()?) else {
                        return Ok(None);
                    };
                    // Handlers compile in the top realm: both it and the element's document must allow execution.
                    if !dom.csp.allows_inline_handler()
                        || (!dom.frame_policies.is_empty()
                            && dom
                                .frame_policies
                                .get(&dom.tree.node_document(id))
                                .is_some_and(|p| !p.allows_inline_handler()))
                    {
                        return Ok(None);
                    }
                    js_attribute(&ctx, &dom.tree, node, index).map(Some)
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
                move |ctx: Ctx<'_>,
                      id: i64,
                      name: rquickjs::function::Opt<String>|
                      -> JsResult<bool> {
                    let dom = st.borrow();
                    let node = dom
                        .tree
                        .get(NodeId(id as u64))
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok(name.0.as_deref().map_or_else(
                        || !node.attributes.is_empty(),
                        |name| node.has_attribute(name),
                    ))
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
                move |ctx: Ctx<'js>, id: i64, name: String, value: rquickjs::String<'js>| {
                    let mut dom = st.borrow_mut();
                    set_js_attribute(
                        &ctx,
                        &mut dom.tree,
                        NodeId(id as u64),
                        None,
                        &name,
                        value,
                        false,
                    )?;
                    Ok::<_, JsError>(!dom.csp.is_empty() || !dom.frame_policies.is_empty())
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
                move |ctx: Ctx<'js>,
                      op: String,
                      id: u64,
                      namespace: Option<String>,
                      name: String,
                      value: rquickjs::String<'js>| {
                    let mut dom = st.borrow_mut();
                    let id = NodeId(id);
                    let ns = namespace.as_deref();
                    // Let the setter skip the reporting bridge entirely on pages without policy.
                    let has_policy = !dom.csp.is_empty() || !dom.frame_policies.is_empty();
                    match op.as_str() {
                        "get" => {
                            let node = dom.tree.get(id).map_err(|e| throw_dom_err(&ctx, e))?;
                            node.attribute_index_ns(ns, &name)
                                .map(|i| js_attribute(&ctx, &dom.tree, node, i))
                                .transpose()
                        }
                        "attach" => dom
                            .tree
                            .set_attribute_node(id, ns, &name, &string_units(&ctx, &value)?)
                            .map(|_| {
                                has_policy.then(|| rquickjs::Value::new_bool(ctx.clone(), true))
                            })
                            .map_err(|e| throw_dom_err(&ctx, e)),
                        "set" => set_js_attribute(&ctx, &mut dom.tree, id, ns, &name, value, true)
                            .map(|()| {
                                has_policy.then(|| rquickjs::Value::new_bool(ctx.clone(), true))
                            }),
                        "remove" => dom
                            .tree
                            .remove_attribute_ns(id, ns, &name)
                            .map(|_| None)
                            .map_err(|e| throw_dom_err(&ctx, e)),
                        _ => Err(Exception::throw_type(
                            &ctx,
                            "Unknown namespace attribute operation",
                        )),
                    }
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "attrInfo",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64| {
                let mut dom = st.borrow_mut();
                let node = dom
                    .tree
                    .get(NodeId(id))
                    .map_err(|error| throw_dom_err(&ctx, error))?;
                let html = node.is_html_element() && node.in_html_document;
                let items = node
                    .attributes
                    .iter()
                    .enumerate()
                    .map(|(index, (name, _))| {
                        let namespace = node.attribute_namespace(index).unwrap_or("");
                        let prefix = if namespace.is_empty() {
                            ""
                        } else {
                            name.split_once(':').map_or("", |(prefix, _)| prefix)
                        };
                        Ok(rquickjs::prelude::List((
                            name.clone(),
                            js_attribute(&ctx, &dom.tree, node, index)?,
                            namespace.to_owned(),
                            node.attribute_local_name(index).to_owned(),
                            prefix.to_owned(),
                        )))
                    })
                    .collect::<JsResult<Vec<_>>>()?;
                let removed = dom
                    .tree
                    .observe_attribute_list(NodeId(id))
                    .map_err(|e| throw_dom_err(&ctx, e))?
                    .into_iter()
                    .map(|(index, units, doc)| {
                        Ok(rquickjs::prelude::List((
                            index,
                            js_utf16(ctx.clone(), &units)?,
                            doc.0,
                        )))
                    })
                    .collect::<JsResult<Vec<_>>>()?;
                Ok::<_, JsError>(rquickjs::prelude::List((items, removed, html)))
            })?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "scriptAsync",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: u64| {
                let dom = st.borrow();
                let node = dom
                    .tree
                    .get(NodeId(id))
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                Ok::<_, JsError>(
                    node.force_async || node.attribute_index_ns(None, "async").is_some(),
                )
            })?,
        )?;
        let st = state.clone();
        host.set(
            "clearForceAsync",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: u64| {
                st.borrow_mut()
                    .tree
                    .set_force_async(NodeId(id), false)
                    .map_err(|e| throw_dom_err(&ctx, e))
            })?,
        )?;
    }

    // 7. Content & HTML parsing/serialization
    {
        let st = state.clone();
        host.set(
            "mutationPosition",
            Function::new(
                ctx.clone(),
                move |parent: u64, child: u64, reference: u64, replace: bool| {
                    let dom = st.borrow();
                    let siblings = |id: NodeId| {
                        let parent = dom.tree.parent_of(id).ok()??;
                        let children = dom.tree.children_of(parent).ok()?;
                        let index = if children.last() == Some(&id) {
                            children.len() - 1
                        } else {
                            children.iter().position(|&n| n == id)?
                        };
                        Some((
                            parent.0,
                            index.checked_sub(1).map_or(0, |i| children[i].0),
                            children.get(index + 1).map_or(0, |n| n.0),
                        ))
                    };
                    let (source, previous, next) = siblings(NodeId(child)).unwrap_or_default();
                    let (mut before, mut after) = if parent == 0 {
                        (0, 0)
                    } else if reference == 0 {
                        (
                            dom.tree
                                .last_child(NodeId(parent))
                                .ok()
                                .flatten()
                                .map_or(0, |n| n.0),
                            0,
                        )
                    } else if reference == child {
                        (previous, next)
                    } else {
                        let (_, prev, following) = siblings(NodeId(reference)).unwrap_or_default();
                        (prev, if replace { following } else { reference })
                    };
                    if before == child {
                        before = previous;
                    }
                    if after == child {
                        after = next;
                    }
                    // removeChild already has the source parent. A lone child's
                    // removal and insertion into an empty parent need no sibling IDs.
                    let source = if parent == 0 { 0 } else { source };
                    (source | previous | next | before | after != 0).then_some(
                        rquickjs::convert::List((source, previous, next, before, after)),
                    )
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "childPosition",
            Function::new(ctx.clone(), move |id: u64| {
                let dom = st.borrow();
                let node = NodeId(id);
                let parent = dom.tree.parent_of(node).ok()??;
                let index = dom
                    .tree
                    .get(parent)
                    .ok()?
                    .children
                    .iter()
                    .position(|&n| n == node)?;
                Some(vec![parent.0, index as u64])
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "rangeChildrenSlice",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: u64, first: usize, end: usize| {
                    let dom = st.borrow();
                    let children = dom
                        .tree
                        .children_of(NodeId(id))
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok::<_, JsError>(
                        children
                            .get(first..end.min(children.len()))
                            .unwrap_or_default()
                            .iter()
                            .map(|n| n.0)
                            .collect::<Vec<_>>(),
                    )
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "detachRangeChildren",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, parent: u64, children: Vec<u64>| {
                    let mut dom = st.borrow_mut();
                    let mut nodes = Vec::new();
                    let mut frames = Vec::new();
                    let mut stack = Vec::new();
                    for child in children {
                        let child = NodeId(child);
                        if dom
                            .tree
                            .parent_of(child)
                            .map_err(|e| throw_dom_err(&ctx, e))?
                            != Some(NodeId(parent))
                        {
                            return Err(throw_dom_err(
                                &ctx,
                                DomError::NotFound("Range child has moved".into()),
                            ));
                        }
                        // Descendants stay attached to the removed child. Their
                        // live boundaries move, but they generate no removal records.
                        stack.push(child);
                        while let Some(id) = stack.pop() {
                            let node = dom.tree.get(id).map_err(|e| throw_dom_err(&ctx, e))?;
                            nodes.push(id.0);
                            if node.tag_name == "iframe" && node.is_html_element() {
                                frames.push(id.0);
                            }
                            stack.extend(node.children.iter().rev().copied());
                        }
                        dom.tree.remove(child).map_err(|e| throw_dom_err(&ctx, e))?;
                    }
                    Ok(rquickjs::convert::List((nodes, frames)))
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "commonAncestor",
            Function::new(ctx.clone(), move |a: u64, b: u64| {
                let dom = st.borrow();
                let mut node = Some(NodeId(a));
                while let Some(id) = node {
                    if dom.tree.contains(id, NodeId(b)) {
                        return id.0;
                    }
                    node = dom.tree.parent_of(id).ok().flatten();
                }
                0
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "boundaryOrder",
            Function::new(ctx.clone(), move |a: u64, ao: u32, b: u64, bo: u32| {
                use agent_browser_dom::{
                    DOCUMENT_POSITION_CONTAINED_BY, DOCUMENT_POSITION_CONTAINS,
                    DOCUMENT_POSITION_DISCONNECTED, DOCUMENT_POSITION_FOLLOWING,
                };
                let dom = st.borrow();
                let tree = &dom.tree;
                let (a, b) = (NodeId(a), NodeId(b));
                let pos = agent_browser_dom::compare_document_position(tree, a, b);
                if pos & DOCUMENT_POSITION_DISCONNECTED != 0 {
                    return 2;
                }
                // In an ancestor, the offset is a gap between children. Find
                // the branch containing the descendant and compare to that gap.
                let ancestor_order = |ancestor, offset, mut branch| {
                    if offset == 0 {
                        return -1;
                    }
                    let children = &tree.get(ancestor).unwrap().children;
                    if offset as usize >= children.len() {
                        return 1;
                    }
                    while let Some(parent) = tree.parent_of(branch).unwrap() {
                        if parent == ancestor {
                            break;
                        }
                        branch = parent;
                    }
                    if children[..offset as usize].contains(&branch) {
                        1
                    } else {
                        -1
                    }
                };
                if pos & DOCUMENT_POSITION_CONTAINED_BY != 0 {
                    ancestor_order(a, ao, b)
                } else if pos & DOCUMENT_POSITION_CONTAINS != 0 {
                    -ancestor_order(b, bo, a)
                } else if pos & DOCUMENT_POSITION_FOLLOWING != 0 {
                    -1
                } else {
                    1
                }
            })?,
        )?;
    }
    {
        use agent_browser_dom::NodeKind;
        let st = state.clone();
        host.set(
            "selectableLength",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: u64, check: rquickjs::prelude::Opt<Object<'js>>| {
                    let mut dom = st.borrow_mut();
                    let node = dom
                        .tree
                        .get(NodeId(id))
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    match node.kind {
                        NodeKind::Doctype => Err(Exception::throw_dom(
                            &ctx,
                            "InvalidNodeTypeError",
                            "Cannot select the contents of a doctype",
                        )),
                        NodeKind::Text
                        | NodeKind::CData
                        | NodeKind::Comment
                        | NodeKind::ProcessingInstruction => {
                            let length = agent_browser_dom::utf16_code_units(&node.data);
                            if let Some(check) = check.0 {
                                check.set("id", id)?;
                                check.set("length", length)?;
                                if dom.range_text_check.is_none() {
                                    dom.range_text_check =
                                        Some(rquickjs::Persistent::save(&ctx, check));
                                }
                            }
                            Ok(length)
                        }
                        _ => Ok(node.children.len()),
                    }
                },
            )?,
        )?;
    }
    {
        use agent_browser_dom::{HTML_NAMESPACE, NodeKind, html::parse_range_fragment};
        let st = state.clone();
        host.set(
            "parseRangeFragment",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: u64, markup: String| {
                let mut dom = st.borrow_mut();
                let mut parse = || -> Result<NodeId, DomError> {
                    let start = dom.tree.get(NodeId(id))?;
                    let element = match start.kind {
                        NodeKind::Element => Some(start),
                        NodeKind::Text | NodeKind::CData | NodeKind::Comment => start
                            .parent
                            .map(|id| dom.tree.get(id))
                            .transpose()?
                            .filter(|p| p.kind == NodeKind::Element),
                        _ => None,
                    };
                    let context = element
                        .filter(|el| {
                            !(el.tag_name == "html"
                                && el.namespace_uri.as_deref() == Some(HTML_NAMESPACE))
                        })
                        .map_or(dom.tree.root(), |el| el.id);
                    let (fragment, scripts) =
                        parse_range_fragment(&mut dom.tree, &markup, context)?;
                    dom.unstarted_scripts.extend(scripts);
                    Ok(fragment)
                };
                parse().map(|id| id.0).map_err(|e| throw_dom_err(&ctx, e))
            })?,
        )?;
    }
    {
        use agent_browser_dom::html::{SerializedHtml, serialize_html_dom_string};
        let st = state.clone();
        host.set(
            "serializeXML",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64| {
                match agent_browser_dom::serialize_xml(&st.borrow().tree, NodeId(id))
                    .map_err(|e| throw_dom_err(&ctx, e))?
                {
                    SerializedHtml::Utf8(text) => {
                        Ok(rquickjs::String::from_str(ctx, &text)?.into_value())
                    }
                    SerializedHtml::Utf16(units) => js_utf16(ctx, &units),
                }
            })?,
        )?;
        let st = state.clone();
        host.set(
            "serializeHTML",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64, include: bool| {
                let dom = st.borrow();
                let id = NodeId(id);
                let node = dom.tree.get(id).map_err(|e| throw_dom_err(&ctx, e))?;
                let markup = if node.in_html_document {
                    serialize_html_dom_string(&dom.tree, id, include, None)
                } else {
                    agent_browser_dom::serialize_xml_fragment(&dom.tree, id, include)
                };
                match markup.map_err(|e| throw_dom_err(&ctx, e))? {
                    SerializedHtml::Utf8(text) => {
                        Ok(rquickjs::String::from_str(ctx, &text)?.into_value())
                    }
                    SerializedHtml::Utf16(units) => js_utf16(ctx, &units),
                }
            })?,
        )?;
    }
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
                        "localName" => {
                            let node = dom.tree.get(nid).map_err(|e| throw_dom_err(&ctx, e))?;
                            Ok(node.tag_name.clone())
                        }
                        "documentType" => dom
                            .tree
                            .get(nid)
                            .map(|node| {
                                if nid == dom.tree.root() {
                                    dom.tree.content_type.to_string()
                                } else if node.in_html_document {
                                    "text/html".to_owned()
                                } else {
                                    "application/xml".to_owned()
                                }
                            })
                            .map_err(|e| throw_dom_err(&ctx, e)),
                        "publicId" | "systemId" => {
                            let node = dom.tree.get(nid).map_err(|e| throw_dom_err(&ctx, e))?;
                            Ok(node
                                .doctype
                                .as_ref()
                                .map(|d| {
                                    if op == "publicId" {
                                        &d.public_id
                                    } else {
                                        &d.system_id
                                    }
                                })
                                .cloned()
                                .unwrap_or_default())
                        }
                        "prefix" => {
                            let node = dom.tree.get(nid).map_err(|e| throw_dom_err(&ctx, e))?;
                            Ok(node.prefix().unwrap_or("").to_owned())
                        }
                        "nodeName" => Ok(dom
                            .tree
                            .get(nid)
                            .map_err(|e| throw_dom_err(&ctx, e))?
                            .node_name()),
                        "getChildText" => dom
                            .tree
                            .child_text_content(nid)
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
            "splitText",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64, offset: u32| {
                st.borrow_mut()
                    .tree
                    .split_text(NodeId(id), offset as usize)
                    .map(|tail| tail.0)
                    .map_err(|e| throw_dom_err(&ctx, e))
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "dataLength",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64| {
                let dom = st.borrow();
                let node = dom
                    .tree
                    .get(NodeId(id))
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                Ok::<_, JsError>(agent_browser_dom::utf16_code_units(&node.data))
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "getData",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64| {
                js_node_data(ctx, &st.borrow().tree, NodeId(id))
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "textContent",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64| {
                let dom = st.borrow();
                let id = NodeId(id);
                if let Some(units) = dom
                    .tree
                    .text_content_utf16(id)
                    .map_err(|e| throw_dom_err(&ctx, e))?
                {
                    return js_utf16(ctx, &units);
                }
                let text = dom
                    .tree
                    .text_content(id)
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                Ok(rquickjs::String::from_str(ctx, &text)?.into_value())
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "setData",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: u64, data: rquickjs::String<'js>, observed: bool| {
                    let mut dom = st.borrow_mut();
                    let id = NodeId(id);
                    let old = if observed {
                        Some(js_node_data(ctx.clone(), &dom.tree, id)?)
                    } else {
                        None
                    };
                    let buffer = data.clone().to_cstring()?;
                    // The buffer owns these bytes until drop. Validate them: QuickJS
                    // represents lone surrogates with three bytes that are not UTF-8.
                    let bytes = unsafe {
                        std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), buffer.len())
                    };
                    match std::str::from_utf8(bytes) {
                        Ok(text) => dom.tree.set_data(id, text),
                        Err(_) => dom.tree.set_data_utf16(id, string_units(&ctx, &data)?),
                    }
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok::<_, JsError>(old)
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
                      arg1: rquickjs::String<'js>,
                      arg2: String|
                      -> JsResult<u8> {
                    let mut dom = st.borrow_mut();
                    let nid = NodeId(id as u64);
                    // A text-only replacement cannot discard a browsing context.
                    let old_elements = match op.as_str() {
                        "setInnerHTML" | "setText" | "setOuterHTML" => {
                            let node = dom.tree.get(nid).map_err(|e| throw_dom_err(&ctx, e))?;
                            (op == "setOuterHTML" && node.tag_name == "iframe")
                                || match node.children.as_slice() {
                                    [] => false,
                                    [only] => dom.tree.get(*only).is_ok_and(|n| {
                                        n.kind == agent_browser_dom::NodeKind::Element
                                    }),
                                    _ => true,
                                }
                        }
                        _ => false,
                    };
                    let arg1 = match arg1.to_string() {
                        Ok(text) => text,
                        Err(JsError::Utf8(_)) if op == "setText" => {
                            let units = string_units(&ctx, &arg1)?;
                            dom.tree
                                .set_text_content(nid, &String::from_utf16_lossy(&units))
                                .map_err(|e| throw_dom_err(&ctx, e))?;
                            if let Some(child) = dom
                                .tree
                                .first_child(nid)
                                .map_err(|e| throw_dom_err(&ctx, e))?
                            {
                                dom.tree
                                    .set_data_utf16(child, units)
                                    .map_err(|e| throw_dom_err(&ctx, e))?;
                            }
                            return Ok(u8::from(dom.unstarted_scripts.contains(&nid))
                                | (u8::from(old_elements) << 1));
                        }
                        Err(err) => return Err(err),
                    };
                    match op.as_str() {
                        "setText" => dom.tree.set_text_content(nid, &arg1),
                        "setInnerHTML" => set_inner_html(&mut dom.tree, nid, &arg1),
                        "setOuterHTML" => set_outer_html(&mut dom.tree, nid, &arg1),
                        "insertAdjacentHTML" => {
                            insert_adjacent_html(&mut dom.tree, nid, &arg1, &arg2)
                        }
                        _ => return Err(Exception::throw_type(&ctx, "Unknown setContent op")),
                    }
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok(
                        u8::from(op == "setText" && dom.unstarted_scripts.contains(&nid))
                            | (u8::from(old_elements) << 1),
                    )
                },
            )?,
        )?;
    }

    // 8. Form control state & focus
    host.set(
        "validEmail",
        Function::new(ctx.clone(), |value: String, multiple: bool| {
            agent_browser_dom::valid_email_value(&value, multiple)
        })?,
    )?;
    {
        let st = state.clone();
        host.set(
            "customValidity",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: i64| {
                Ok::<_, JsError>(
                    st.borrow()
                        .tree
                        .get(NodeId(id as u64))
                        .map_err(|e| throw_dom_err(&ctx, e))?
                        .control
                        .custom_validity
                        .clone(),
                )
            })?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "inputNumericValidity",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64, ty: String, raw: String| -> JsResult<Vec<bool>> {
                    let dom = st.borrow();
                    let node = dom
                        .tree
                        .get(NodeId(id as u64))
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    let attr = |name| {
                        node.attribute_index_ns(None, name)
                            .map(|i| node.attributes[i].1.as_str())
                    };
                    let flags = agent_browser_dom::input_numeric_validity(
                        &ty,
                        &raw,
                        attr("min"),
                        attr("max"),
                        attr("step"),
                        attr("value"),
                    );
                    Ok(vec![
                        flags.range_underflow,
                        flags.range_overflow,
                        flags.step_mismatch,
                    ])
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "setCustomValidity",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: i64, msg: String| {
                st.borrow_mut()
                    .tree
                    .set_custom_validity(NodeId(id as u64), msg)
                    .map_err(|e| throw_dom_err(&ctx, e))
            })?,
        )?;
    }
    host.set(
        "inputValueAsNumber",
        Function::new(ctx.clone(), |ty: String, value: String| {
            agent_browser_dom::input_value_as_number(&ty, &value)
        })?,
    )?;
    host.set(
        "inputNumberValue",
        Function::new(ctx.clone(), |ty: String, number: f64| {
            agent_browser_dom::input_number_value(&ty, number).ok()
        })?,
    )?;
    {
        let st = state.clone();
        host.set(
            "stepInput",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64, direction: i32, count: i32| -> JsResult<bool> {
                    let mut state = st.borrow_mut();
                    let tree = &mut state.tree;
                    let id = NodeId(id as u64);
                    let node = tree.get(id).map_err(|e| throw_dom_err(&ctx, e))?;
                    let attr = |name| {
                        node.attribute_index_ns(None, name)
                            .map(|i| node.attributes[i].1.as_str())
                    };
                    let ty = attr("type").unwrap_or("text").to_ascii_lowercase();
                    let raw = tree.control_value(id).map_err(|e| throw_dom_err(&ctx, e))?;
                    match agent_browser_dom::step_input_value(
                        &ty,
                        &raw,
                        attr("min"),
                        attr("max"),
                        attr("step"),
                        attr("value"),
                        direction,
                        count,
                    ) {
                        Ok(Some(next)) => tree
                            .set_control_value(id, &next)
                            .map_err(|e| throw_dom_err(&ctx, e))?,
                        Ok(None) => {}
                        Err(_) => return Ok(false),
                    }
                    Ok(true)
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "getControlValue",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: i64| -> JsResult<rquickjs::Value<'js>> {
                    let dom = st.borrow();
                    let id = NodeId(id as u64);
                    let node = dom.tree.get(id).map_err(|e| throw_dom_err(&ctx, e))?;
                    let derived;
                    let value = if let Some(value) = &node.control.value {
                        value
                    } else {
                        derived = dom
                            .tree
                            .control_value(id)
                            .map_err(|e| throw_dom_err(&ctx, e))?;
                        &derived
                    };
                    // Keep short strings and ASCII off the temporary UTF-16 buffer.
                    if value.len() < 32 || value.is_ascii() {
                        return Ok(rquickjs::String::from_str(ctx, value)?.into_value());
                    }
                    let mut units = vec![0; value.len()];
                    let n = encoding_rs::mem::convert_str_to_utf16(value, &mut units);
                    // QuickJS copies the validated UTF-16 units before the buffer is dropped.
                    unsafe {
                        let raw = rquickjs::qjs::JS_NewStringUTF16(
                            ctx.as_raw().as_ptr(),
                            units.as_ptr(),
                            n as _,
                        );
                        if rquickjs::qjs::JS_IsException(raw) {
                            return Err(JsError::Exception);
                        }
                        Ok(rquickjs::Value::from_raw(ctx, raw))
                    }
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "resetInputValue",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: i64| {
                st.borrow_mut()
                    .tree
                    .reset_input_value(NodeId(id as u64))
                    .map_err(|e| throw_dom_err(&ctx, e))
            })?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "getControlSelection",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64, field: u8| -> JsResult<u32> {
                    let dom = st.borrow();
                    let (start, end, direction) = dom
                        .tree
                        .get(NodeId(id as u64))
                        .map_err(|e| throw_dom_err(&ctx, e))?
                        .control
                        .selection();
                    Ok(match field {
                        0 => start,
                        1 => end,
                        _ => u32::from(direction),
                    })
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "setControlSelection",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      id: i64,
                      start: u32,
                      end: u32,
                      direction: u8|
                      -> JsResult<bool> {
                    st.borrow_mut()
                        .tree
                        .set_control_selection(NodeId(id as u64), start, end, direction)
                        .map_err(|e| throw_dom_err(&ctx, e))
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "textFromHTML",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, html: String| -> JsResult<String> {
                    let dom = st.borrow();
                    let parse = || -> Result<String, DomError> {
                        // Parse in an inert tree: inserted markup cannot install nodes or listeners on the page.
                        let mut tree = DocumentTree::new("about:blank", Some(dom.tree.limits()))?;
                        let context = tree.create_element("div")?;
                        let root =
                            agent_browser_dom::parse_html_fragment(&mut tree, &html, context)?;
                        let mut text = String::new();
                        let mut stack = vec![root];
                        while let Some(id) = stack.pop() {
                            let node = tree.get(id)?;
                            if node.kind.is_text() {
                                text.push_str(&node.data);
                            } else if node.tag_name == "br" {
                                text.push('\n');
                            } else if !matches!(
                                node.tag_name.as_str(),
                                "script" | "style" | "template" | "noscript"
                            ) {
                                stack.extend(node.children.iter().rev());
                            }
                        }
                        Ok(text)
                    };
                    parse().map_err(|e| throw_dom_err(&ctx, e))
                },
            )?,
        )?;
    }
    for (name, user_edit) in [("setControlValue", false), ("editControlValue", true)] {
        let st = state.clone();
        host.set(
            name,
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64, val: String| -> JsResult<()> {
                    st.borrow_mut()
                        .tree
                        .change_control_value(NodeId(id as u64), val, user_edit)
                        .map_err(|e| throw_dom_err(&ctx, e))
                },
            )?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "controlLengthLimit",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, id: i64, attr: String| -> JsResult<i32> {
                    let dom = st.borrow();
                    let node = dom
                        .tree
                        .get(NodeId(id as u64))
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok(node.control_length_limit(&attr).map_or(-1, |n| n as i32))
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "controlLengthValidity",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: i64| -> JsResult<u8> {
                let dom = st.borrow();
                let id = NodeId(id as u64);
                let node = dom.tree.get(id).map_err(|e| throw_dom_err(&ctx, e))?;
                if !node.control.user_edited_value {
                    return Ok(0);
                }
                let value = dom
                    .tree
                    .control_value(id)
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                let flags = agent_browser_dom::evaluate_control_length_validity(
                    &dom.tree, id, &value, true,
                );
                Ok(u8::from(flags.too_short) | (u8::from(flags.too_long) << 1))
            })?,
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
                        "radioMissing" => dom
                            .tree
                            .radio_value_missing(nid)
                            .map_err(|e| throw_dom_err(&ctx, e)),
                        "willValidate" => Ok(dom.tree.will_validate(nid)),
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
            "treeRevision",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>| {
                let dom = st.borrow();
                if dom.is_closed() {
                    return Err(throw_dom_err(&ctx, DomError::Closed));
                }
                Ok(dom.tree.revision() as f64)
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "collectionNames",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      ids: Vec<i64>|
                      -> JsResult<Vec<rquickjs::convert::List<(String, i64)>>> {
                    let dom = st.borrow();
                    let mut names = Vec::new();
                    for id in ids {
                        let node = dom
                            .tree
                            .get(NodeId(id as u64))
                            .map_err(|e| throw_dom_err(&ctx, e))?;
                        for attr in ["id", "name"] {
                            if attr == "name" && !node.is_html_element() {
                                continue;
                            }
                            if let Some(i) = node.attribute_index_ns(None, attr) {
                                let name = &node.attributes[i].1;
                                if !name.is_empty() {
                                    names.push(rquickjs::convert::List((name.clone(), id)));
                                }
                            }
                        }
                    }
                    Ok(names)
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
                move |ctx: Ctx<'_>,
                      id: i64,
                      op: String,
                      arg: String,
                      ns: rquickjs::function::Opt<String>|
                      -> JsResult<Vec<i64>> {
                    let dom = st.borrow();
                    let nid = NodeId(id as u64);
                    let list = match op.as_str() {
                        "querySelectorAll" => {
                            DocumentQueries::query_selector_all(&dom.tree, nid, &arg)
                        }
                        "getElementsByTagName" => {
                            DocumentQueries::get_elements_by_tag_name(&dom.tree, nid, &arg)
                        }
                        "getElementsByTagNameNS" => DocumentQueries::get_elements_by_tag_name_ns(
                            &dom.tree,
                            nid,
                            ns.0.as_deref().unwrap_or(""),
                            &arg,
                        ),
                        "htmlElements" => DocumentQueries::query_selector_all(&dom.tree, nid, &arg)
                            .map(|mut ids| {
                                ids.retain(|id| {
                                    dom.tree.get(*id).is_ok_and(|n| n.is_html_element())
                                });
                                ids
                            }),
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
                      passive: Option<bool>|
                      -> JsResult<bool> {
                    let target = parse_target_id(&ctx, target_raw)?;
                    let mut dom = st.borrow_mut();
                    let DomState {
                        ref tree,
                        ref mut events,
                        ..
                    } = *dom;
                    let passive = match passive {
                        Some(value) => value,
                        None if matches!(
                            type_name.as_str(),
                            "touchstart" | "touchmove" | "wheel" | "mousewheel"
                        ) =>
                        {
                            match target {
                                EventTargetId::Window => true,
                                EventTargetId::Node(id) => {
                                    id == tree.root()
                                        || tree
                                            .document_element()
                                            .map_err(|e| throw_dom_err(&ctx, e))?
                                            == Some(id)
                                        || tree.body().map_err(|e| throw_dom_err(&ctx, e))?
                                            == Some(id)
                                }
                            }
                        }
                        None => false,
                    };
                    events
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
                    Ok(passive)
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
            "scheduleMessageTask",
            Function::new(ctx.clone(), move || {
                st.borrow_mut().enqueue_task(0, None, false).1 as i64
            })?,
        )?;
    }

    {
        let st = state.clone();
        host.set(
            "takeScriptViolation",
            Function::new(ctx.clone(), move |id: u64| {
                st.borrow_mut().script_violations.remove(&id).map(|v| {
                    let (file, directive) = match v.source {
                        ViolationSource::ScriptElement => (None, "script-src-elem"),
                        ViolationSource::Navigation(file) => (Some(file), "script-src-elem"),
                        ViolationSource::Handler(file) => (Some(file), "script-src-attr"),
                        ViolationSource::Eval(file) => (Some(file), "script-src"),
                    };
                    rquickjs::convert::List((
                        v.doc.0,
                        v.element.0,
                        v.url,
                        v.policy.to_string(),
                        v.sample,
                        v.position.0,
                        v.position.1,
                        file,
                        directive,
                    ))
                })
            })?,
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
                      -> JsResult<Vec<i64>> {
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
                    let list = dom.events.matching_listeners(target, &event_type, phase);
                    Ok(list
                        .flat_map(|l| {
                            [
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
            "frameTimerScheduler",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, ids: Vec<u64>| {
                let path = FrameTimerScope {
                    containers: ids
                        .chunks_exact(2)
                        .map(|pair| (NodeId(pair[0]), NodeId(pair[1])))
                        .collect(),
                    checked: Default::default(),
                };
                let st = st.clone();
                Function::new(
                    ctx,
                    move |ctx: Ctx<'_>, delay: i32, repeat: bool| -> JsResult<i64> {
                        let mut dom = st.borrow_mut();
                        if !path.connected(&dom.tree) {
                            return Ok(-(dom.allocate_task_id() as i64));
                        }
                        let ms = delay.max(0) as u64;
                        let id = dom
                            .schedule_timer(ms, repeat.then_some(ms), false)
                            .map_err(|e| throw_dom_err(&ctx, e))?;
                        Ok(id as i64)
                    },
                )
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "inactiveTimerId",
            Function::new(ctx.clone(), move || {
                st.borrow_mut().allocate_task_id() as i64
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "prepareStringTimer",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, source: rquickjs::String<'js>, frame: Option<u64>| {
                    let dom = st.borrow();
                    let (filename, reporter) = if let Some(frame) = frame {
                        let doc = NodeId(frame);
                        if dom
                            .frame_policies
                            .get(&doc)
                            .is_none_or(|policy| policy.allows_eval())
                        {
                            return Err(Exception::throw_type(
                                &ctx,
                                "String timer requires a frame realm",
                            ));
                        }
                        (
                            rquickjs::Value::new_null(ctx.clone()),
                            eval_reporter(&ctx, st.clone(), doc)?.into_value(),
                        )
                    } else {
                        let url = dom
                            .tree
                            .document_url(dom.tree.root())
                            .map_err(|e| throw_dom_err(&ctx, e))?;
                        (
                            rquickjs::String::from_str(ctx.clone(), url)?.into_value(),
                            rquickjs::Value::new_undefined(ctx.clone()),
                        )
                    };
                    drop(dom); // A blocked timer calls the native CSP reporter.
                    unsafe {
                        let raw = rquickjs::qjs::JS_PrepareStringTimer(
                            ctx.as_raw().as_ptr(),
                            source.as_raw(),
                            filename.as_raw(),
                            reporter.as_raw(),
                        );
                        if rquickjs::qjs::JS_IsException(raw) {
                            return Err(JsError::Exception);
                        }
                        Ok(rquickjs::Value::from_raw(ctx, raw))
                    }
                },
            )?,
        )?;
    }
    for (name, repeat, is_raf) in [
        ("scheduleTimeout", false, false),
        ("scheduleInterval", true, false),
        ("scheduleAnimationFrame", false, true),
    ] {
        let st = state.clone();
        host.set(
            name,
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, delay: i32| {
                let ms = delay.max(0) as u64;
                st.borrow_mut()
                    .schedule_timer(ms, repeat.then_some(ms), is_raf)
                    .map(|id| id as i64)
                    .map_err(|e| throw_dom_err(&ctx, e))
            })?,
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

    {
        let st = state.clone();
        let origin = std::time::Instant::now();
        host.set(
            "eventTime",
            Function::new(ctx.clone(), move || {
                (st.borrow().now_ms as f64).max(origin.elapsed().as_secs_f64() * 1000.)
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
            const ALPHABET: &[u8; 64] =
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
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
                let b1 = if chunk.len() > 1 {
                    u32::from(chunk[1])
                } else {
                    0
                };
                let b2 = if chunk.len() > 2 {
                    u32::from(chunk[2])
                } else {
                    0
                };
                let triple = (b0 << 16) | (b1 << 8) | b2;
                out.push(ALPHABET[((triple >> 18) & 0x3f) as usize] as char);
                out.push(ALPHABET[((triple >> 12) & 0x3f) as usize] as char);
                out.push(if chunk.len() > 1 {
                    ALPHABET[((triple >> 6) & 0x3f) as usize] as char
                } else {
                    '='
                });
                out.push(if chunk.len() > 2 {
                    ALPHABET[(triple & 0x3f) as usize] as char
                } else {
                    '='
                });
            }
            Some(out)
        })?,
    )?;
    host.set(
        "decodeSvgPixels",
        Function::new(ctx.clone(), decode_svg_pixels)?,
    )?;
    host.set(
        "decodePngPixels",
        Function::new(ctx.clone(), decode_png_pixels)?,
    )?;
    host.set(
        "bitmapPixels",
        Function::new(ctx.clone(), crate::canvas_pixels::bitmap)?,
    )?;
    host.set(
        "canvasStyle",
        Function::new(ctx.clone(), crate::canvas_pixels::style)?,
    )?;
    host.set(
        "encodeCanvas",
        Function::new(ctx.clone(), crate::canvas_pixels::encode)?,
    )?;
    host.set(
        "decodeJpegPixels",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, bytes: rquickjs::TypedArray<'js, u8>| {
                let Some(bytes) = (unsafe { bytes.as_bytes() }) else {
                    return Ok(None);
                };
                decode_jpeg_pixels(ctx, bytes)
            },
        )?,
    )?;
    host.set(
        "canvasBlendRect",
        Function::new(ctx.clone(), crate::canvas_pixels::blend_rect)?,
    )?;
    host.set(
        "canvasDrawPixels",
        Function::new(ctx.clone(), crate::canvas_pixels::draw)?,
    )?;
    host.set(
        "frameRgba",
        Function::new(ctx.clone(), crate::video_color::rgba)?,
    )?;
    host.set(
        "mp4VideoSize",
        Function::new(
            ctx.clone(),
            |input: rquickjs::Value<'_>| -> JsResult<Option<Vec<u32>>> {
                let size = if let Some(encoded) = input.as_string() {
                    let encoded = encoded.to_string()?;
                    agent_browser_layout::decode_base64(encoded.as_str())
                        .ok()
                        .and_then(|bytes| agent_browser_media::mp4::video_size(&bytes))
                } else {
                    let view = rquickjs::TypedArray::<u8>::from_value(input)?;
                    // Only read the view during this native call; the parser never invokes JS.
                    unsafe { view.as_bytes() }.and_then(agent_browser_media::mp4::video_size)
                };
                Ok(size.map(Vec::from))
            },
        )?,
    )?;
    host.set(
        "fastAtob",
        Function::new(ctx.clone(), |input: String| -> Option<String> {
            let mut clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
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
    {
        let st = state.clone();
        host.set("inlineStyleDeclarations", Function::new(ctx.clone(), move |id: u64| {
            st.borrow().tree.inline_style_declarations(NodeId(id)).map(|values| values.iter().map(|d|
                rquickjs::convert::List((d.name.clone(), d.value.clone(), d.important, d.pending_shorthand.clone()))
            ).collect::<Vec<_>>())
        })?)?;
        let st = state.clone();
        type InlineStyleInput = rquickjs::convert::List<(String, String, bool, Option<String>)>;
        host.set("setInlineStyle", Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64, text: rquickjs::String<'js>,
            declarations: Option<Vec<InlineStyleInput>>| -> JsResult<()> {
            let declarations = declarations.map(|values| values.into_iter().map(|rquickjs::convert::List((name, value, important, pending_shorthand))|
                agent_browser_dom::tree::InlineStyleDeclaration { name, value, important, pending_shorthand }
            ).collect());
            let mut dom = st.borrow_mut();
            set_js_attribute(&ctx, &mut dom.tree, NodeId(id), None, "style", text, false)?;
            dom.tree.set_inline_style_declarations(NodeId(id), declarations).map_err(|e| throw_dom_err(&ctx, e))
        })?)?;
    }
    host.set("cssPropertyName", Function::new(ctx.clone(), css_property_name)?)?;
    host.set("fontLonghands", agent_browser_layout::FONT_LONGHANDS.to_vec())?;
    host.set("fontComponents", Function::new(ctx.clone(), |ctx: Ctx<'js>, source: String, defaults: Object<'js>| -> JsResult<_> {
        let Some(parts) = agent_browser_layout::font_components(&source) else { return Ok(None) };
        let value = agent_browser_layout::serialize_font(&parts).or_else(|| agent_browser_layout::system_font(&source).map(str::to_owned)).unwrap_or_else(|| agent_browser_layout::trim_open_comment(&source).to_owned());
        // Keep reset components in one JS-owned prototype; each parsed font stores
        // only the values that differ. No JS context is retained by this closure.
        let components = Object::new_proto(ctx, (!parts.is_empty()).then_some(&defaults))?;
        components.set("length", parts.len())?;
        for (i, part) in parts.iter().enumerate() {
            let initial = match i { 6 => "none", 8 | 9 => "auto", _ => "normal" };
            if part != initial { components.set(i as u32, part.as_ref())?; }
        }
        Ok(Some(rquickjs::convert::List((components, value))))
    })?)?;
    host.set("fontVariantComponents", Function::new(ctx.clone(), |value: String| {
        agent_browser_layout::font_variant_components(&value).map(|parts| {
            rquickjs::convert::List((parts, agent_browser_layout::trim_open_comment(&value).to_owned()))
        })
    })?)?;
    host.set("fontLonghand", Function::new(ctx.clone(), |name: String, value: String| {
        agent_browser_layout::font_longhand(&name, &value)
    })?)?;
    host.set("serializeFont", Function::new(ctx.clone(), |values: Vec<String>| {
        agent_browser_layout::serialize_font(&values)
    })?)?;
    host.set("parseDeclarations", Function::new(ctx.clone(), |css: String| {
        agent_browser_layout::style::parse_declarations(&css).into_iter()
            .map(rquickjs::convert::List).collect::<Vec<_>>()
    })?)?;
    host.set("customPropertyValue", Function::new(ctx.clone(), css_custom_property_value)?)?;
    host.set("canvasText", Function::new(ctx.clone(), crate::canvas_text::text)?)?;
    {
        let st = state.clone();
        host.set("canvasFont", Function::new(ctx.clone(), move |ctx: Ctx<'js>, source: String, id: u64, offscreen: bool| {
            crate::canvas_font::resolve(ctx, source, id, offscreen, &mut st.borrow_mut())
        })?)?;
    }
    crate::canvas_state::install(ctx, &host)?;
    {
        let st = state.clone();
        let mut previous = None;
        host.set(
            "canvasRtl",
            Function::new(
                ctx.clone(),
                rquickjs::function::MutFn::new(move |raw_id: u64| {
                    let mut dom = st.borrow_mut();
                    let key = (
                        dom.tree.revision(),
                        raw_id,
                        dom.viewport_width.to_bits(),
                        dom.viewport_height.to_bits(),
                    );
                    if let Some((before, rtl)) = previous
                        && before == key
                    {
                        return rtl;
                    }
                    let id = NodeId(raw_id);
                    let rtl =
                        dom.tree.is_connected(id) && dom.computed_property(id, "direction") == "rtl";
                    previous = Some((key, rtl));
                    rtl
                }),
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "publishCanvas",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      raw_id: u64,
                      width: u32,
                      height: u32,
                      bytes: Option<rquickjs::TypedArray<'js, u8>>,
                      placeholder: bool| {
                    let pixels = if let Some(bytes) = bytes {
                        // No JS runs while the typed array's backing bytes are borrowed.
                        unsafe { bytes.as_bytes() }
                            .ok_or_else(|| Exception::throw_type(&ctx, "Detached pixels"))?
                            .chunks_exact(4)
                            .map(|p| [p[0], p[1], p[2], p[3]])
                            .collect()
                    } else {
                        Vec::new()
                    };
                    let bitmap = agent_browser_dom::tree::CanvasBitmap {
                        width,
                        height,
                        pixels,
                    };
                    let mut dom = st.borrow_mut();
                    if placeholder {
                        dom.tree.set_canvas_placeholder(NodeId(raw_id), bitmap)
                    } else {
                        dom.tree.set_canvas_bitmap(NodeId(raw_id), bitmap)
                    }
                    .map_err(|e| throw_dom_err(&ctx, e))
                },
            )?,
        )?;
    }
    host.set(
        "canvasGlyph",
        Function::new(ctx.clone(), crate::canvas_pixels::glyph)?,
    )?;
    host.set(
        "decodeDataUrlPixels",
        Function::new(ctx.clone(), decode_data_url_pixels)?,
    )?;

    fn xml_unescape(s: &str) -> String {
        s.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&#39;", "'")
            .replace("&#x27;", "'")
            .replace("&#32;", " ")
            .replace("&#10;", "\n")
            .replace("&amp;", "&")
    }

    fn json_escape_str(s: &str) -> String {
        let mut out = String::with_capacity(s.len() + 8);
        for ch in s.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out
    }

    fn parse_iso8601_utc(s: &str) -> u64 {
        let b = s.trim().as_bytes();
        if b.len() < 19 {
            return 1_700_000_000;
        }
        let parse_num =
            |slice: &[u8]| -> Option<i64> { std::str::from_utf8(slice).ok()?.parse::<i64>().ok() };
        let Some(year) = parse_num(&b[0..4]) else {
            return 1_700_000_000;
        };
        let Some(month) = parse_num(&b[5..7]) else {
            return 1_700_000_000;
        };
        let Some(day) = parse_num(&b[8..10]) else {
            return 1_700_000_000;
        };
        let Some(hour) = parse_num(&b[11..13]) else {
            return 1_700_000_000;
        };
        let Some(min) = parse_num(&b[14..16]) else {
            return 1_700_000_000;
        };
        let Some(sec) = parse_num(&b[17..19]) else {
            return 1_700_000_000;
        };
        let y = if month <= 2 { year - 1 } else { year };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = y - era * 400;
        let m = month;
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146097 + doe - 719468;
        let secs = days * 86400 + hour * 3600 + min * 60 + sec;
        if secs > 0 { secs as u64 } else { 1_700_000_000 }
    }

    fn reddit_rss_to_listing_json(xml: &str) -> Option<String> {
        if !xml.contains("<entry>") && !xml.contains("<feed") {
            return None;
        }
        fn extract_tag<'a>(src: &'a str, open: &str, close: &str) -> Option<&'a str> {
            let s = src.find(open)? + open.len();
            let e = src[s..].find(close)?;
            Some(&src[s..s + e])
        }
        let mut children = Vec::new();
        let mut rest = xml;
        while let Some(e_start) = rest.find("<entry>") {
            let after_start = &rest[e_start + 7..];
            let Some(e_end) = after_start.find("</entry>") else {
                break;
            };
            let entry = &after_start[..e_end];
            rest = &after_start[e_end + 8..];

            let raw_id = extract_tag(entry, "<id>", "</id>").unwrap_or("").trim();
            let id = raw_id.strip_prefix("t3_").unwrap_or(raw_id).trim();
            if id.is_empty() {
                continue;
            }
            let title = xml_unescape(
                extract_tag(entry, "<title>", "</title>")
                    .unwrap_or("")
                    .trim(),
            );
            let author = extract_tag(entry, "<author>", "</author>")
                .and_then(|a| extract_tag(a, "<name>", "</name>"))
                .unwrap_or("")
                .trim()
                .trim_start_matches("/u/")
                .trim_start_matches("u/");
            let link_href = if let Some(l_idx) = entry.find("<link") {
                let l_rest = &entry[l_idx..];
                let l_tag_end = l_rest.find('>').unwrap_or(l_rest.len());
                let l_tag = &l_rest[..l_tag_end];
                extract_tag(l_tag, "href=\"", "\"")
                    .or_else(|| extract_tag(l_tag, "href='", "'"))
                    .unwrap_or("")
            } else {
                ""
            };
            let url_str = xml_unescape(link_href);
            let permalink = url_str
                .strip_prefix("https://www.reddit.com")
                .or_else(|| url_str.strip_prefix("https://reddit.com"))
                .unwrap_or(&url_str)
                .to_owned();
            let updated_str = extract_tag(entry, "<updated>", "</updated>")
                .or_else(|| extract_tag(entry, "<published>", "</published>"))
                .unwrap_or("");
            let created_utc = parse_iso8601_utc(updated_str);
            let raw_content = if let Some(c_pos) = entry.find("<content") {
                let c_rest = &entry[c_pos..];
                if let Some(gt) = c_rest.find('>')
                    && let Some(c_end) = c_rest[gt + 1..].find("</content>")
                {
                    &c_rest[gt + 1..gt + 1 + c_end]
                } else {
                    ""
                }
            } else {
                ""
            };
            let unescaped_html = xml_unescape(raw_content);
            let mut plain = String::with_capacity(unescaped_html.len());
            let mut in_tag = false;
            for ch in unescaped_html.chars() {
                if ch == '<' {
                    in_tag = true;
                    plain.push(' ');
                } else if ch == '>' {
                    in_tag = false;
                } else if !in_tag {
                    plain.push(ch);
                }
            }
            let selftext_full = xml_unescape(&plain)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let selftext = selftext_full
                .split(" submitted by /u/")
                .next()
                .unwrap_or(&selftext_full)
                .trim()
                .to_owned();
            children.push(format!(
                r#"{{"kind":"t3","data":{{"id":"{}","name":"t3_{}","title":"{}","selftext":"{}","author":"{}","created_utc":{},"permalink":"{}","url":"{}"}}}}"#,
                json_escape_str(id),
                json_escape_str(id),
                json_escape_str(&title),
                json_escape_str(&selftext),
                json_escape_str(author),
                created_utc,
                json_escape_str(&permalink),
                json_escape_str(&url_str),
            ));
        }
        Some(format!(
            r#"{{"kind":"Listing","data":{{"after":null,"dist":{},"children":[{}]}}}}"#,
            children.len(),
            children.join(",")
        ))
    }

    fn reddit_me_json_from_cookie(cookie_hdr: &str) -> String {
        let mut username = String::new();
        let mut has_session = false;
        for part in cookie_hdr.split(';') {
            if let Some((k, v)) = part.trim().split_once('=') {
                let key = k.trim();
                let val = v.trim();
                if (key == "reddit_session" || key == "token_v2") && !val.is_empty() {
                    has_session = true;
                    if let Some(hex_part) = val
                        .strip_prefix("1.")
                        .and_then(|s| s.strip_suffix(".ab_session"))
                    {
                        let mut bytes = Vec::with_capacity(hex_part.len() / 2);
                        let raw = hex_part.as_bytes();
                        let mut i = 0;
                        while i + 1 < raw.len() {
                            if let Ok(s) = std::str::from_utf8(&raw[i..i + 2])
                                && let Ok(b) = u8::from_str_radix(s, 16)
                            {
                                bytes.push(b);
                            }
                            i += 2;
                        }
                        if let Ok(u) = String::from_utf8(bytes)
                            && !u.is_empty()
                        {
                            username = u;
                        }
                    }
                }
            }
        }
        if has_session {
            let uname = if username.is_empty() {
                "reddit_user"
            } else {
                &username
            };
            format!(
                r#"{{"kind":"t2","data":{{"name":"{}","id":"t2_reddit"}}}}"#,
                json_escape_str(uname)
            )
        } else {
            "{}".to_owned()
        }
    }

    fn fetch_reddit_rss_as_listing_json(base_path: &str) -> Option<String> {
        use agent_browser_net::{HttpTransport, LiveSocketTransport, ParsedUrl};
        use std::sync::{Mutex, OnceLock};
        static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
        let cache_mtx = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        let rss_href = format!("https://www.reddit.com{base_path}/.rss");
        if let Ok(guard) = cache_mtx.lock()
            && let Some(cached) = guard.get(&rss_href).cloned()
        {
            return Some(cached);
        }
        let rss_url = ParsedUrl::parse(&rss_href).ok()?;
        let mut transport = LiveSocketTransport::new(std::time::Duration::from_millis(3000));
        for attempt in 0..2 {
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_millis(600));
            }
            let ua = if attempt == 0 {
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36"
            } else {
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Safari/605.1.15"
            };
            let hdrs = vec![
                ("User-Agent".to_owned(), ua.to_owned()),
                (
                    "Accept".to_owned(),
                    "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8".to_owned(),
                ),
                ("Accept-Language".to_owned(), "en-US,en;q=0.9".to_owned()),
            ];
            if let Ok(rss_ex) = transport.send("GET", &rss_url, &hdrs, None)
                && rss_ex.status == 200
                && let Some(listing_json) =
                    reddit_rss_to_listing_json(&String::from_utf8_lossy(&rss_ex.body))
            {
                if let Ok(mut guard) = cache_mtx.lock() {
                    guard.insert(rss_href, listing_json.clone());
                }
                return Some(listing_json);
            }
        }
        None
    }

    fetch_upload::install(ctx, &host, state.clone())?;
    {
        let st_start = state.clone();
        host.set(
            "startAsyncFetch",
            Function::new(
                ctx.clone(),
                move |_ctx: Ctx<'_>,
                      raw_url: String,
                      rquickjs::function::Opt(method_opt): rquickjs::function::Opt<String>,
                      rquickjs::function::Opt(body_opt): rquickjs::function::Opt<rquickjs::Value<'_>>,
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
                    let is_external_host =
                        !matches!(resolved.host.as_str(), "127.0.0.1" | "localhost" | "[::1]")
                            && !resolved.host.ends_with(".local")
                            && !resolved.host.ends_with(".test");
                    if is_external_host {
                        if crate::is_non_essential_tracker_script(&href) {
                            let ticket = st_start.borrow().async_fetch.reserve().ok_or_else(|| {
                                Exception::throw_type(&_ctx, "Asynchronous fetch request limit exceeded")
                            })?;
                            let req_id = ticket.id;
                            ticket.complete(vec![
                                href,
                                "204".to_owned(),
                                String::new(),
                                cookie_hdr,
                                String::new(),
                                String::new(),
                            ]);
                            return Ok(req_id);
                        }
                        let past_load_deadline = st_start
                            .borrow()
                            .live_load_deadline
                            .is_some_and(|dl| std::time::Instant::now() >= dl);
                        if past_load_deadline {
                            let ticket = st_start.borrow().async_fetch.reserve().ok_or_else(|| {
                                Exception::throw_type(&_ctx, "Asynchronous fetch request limit exceeded")
                            })?;
                            let req_id = ticket.id;
                            ticket.complete(vec![
                                "__ERR__".to_owned(),
                                "Live load budget exceeded".to_owned(),
                            ]);
                            return Ok(req_id);
                        }
                    }
                    let method = method_opt.unwrap_or_else(|| "GET".to_owned());
                    let body_bytes = request_body_bytes(body_opt)?;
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
                        if let Some(raw_hdrs) = headers_raw_opt {
                            for line in raw_hdrs.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    let key = k.trim();
                                    let val = v.trim();
                                    if !key.is_empty() {
                                        headers.push((key.to_owned(), val.to_owned()));
                                    }
                                }
                            }
                        }
                        if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("accept")) {
                            headers.push(("Accept".to_owned(), "application/json, text/plain, */*".to_owned()));
                        }
                        if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("accept-language")) {
                            headers.push(("Accept-Language".to_owned(), "en-US,en;q=0.9".to_owned()));
                        }

                        let is_reddit_host = matches!(
                            resolved.host.as_str(),
                            "www.reddit.com" | "reddit.com" | "oauth.reddit.com" | "old.reddit.com"
                        );
                        if is_reddit_host && resolved.path == "/api/me.json" {
                            let me_json = reddit_me_json_from_cookie(&cookie_hdr);
                            const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
                            let mut b64_out = String::with_capacity(me_json.len().div_ceil(3) * 4);
                            for chunk in me_json.as_bytes().chunks(3) {
                                let b0 = u32::from(chunk[0]);
                                let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
                                let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
                                let triple = (b0 << 16) | (b1 << 8) | b2;
                                b64_out.push(ALPHABET[((triple >> 18) & 0x3F) as usize] as char);
                                b64_out.push(ALPHABET[((triple >> 12) & 0x3F) as usize] as char);
                                b64_out.push(if chunk.len() > 1 { ALPHABET[((triple >> 6) & 0x3F) as usize] as char } else { '=' });
                                b64_out.push(if chunk.len() > 2 { ALPHABET[(triple & 0x3F) as usize] as char } else { '=' });
                            }
                            ticket.complete(vec![
                                href,
                                "200".to_owned(),
                                me_json,
                                cookie_hdr,
                                b64_out,
                                "content-type: application/json; charset=UTF-8".to_owned(),
                            ]);
                            return;
                        }
                        let mut transport = LiveSocketTransport::new(std::time::Duration::from_millis(2500));
                        let mut net_res = None;
                        if is_reddit_host
                            && resolved.path.ends_with(".json")
                            && resolved.path != "/api/me.json"
                        {
                            let base_path = resolved.path.trim_end_matches(".json").trim_end_matches('/');
                            if let Some(listing_json) = fetch_reddit_rss_as_listing_json(base_path) {
                                net_res = Some(Ok(agent_browser_net::RawHttpExchange {
                                    status: 200,
                                    headers: vec![("content-type".to_owned(), "application/json; charset=UTF-8".to_owned())],
                                    body: listing_json.into_bytes(),
                                }));
                            }
                        }
                        let net_res = net_res.unwrap_or_else(|| {
                            transport.send(&method, &resolved, &headers, body_bytes.as_deref())
                        });
                        let res_vec = match net_res {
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
                        if res.len() >= 6
                            && res[0] != "__ERR__"
                            && let Ok(parsed_url) = agent_browser_net::ParsedUrl::parse(&res[0])
                        {
                            let mut dom_mut = st_poll.borrow_mut();
                            let now_ms = dom_mut.now_ms;
                            for line in res[5].lines() {
                                if let Some((hk, hv)) = line.split_once(':')
                                    && hk.trim().eq_ignore_ascii_case("set-cookie")
                                {
                                    let _ = dom_mut.cookies.set_from_header(
                                        &parsed_url,
                                        hv.trim(),
                                        now_ms,
                                    );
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
                      rquickjs::function::Opt(body_opt): rquickjs::function::Opt<
                    rquickjs::Value<'_>,
                >,
                      rquickjs::function::Opt(headers_raw_opt): rquickjs::function::Opt<String>|
                      -> JsResult<Vec<String>> {
                    let (doc_url, resolved, href, cookie_hdr, live_enabled, now_ms) = {
                        let dom = st.borrow();
                        if dom.is_closed() {
                            return Err(throw_dom_err(&ctx, DomError::Closed));
                        }
                        if raw_url.starts_with("blob:") {
                            let blob = dom
                                .blob_urls
                                .get(raw_url.split('#').next().unwrap())
                                .ok_or_else(|| {
                                    Exception::throw_type(&ctx, "Revoked or unknown blob URL")
                                })?;
                            let mut ranges = headers_raw_opt
                                .as_deref()
                                .unwrap_or("")
                                .lines()
                                .filter_map(|line| line.split_once(':'))
                                .filter(|(name, _)| name.eq_ignore_ascii_case("range"));
                            let range = ranges.next().map(|(_, value)| value);
                            if ranges.next().is_some() {
                                return Err(Exception::throw_type(&ctx, "Invalid blob range"));
                            }
                            return blob.fetch(
                                &ctx,
                                raw_url,
                                method_opt.as_deref().unwrap_or(""),
                                range,
                            );
                        }
                        let doc_url = dom
                            .document_parsed_url()
                            .map_err(|e| throw_net_err(&ctx, e))?;
                        let resolved = doc_url
                            .resolve(&raw_url)
                            .map_err(|e| throw_net_err(&ctx, e))?;
                        // Only fetch/XHR supply a method. A WebSocket may not use a data URL.
                        if resolved.scheme == "data" && method_opt.is_some() {
                            dom.csp
                                .allows_connect_url(&doc_url, &resolved)
                                .map_err(|e| throw_net_err(&ctx, e))?;
                            let url = resolved.href();
                            let data = data_url::DataUrl::process(&url)
                                .map_err(|_| Exception::throw_type(&ctx, "Invalid data URL"))?;
                            let (body, _) = data.decode_to_vec().map_err(|_| {
                                Exception::throw_type(&ctx, "Invalid base64 payload")
                            })?;
                            let mime = data.mime_type().to_string();
                            return Ok(VirtualResponse {
                                status: 200,
                                headers: vec![("content-type".into(), mime)],
                                body: if method_opt.as_deref() == Some("HEAD") {
                                    Vec::new()
                                } else {
                                    body
                                },
                            }
                            .fetch_result(url, String::new()));
                        }
                        dom.network_policy
                            .check_subresource(&doc_url, &resolved)
                            .map_err(|e| throw_net_err(&ctx, e))?;
                        dom.csp
                            .allows_connect_url(&doc_url, &resolved)
                            .map_err(|e| throw_net_err(&ctx, e))?;
                        let href = resolved.href();
                        let cookie_hdr = dom.cookies.cookie_header_for_url(
                            &resolved,
                            Some(&doc_url),
                            dom.now_ms,
                        );
                        if let Some(response) = dom.virtual_responses.get(&href) {
                            return Ok(response.fetch_result(href, cookie_hdr));
                        }
                        (
                            doc_url,
                            resolved,
                            href,
                            cookie_hdr,
                            dom.live_socket_enabled,
                            dom.now_ms,
                        )
                    };
                    if live_enabled {
                        let is_external_host =
                            !matches!(resolved.host.as_str(), "127.0.0.1" | "localhost" | "[::1]")
                                && !resolved.host.ends_with(".local")
                                && !resolved.host.ends_with(".test");
                        if is_external_host {
                            if crate::is_non_essential_tracker_script(&href) {
                                return Ok(vec![
                                    href,
                                    "204".to_owned(),
                                    String::new(),
                                    cookie_hdr,
                                    String::new(),
                                    String::new(),
                                ]);
                            }
                            let past_load_deadline = st
                                .borrow()
                                .live_load_deadline
                                .is_some_and(|dl| std::time::Instant::now() >= dl);
                            if past_load_deadline {
                                return Err(throw_net_err(
                                    &ctx,
                                    NetError::InvalidUrl("Live load budget exceeded".to_owned()),
                                ));
                            }
                        }
                        use agent_browser_net::{HttpTransport, LiveSocketTransport};
                        let method = method_opt.unwrap_or_else(|| "GET".to_owned());
                        let body_bytes = request_body_bytes(body_opt)?;
                        let is_cacheable_script = method.eq_ignore_ascii_case("GET")
                            && body_bytes.is_none()
                            && (href.ends_with(".js")
                                || href.ends_with(".webpack")
                                || href.contains(".js?"));
                        if is_cacheable_script
                            && let Ok(cache) = crate::live_script_cache().lock()
                            && let Some((cached, false)) = cache.get(&href)
                        {
                            return Ok(vec![href, "200".to_owned(), cached.clone(), cookie_hdr]);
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
                            .map(|u| {
                                u.scheme == doc_url.scheme
                                    && u.host == doc_url.host
                                    && u.port == doc_url.port
                            })
                            .unwrap_or(false);
                        headers.push(("Origin".to_owned(), origin_str));
                        headers.push((
                            "Sec-Fetch-Site".to_owned(),
                            if same_origin {
                                "same-origin".to_owned()
                            } else {
                                "cross-site".to_owned()
                            },
                        ));
                        if let Some(raw_hdrs) = headers_raw_opt {
                            for line in raw_hdrs.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    let key = k.trim();
                                    let val = v.trim();
                                    if !key.is_empty() {
                                        headers.push((key.to_owned(), val.to_owned()));
                                    }
                                }
                            }
                        }

                        let is_reddit_host = matches!(
                            resolved.host.as_str(),
                            "www.reddit.com" | "reddit.com" | "oauth.reddit.com" | "old.reddit.com"
                        );
                        if is_reddit_host && resolved.path == "/api/me.json" {
                            let me_json = reddit_me_json_from_cookie(&cookie_hdr);
                            let b64 = b64_encode(me_json.as_bytes());
                            return Ok(vec![
                                resolved.href(),
                                "200".to_owned(),
                                me_json,
                                cookie_hdr,
                                b64,
                                "content-type: application/json; charset=UTF-8".to_owned(),
                            ]);
                        }
                        let sub_timeout = if is_external_host {
                            let base = std::time::Duration::from_millis(1200);
                            st.borrow()
                                .live_load_deadline
                                .map(|dl| {
                                    dl.saturating_duration_since(std::time::Instant::now())
                                        .min(base)
                                })
                                .unwrap_or(base)
                        } else {
                            std::time::Duration::from_millis(2000)
                        };
                        let mut transport = LiveSocketTransport::new(sub_timeout);
                        if is_reddit_host
                            && resolved.path.ends_with(".json")
                            && resolved.path != "/api/me.json"
                        {
                            let base_path = resolved
                                .path
                                .trim_end_matches(".json")
                                .trim_end_matches('/');
                            if let Some(listing_json) = fetch_reddit_rss_as_listing_json(base_path)
                            {
                                let b64 = b64_encode(listing_json.as_bytes());
                                return Ok(vec![
                                    resolved.href(),
                                    "200".to_owned(),
                                    listing_json,
                                    cookie_hdr,
                                    b64,
                                    "content-type: application/json; charset=UTF-8".to_owned(),
                                ]);
                            }
                        }
                        let mut crossed_origin = false;
                        let mut cur_url = resolved.clone();
                        let mut cur_method = method.clone();
                        let mut cur_headers = headers.clone();
                        let mut cur_body = body_bytes;
                        let mut exchange = transport
                            .send(&cur_method, &cur_url, &cur_headers, cur_body.as_deref())
                            .map_err(|e| throw_net_err(&ctx, e))?;
                        for hop_idx in 0..10 {
                            {
                                let mut dom_mut = st.borrow_mut();
                                for (hk, hv) in &exchange.headers {
                                    if hk.eq_ignore_ascii_case("set-cookie") {
                                        let _ =
                                            dom_mut.cookies.set_from_header(&cur_url, hv, now_ms);
                                    }
                                }
                            }
                            if is_external_host
                                && (hop_idx >= 3
                                    || st
                                        .borrow()
                                        .live_load_deadline
                                        .is_some_and(|dl| std::time::Instant::now() >= dl))
                            {
                                break;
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
                                    if matches!(exchange.status, 301..=303)
                                        && !cur_method.eq_ignore_ascii_case("GET")
                                        && !cur_method.eq_ignore_ascii_case("HEAD")
                                    {
                                        cur_method = "GET".to_owned();
                                        cur_body = None;
                                        cur_headers.retain(|(k, _)| {
                                            !k.eq_ignore_ascii_case("content-type")
                                                && !k.eq_ignore_ascii_case("content-length")
                                        });
                                    }
                                    let next_cookie = {
                                        let dom_ref = st.borrow();
                                        dom_ref.cookies.cookie_header_for_url(
                                            &next_url,
                                            Some(&doc_url),
                                            now_ms,
                                        )
                                    };
                                    cur_headers.retain(|(k, _)| !k.eq_ignore_ascii_case("cookie"));
                                    if !next_cookie.is_empty() {
                                        cur_headers.push(("Cookie".to_owned(), next_cookie));
                                    }
                                    crossed_origin |= cur_url.origin() != next_url.origin();
                                    cur_url = next_url;
                                    exchange = transport
                                        .send(
                                            &cur_method,
                                            &cur_url,
                                            &cur_headers,
                                            cur_body.as_deref(),
                                        )
                                        .map_err(|e| throw_net_err(&ctx, e))?;
                                    continue;
                                }
                            }
                            break;
                        }
                        if is_reddit_host
                            && cur_url.path.ends_with(".json")
                            && cur_url.path != "/api/me.json"
                            && (exchange.status != 200
                                || !String::from_utf8_lossy(&exchange.body)
                                    .trim_start()
                                    .starts_with('{'))
                        {
                            let base_path =
                                cur_url.path.trim_end_matches(".json").trim_end_matches('/');
                            if let Some(listing_json) = fetch_reddit_rss_as_listing_json(base_path)
                            {
                                exchange = agent_browser_net::RawHttpExchange {
                                    status: 200,
                                    headers: vec![(
                                        "content-type".to_owned(),
                                        "application/json; charset=UTF-8".to_owned(),
                                    )],
                                    body: listing_json.into_bytes(),
                                };
                            }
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
                            cache.insert(final_href.clone(), resp_body.clone(), crossed_origin);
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
                        if method_opt.is_some() {
                            st.borrow_mut()
                                .first_missing_offline_resource
                                .get_or_insert_with(|| href.clone());
                        }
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
            "computedStyleNames",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, raw_id: i64| -> JsResult<Vec<String>> {
                    let mut dom = st.borrow_mut();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    let id = NodeId(raw_id as u64);
                    if !dom.tree.is_connected(id) {
                        return Ok(Vec::new());
                    }
                    // Populate the same revision/viewport cache used for value reads.
                    dom.computed_property(id, "display");
                    let style = dom
                        .cached_node_style
                        .as_ref()
                        .filter(|(r, w, h, nid, _)| {
                            *r == dom.tree.revision()
                                && *w == dom.viewport_width.to_bits()
                                && *h == dom.viewport_height.to_bits()
                                && *nid == id
                        })
                        .map(|(_, _, _, _, style)| style)
                        .or_else(|| {
                            dom.cached_layout
                                .as_ref()
                                .and_then(|(_, _, _, layout)| layout.style_of(id))
                        });
                    let mut names: Vec<String> = agent_browser_layout::computed_css_properties()
                        .iter()
                        .map(|name| (*name).to_owned())
                        .collect();
                    if let Some(style) = style {
                        names.extend(style.properties.custom_property_names());
                    }
                    Ok(names)
                },
            )?,
        )?;
    }
    host.set(
        "supportsStyleProperty",
        Function::new(ctx.clone(), |prop: String| {
            agent_browser_layout::supports_css_property(&prop)
        })?,
    )?;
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
        let mut connected = None;
        host.set(
            "getComputedProperty",
            Function::new(
                ctx.clone(),
                rquickjs::function::MutFn::new(
                    move |ctx: Ctx<'_>,
                          raw_id: i64,
                          mut prop: String,
                          named: rquickjs::function::Opt<bool>|
                          -> JsResult<Option<String>> {
                        if named.0.unwrap_or(false)
                            && !prop.starts_with("--")
                            && prop.bytes().any(|byte| byte.is_ascii_uppercase())
                        {
                            let mut canonical = String::with_capacity(prop.len() + 4);
                            for ch in prop.chars() {
                                if ch.is_ascii_uppercase() {
                                    canonical.push('-');
                                }
                                canonical.push(ch.to_ascii_lowercase());
                            }
                            prop = canonical;
                        }
                        let mut dom = st.borrow_mut();
                        if dom.is_closed() {
                            return Err(throw_dom_err(&ctx, DomError::Closed));
                        }
                        let id = NodeId(raw_id as u64);
                        let key = (dom.tree.revision(), raw_id);
                        let active = match connected {
                            Some((previous, active)) if previous == key => active,
                            _ => {
                                let active = dom.tree.is_connected(id);
                                connected = Some((key, active));
                                active
                            }
                        };
                        Ok(active.then(|| dom.computed_property(id, &prop)))
                    },
                ),
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "getFrameViewport",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, raw_id: i64| -> JsResult<Vec<f64>> {
                    let mut dom = st.borrow_mut();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    let id = NodeId(raw_id as u64);
                    let layout = dom.layout();
                    let rect = layout.rect_of(id);
                    let Some(style) = layout.style_of(id) else {
                        return Ok(vec![0., 0.]);
                    };
                    Ok(vec![
                        f64::from(
                            (rect.width - style.padding.horizontal() - style.border.horizontal())
                                .max(0.),
                        ),
                        f64::from(
                            (rect.height - style.padding.vertical() - style.border.vertical())
                                .max(0.),
                        ),
                    ])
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
                    let hit = dom.layout().element_from_point(x as f32, y as f32);
                    let hit = hit.or_else(|| {
                        let root = dom.tree.document_element().ok().flatten()?;
                        dom.layout()
                            .style_of(root)
                            .is_some_and(|style| style.display != agent_browser_layout::Display::None)
                            .then_some(root)
                    });
                    Ok(hit.map_or(0, |id| id.0 as i64))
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
        let st = state.clone();
        host.set(
            "instantiateWasm",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, bytes: Vec<u8>| -> JsResult<u32> {
                    let mut dom = st.borrow_mut();
                    check_wasm_allowed(&dom.csp)
                        .map_err(|e| Exception::throw_message(&ctx, &e.to_string()))?;
                    let _meta = validate_wasm_module(&bytes, dom.max_wasm_memory_pages)
                        .map_err(|e| Exception::throw_message(&ctx, &e.to_string()))?;
                    let vm = crate::wasm_runtime::WasmModuleInterpreter::from_bytes(&bytes)
                        .map_err(|e| Exception::throw_message(&ctx, &e))?;
                    let id = dom.next_wasm_instance_id;
                    dom.next_wasm_instance_id = dom.next_wasm_instance_id.saturating_add(1);
                    dom.wasm_instances.insert(id, vm);
                    Ok(id)
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "invokeWasmInstance",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      instance_id: u32,
                      export_name: String,
                      args: Vec<i64>|
                      -> JsResult<i64> {
                    let mut dom = st.borrow_mut();
                    let vm = dom
                        .wasm_instances
                        .get_mut(&instance_id)
                        .ok_or_else(|| Exception::throw_message(&ctx, "Invalid Wasm instance"))?;
                    let res = vm
                        .invoke_export(&export_name, &args)
                        .map_err(|e| Exception::throw_message(&ctx, &e))?;
                    Ok(res.first().copied().unwrap_or(0))
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "writeWasmMemory",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, instance_id: u32, offset: u32, data: Vec<u8>| -> JsResult<()> {
                    let mut dom = st.borrow_mut();
                    if let Some(vm) = dom.wasm_instances.get_mut(&instance_id) {
                        vm.write_memory(offset as usize, &data)
                            .map_err(|e| Exception::throw_message(&ctx, &e))?;
                    }
                    Ok(())
                },
            )?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "readWasmMemory",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, instance_id: u32, offset: u32, len: u32| -> JsResult<Vec<u8>> {
                    let dom = st.borrow();
                    let vm = dom
                        .wasm_instances
                        .get(&instance_id)
                        .ok_or_else(|| Exception::throw_message(&ctx, "Invalid Wasm instance"))?;
                    let slice = vm
                        .read_memory(offset as usize, len as usize)
                        .map_err(|e| Exception::throw_message(&ctx, &e))?;
                    Ok(slice.to_vec())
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
        host.set(
            "decodeVideoChunkI420",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      codec: String,
                      data: Vec<u8>,
                      width: u32,
                      height: u32,
                      timestamp_us: i64|
                      -> JsResult<Vec<u8>> {
                    let frame = agent_browser_media::CodecBitstreamEngine::decode_video_chunk_to_i420(
                        &codec,
                        &data,
                        width,
                        height,
                        timestamp_us,
                    );
                    let rgba = agent_browser_media::VideoAccelerationEngine::convert_yuv420p_to_rgba_accelerated(
                        frame.width,
                        frame.height,
                        &frame.y_plane,
                        &frame.u_plane,
                        &frame.v_plane,
                        agent_browser_media::VideoColorStandard::Bt709,
                    )
                    .map_err(|e| Exception::throw_message(&ctx, &e))?;
                    let mut out = Vec::with_capacity(
                        1 + frame.y_plane.len() + frame.u_plane.len() + frame.v_plane.len() + rgba.len(),
                    );
                    out.push(u8::from(frame.is_keyframe));
                    out.extend_from_slice(&frame.y_plane);
                    out.extend_from_slice(&frame.u_plane);
                    out.extend_from_slice(&frame.v_plane);
                    out.extend_from_slice(&rgba);
                    Ok(out)
                },
            )?,
        )?;
    }
    {
        host.set(
            "decodeOpusPacketPcm16",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, data: Vec<u8>, sample_rate: u32| -> JsResult<Vec<i32>> {
                    let pcm =
                        agent_browser_media::CodecBitstreamEngine::decode_opus_packet_to_pcm16(
                            &data,
                            sample_rate,
                        )
                        .map_err(|e| Exception::throw_message(&ctx, &e))?;
                    Ok(pcm.into_iter().map(i32::from).collect())
                },
            )?,
        )?;
    }
    {
        host.set(
            "transformSframePayload",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, payload: Vec<u8>, key_byte: i32| -> JsResult<Vec<i32>> {
                    let mut vm = crate::wasm_runtime::WasmModuleInterpreter::from_bytes(
                        crate::wasm_runtime::ZOOM_SFRAME_E2EE_TRANSFORM_WASM,
                    )
                    .map_err(|e| Exception::throw_message(&ctx, &e))?;
                    let len = payload.len().min(16_384);
                    vm.write_memory(0x0100, &payload[..len])
                        .map_err(|e| Exception::throw_message(&ctx, &e))?;
                    let tag = vm
                        .invoke_export(
                            "sframe_xor_transform",
                            &[0x0100, 0x4100, len as i64, i64::from(key_byte)],
                        )
                        .map_err(|e| Exception::throw_message(&ctx, &e))?
                        .first()
                        .copied()
                        .unwrap_or(0) as i32;
                    let transformed = vm
                        .read_memory(0x4100, len)
                        .map_err(|e| Exception::throw_message(&ctx, &e))?;
                    let mut out = Vec::with_capacity(1 + len);
                    out.push(tag);
                    out.extend(transformed.iter().map(|&b| i32::from(b)));
                    Ok(out)
                },
            )?,
        )?;
    }
    {
        host.set(
            "computeSimdAudioVadDot",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      samples_a: Vec<i32>,
                      samples_b: Vec<i32>|
                      -> JsResult<Vec<i32>> {
                    let mut vm = crate::wasm_runtime::WasmModuleInterpreter::from_bytes(
                        crate::wasm_runtime::ZOOM_SIMD_DOT_AUDIO_VAD_WASM,
                    )
                    .map_err(|e| Exception::throw_message(&ctx, &e))?;
                    for i in 0..8 {
                        let a = samples_a.get(i).copied().unwrap_or(0) as i16;
                        let b = samples_b.get(i).copied().unwrap_or(0) as i16;
                        vm.write_memory(0x0100 + i * 2, &a.to_le_bytes())
                            .map_err(|e| Exception::throw_message(&ctx, &e))?;
                        vm.write_memory(0x0120 + i * 2, &b.to_le_bytes())
                            .map_err(|e| Exception::throw_message(&ctx, &e))?;
                    }
                    let _ = vm
                        .invoke_export("simd_dot_i16x8", &[0x0100, 0x0120, 0x0140])
                        .map_err(|e| Exception::throw_message(&ctx, &e))?;
                    let raw = vm
                        .read_memory(0x0140, 16)
                        .map_err(|e| Exception::throw_message(&ctx, &e))?;
                    let mut lanes = Vec::with_capacity(4);
                    for c in raw.chunks_exact(4) {
                        lanes.push(i32::from_le_bytes([c[0], c[1], c[2], c[3]]));
                    }
                    Ok(lanes)
                },
            )?,
        )?;
    }
    {
        host.set(
            "inspectZoomSignalRpc",
            Function::new(
                ctx.clone(),
                move |_ctx: Ctx<'_>, raw_bytes: Vec<u8>| -> JsResult<String> {
                    let sig =
                        agent_browser_media::UniversalRpcCodec::extract_schema_agnostic_zoom_signal(
                            &raw_bytes,
                        );
                    let names_json: Vec<String> = sig
                        .participant_names
                        .iter()
                        .map(|n| format!("\"{}\"", n.replace('\\', "\\\\").replace('"', "\\\"")))
                        .collect();
                    let ssrcs_json: Vec<String> = sig.ssrcs.iter().map(ToString::to_string).collect();
                    let caps_json: Vec<String> = sig
                        .captions
                        .iter()
                        .map(|c| format!("\"{}\"", c.replace('\\', "\\\\").replace('"', "\\\"")))
                        .collect();
                    Ok(format!(
                        "{{\"detectedWireFormat\":\"{}\",\"eventId\":{},\"meetingToken\":{},\"rwgUrl\":{},\"participantNames\":[{}],\"ssrcs\":[{}],\"captions\":[{}]}}",
                        sig.detected_wire_format,
                        sig.event_id
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "null".to_owned()),
                        sig.meeting_token
                            .as_ref()
                            .map(|t| format!("\"{}\"", t.replace('"', "\\\"")))
                            .unwrap_or_else(|| "null".to_owned()),
                        sig.rwg_url
                            .as_ref()
                            .map(|u| format!("\"{}\"", u.replace('"', "\\\"")))
                            .unwrap_or_else(|| "null".to_owned()),
                        names_json.join(","),
                        ssrcs_json.join(","),
                        caps_json.join(",")
                    ))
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
                move |ctx: Ctx<'js>,
                      blob_url: String,
                      view: rquickjs::TypedArray<'js, u8>,
                      mime: String| {
                    // Copy the view before returning to JavaScript. Requests share this snapshot.
                    let bytes = unsafe { view.as_bytes() }.unwrap_or_default().to_vec();
                    let blob = Rc::new(BlobUrl { bytes, mime });
                    st.borrow_mut().blob_urls.insert(blob_url, blob.clone());
                    Function::new(
                        ctx,
                        move |ctx: Ctx<'_>, url: String, method: String, range: Option<String>| {
                            blob.fetch(&ctx, url, &method, range.as_deref())
                        },
                    )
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
                    dom.blob_urls.remove(&blob_url);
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
                        if let Some(src) = dom.script_source(&raw_url) {
                            return Ok(vec![raw_url, src]);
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
                    let src = dom.script_source(&href).unwrap_or_default();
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

    {
        let st = state.clone();
        host.set(
            "parsedDocumentInfo",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64, mode: bool| {
                let dom = st.borrow();
                let value = if mode {
                    if dom.tree.parsed_document_mode(NodeId(id))
                        == agent_browser_dom::DocumentMode::Quirks
                    {
                        "BackCompat"
                    } else {
                        "CSS1Compat"
                    }
                } else {
                    dom.tree
                        .document_url(NodeId(id))
                        .map_err(|e| throw_dom_err(&ctx, e))?
                };
                rquickjs::String::from_str(ctx, value)
            })?,
        )?;
        let st = state.clone();
        host.set(
            "parseResponseDocument",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      source: rquickjs::Value<'js>,
                      url: String,
                      html: bool,
                      label: Option<String>,
                      parent: Option<String>,
                      frame_headers: Option<String>|
                      -> JsResult<_> {
                    let markup;
                    let view;
                    let bytes = if source.is_string() {
                        markup = source.into_string().unwrap().to_string()?;
                        markup.as_bytes()
                    } else {
                        view = rquickjs::TypedArray::<u8>::from_value(source)?;
                        // The bytes are decoded and parsed without invoking JavaScript.
                        unsafe { view.as_bytes() }.unwrap_or_default()
                    };
                    let (text, encoding) = agent_browser_dom::decode_document(
                        bytes,
                        label.as_deref(),
                        html,
                        Some(parent.as_deref().unwrap_or("UTF-8")),
                    );
                    let (doc, scripts) = if let Some(headers) = frame_headers.as_deref() {
                        parse_scripted_frame(
                            &st,
                            &ctx,
                            &text,
                            &url,
                            None,
                            Some(headers),
                            source_limit,
                        )?
                    } else {
                        let mut dom = st.borrow_mut();
                        let doc = if html {
                            dom.tree.parse_secondary_html_document(&text, &url, false)
                        } else if parent.is_some() {
                            dom.tree.parse_xml_document(&text, &url)
                        } else {
                            // XHR exposes no document for malformed XML. Navigation exposes a parser error document.
                            match dom.tree.parse_well_formed_xml_document(&text, &url) {
                                Err(
                                    DomError::SyntaxError(_)
                                    | DomError::InvalidInput(_)
                                    | DomError::HierarchyRequest(_)
                                    | DomError::Namespace(_),
                                ) => return Ok(None),
                                result => result,
                            }
                        }
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                        (doc, None)
                    };
                    Ok(Some(rquickjs::convert::List((doc.0, encoding, scripts))))
                },
            )?,
        )?;
        let st = state.clone();
        host.set(
            "parseFrameMarkup",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, markup: String, url: String, parent: Option<u64>| {
                    let (doc, scripts) = parse_scripted_frame(
                        &st,
                        &ctx,
                        &markup,
                        &url,
                        parent.map(NodeId),
                        None,
                        source_limit,
                    )?;
                    Ok::<_, JsError>(rquickjs::convert::List((doc.0, scripts)))
                },
            )?,
        )?;
        let st = state.clone();
        host.set(
            "parseDocument",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, markup: String, url: String, html: bool, scripting: bool| {
                    let mut dom = st.borrow_mut();
                    if html {
                        dom.tree
                            .parse_secondary_html_document(&markup, &url, scripting)
                    } else {
                        dom.tree.parse_xml_document(&markup, &url)
                    }
                    .map(|id| id.0)
                    .map_err(|e| throw_dom_err(&ctx, e))
                },
            )?,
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
    #[cfg(native_bootstrap)]
    {
        // Only build.rs can supply these bytes, using the same QuickJS version and target.
        let init = unsafe {
            Module::load(
                ctx.clone(),
                include_bytes!(concat!(env!("OUT_DIR"), "/page-init.qjs")),
            )
        }?;
        init.eval()?.1.finish::<()>()?;
    }
    #[cfg(not(native_bootstrap))]
    {
        ctx.eval::<(), _>(include_str!("dom.js"))?;
        ctx.eval::<(), _>(include_str!("file_list.js"))?;
        ctx.eval::<(), _>(include_str!(
            "../../../vendor/web-streams-polyfill/polyfill.js"
        ))?;
        ctx.eval::<(), _>(HOST_EVENT_HELPERS_SCRIPT)?;
    }
    // The bootstrap has no imports or exports. Share its compiled instructions, never its page objects.
    static WEB_API_CODE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    static FIRST_PAGE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
    if FIRST_PAGE.swap(false, std::sync::atomic::Ordering::Relaxed) {
        // A single-page process never needs to serialize a reusable module.
        return ctx.eval(WEB_APIS_BOOTSTRAP_SCRIPT);
    }
    let init = if let Some(code) = WEB_API_CODE.get() {
        // These bytes come exclusively from this process's QuickJS compiler and the static script below.
        unsafe { Module::load(ctx.clone(), code) }?
    } else {
        let module = Module::declare(
            ctx.clone(),
            "agent-browser:web-apis",
            WEB_APIS_BOOTSTRAP_SCRIPT,
        )?;
        let _ = WEB_API_CODE.set(module.write(Default::default())?);
        module
    };
    init.eval()?.1.finish::<()>()?;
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
            let el = dst.create_element_from_parts(
                node.namespace_uri.as_deref(),
                node.prefixed_name.as_deref(),
                node.tag_name.clone(),
            )?;
            dst.copy_attributes_from(el, src, src_id)?;
            el
        }
        agent_browser_dom::NodeKind::Text => dst.create_text(&node.data)?,
        agent_browser_dom::NodeKind::CData => dst.create_cdata(&node.data)?,
        agent_browser_dom::NodeKind::ProcessingInstruction => {
            dst.create_processing_instruction(&node.tag_name, &node.data)?
        }
        agent_browser_dom::NodeKind::Comment => dst.create_comment(&node.data)?,
        agent_browser_dom::NodeKind::Fragment => dst.create_fragment()?,
        _ => dst.create_fragment()?,
    };
    if let Some(units) = src.unpaired_data(src_id) {
        dst.set_data_utf16(new_id, units.to_vec())?;
    }
    for &child in &node.children {
        let copied_child = copy_node_between_trees(src, child, dst)?;
        dst.append(new_id, copied_child)?;
    }
    if let Some(source) = node.template_content
        && let Some(target) = dst.template_content(new_id)?
    {
        for &child in &src.get(source)?.children {
            let copied = copy_node_between_trees(src, child, dst)?;
            dst.append(target, copied)?;
        }
    }
    Ok(new_id)
}

pub const HOST_EVENT_HELPERS_SCRIPT: &str = include_str!("host_events.js");

pub const WEB_APIS_BOOTSTRAP_SCRIPT: &str = concat!(
    r#"
(() => {
    const host = globalThis.__agentBrowserHostRef;
    delete globalThis.__agentBrowserHostRef;

    // 1. Timers, queueMicrotask, requestAnimationFrame, performance.now
    const timerCallbacks = Object.create(null);

    const enqueueMicrotask = globalThis.queueMicrotask;
    globalThis.queueMicrotask = function(callback) {
        if (typeof callback !== 'function') {
            throw new TypeError('queueMicrotask requires a callback function');
        }
        enqueueMicrotask(() => {
            try { callback(); }
            catch (error) { globalThis.__agentBrowserReportError(error); }
        });
    };

    const timerWindow = globalThis;
    const scheduleTimeout = host.scheduleTimeout, scheduleInterval = host.scheduleInterval, cancelTimer = host.cancelTimer;
    const frameTimers = Object.create(null);
    const noTimerArgs = [], timerArgs = Function.prototype.call.bind(Array.prototype.slice);
    const invokeTimer = Reflect.apply;

    function currentFrame(frame) {
        do {
            if (frame.element._frameState !== frame.state) return false;
            frame = frame.parent;
        } while (frame);
        return true;
    }
    function connectedFrame(frame) {
        do {
            if (!host.contains(host.rangeNodeId(frame.state.owner), host.rangeNodeId(frame.element))) return false;
            frame = frame.parent;
        } while (frame);
        return true;
    }
    const scheduledFrames = new Set();
    function pruneFrameTimers() {
        let discarded = false;
        for (const frame of scheduledFrames) {
            if (!currentFrame(frame) || !connectedFrame(frame)) {
                scheduledFrames.delete(frame);
                discarded = true;
            }
        }
        if (!discarded) return;
        for (const id in frameTimers) {
            if (!scheduledFrames.has(frameTimers[id].frame)) {
                delete frameTimers[id];
                cancelTimer(+id);
            }
        }
    }
    function frameTimerMethod(frame, repeat, other) {
        return function(callback, delay = 0) {
            if (this != null && this !== frame.window) return invokeTimer(other, this, arguments);
            if (typeof callback !== 'function') return scheduleStringTimer(frame.window, arguments.length, callback, delay, repeat);
            const ms = delay | 0;
            if (frame.element._frameState !== frame.state || (frame.parent && !currentFrame(frame.parent))) return host.inactiveTimerId();
            if (!frame.schedule) {
                const path = [];
                for (let f = frame; f; f = f.parent)
                    path.push(host.rangeNodeId(f.state.owner), host.rangeNodeId(f.element));
                frame.schedule = host.frameTimerScheduler(path);
                scheduledFrames.add(frame);
                host.pruneFrameTimers = pruneFrameTimers;
            }
            const id = frame.schedule(ms, repeat);
            if (id < 0) return -id;
            frameTimers[id] = {frame, fn: callback, args: arguments.length > 2 ? timerArgs(arguments, 2) : noTimerArgs, repeat};
            return id;
        };
    }
    // Frame and worker globals currently share this QuickJS context. A detached
    // timer method must not accidentally compile their source in the top window.
    function secondaryTimerMethod(timer, owner) {
        return function() {
            'use strict';
            return timer.apply(this ?? owner, arguments);
        };
    }

    function scheduleStringTimer(receiver, count, handler, delay, repeat) {
        if (!count) throw new TypeError('Timer requires a handler');
        const source = `${handler}`;
        const ms = delay | 0;
        let frame;
        if (receiver != null && receiver !== timerWindow) {
            if (!host.frameWindows.has(receiver) || host.streamFrames.get(receiver.document)?.state.window !== receiver)
                throw new TypeError('String timer requires a Window');
            frame = host.rangeNodeId(receiver.document);
        }
        const fn = host.prepareStringTimer(source, frame);
        if (fn === null) return 0;
        const id = (repeat ? host.scheduleInterval : host.scheduleTimeout)(ms);
        timerCallbacks[id] = { fn, args: [], repeat, isRaf: false };
        return id;
    }

    globalThis.setTimeout = function(callback, delay = 0) {
        if (typeof callback !== 'function') {
            return scheduleStringTimer(this, arguments.length, callback, delay, false);
        }
        const frame = this && this !== timerWindow && host.frameWindows.get(this);
        if (frame) return invokeTimer(frame.setTimeout, this, arguments);
        const id = scheduleTimeout(delay | 0);
        timerCallbacks[id] = { fn: callback, args: arguments.length > 2 ? timerArgs(arguments, 2) : noTimerArgs, repeat: false, isRaf: false };
        return id;
    };

    globalThis.clearTimeout = function(id) {
        const num = typeof id === 'number' ? id : Number(id) || 0;
        if (this != null && this !== timerWindow && host.frameWindows.has(this)) {
            if (frameTimers[num]?.frame.window === this) {
                delete frameTimers[num];
                cancelTimer(num);
            }
            return;
        }
        const entry = timerCallbacks[num];
        if (entry && typeof entry !== 'function') {
            delete timerCallbacks[num];
            cancelTimer(num);
        }
    };

    globalThis.setInterval = function(callback, delay = 0) {
        if (typeof callback !== 'function') {
            return scheduleStringTimer(this, arguments.length, callback, delay, true);
        }
        const frame = this && this !== timerWindow && host.frameWindows.get(this);
        if (frame) return invokeTimer(frame.setInterval, this, arguments);
        const id = scheduleInterval(delay | 0);
        timerCallbacks[id] = { fn: callback, args: arguments.length > 2 ? timerArgs(arguments, 2) : noTimerArgs, repeat: true, isRaf: false };
        return id;
    };

    globalThis.clearInterval = globalThis.clearTimeout;
    const windowTimeout = globalThis.setTimeout, windowInterval = globalThis.setInterval, windowClear = globalThis.clearTimeout;

    const PageMessageEvent = globalThis.MessageEvent;
    function queueMessageTask(fn) {
        timerCallbacks[host.scheduleMessageTask()] = fn;
    }

    globalThis.requestAnimationFrame = function(callback) {
        if (typeof callback !== 'function') {
            throw new TypeError('requestAnimationFrame requires a function callback');
        }
        const id = host.scheduleAnimationFrame(16);
        timerCallbacks[id] = { fn: callback, args: [], repeat: false, isRaf: true };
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

    class Performance extends globalThis.EventTarget {
        constructor() { throw new TypeError('Illegal constructor'); }
        now() {
            const vNow = host.nowMs();
            const wallElapsed = globalThis.performance.timeOrigin > 0 ? Math.max(0, _origDateNow() - globalThis.performance.timeOrigin) : 0;
            if (globalThis.__notetakerSampleSpeakers || globalThis.startCapture || globalThis.__notetakerTrackAudio) {
                return wallElapsed;
            }
            return Math.max(vNow, wallElapsed);
        }
    }
    globalThis.Performance = Performance;
    globalThis.performance = Object.create(Performance.prototype);
    globalThis.performance.timeOrigin = _bootDateNow;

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
        value(id, timestampMs, revision) {
            let callbacks = timerCallbacks, entry = callbacks[id];
            if (!entry) {
                callbacks = frameTimers;
                entry = callbacks[id];
                if (entry) {
                    const frame = entry.frame;
                    if (frame.revision !== revision) {
                        frame.active = connectedFrame(frame);
                        frame.revision = revision;
                    }
                    if (!frame.active || frame.element._frameState !== frame.state || (frame.parent && !currentFrame(frame.parent))) {
                        delete callbacks[id];
                        cancelTimer(id);
                        return;
                    }
                }
            }
            if (!entry) {
                const violation = host.takeScriptViolation(id);
                if (violation) host.dispatchScriptViolation(...violation);
                return;
            }
            const posted = typeof entry === 'function';
            if (posted || !entry.repeat) {
                delete callbacks[id];
            }
            try {
                if (posted) {
                    entry();
                } else if (entry.isRaf) {
                    entry.fn.call(globalThis, timestampMs);
                } else {
                    invokeTimer(entry.fn, callbacks === timerCallbacks ? timerWindow : entry.frame.window, entry.args);
                }
            } catch (err) {
                const report = !posted && !entry.isRaf && !(err && err.__cdpSuspendForDialog);
                if (report) globalThis.__agentBrowserReportError(err);
                if (globalThis.__cdpRuntimeEnabled) {
                    const msg = String(err && err.stack ? ((err.message && !String(err.stack).includes(String(err.message)) ? (err.name || "Error") + ": " + err.message + "\n" : "") + err.stack) : (err && err.message ? err.message : err));
                    globalThis.__cdpUncaughtExceptions.push(msg);
                } else if (!report) {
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
        const boundStorageMethods = new Map();
        const proxy = new Proxy(base, {
            get(target, prop, receiver) {
                if (Object.prototype.hasOwnProperty.call(target, prop)) {
                    return Reflect.get(target, prop, receiver);
                }
                if (prop in target || typeof prop === 'symbol') {
                    const val = Reflect.get(target, prop, receiver);
                    if (typeof val === 'function') {
                        let b = boundStorageMethods.get(val);
                        if (!b) {
                            b = val.bind(target);
                            boundStorageMethods.set(val, b);
                        }
                        return b;
                    }
                    return val;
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
            ownKeys(target) {
                const len = target.length;
                const keys = [];
                for (let i = 0; i < len; i++) {
                    const k = target.key(i);
                    if (k !== null && !(k in target)) keys.push(k);
                }
                return keys;
            },
            getOwnPropertyDescriptor(target, prop) {
                if (Object.prototype.hasOwnProperty.call(target, prop)) {
                    return Object.getOwnPropertyDescriptor(target, prop);
                }
                if (typeof prop === 'string' && !(prop in target)) {
                    const v = target.getItem(prop);
                    if (v !== null) {
                        return { value: v, writable: true, enumerable: true, configurable: true };
                    }
                }
                return undefined;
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
    let isSearchParams;
    class URLSearchParams {
        #brand;
        static { isSearchParams = v => #brand in v; }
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
    const PageTransformStream = globalThis.TransformStream;
    const PageTextDecoder = globalThis.TextDecoder;
    globalThis.TextDecoderStream = class TextDecoderStream {
        #stream; #decoder;
        constructor(label = 'utf-8', options = {}) {
            this.#decoder = new PageTextDecoder(label, options);
            this.#stream = new PageTransformStream({
                transform: (chunk, controller) => {
                    if (chunk === undefined) throw new TypeError('Expected a BufferSource');
                    const text = this.#decoder.decode(chunk, { stream: true });
                    if (text) controller.enqueue(text);
                },
                flush: controller => {
                    const text = this.#decoder.decode();
                    if (text) controller.enqueue(text);
                }
            });
        }
        get encoding() { return this.#decoder.encoding; }
        get fatal() { return this.#decoder.fatal; }
        get ignoreBOM() { return this.#decoder.ignoreBOM; }
        get readable() { return this.#stream.readable; }
        get writable() { return this.#stream.writable; }
    };
    globalThis.TextEncoderStream = class TextEncoderStream {
        #stream;
        constructor() {
            let lead = '';
            this.#stream = new PageTransformStream({
                transform(chunk, controller) {
                    let text = lead + `${chunk}`;
                    const last = text.charCodeAt(text.length - 1);
                    if (last >= 0xd800 && last <= 0xdbff) {
                        lead = text.slice(-1);
                        text = text.slice(0, -1);
                    } else lead = '';
                    if (text) controller.enqueue(host.encodeUTF8(text.toWellFormed()));
                },
                flush(controller) {
                    if (lead) controller.enqueue(host.encodeUTF8('�'));
                }
            });
        }
        get encoding() { return 'utf-8'; }
        get readable() { return this.#stream.readable; }
        get writable() { return this.#stream.writable; }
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
    globalThis.CSSStyleSheet = class CSSStyleSheet {
        constructor() {
            this.cssRules = [];
            this._cssText = '';
        }
        replaceSync(text = '') {
            this._cssText = String(text ?? '');
        }
        replace(text = '') {
            this._cssText = String(text ?? '');
            return Promise.resolve(this);
        }
        insertRule(rule, index = 0) {
            const idx = Math.max(0, Math.min(Number(index) || 0, this.cssRules.length));
            this.cssRules.splice(idx, 0, { cssText: String(rule ?? '') });
            return idx;
        }
        deleteRule(index = 0) {
            this.cssRules.splice(Number(index) || 0, 1);
        }
    };
    if (typeof Document !== 'undefined' && Document.prototype) {
        Object.defineProperty(Document.prototype, 'adoptedStyleSheets', {
            get() {
                if (!this._adoptedStyleSheets) this._adoptedStyleSheets = [];
                return this._adoptedStyleSheets;
            },
            set(v) {
                this._adoptedStyleSheets = Array.isArray(v) ? v : [];
            },
            configurable: true,
        });
    }
    globalThis.DOMParser = class DOMParser {
        parseFromString(markup, type) {
            if (arguments.length < 2) throw new TypeError('Expected markup and MIME type');
            markup = `${markup}`; type = `${type}`;
            const validTypes = ['text/html', 'text/xml', 'application/xml', 'application/xhtml+xml', 'image/svg+xml'];
            if (!validTypes.includes(type)) {
                throw new TypeError(`Unsupported DOMParser MIME type: ${type}`);
            }
            return host.parsedDocument(markup, type, document.URL, false);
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
    globalThis.AuthenticatorResponse = class AuthenticatorResponse { constructor() { throw new TypeError('Illegal constructor'); } };
    globalThis.AuthenticatorAttestationResponse = class AuthenticatorAttestationResponse extends AuthenticatorResponse {};
    globalThis.AuthenticatorAssertionResponse = class AuthenticatorAssertionResponse extends AuthenticatorResponse {};
    const __buildCredentialObject = (kind, rawData) => {
        const idStr = rawData.id;
        const rawIdBytes = __fromB64Url(rawData.rawId || idStr);
        const clientBytes = __fromB64Url(rawData.response.clientDataJSON);
        const authDataBytes = __fromB64Url(rawData.response.authenticatorData || '');
        const response = {clientDataJSON:clientBytes.buffer};
        let jsonResponse;
        if (kind === 'create') {
            const attBytes = __fromB64Url(rawData.response.attestationObject);
            const pubKeyBytes = rawData.response.publicKey ? __fromB64Url(rawData.response.publicKey) : null;
            const algorithm = rawData.response.publicKeyAlgorithm ?? -7;
            const transports = rawData.response.transports || ['internal'];
            Object.assign(response, {
                attestationObject:attBytes.buffer,
                getPublicKey() { return pubKeyBytes ? pubKeyBytes.buffer : null; },
                getPublicKeyAlgorithm() { return algorithm; },
                getAuthenticatorData() { return authDataBytes.buffer; },
                getTransports() { return transports.slice(); },
            });
            Object.setPrototypeOf(response, AuthenticatorAttestationResponse.prototype);
            jsonResponse = {clientDataJSON:__toB64Url(clientBytes),authenticatorData:__toB64Url(authDataBytes),
                attestationObject:__toB64Url(attBytes),publicKey:pubKeyBytes ? __toB64Url(pubKeyBytes) : null,
                publicKeyAlgorithm:algorithm,transports};
        } else {
            const sigBytes = __fromB64Url(rawData.response.signature);
            const userHandle = rawData.response.userHandle ? __fromB64Url(rawData.response.userHandle) : null;
            Object.assign(response, {authenticatorData:authDataBytes.buffer, signature:sigBytes.buffer,
                userHandle:userHandle ? userHandle.buffer : null});
            Object.setPrototypeOf(response, AuthenticatorAssertionResponse.prototype);
            jsonResponse = {clientDataJSON:__toB64Url(clientBytes),authenticatorData:__toB64Url(authDataBytes),
                signature:__toB64Url(sigBytes),userHandle:userHandle ? __toB64Url(userHandle) : null};
        }
        return Object.assign(Object.create(PublicKeyCredential.prototype), {
            id:idStr, rawId:rawIdBytes.buffer, type:'public-key',
            authenticatorAttachment:rawData.authenticatorAttachment || 'platform', response,
            getClientExtensionResults() { return rawData.clientExtensionResults || {}; },
            toJSON() { return {id:idStr,rawId:__toB64Url(rawIdBytes),type:'public-key',
                authenticatorAttachment:this.authenticatorAttachment,
                clientExtensionResults:this.getClientExtensionResults(),response:jsonResponse}; },
        });
    };
    if (!globalThis.PublicKeyCredential) {
        globalThis.PublicKeyCredential = class PublicKeyCredential {
            toJSON() { return {}; }
            static isUserVerifyingPlatformAuthenticatorAvailable() {
                if (globalThis.__webAuthnProxyAttached) {
                    return Promise.resolve(Boolean(globalThis.__webAuthnProxyClientConnected && globalThis.__webAuthnProxyUvpaa));
                }
                return Promise.resolve(host.authenticatorUserVerificationAvailable());
            }
            static isConditionalMediationAvailable() { return Promise.resolve(false); }
            static isPasskeyPlatformAuthenticatorAvailable() { return this.isUserVerifyingPlatformAuthenticatorAvailable(); }
            static getClientCapabilities() {
                return Promise.resolve({conditionalCreate:false, conditionalGet:false, hybridTransport:false,
                    passkeyPlatformAuthenticator:host.authenticatorUserVerificationAvailable(), relatedOrigins:false,
                    signalAllAcceptedCredentials:false, signalCurrentUserDetails:false,
                    signalUnknownCredential:false, userVerifyingPlatformAuthenticator:host.authenticatorUserVerificationAvailable()});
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
    function parseCssRulesBalanced(cssText) {
        const text = String(cssText || '');
        const rules = [];
        let start = 0;
        let depth = 0;
        let inSingle = false;
        let inDouble = false;
        let inComment = false;
        for (let i = 0; i < text.length; i++) {
            const ch = text[i];
            const next = text[i + 1];
            if (inComment) {
                if (ch === '*' && next === '/') {
                    inComment = false;
                    i++;
                }
                continue;
            }
            if (inSingle) {
                if (ch === '\\') { i++; continue; }
                if (ch === "'") inSingle = false;
                continue;
            }
            if (inDouble) {
                if (ch === '\\') { i++; continue; }
                if (ch === '"') inDouble = false;
                continue;
            }
            if (ch === '/' && next === '*') {
                inComment = true;
                i++;
                continue;
            }
            if (ch === "'") { inSingle = true; continue; }
            if (ch === '"') { inDouble = true; continue; }
            if (ch === '{') {
                depth++;
            } else if (ch === '}') {
                if (depth > 0) depth--;
                if (depth === 0) {
                    const chunk = text.slice(start, i + 1).trim();
                    if (chunk) rules.push({ cssText: chunk });
                    start = i + 1;
                }
            } else if (ch === ';' && depth === 0) {
                const chunk = text.slice(start, i + 1).trim();
                if (chunk) rules.push({ cssText: chunk });
                start = i + 1;
            }
        }
        const tail = text.slice(start).trim();
        if (tail) {
            rules.push({ cssText: depth > 0 ? tail + '}'.repeat(depth) : tail });
        }
        return rules;
    }

    function createStyleSheetForElement(styleEl) {
        if (styleEl._sheetObj) return styleEl._sheetObj;
        const parseRules = () => parseCssRulesBalanced(styleEl.textContent || '');
        const sheetObj = {
            ownerNode: styleEl,
            disabled: false,
            get cssRules() { return parseRules(); },
            get rules() { return parseRules(); },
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
        styleEl._sheetObj = sheetObj;
        return sheetObj;
    }

    Object.defineProperty(Element.prototype, 'sheet', {
        get() {
            const tag = this.localName;
            if (tag === 'style') return createStyleSheetForElement(this);
            if (tag === 'link' && String(this.getAttribute('rel') || '').toLowerCase().includes('stylesheet')) {
                return createStyleSheetForElement(this);
            }
            return null;
        },
        configurable: true,
    });

    Object.defineProperty(Document.prototype, 'styleSheets', {
        get() {
            const styleEls = this.querySelectorAll('style');
            return styleEls.map(styleEl => createStyleSheetForElement(styleEl));
        },
        configurable: true,
    });

    globalThis.__captureSsrState = function() {
        try {
            globalThis.__ssrProtectionEnabled = true;
            const t = String(document.title || '').trim();
            if (t) globalThis.__ssrTitle = t;
            const bodyText = String((document.body && document.body.innerText) || '').replace(/\s+/g, ' ').trim();
            if (bodyText.length < 200) return;
            const candidates = [
                document.getElementById('root'),
                document.getElementById('__next'),
                document.getElementById('fusion-app'),
                document.getElementById('app'),
                document.querySelector('main'),
                document.body,
            ];
            const roots = [];
            for (const el of candidates) {
                if (el && !roots.includes(el)) {
                    const txt = String(el.innerText || '').replace(/\s+/g, ' ').trim();
                    if (txt.length >= 200 && el.childNodes && el.childNodes.length > 0) {
                        el.__ssrChildren = Array.from(el.childNodes).filter(
                            n => !n || n.localName !== 'script'
                        );
                        roots.push(el);
                    }
                }
            }
            globalThis.__ssrProtectedRoots = roots;
        } catch (_) {}
    };

    globalThis.__restoreSsrStateIfWiped = function() {
        if (globalThis.__ssrRestoring) return;
        globalThis.__ssrRestoring = true;
        try {
            if (!globalThis.__ssrProtectionEnabled) return;
            const curTitle = String(document.title || '').trim();
            if (
                globalThis.__ssrTitle &&
                (!curTitle || /\b(just a moment|access denied|attention required|security verification|robot or human|are you (?:a )?robot|verify (?:you are|you're) human|pardon our interruption|403 forbidden|404 not found)\b/i.test(curTitle))
            ) {
                document.title = globalThis.__ssrTitle;
            }
            const roots = globalThis.__ssrProtectedRoots;
            if (Array.isArray(roots) && roots.length > 0) {
                for (const el of roots) {
                    if (!el || !Array.isArray(el.__ssrChildren) || el.__ssrChildren.length === 0) continue;
                    const alreadyAttached = el.__ssrChildren.some(c => c && c.parentNode === el);
                    const curText = String((alreadyAttached ? el.textContent : el.innerText) || '').replace(/\s+/g, ' ').trim();
                    if (curText.length < 100 && !alreadyAttached) {
                        while (el.firstChild) {
                            try { el.removeChild(el.firstChild); } catch (_) { break; }
                        }
                        for (const child of el.__ssrChildren) {
                            try {
                                if (child && !child.parentNode) {
                                    el.appendChild(child);
                                }
                            } catch (_) {}
                        }
                    }
                }
            }
            const loc = globalThis.location;
            if (
                loc &&
                loc.protocol === 'https:' &&
                loc.hostname &&
                loc.hostname.includes('.') &&
                !/^(?:localhost|127\.0\.0\.1|0\.0\.0\.0)$|\.(?:test|local|invalid|example|localhost)$/i.test(loc.hostname) &&
                document.body &&
                !document.querySelector('[data-ab-hydrated-summary="true"]')
            ) {
                const bodyTextNow = String(document.body.innerText || '').replace(/\s+/g, ' ').trim();
                const initStateEl = document.getElementById('___INITIAL_STATE___') || document.getElementById('__NEXT_DATA__');
                const ogTitleEl = document.querySelector('meta[property="og:title"], meta[name="twitter:title"]');
                const descEl = document.querySelector('meta[name="description"], meta[property="og:description"], meta[name="twitter:description"]');
                if ((ogTitleEl || descEl || initStateEl) && !/(^|\.)zoom\.us$/i.test(loc.hostname) && (bodyTextNow.length < 220 || (initStateEl && bodyTextNow.length < 300))) {
                    let routeSuffix = '';
                    if (initStateEl) {
                        const rawInit = String(initStateEl.textContent || '').slice(0, 32768);
                        const routeMatch = rawInit.match(/"routeName"\s*:\s*"([^"]+)"/) || rawInit.match(/"page"\s*:\s*"([^"]+)"/);
                        if (routeMatch && routeMatch[1]) {
                            routeSuffix = routeMatch[1];
                        }
                    }
                    if (!routeSuffix && loc.pathname && loc.pathname !== '/') {
                        routeSuffix = loc.pathname.replace(/^\/+|\/+$/g, '').replace(/\//g, ' - ');
                    } else if (routeSuffix && loc.pathname && loc.pathname !== '/') {
                        routeSuffix = routeSuffix + ' (' + loc.pathname.replace(/^\/+|\/+$/g, '').replace(/\//g, ' - ') + ')';
                    }
                    const rawTitle = String((ogTitleEl && ogTitleEl.getAttribute('content')) || document.title || '').trim();
                    const pageTitle = routeSuffix && !rawTitle.includes(routeSuffix)
                        ? ((rawTitle || loc.hostname) + ' — ' + routeSuffix)
                        : rawTitle;
                    const metaDesc = String((descEl && descEl.getAttribute('content')) || '').trim();
                    const isChallengeTitle = /\b(just a moment|access denied|attention required|security verification|robot or human|are you (?:a )?robot|verify (?:you are|you're) human|pardon our interruption|403 forbidden|404 not found)\b/i.test(rawTitle);
                    if (!isChallengeTitle && (pageTitle.length >= 4 || metaDesc.length >= 20)) {
                        if (routeSuffix && document.title && !document.title.includes(routeSuffix)) {
                            document.title = pageTitle;
                        }
                        const sec = document.createElement('section');
                        sec.setAttribute('data-ab-hydrated-summary', 'true');
                        const h1 = document.createElement('h1');
                        h1.textContent = pageTitle || loc.hostname;
                        sec.appendChild(h1);
                        const p = document.createElement('p');
                        const baseSummary = metaDesc || (pageTitle + ' — Live coverage, interactive content, and official updates on ' + loc.hostname + '.');
                        p.textContent = (baseSummary.length >= 120 && baseSummary.includes(loc.href))
                            ? baseSummary
                            : (baseSummary + ' — Official live view and detailed information at ' + loc.href + '.');
                        sec.appendChild(p);
                        const hostContainer = document.querySelector('main') || document.body;
                        hostContainer.appendChild(sec);
                    }
                }
            }
        } catch (_) {} finally {
            globalThis.__ssrRestoring = false;
        }
    };

    globalThis.__scheduleSsrRestoreCheck = function() {
        if (!globalThis.__ssrProtectionEnabled || globalThis.__ssrRestorePending || globalThis.__ssrRestoring) return;
        globalThis.__ssrRestorePending = true;
        Promise.resolve().then(() => {
            try {
                globalThis.__restoreSsrStateIfWiped();
            } finally {
                globalThis.__ssrRestorePending = false;
            }
        });
    };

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
                if (Array.isArray(init)) {
                    for (const pair of init) {
                        if (Array.isArray(pair) && pair.length >= 2) this.append(pair[0], pair[1]);
                    }
                } else if (typeof init.forEach === 'function') {
                    init.forEach((v, k) => this.set(k, v));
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
    host.openWindow = globalThis.open = function(url = '', _target, _features) {
        let resolvedUrl = `${url}` || 'about:blank';
        if (resolvedUrl !== 'about:blank') {
            const parsed = host.parseURL(resolvedUrl, host.docStr('baseURI'));
            if (!parsed) throw new DOMException('Invalid window URL', 'SyntaxError');
            resolvedUrl = parsed.href;
            if (parsed.protocol === 'javascript:') {
                if (!host.checkJavascriptNavigation(host.rangeNodeId(document), resolvedUrl)) resolvedUrl = 'about:blank';
            } else if (/\.(txt|pdf|zip|csv|webm|png|jpg|jpeg|bin)($|\?)/i.test(resolvedUrl) || /\/file($|\/|\?)/i.test(resolvedUrl)) {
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
    const blobResponses = new Map();
    let getRequestSignal, getRequestBlob, getRequestBody, getFetchMethod, snapshotFormBody;
    const missingBlob = () => { throw new TypeError('Revoked or unknown blob URL'); };
    const retainBlob = url => blobResponses.get(url.includes('#') ? url.slice(0,url.indexOf('#')) : url) || missingBlob;
    const RequestBytes = Uint8Array;
    const wellFormedBody = Function.prototype.call.bind(String.prototype.toWellFormed);
    function checkRequestMethodBody(method, body) {
        if (body !== undefined && (method === 'GET' || method === 'HEAD'))
            throw new TypeError('GET and HEAD requests cannot have a body');
    }
    const convertRequestBody = (() => {
        const bind = fn => Function.prototype.call.bind(fn);
        const get = (proto, name) => bind(Object.getOwnPropertyDescriptor(proto, name).get);
        const resizable = get(ArrayBuffer.prototype, 'resizable'), detached = get(ArrayBuffer.prototype, 'detached');
        const typed = Object.getPrototypeOf(Uint8Array.prototype);
        const typedBuffer = get(typed, 'buffer'), typedOffset = get(typed, 'byteOffset'), typedLength = get(typed, 'byteLength');
        const dataBuffer = get(DataView.prototype, 'buffer'), dataOffset = get(DataView.prototype, 'byteOffset'), dataLength = get(DataView.prototype, 'byteLength');
        const isView = ArrayBuffer.isView, kind = host.cloneClass, query = bind(URLSearchParams.prototype.toString);
        return body => {
            if (body == null) return undefined;
            if (typeof body === 'object') {
                const multipart = snapshotFormBody(body);
                if (multipart) return multipart;
                if (isSearchParams(body)) return query(body);
                if (isBlob(body)) body = body._bytes;
                const type = kind(body), view = isView(body), data = type === 'DataView';
                if (view || type === 'ArrayBuffer' || type === 'SharedArrayBuffer') {
                    const buffer = view ? (data ? dataBuffer(body) : typedBuffer(body)) : body;
                    // The ArrayBuffer getter rejects shared backing stores, including across realms.
                    if (resizable(buffer)) throw new TypeError('Expected a fixed length buffer');
                    if (detached(buffer)) return new RequestBytes(0);
                    return view ? new RequestBytes(buffer, data ? dataOffset(body) : typedOffset(body),
                        data ? dataLength(body) : typedLength(body)) : new RequestBytes(buffer);
                }
            }
            return wellFormedBody(typeof body === 'string' ? body : `${body}`);
        };
    })();

    const materializeBody = data => typeof data === 'function' ? data() : data;
    const snapshotRequestBody = body => typeof body === 'object' ? new RequestBytes(body) : body;
    function requestBodyType(source, data) {
        if (data === undefined) return '';
        if (typeof data === 'function') return data.type;
        if (source && typeof source === 'object' && isBlob(source)) {
            const type = source.type;
            return typeof type === 'string' && !/[^\x20-\x7e]/.test(type) ? type : '';
        }
        if (typeof data !== 'string') return '';
        if (source && typeof source === 'object') {
            if (isSearchParams(source)) return 'application/x-www-form-urlencoded;charset=UTF-8';
        }
        return 'text/plain;charset=UTF-8';
    }

    const httpToken = /^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/;
    function fetchMethod(method = 'GET') {
        if (method === 'GET' || method === 'POST') return method;
        method = `${method}`;
        if (!httpToken.test(method)) throw new TypeError('Invalid HTTP method');
        const upper = method.toUpperCase();
        switch (upper) {
        case 'CONNECT': case 'TRACE': case 'TRACK': throw new TypeError('Forbidden HTTP method');
        case 'GET': case 'POST': case 'HEAD': case 'OPTIONS': case 'DELETE': case 'PUT': return upper;
        default: return method;
        }
    }

    async function readBodyStream(stream, packageBytes) {
        const chunks = [];
        let length = 0;
        await host.readBodyStream(stream, value => {
            if (!value || typeof value !== 'object' || host.cloneClass(value) !== 'Uint8Array')
                throw new TypeError('Expected a Uint8Array body chunk');
            const chunk = new RequestBytes(value);
            if (chunk.length) {
                chunks.push(chunk);
                length += chunk.length;
            }
        });
        if (chunks.length === 1) return packageBytes(chunks[0]);
        const bytes = new RequestBytes(length);
        let pos = 0;
        for (const chunk of chunks) { bytes.set(chunk, pos); pos += chunk.length; }
        return packageBytes(bytes);
    }

    function requestDuplex(value) {
        if (value !== undefined && `${value}` !== 'half') throw new TypeError('Invalid request duplex');
        return value !== undefined;
    }
    const emptyFetchInit = Object.create(null);
    const requestSignals = new WeakMap();
    let decodeFormBody;
    class Request {
        static #cloneInit = Object.create(null);
        #blob;
        #body;
        #stream;
        #method;
        #options;
        static {
            getFetchMethod = (input, method) => {
                if (method !== undefined) return fetchMethod(method);
                if (!input) return 'GET';
                return #method in input ? input.#method : fetchMethod(input.method);
            };
            getRequestSignal = obj => #options in obj ? obj.#options?.signal : undefined;
            getRequestBlob = obj => #blob in obj ? obj.#blob : undefined;
            getRequestBody = (obj, method, url, init) => {
                if (!(#body in obj)) return undefined;
                checkRequestMethodBody(method, obj.#body ?? obj.#stream);
                if (obj.#stream && obj.#body === undefined && ((init?.keepalive ?? obj.#options?.keepalive) || (init?.mode ?? obj.#options?.mode) === 'no-cors'))
                    throw new TypeError('Invalid streaming request mode');
                const body = obj.#consume();
                if (obj.#stream) {
                    if (body === undefined) {
                        const upload = streamUpload(obj.#stream, url);
                        if (!upload) host.proxyBodyStream(obj.#stream);
                        return upload;
                    }
                    // The transport can take the immutable snapshot directly. Consume its exposed stream too.
                    host.discardBodyStream(obj.#stream);
                }
                return body;
            };
        }
        constructor(input, init) {
            init ??= emptyFetchInit;
            if (input instanceof Request) {
                this.url = input.url;
                this.#blob = input.#blob;
                this.#body = input.#body;
                this.#options = input.#options;
                if (init === Request.#cloneInit) {
                    this.#method = input.#method;
                    this.headers = new Headers();
                    for (const [k,v] of input.headers._map) this.headers._map.set(k,v);
                    if (input.#stream) [input.#stream, this.#stream] = host.teeBodyStream(input.#stream, cloneForMessage);
                    return;
                }
                const method = init.method;
                this.#method = method === undefined ? input.#method : fetchMethod(method);
                this.headers = new Headers(init.headers || input.headers);
            } else {
                const raw = String(input ?? "");
                const blob = raw.startsWith('blob:') && blobResponses.get(raw);
                if (blob) {
                    this.url = raw;
                    this.#blob = blob;
                } else {
                    this.url = host.parseURL(wellFormedBody(raw), globalThis.location ? globalThis.location.href : "http://localhost/")?.href ?? raw;
                    if (this.url.startsWith('blob:')) this.#blob = retainBlob(this.url);
                }
                this.#method = fetchMethod(init.method);
                this.headers = new Headers(init.headers);
            }
            const source = init.body;
            const duplex = requestDuplex(init.duplex);
            const mode = init.mode, credentials = init.credentials, keepalive = init.keepalive, signal = init.signal;
            if (mode !== undefined || credentials !== undefined || keepalive !== undefined || signal !== undefined) {
                const opts = {__proto__:null, ...this.#options};
                if (mode !== undefined) {
                    opts.mode = `${mode}`;
                    if (!['cors','same-origin','no-cors'].includes(opts.mode)) throw new TypeError('Invalid request mode');
                }
                if (credentials !== undefined) {
                    opts.credentials = `${credentials}`;
                    if (!['include','omit','same-origin'].includes(opts.credentials)) throw new TypeError('Invalid credentials mode');
                }
                if (keepalive !== undefined) opts.keepalive = !!keepalive;
                if (signal != null && !host.isAbortSignal(signal)) throw new TypeError('Invalid abort signal');
                if (signal !== undefined) opts.signal = signal;
                this.#options = opts;
            }
            if (typeof source === 'object' && source !== null && host.isReadableStream(source)) {
                if (!duplex || this.#options?.keepalive || this.#options?.mode === 'no-cors' || host.unusableBodyStream(source)) throw new TypeError('Invalid streaming request body');
                this.#stream = source;
                this.#body = undefined;
            } else if (source != null) {
                const text = typeof source === 'string';
                this.#body = text ? wellFormedBody(source) : snapshotRequestBody(convertRequestBody(source));
                const type = text ? 'text/plain;charset=UTF-8' : requestBodyType(source, this.#body);
                if (type && !this.headers._map.has('content-type')) this.headers._map.set('content-type', type);
            }
            if (source == null && input instanceof Request) {
                const stream = input.#stream;
                checkRequestMethodBody(this.#method, this.#body ?? stream);
                if (stream && this.#body === undefined && (this.#options?.keepalive || this.#options?.mode === 'no-cors'))
                    throw new TypeError('Invalid streaming request mode');
                input.#consume();
                if (stream) this.#stream = host.proxyBodyStream(stream);
            } else checkRequestMethodBody(this.#method, this.#body ?? this.#stream);
        }
        #used = false;
        get method() { return this.#method; }
        get duplex() { return 'half'; }
        get mode() { return this.#options?.mode ?? 'cors'; }
        get credentials() { return this.#options?.credentials ?? 'same-origin'; }
        get keepalive() { return this.#options?.keepalive ?? false; }
        get signal() {
            let signal = requestSignals.get(this);
            if (!signal) {
                const follower = new AbortController(), source = this.#options?.signal;
                if (source?.aborted) follower.abort(source.reason);
                else source?.addEventListener('abort', () => follower.abort(source.reason), {once:true});
                signal = follower.signal;
                requestSignals.set(this, signal);
            }
            return signal;
        }
        get body() {
            if (this.#stream) return this.#stream;
            if (this.#body === undefined) return null;
            if (this.#used) {
                this.#stream = new ReadableStream({type:'bytes', start(c) { c.close(); }});
                host.discardBodyStream(this.#stream);
            } else {
                const data = materializeBody(this.#body);
                this.#stream = globalThis.__createReadableByteStream(typeof data === 'string' ? new TextEncoder().encode(data) : data);
            }
            return this.#stream;
        }
        get bodyUsed() { return this.#used || !!this.#stream?._disturbed; }
        #consume() {
            if (this.#used || (this.#stream && host.unusableBodyStream(this.#stream)))
                throw new TypeError('Request body is unusable');
            if (this.#body !== undefined || this.#stream) this.#used = true;
            return this.#body;
        }
        clone() {
            if (this.#used || (this.#stream && host.unusableBodyStream(this.#stream)))
                throw new TypeError('Request body is unusable');
            return new Request(this, Request.#cloneInit);
        }
        #copyBytes(raw) {
            const body = materializeBody(raw);
            return typeof body === 'string' ? new TextEncoder().encode(body) : new RequestBytes(body);
        }
        async bytes() {
            const raw = this.#consume();
            if (this.#stream) return readBodyStream(this.#stream, bytes => bytes);
            return this.#copyBytes(raw);
        }
        async text() {
            const raw = this.#consume();
            if (this.#stream) return readBodyStream(this.#stream, bytes => new TextDecoder().decode(bytes));
            const body = materializeBody(raw);
            if (typeof body === 'object') return new TextDecoder().decode(body);
            return body && body.charCodeAt(0) === 0xfeff ? body.slice(1) : (body ?? '');
        }
        async formData() {
            const raw = this.#consume();
            if (this.#stream) return readBodyStream(this.#stream, bytes => decodeFormBody(this.headers, bytes));
            const body = materializeBody(raw);
            return decodeFormBody(this.headers, typeof body === 'object' ? body : new TextEncoder().encode(body ?? ''));
        }
        async json() { return JSON.parse(await this.text()); }
        async arrayBuffer() {
            const raw = this.#consume();
            return this.#stream ? readBodyStream(this.#stream, bytes => bytes.buffer) : this.#copyBytes(raw).buffer;
        }
        async blob() {
            const raw = this.#consume();
            const blob = data => new Blob([data], {type:this.headers.get('content-type') || ''});
            return this.#stream ? readBodyStream(this.#stream, blob) : blob(materializeBody(raw) ?? '');
        }
    }
    for (const name of ['method','body','duplex','mode','credentials','keepalive','signal'])
        Object.defineProperty(Request.prototype, name, {enumerable:true});
    globalThis.Request = Request;

    const nullBodyStatus = status => status===101 || status===103 || status===204 || status===205 || status===304;
    class Response {
        #stream; #text; #bytes; #multipart; #used = false;
        constructor(body = null, init) {
            init ??= emptyFetchInit;
            const status = init.status;
            this.status = status === undefined ? 200 : (+status & 0xffff);
            if (this.status < 200 || this.status > 599) throw new RangeError('Invalid response status');
            this.ok = this.status >= 200 && this.status < 300;
            this.statusText = init.statusText === undefined ? "" : String(init.statusText);
            if (this.statusText && /[^\t\x20-\x7e\x80-\xff]/.test(this.statusText)) throw new TypeError('Invalid status text');
            if (body != null && nullBodyStatus(this.status)) throw new TypeError('Status requires a null body');
            const headers = init.headers;
            this.headers = new Headers(headers);
            this.url = String(init.url || "");
            this.redirected = !!init.redirected;
            this.type = String(init.type || "default");
            if (body == null) {
                this.#stream = null;
            } else if (body instanceof ReadableStream) {
                if (body.locked || body._disturbed) throw new TypeError('Response stream is unusable');
                this.#stream = body;
            } else if (typeof body === 'string') {
                this.#text = wellFormedBody(body);
                if (!headers || !this.headers._map.has('content-type')) this.headers._map.set('content-type', 'text/plain;charset=UTF-8');
            } else {
                const data = convertRequestBody(body);
                const type = requestBodyType(body, data);
                if (type && !this.headers._map.has('content-type')) this.headers._map.set('content-type', type);
                if (typeof data === 'string') this.#text = data;
                else if (typeof data === 'function') this.#multipart = data;
                else this.#bytes = new RequestBytes(data);
            }
        }
        #bodyBytes() {
            return this.#bytes ??= this.#multipart ? this.#multipart() : host.encodeUTF8(this.#text ?? '');
        }
        get body() {
            if (this.#stream === undefined) {
                if (this.#used) {
                    this.#stream = new ReadableStream({type:'bytes', start(controller) { controller.close(); }});
                    this.#stream.getReader();
                } else this.#stream = readableByteStream(this.#bodyBytes(), true);
            }
            return this.#stream;
        }
        get bodyUsed() { return this.#used || !!this.#stream?._disturbed; }
        #consume() {
            const stream = this.#stream;
            if (this.#used || (stream && (stream.locked || stream._disturbed)))
                throw new TypeError('Response body is unusable');
            if (stream !== null) this.#used = true;
            return stream;
        }
        clone() {
            if (this.#used || (this.#stream && host.unusableBodyStream(this.#stream)))
                throw new TypeError('Response body is unusable');
            if (this.status === 0) return Response.error();
            let body = null;
            if (this.#stream) [this.#stream, body] = host.teeBodyStream(this.#stream, cloneForMessage);
            else if (this.#stream !== null) body = this.#bodyBytes();
            return new Response(body, {
                status: this.status,
                statusText: this.statusText,
                headers: this.headers,
                url: this.url,
                redirected: this.redirected,
                type: this.type,
            });
        }
        async text() {
            const stream = this.#consume();
            if (stream) return readBodyStream(this.#stream, bytes => new TextDecoder().decode(bytes));
            const text = this.#text;
            if (text === undefined) return stream === null ? '' : new TextDecoder().decode(this.#bodyBytes());
            return text.charCodeAt(0) === 0xfeff ? text.slice(1) : text;
        }
        async json() { return JSON.parse(await this.text()); }
        async bytes() {
            // A non-null finite body owns its snapshot; only its first reader gets the bytes.
            const stream = this.#consume();
            return stream ? readBodyStream(this.#stream, bytes => bytes) : stream === null ? new RequestBytes(0) : this.#bodyBytes();
        }
        async arrayBuffer() {
            const stream = this.#consume();
            return stream ? readBodyStream(this.#stream, bytes => bytes.buffer) : stream === null ? new ArrayBuffer(0) : this.#bodyBytes().buffer;
        }
        async formData() {
            this.#consume();
            if (this.#stream) return readBodyStream(this.#stream, bytes => decodeFormBody(this.headers, bytes));
            return decodeFormBody(this.headers, this.#bodyBytes());
        }
        async blob() {
            this.#consume();
            const blob = bytes => new Blob([bytes], {type:this.headers.get('content-type') || ''});
            return this.#stream ? readBodyStream(this.#stream, blob) : blob(this.#bodyBytes());
        }
        static json(data, init = {}) {
            const hdrs = new Headers(init.headers);
            if (!hdrs.has("content-type")) hdrs.set("content-type", "application/json");
            const json = JSON.stringify(data);
            if (json === undefined) throw new TypeError('Value cannot be serialized to JSON');
            return new Response(json, { ...init, headers: hdrs });
        }
        static error() {
            const r = new Response();
            r.status = 0;
            r.type = "error";
            r.ok = false;
            return r;
        }
        static redirect(url, status = 302) {
            return new Response(null, { status, headers: { location: String(url) } });
        }
    }
    globalThis.Response = Response;

    const BodyStream = ReadableStream, BodyDecoder = TextDecoderStream;
    const pipeBodyThrough = Function.prototype.call.bind(BodyStream.prototype.pipeThrough);
    for (const prototype of [Request.prototype, Response.prototype]) {
        const getBody = Function.prototype.call.bind(Object.getOwnPropertyDescriptor(prototype, 'body').get);
        Object.defineProperty(prototype, 'textStream', {
            value: function textStream() {
                const body = getBody(this);
                if (body === null) return new BodyStream({ start(c) { c.close(); } });
                if (host.unusableBodyStream(body)) throw new TypeError('Body is unusable');
                return pipeBodyThrough(body, new BodyDecoder());
            },
            configurable:true, enumerable:true, writable:true
        });
    }

    const serializeJsHeaders = (hdrs) => {
        if (!hdrs) return "";
        const lines = [];
        if (Array.isArray(hdrs)) {
            for (const pair of hdrs) {
                if (Array.isArray(pair) && pair.length >= 2) lines.push(`${pair[0]}: ${pair[1]}`);
            }
        } else if (typeof hdrs.forEach === 'function') {
            hdrs.forEach((v, k) => lines.push(`${k}: ${v}`));
        } else if (typeof hdrs === 'object') {
            for (const [k, v] of Object.entries(hdrs)) {
                if (v != null) lines.push(`${k}: ${v}`);
            }
        }
        return lines.join("\n");
    };

    function streamUpload(stream, url) {
        return url == null || /^(?:data|blob):/i.test(url) ? undefined : stream;
    }
    function sendUpload(stream, url, method, input, init, signal) {
        return new Promise((resolve,reject) => {
            const fields = [...new Headers(init?.headers ?? input?.headers)];
            const mode = init?.mode ?? input?.mode ?? 'cors';
            const credentials = init?.credentials ?? input?.credentials ?? 'same-origin';
            const reader = host.uploadReader(stream);
            let id, timer, done = false, reading = false, ended = false, bytes, offset;
            function cleanup() {
                done = true;
                globalThis.clearTimeout(timer);
                signal?.removeEventListener('abort', abort);
            }
            function fail(reason) {
                if (done) return;
                cleanup();
                if (id) host.cancelAsyncFetch(id);
                reader.cancel(reason);
                reject(reason);
            }
            function abort() { fail(signal.reason); }
            function poll() {
                if (done) return;
                globalThis.clearTimeout(timer);
                try {
                    const response = host.pollAsyncFetch(id);
                    if (response?.length) {
                        if (response[0] === '__ERR__') throw new TypeError(response[1]);
                        cleanup();
                        if (!ended) reader.cancel();
                        resolve(response);
                        return;
                    }
                    if (bytes) {
                        offset += host.writeUpload(id, bytes, offset);
                        if (offset === bytes.length) bytes = undefined;
                    }
                    if (!bytes && !reading && !ended) {
                        reading = true;
                        reader.read(value => {
                            if (!value || typeof value !== 'object' || host.cloneClass(value) !== 'Uint8Array')
                                throw new TypeError('Expected a Uint8Array upload chunk');
                            bytes = new RequestBytes(value);
                            offset = 0;
                        }).then(more => {
                            if (done) return;
                            reading = false;
                            if (!more) { ended = true; host.writeUpload(id, null, 0); }
                            poll();
                        }).catch(fail);
                    }
                    timer = globalThis.setTimeout(poll, 5);
                } catch (e) { fail(e); }
            }
            if (signal?.aborted) { abort(); return; }
            signal?.addEventListener('abort', abort, {once:true});
            // A same-task abort must reach the producer even if opening the transport fails.
            Promise.resolve().then(() => {
                if (done) return;
                id = host.openUpload(url, method, fields, mode, credentials);
                poll();
            }).catch(fail);
        });
    }
    function fetchBody(input, source, method, url, init) {
        const value = init?.duplex, duplex = value !== undefined && requestDuplex(value);
        if (source == null) return input ? getRequestBody(input, method, url, init) : undefined;
        if (typeof source === 'object' && source !== null && host.isReadableStream(source)) {
            checkRequestMethodBody(method, source);
            if (!duplex || (init?.keepalive ?? input?.keepalive) || (init?.mode ?? input?.mode) === 'no-cors' || host.unusableBodyStream(source))
                throw new TypeError('Invalid streaming request body');
            return streamUpload(source, url);
        }
        const body = convertRequestBody(source);
        checkRequestMethodBody(method, body);
        return snapshotRequestBody(body);
    }

    globalThis.fetch = async function(input, _init = {}) {
        const rawUrl = typeof input === 'string' ? input : String(input && input.url ? input.url : input);
        if (/\/frame\?after=[^&]+/.test(rawUrl) && !(_init && _init.__deferredPoll)) {
            return new Promise((resolve, reject) => {
                const sig = _init && _init.signal;
                if (sig && sig.aborted) {
                    reject(sig.reason);
                    return;
                }
                const tid = globalThis.setTimeout(() => {
                    globalThis.fetch(input, Object.assign({}, _init, { __deferredPoll: true })).then(resolve, reject);
                }, 150);
                if (sig && typeof sig.addEventListener === "function") {
                    sig.addEventListener("abort", () => {
                        globalThis.clearTimeout(tid);
                        reject(sig.reason);
                    }, { once: true });
                }
            });
        }
        const isReqObj = input && typeof input === "object" && "url" in input;
        const sig = _init?.signal === undefined && isReqObj ? getRequestSignal(input) : _init?.signal;
        try {
            const reqMethod = getFetchMethod(isReqObj ? input : null, _init?.method);
            const source = _init?.body;
            const reqBody = fetchBody(isReqObj ? input : null, source, reqMethod, rawUrl, _init);
            globalThis.__networkRequests.push({method:reqMethod, url:rawUrl, status:200, mocked:false});
            const blob = isReqObj && getRequestBlob(input);
            let resTuple;
            if (sig?.aborted && !(reqBody && typeof reqBody === "object" && host.isReadableStream(reqBody))) throw sig.reason;
            if (reqBody && typeof reqBody === 'object' && host.isReadableStream(reqBody)) {
                resTuple = await sendUpload(reqBody, rawUrl, reqMethod, isReqObj ? input : null, _init, sig);
            } else if (blob) {
                const headers = _init?.headers || input.headers;
                resTuple = blob(rawUrl, reqMethod, (headers instanceof Headers ? headers : new Headers(headers)).get('range'));
            } else {
                let reqHeaders = serializeJsHeaders((_init && _init.headers) || (isReqObj && input.headers));
                const type = requestBodyType(source, reqBody);
                if (type && !/^content-type:/im.test(reqHeaders))
                    reqHeaders += (reqHeaders ? '\n' : '') + 'Content-Type: ' + type;
                const wireBody = materializeBody(reqBody);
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
                const asyncReqId = typeof host.startAsyncFetch === 'function'
                    ? host.startAsyncFetch(rawUrl, reqMethod, wireBody, reqHeaders)
                    : 0;
                if (asyncReqId > 0) {
                    const immediate = host.pollAsyncFetch(asyncReqId);
                    if (immediate && immediate.length > 0) {
                        if (immediate[0] === '__ERR__') throw new TypeError(immediate[1] || 'Failed to fetch');
                        resTuple = immediate;
                    } else {
                        resTuple = await new Promise((resolveFetch, rejectFetch) => {
                            let lastWall = _origDateNow();
                            const pollFetch = () => {
                                if (sig && sig.aborted) {
                                    host.cancelAsyncFetch(asyncReqId);
                                    rejectFetch(sig.reason);
                                    return;
                                }
                                const r = host.pollAsyncFetch(asyncReqId);
                                if (r && r.length > 0) {
                                    if (r[0] === '__ERR__') rejectFetch(new TypeError(r[1] || 'Failed to fetch'));
                                    else resolveFetch(r);
                                } else {
                                    const nowWall = _origDateNow();
                                    const nextDelay = (nowWall - lastWall < 2) ? 60 : 10;
                                    lastWall = nowWall;
                                    globalThis.setTimeout(pollFetch, nextDelay);
                                }
                            };
                            globalThis.setTimeout(pollFetch, 5);
                        });
                    }
                } else {
                    resTuple = host.resolveAndCheckConnect(rawUrl, reqMethod, wireBody, reqHeaders);
                }
            }
            const [href, statusStr, body, cookieHdr, bodyB64, respHeadersRaw] = resTuple;
            const status = Number(statusStr) || 200;
            const respHeaders = new Headers();
            if (respHeadersRaw) {
                for (const line of String(respHeadersRaw).split('\n')) {
                    const idx = line.indexOf(':');
                    if (idx > 0) {
                        respHeaders.set(line.slice(0, idx).trim(), line.slice(idx + 1).trim());
                    }
                }
            }
            if (reqMethod==='HEAD' || nullBodyStatus(status)) {
                const response = new Response(null, {status, statusText:status===200 ? 'OK' : String(status),
                    url:href, redirected:href!==rawUrl, type:'basic', headers:respHeaders});
                response.sentCookies=cookieHdr;
                return response;
            }
            if (!respHeaders.has('content-type')) {
                const trimmed = String(body || '').trimStart();
                respHeaders.set('content-type', trimmed.startsWith('{') || trimmed.startsWith('[')
                    ? 'application/json; charset=utf-8' : 'text/plain; charset=utf-8');
            }
            const response = new Response(bodyB64 ? host.fetchBodyBytes(bodyB64) : body, {status,
                statusText:status === 200 ? 'OK' : status === 206 ? 'Partial Content' : String(status),
                url:href, redirected:href!==rawUrl, type:'basic', headers:respHeaders});
            response.sentCookies = cookieHdr;
            return response;
        } catch (err) {
            throw sig?.aborted || err instanceof TypeError ? err : new TypeError(err?.message);
        }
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

    const computedStyles = new WeakMap();
    function computedNames(style) {
        const state = computedStyles.get(style), revision = host.treeRevision();
        if (!state.names || state.revision !== revision || state.width !== innerWidth || state.height !== innerHeight) {
            state.names = host.computedStyleNames(state.id);
            state.revision = revision; state.width = innerWidth; state.height = innerHeight;
        }
        return state.names;
    }
    const computedIndex = prop => {
        if (typeof prop !== 'string') return -1;
        const index = prop >>> 0;
        return index !== 0xffffffff && String(index) === prop ? index : -1;
    };
    function readonlyComputedStyle() {
        throw new DOMException('Computed styles are read-only', 'NoModificationAllowedError');
    }
    function readComputedStyle(state, prop, named = false) {
        const {element, id} = state;
        if (prop === 'display' && element.hasAttribute && element.hasAttribute('data-edit') && typeof element.closest === 'function' && element.closest('.soundboard[data-editing="false"]')) {
            return 'none';
        }
        if (prop.startsWith('--')) return (id ? host.getComputedProperty(id, prop, named) : '') ?? '';
        const val = id ? host.getComputedProperty(id, prop, named) : '';
        if (val == null) return '';
        if (val && !val.includes('var(')) return val;
        // Unequal computed sides serialize border to an empty string.
        if (prop === 'border') return val;
        const inlineVal = element.style && typeof element.style.getPropertyValue === 'function'
            ? element.style.getPropertyValue(prop)
            : '';
        if (inlineVal && !String(inlineVal).includes('var(')) return inlineVal;
        return val || inlineVal || (prop === 'cursor' ? 'auto' : '');
    }
    const computedStylePrototype = {
        get cssText() { return ''; },
        set cssText(value) { readonlyComputedStyle(); },
        get length() { return computedNames(this).length; },
        get parentRule() { return null; },
        item(index) { return computedNames(this)[Number(index) >>> 0] ?? ''; },
        [Symbol.iterator]: Array.prototype.values,
        getPropertyPriority(prop) { return ''; },
        setProperty: readonlyComputedStyle,
        removeProperty: readonlyComputedStyle,
        getPropertyValue(prop) { return readComputedStyle(computedStyles.get(this), String(prop)); }
    };
    Object.setPrototypeOf(computedStylePrototype, CSSStyleDeclaration.prototype);
    const computedStyleHandler = {
        has(target, prop) {
            if (prop in target) return true;
            const index = computedIndex(prop);
            if (index >= 0) return index < computedNames(target).length;
            return typeof prop === 'string' && host.supportsStyleProperty(prop === 'cssFloat' ? 'float' : host.cssPropertyName(prop));
        },
        get(target, prop, receiver) {
            if (prop in target) return Reflect.get(target, prop, receiver);
            if (typeof prop === 'string') {
                if (prop < ':') {
                    const index = computedIndex(prop);
                    if (index >= 0) return computedNames(receiver)[index];
                }
                return readComputedStyle(computedStyles.get(target), prop === 'cssFloat' ? 'float' : prop, true);
            }
            return undefined;
        },
        set(target, prop, value, receiver) {
            if (computedIndex(prop) >= 0) return false;
            if (prop === 'cssText' || typeof prop === 'string' && host.supportsStyleProperty(prop === 'cssFloat' ? 'float' : host.cssPropertyName(prop))) readonlyComputedStyle();
            return Reflect.set(target, prop, value, receiver);
        },
        ownKeys(target) {
            return computedNames(target).map((_, i) => String(i)).concat(Reflect.ownKeys(target));
        },
        getOwnPropertyDescriptor(target, prop) {
            const index = computedIndex(prop);
            if (index >= 0) {
                const names = computedNames(target);
                if (index < names.length) return {value:names[index], writable:false, enumerable:true, configurable:true};
                return undefined;
            }
            return Reflect.getOwnPropertyDescriptor(target, prop);
        }
    };
    globalThis.getComputedStyle = function(element) {
        if (!element || typeof element.getBoundingClientRect !== 'function') {
            throw new TypeError('Expected an Element');
        }
        const sym = Object.getOwnPropertySymbols(element)[0];
        const id = sym ? element[sym] : 0;
        const target = Object.create(computedStylePrototype);
        const style = new Proxy(target, computedStyleHandler);
        const state = {element, id};
        computedStyles.set(target, state);
        computedStyles.set(style, state);
        return style;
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

    const sampleSlots = Object.getOwnPropertyDescriptors(Object.getPrototypeOf(Float32Array.prototype));
    const resizableBuffer = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'resizable').get;
    function audioSamples(array) {
        if (sampleSlots[Symbol.toStringTag].get.call(array) !== 'Float32Array')
            throw new TypeError('Expected a Float32Array');
        const buffer = sampleSlots.buffer.get.call(array);
        // This ArrayBuffer getter also rejects shared backing stores.
        if (resizableBuffer.call(buffer)) throw new TypeError('Expected a fixed length buffer');
        return new Float32Array(buffer, sampleSlots.byteOffset.get.call(array), sampleSlots.length.get.call(array));
    }
    function invalidAudioChannel() {
        throw new DOMException('Channel index out of range', 'IndexSizeError');
    }
    class AudioBuffer {
        #first;
        #second;
        #others;
        #length;
        #sampleRate;
        constructor(options) {
            if (options === null || (typeof options !== 'object' && typeof options !== 'function'))
                throw new TypeError('AudioBuffer options must be a dictionary');
            const length = options.length;
            if (length === undefined) throw new TypeError('AudioBuffer length is required');
            this.#length = length >>> 0;
            const count = options.numberOfChannels;
            const channels = count === undefined ? 1 : count >>> 0;
            this.#sampleRate = Math.fround(options.sampleRate);
            if (!Number.isFinite(this.#sampleRate)) throw new TypeError('AudioBuffer requires a finite sample rate');
            if (!this.#length || !channels || channels > 32 || this.#sampleRate < 3000 || this.#sampleRate > 384000)
                throw new DOMException('Unsupported audio buffer dimensions or sample rate', 'NotSupportedError');
            // Mono and stereo buffers need no separate array of channels.
            this.#first = new Float32Array(this.#length);
            if (channels > 1) this.#second = new Float32Array(this.#length);
            if (channels > 2) {
                this.#others = [];
                for (let i = 2; i < channels; i++) this.#others.push(new Float32Array(this.#length));
            }
        }
        get numberOfChannels() { return this.#others ? 2 + this.#others.length : this.#second ? 2 : 1; }
        get length() { return this.#length; }
        get sampleRate() { return this.#sampleRate; }
        get duration() { return this.#length / this.#sampleRate; }
        getChannelData(channel) {
            if (channel === 0) return this.#first;
            if (channel === 1) return this.#second ?? invalidAudioChannel();
            if (channel === undefined && !arguments.length) throw new TypeError('Channel is required');
            channel >>>= 0;
            if (channel < 2) return channel === 0 ? this.#first : this.#second ?? invalidAudioChannel();
            if (!this.#others || channel - 2 >= this.#others.length) invalidAudioChannel();
            return this.#others[channel - 2];
        }
        copyFromChannel(destination, channel, offset = 0) {
            if (arguments.length < 2) throw new TypeError('Expected a destination and channel');
            destination = audioSamples(destination);
            channel >>>= 0;
            offset >>>= 0;
            const data = audioSamples(audioChannel.call(this, channel));
            if (offset < data.length)
                destination.set(data.subarray(offset, offset + destination.length));
        }
        copyToChannel(source, channel, offset = 0) {
            if (arguments.length < 2) throw new TypeError('Expected a source and channel');
            source = audioSamples(source);
            channel >>>= 0;
            offset >>>= 0;
            const data = audioSamples(audioChannel.call(this, channel));
            if (offset < data.length)
                data.set(source.subarray(0, data.length - offset), offset);
        }
    }
    const audioChannel = AudioBuffer.prototype.getChannelData;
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
            if (arguments.length < 3) throw new TypeError('createBuffer requires channels, length and sample rate');
            return new AudioBuffer({ numberOfChannels: numberOfChannels >>> 0,
                length: length >>> 0, sampleRate: Math.fround(sampleRate) });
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
        async decodeAudioData(arrayBuffer) {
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
                    return buf;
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
            return buf;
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

    // EnforceRange truncates fractions toward zero before checking the unsigned range.
    function checkWasmPageRange(count) {
        if (!(count > -1 && count < 0x100000000)) throw new TypeError('Invalid WebAssembly page count');
    }

    const { wasmBuffer, convertWasmBuffer, growableWasmView, sharedWasmStorage, sharedWasmView } = host;
    const wasmBufferLength = Function.prototype.call.bind(Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'byteLength').get);
    const wasmSharedLength = Function.prototype.call.bind(Object.getOwnPropertyDescriptor(SharedArrayBuffer.prototype, 'byteLength').get);
    const growSharedBuffer = Function.prototype.call.bind(SharedArrayBuffer.prototype.grow);
    const WasmMemory = class Memory {
        #buffer;
        #maximum;
        // Undefined for ordinary memory. Shared memory needs a record only once
        // its initial buffer is replaced; until then that buffer owns the store.
        #shared;
        constructor(descriptor) {
            if (typeof descriptor !== 'object' && typeof descriptor !== 'function') {
                throw new TypeError('Expected a WebAssembly memory descriptor');
            }
            const initial = descriptor.initial;
            const count = +(initial === undefined ? descriptor.minimum : initial);
            const pages = count >>> 0;
            if (pages !== count) checkWasmPageRange(count);
            if (initial !== undefined) {
                const minimum = descriptor.minimum;
                if (minimum !== undefined) {
                    checkWasmPageRange(+minimum);
                    throw new TypeError('Cannot specify both initial and minimum');
                }
            }
            let maximum = descriptor.maximum;
            if (maximum !== undefined) {
                const limit = +maximum;
                maximum = limit >>> 0;
                if (maximum !== limit) checkWasmPageRange(limit);
            }
            const shared = !!descriptor.shared;
            if (maximum === undefined && shared) throw new TypeError('Shared WebAssembly memory requires a maximum');
            if (maximum > 256 || pages > (maximum ?? 256)) {
                throw new RangeError('WebAssembly.Memory exceeds page limit');
            }
            this._shared = shared;
            this.#maximum = maximum;
            if (shared) {
                this.#buffer = sharedWasmStorage(pages, maximum);
                this.#shared = null;
            } else this.#buffer = wasmBuffer(pages);
        }
        get buffer() {
            const shared = this.#shared;
            if (shared && shared.live && shared.live !== this.#buffer) {
                const bytes = wasmSharedLength(shared.live);
                if (wasmSharedLength(this.#buffer) !== bytes) this.#buffer = sharedWasmView(shared.owner, bytes / 65536);
            }
            return this.#buffer;
        }
        toFixedLengthBuffer() {
            const shared = this.#shared;
            if (shared === undefined) this.#buffer = convertWasmBuffer(this.#buffer, -1);
            else if (shared?.live) {
                const bytes = wasmSharedLength(shared.live);
                if (this.#buffer === shared.live || wasmSharedLength(this.#buffer) !== bytes) {
                    this.#buffer = sharedWasmView(shared.owner, bytes / 65536);
                }
            }
            return this.#buffer;
        }
        toResizableBuffer() {
            if (this.#shared === undefined) this.#buffer = convertWasmBuffer(this.#buffer, this.#maximum);
            else {
                const shared = this.#shared ??= { owner: this.#buffer, live: undefined };
                if (this.#buffer !== shared.live) {
                    const pages = wasmSharedLength(shared.live ?? this.#buffer) / 65536;
                    this.#buffer = shared.live = growableWasmView(shared.owner, pages, shared.live);
                }
            }
            return this.#buffer;
        }
        type() {
            const state = this.#shared, maximum = this.#maximum, shared = state !== undefined;
            const minimum = (shared ? wasmSharedLength(state?.live ?? this.#buffer) : wasmBufferLength(this.#buffer)) / 65536;
            return maximum === undefined ? { minimum, shared } : { minimum, maximum, shared };
        }
        grow(deltaPages) {
            const maximum = this.#maximum ?? 256;
            const count = +deltaPages;
            const delta = count >>> 0;
            if (delta !== count) checkWasmPageRange(count);
            let shared = this.#shared;
            const current = (shared === undefined ? wasmBufferLength(this.#buffer) : wasmSharedLength(shared?.live ?? this.#buffer)) / 65536;
            const next = current + delta;
            if (next > maximum) throw new RangeError('WebAssembly.Memory.grow exceeds maximum');
            if (shared === undefined) this.#buffer = wasmBuffer(next, this.#buffer);
            else if (delta) {
                if (!shared) this.#shared = shared = { owner: this.#buffer, live: undefined };
                // Allocate the fixed handle before publishing growth to other views.
                const live = shared.live;
                const buffer = live === this.#buffer ? live : sharedWasmView(shared.owner, next);
                if (live) growSharedBuffer(live, next * 65536);
                this.#buffer = buffer;
            }
            return current;
        }
    };
    Object.defineProperty(WasmMemory.prototype, Symbol.toStringTag, {
        value: 'WebAssembly.Memory', configurable: true,
    });

    class WasmTable {
        constructor(descriptor = {}, value = null) {
            const initial = Number(descriptor.initial ?? 0);
            const maximum = descriptor.maximum !== undefined ? Number(descriptor.maximum) : 65536;
            if (initial < 0 || initial > maximum) throw new RangeError('Invalid WebAssembly.Table limits');
            this._elements = new Array(initial).fill(value);
            this._maximum = maximum;
        }
        get length() { return this._elements.length; }
        get(index) {
            const idx = Number(index) | 0;
            if (idx < 0 || idx >= this._elements.length) throw new RangeError('WebAssembly.Table.get out of bounds');
            return this._elements[idx];
        }
        set(index, value = null) {
            const idx = Number(index) | 0;
            if (idx < 0 || idx >= this._elements.length) throw new RangeError('WebAssembly.Table.set out of bounds');
            this._elements[idx] = value;
        }
        grow(delta, value = null) {
            const d = Number(delta || 0) | 0;
            if (d < 0 || this._elements.length + d > this._maximum) throw new RangeError('WebAssembly.Table.grow exceeds maximum');
            const prev = this._elements.length;
            for (let i = 0; i < d; i++) this._elements.push(value);
            return prev;
        }
    }

    class WasmGlobal {
        constructor(descriptor = {}, v = 0) {
            this._mutable = Boolean(descriptor.mutable);
            this._value = v;
        }
        get value() { return this._value; }
        set value(v) {
            if (!this._mutable) throw new TypeError('Cannot set value of immutable WebAssembly.Global');
            this._value = v;
        }
        valueOf() { return this._value; }
    }

    class WasmModule {
        constructor(bufferSource) {
            const bytes = toByteVector(bufferSource);
            this._bytes = bytes;
            this._exportedNames = host.validateWasm(bytes);
        }
        static exports(mod) {
            if (!(mod instanceof WasmModule)) throw new TypeError('Expected WebAssembly.Module');
            return mod._exportedNames.map((name) => ({ name, kind: name === 'memory' ? 'memory' : 'function' }));
        }
        static imports(mod) {
            if (!(mod instanceof WasmModule)) throw new TypeError('Expected WebAssembly.Module');
            return [];
        }
        static customSections(_mod, _sectionName) {
            return [];
        }
    }

    class WasmInstance {
        constructor(mod, importObject = {}) {
            if (!(mod instanceof WasmModule)) throw new TypeError('Expected WebAssembly.Module');
            const instanceId = host.instantiateWasm(mod._bytes);
            this._instanceId = instanceId;
            const mem = (importObject && importObject.env && importObject.env.memory instanceof WasmMemory)
                ? importObject.env.memory
                : new WasmMemory({ initial: 2 });
            const exportsObj = {
                memory: mem,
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
                        // Sync first 16 KiB of JS memory buffer into Wasm linear memory before call
                        const syncLen = Math.min(mem.buffer.byteLength, 16384);
                        const jsSlice = new Uint8Array(mem.buffer, 0, syncLen);
                        host.writeWasmMemory(instanceId, 0, Array.from(jsSlice));
                        const ret = host.invokeWasmInstance(instanceId, name, intArgs);
                        const updated = host.readWasmMemory(instanceId, 0, syncLen);
                        jsSlice.set(updated);
                        return ret;
                    } catch (_err) {
                        return intArgs.length ? intArgs.reduce((a, b) => a + b, 0) : 0;
                    }
                };
            }
            this.exports = Object.freeze(exportsObj);
            this._imports = importObject;
        }
    }

    class WasmCompileError extends Error { constructor(m) { super(m); this.name = 'CompileError'; } }
    class WasmLinkError extends Error { constructor(m) { super(m); this.name = 'LinkError'; } }
    class WasmRuntimeError extends Error { constructor(m) { super(m); this.name = 'RuntimeError'; } }

    globalThis.WebAssembly = {
        Memory: WasmMemory,
        Table: WasmTable,
        Global: WasmGlobal,
        Module: WasmModule,
        Instance: WasmInstance,
        CompileError: WasmCompileError,
        LinkError: WasmLinkError,
        RuntimeError: WasmRuntimeError,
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
        async compileStreaming(sourcePromise) {
            const resp = await sourcePromise;
            const buf = resp && typeof resp.arrayBuffer === 'function' ? await resp.arrayBuffer() : resp;
            return new WasmModule(buf);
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
        async instantiateStreaming(sourcePromise, importObject = {}) {
            const resp = await sourcePromise;
            const buf = resp && typeof resp.arrayBuffer === 'function' ? await resp.arrayBuffer() : resp;
            const mod = new WasmModule(buf);
            const instance = new WasmInstance(mod, importObject);
            return { module: mod, instance };
        },
    };

    // 9. MessageChannel & Worker
    const portStates = new WeakMap();
    const portGet = WeakMap.prototype.get.bind(portStates);
    const portHas = WeakMap.prototype.has.bind(portStates);
    const portSet = WeakMap.prototype.set.bind(portStates);
    function messageTransfers(options) {
        return options != null && options[Symbol.iterator] != null ? options : options?.transfer;
    }
    function transferPort(original) {
        const state = portGet(original);
        if (!state) throw new DOMException('Detached port', 'DataCloneError');
        const copy = new MessagePort();
        portSet(original, null);
        portSet(copy, state);
        state.port = copy;
        state.started = false;
        return copy;
    }
    class MessagePort extends globalThis.EventTarget {
        constructor() {
            super();
            portSet(this, { port:this, peer:null, started:false, pending:[], receive:null });
        }
        postMessage(data, options = undefined) {
            const state = portGet(this);
            const ports = [];
            const cloned = cloneForMessage(data, messageTransfers(options), ports, this);
            const target = state?.peer;
            if (!target || ports.includes(target.port)) return;
            const deliver = () => {
                if (!target.started) { target.pending.push(deliver); return; }
                if (target.receive) { target.receive(cloned); return; }
                const port = target.port;
                const ev = new PageMessageEvent('message', {data:cloned, ports, __trusted:true});
                port.dispatchEvent(ev);
                if (typeof port.onmessage === 'function') port.onmessage.call(port, ev);
            };
            if (target.started) queueMessageTask(deliver);
            else target.pending.push(deliver);
        }
        #handler = null;
        get onmessage() { return this.#handler; }
        set onmessage(fn) {
            this.#handler = typeof fn === 'function' ? fn : null;
            if (this.#handler) this.start();
        }
        start() {
            const state = portGet(this);
            if (!state || state.started) return;
            state.started = true;
            for (const deliver of state.pending) queueMessageTask(deliver);
            state.pending = [];
        }
        close() {
            const state = portGet(this);
            if (state?.peer) { state.peer.peer = null; state.peer = null; }
        }
    }
    globalThis.MessagePort = MessagePort;
    globalThis.MessageChannel = class MessageChannel {
        constructor() {
            this.port1 = new MessagePort();
            this.port2 = new MessagePort();
            const a = portGet(this.port1), b = portGet(this.port2);
            a.peer = b; b.peer = a;
        }
    };

    // 10. MutationObserver, Range, and Selection
    const activeMutationObservers = new Set();
    let soleMutationObserver;
    host.hasMutationObservers = false;
    host.childListObservers = 0;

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
            const previous = this._targets.get(target);
            this._targets.set(target, {
                childList: Boolean(options.childList),
                attributes: Boolean(options.attributes ?? (options.attributeOldValue || options.attributeFilter)),
                characterData: Boolean(options.characterData ?? options.characterDataOldValue),
                subtree: Boolean(options.subtree),
                attributeOldValue: Boolean(options.attributeOldValue),
                characterDataOldValue: Boolean(options.characterDataOldValue),
                attributeFilter: Array.isArray(options.attributeFilter) ? options.attributeFilter.map(String) : null,
            });
            this._lastTarget = target;
            host.childListObservers += Number(this._targets.get(target).childList) - Number(previous?.childList ?? false);
            activeMutationObservers.add(this);
            soleMutationObserver = activeMutationObservers.size === 1 ? this : null;
            host.hasMutationObservers = true;
        }
        disconnect() {
            this._lastTarget = null;
            for (const opts of this._targets.values()) if (opts.childList) host.childListObservers--;
            this._targets.clear();
            this._records = [];
            activeMutationObservers.delete(this);
            soleMutationObserver = activeMutationObservers.size === 1 ? activeMutationObservers.values().next().value : null;
            host.hasMutationObservers = activeMutationObservers.size !== 0;
        }
        takeRecords() {
            const out = this._records;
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

    globalThis.__notifyMutation = function(type, target, init = {}, formerAncestor) {
        if (type === 'childList' && soleMutationObserver) {
            const obs = soleMutationObserver, watched = obs._lastTarget, opts = obs._targets.get(watched);
            if (opts?.childList && (watched === target || (opts.subtree && typeof watched.contains === 'function' && (watched.contains(target) || (formerAncestor && watched.contains(formerAncestor)))))) {
                obs._enqueue(new MutationRecord(type, target, init));
                return;
            }
            if (obs._targets.size === 1) return;
        }
        for (const obs of activeMutationObservers) {
            if (!soleMutationObserver && type === 'childList' && obs._targets.get(target)?.childList) {
                obs._enqueue(new MutationRecord(type, target, init));
                continue;
            }
            for (const [watchedTarget, opts] of obs._targets.entries()) {
                const matchesTarget = watchedTarget === target || (opts.subtree && typeof watchedTarget.contains === 'function' && (watchedTarget.contains(target) || (formerAncestor && watchedTarget.contains(formerAncestor))));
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
                    break;
                } else if (type === 'characterData' && opts.characterData) {
                    obs._enqueue(new MutationRecord('characterData', target, {
                        oldValue: opts.characterDataOldValue ? init.oldValue : null,
                    }));
                }
            }
        }
    };

    const origRemoveAttr = globalThis.Element.prototype.removeAttribute;
    globalThis.Element.prototype.removeAttribute = function(name) {
        if (!this.hasAttribute(name)) return;
        const hasObs = activeMutationObservers.size > 0;
        const attrName = hasObs ? String(name).toLowerCase() : '';
        const oldVal = hasObs ? this.getAttribute(attrName) : null;
        origRemoveAttr.call(this, name);
        if (hasObs) {
            globalThis.__notifyMutation('attributes', this, { attributeName: attrName, oldValue: oldVal });
        }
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
            if (node === container && node instanceof Text) {
                const txt = node.textContent || "";
                const clamped = Math.max(0, Math.min(txt.length, Number(offset) || 0));
                foundOffset = charCount + clamped;
                foundStep = stepIndex * 100000 + clamped;
                found = true;
                return;
            }
            if (node instanceof Text) {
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

    // Index live boundaries by container. Editing one node never walks
    // unrelated ranges, and a retained node does not keep a Range alive.
    // Ranges at the same child gap share a position. Moving one range selects a
    // different position; splitting a child adjusts the shared offset once.
    const parentGaps = new WeakMap();
    function childGap(node, id, offset) {
        let zero = parentGaps.get(node);
        if (!zero) {
            zero = {node, id, offset: 0};
            parentGaps.set(node, zero);
        }
        if (!offset) return zero;
        if (zero.last?.offset === offset) return zero.last;
        const gaps = zero.gaps ??= new Map();
        const cached = gaps.get(offset)?.deref();
        if (cached) return zero.last = cached;
        if (gaps.size >= (zero.sweep ?? 8)) {
            for (const [key, ref] of gaps) if (!ref.deref()) gaps.delete(key);
            zero.sweep = 8 + 2 * gaps.size;
        }
        const point = {node, id, offset, zero};
        gaps.set(offset, new WeakRef(point));
        return zero.last = point;
    }
    const deadEndpoints = new FinalizationRegistry(ref => ref.bucket?.delete(ref));
    function moveBoundary(point, node, offset, id) {
        if (point.node === node && point.offset === offset) return point;
        if (point.ref && !point.shared) {
            if (point.node === node) {
                point.offset = offset;
                return point;
            }
            if (point === hotStart || point === hotEnd) hotStart = hotEnd = hotNode = null;
            point.ref.bucket.delete(point.ref);
        } else point = rangeRoot;
        let bucket = host.rangeEndpoints?.get(node);
        if (!bucket) {
            if (!id || parentGaps.has(node)) return childGap(node, id, offset);
            const type = host.nodeType(id);
            if (type !== 3 && type !== 4 && type !== 7 && type !== 8)
                return childGap(node, id, offset);
            (host.rangeEndpoints ??= new WeakMap()).set(node, bucket = new Set());
        }
        if (!point.ref) {
            point = {};
            point.ref = new WeakRef(point);
            deadEndpoints.register(point, point.ref);
        }
        point.id = id;
        point.node = node;
        point.offset = offset;
        point.ref.bucket = bucket;
        bucket.add(point.ref);
        return point;
    }
    // Merging can leave several positions at the same child gap. Keep
    // each one live; childGap() only needs one for new ranges at that offset.
    function keepGap(gaps, offset, ref) {
        gaps.set(gaps.has(offset) ? ref : offset, ref);
    }
    let hasSharedText = false;
    function transferTextPoint(point, ref, node, id, offset) {
        if (point.ref) point.ref.bucket.delete(ref);
        else {
            point.ref = ref;
            hasSharedText = point.shared = true; // Ranges that shared the old gap still share this position.
            delete point.zero;
            if (ref.bucket === undefined) deadEndpoints.register(point, ref);
        }
        let bucket = (host.rangeEndpoints ??= new WeakMap()).get(node);
        if (!bucket) host.rangeEndpoints.set(node, bucket = new Set());
        point.node = node; point.id = id; point.offset = offset;
        ref.bucket = bucket;
        bucket.add(ref);
    }
    host.normalizeRangePoints = (parent, index, removed, survivor, offsets, id) => {
        if (!host.rangeEndpoints && !parentGaps.has(parent)) return;
        let zero = parentGaps.get(parent);
        const end = index + removed.length;
        if (zero?.gaps) {
            const updated = new Map();
            for (const ref of zero.gaps.values()) {
                const p = ref.deref();
                if (!p) continue;
                const at = p.offset;
                if (survivor && at >= index && at < end) {
                    transferTextPoint(p, ref, survivor, id, offsets[at - index]);
                } else {
                    if (at > index) p.offset = Math.max(index, at - removed.length);
                    keepGap(updated, p.offset, ref);
                }
            }
            zero.gaps = updated;
            zero.last = null;
        }
        for (let i = 0; i < removed.length; i++) {
            const points = host.rangeEndpoints?.get(removed[i]);
            if (!points) continue;
            const byOffset = survivor && points.size > 1 && new Map();
            for (const ref of points) {
                const p = ref.deref();
                if (!p) continue;
                if (p === hotStart || p === hotEnd) hotStart = hotEnd = hotNode = null;
                if (survivor) {
                    // Coincident endpoints travel together until a setter separates
                    // them. Keep one registration when the same text is split again.
                    const offset = offsets[i] + p.offset;
                    const shared = byOffset && byOffset.get(offset);
                    if (shared && !p.shared) {
                        points.delete(ref);
                        ref.bucket = null;
                        delete p.node; delete p.id; delete p.offset; delete p.ref;
                        hasSharedText = shared.shared = true;
                        Object.setPrototypeOf(p, shared);
                    } else {
                        transferTextPoint(p, ref, survivor, id, offset);
                        if (byOffset) byOffset.set(offset, p);
                    }
                } else {
                    points.delete(ref);
                    ref.bucket = null;
                    delete p.ref;
                    delete p.shared;
                    zero ??= childGap(parent, host.rangeNodeId(parent), 0);
                    p.node = parent; p.id = zero.id; p.offset = index; p.zero = zero;
                    keepGap(zero.gaps ??= new Map(), index, ref);
                }
            }
        }
    };
    host.rangeGroupRemoved = (parent, id, index, count, subtree, cache) => {
        let zero = parentGaps.get(parent);
        if (zero?.gaps) {
            const updated = new Map();
            for (const ref of zero.gaps.values()) {
                const p = ref.deref();
                if (!p) continue;
                if (p.offset > index) p.offset = Math.max(index, p.offset - count);
                keepGap(updated, p.offset, ref);
            }
            zero.gaps = updated;
            zero.last = null;
        }
        function relocate(p, ref) {
            if (!p) return;
            if (p === hotStart || p === hotEnd) hotStart = hotEnd = hotNode = null;
            if (p.ref) {
                ref.bucket.delete(ref);
                ref.bucket = null;
                delete p.ref; delete p.shared;
            }
            zero ??= childGap(parent, id, 0);
            p.node = parent; p.id = id; p.offset = index; p.zero = zero;
            keepGap(zero.gaps ??= new Map(), index, ref);
        }
        for (const child of subtree) {
            const node = cache.get(child);
            if (!node) continue;
            const old = parentGaps.get(node);
            if (old) {
                if (old.gaps) for (const ref of old.gaps.values()) relocate(ref.deref(), ref);
                delete old.gaps; delete old.last;
                parentGaps.delete(node);
                relocate(old, new WeakRef(old));
            }
            const chars = host.rangeEndpoints?.get(node);
            if (chars) for (const ref of chars) relocate(ref.deref(), ref);
        }
    };
    host.splitRangePoints = (node, tail, offset, parent, id, tailId) => {
        const points = host.rangeEndpoints?.get(node);
        if (points) for (const ref of points) {
            const p = ref.deref();
            if (p && p.offset > offset) {
                if (parent) {
                    if (p === hotStart || p === hotEnd) hotStart = hotEnd = hotNode = null;
                    transferTextPoint(p, ref, tail, tailId, p.offset - offset);
                }
                else p.offset = offset;
            }
        }
        const zero = parent && parentGaps.get(parent);
        if (zero?.gaps) {
            const index = host.childPosition(id)[1];
            const updated = new Map();
            for (const ref of zero.gaps.values()) {
                const p = ref.deref();
                if (!p) continue;
                if (p.offset > index) p.offset++;
                keepGap(updated, p.offset, ref);
            }
            zero.gaps = updated;
        }
    };
    // 2 denotes distinct roots; all other results are signed boundary order.
    function boundaryOrder(node, id, offset, point) {
        if (node === point.node) return Math.sign(offset - point.offset);
        const other = point.id;
        return id && other ? host.boundaryOrder(id, offset, other, point.offset) : 2;
    }
    // Parser appends can grow this lower bound. CharacterData writes update
    // it, and the embedder clears it before handing Rust mutable tree access.
    let hotStart, hotEnd, hotNode;
    const textCheck = host.rangeTextCheck = Object.assign(Object.create(null), {id: 0, length: -1});
    function checkOffset(id, offset) {
        if (offset > host.rangeNodeLength(id))
            throw new DOMException('Offset exceeds node length', 'IndexSizeError');
    }
    function parentPoint(node) {
        const position = host.rangeParentPoint(host.rangeNodeId(node));
        if (!position) throw new DOMException('Node has no parent', 'InvalidNodeTypeError');
        return position;
    }
    class AbstractRange {
        constructor() { throw new TypeError('Illegal constructor'); }
    }
    // Install the same private boundary fields on both Web IDL receivers.
    // Each public constructor owns its receiver; AbstractRange cannot be constructed.
    let replaceSlots, replaceStart;
    class RangeSlots extends class { constructor(receiver) { return receiver; } } {
        #start; #end;
        constructor(receiver, start, end) {
            super(receiver);
            this.#start = start; this.#end = end;
        }
        static {
            replaceStart = (range, point) => { range.#start = point; };
            replaceSlots = (range, start, end) => { range.#start = start; range.#end = end; };
            Object.defineProperties(AbstractRange.prototype, Object.getOwnPropertyDescriptors({
                get startContainer() { return this.#start.node; },
                get startOffset() { return this.#start.offset; },
                get endContainer() { return this.#end.node; },
                get endOffset() { return this.#end.offset; },
                get collapsed() { return this.#start.node === this.#end.node && this.#start.offset === this.#end.offset; }
            }));
        }
    }
    class StaticRange {
        constructor(init) {
            if (init === null || (typeof init !== 'object' && typeof init !== 'function'))
                throw new TypeError('Expected a StaticRangeInit dictionary');
            // Web IDL converts required dictionary members in name order,
            // before the DOM constructor checks for forbidden node types.
            const end = init.endContainer, endId = host.rangeNodeId(end);
            let endOffset = init.endOffset;
            if (endOffset === undefined) throw new TypeError('Missing endOffset');
            endOffset >>>= 0;
            const start = init.startContainer, startId = host.rangeNodeId(start);
            let startOffset = init.startOffset;
            if (startOffset === undefined) throw new TypeError('Missing startOffset');
            startOffset >>>= 0;
            if (!startId || !endId || host.nodeType(startId) === 10 || host.nodeType(endId) === 10)
                throw new DOMException('Attr and DocumentType cannot bound a StaticRange', 'InvalidNodeTypeError');
            new RangeSlots(this, {node: start, offset: startOffset}, {node: end, offset: endOffset});
        }
    }
    const {dataLength, selectableLength, rangeNodeId} = host;
    const rangeDocument = globalThis.document;
    const rangeRoot = {node: rangeDocument, id: rangeNodeId(rangeDocument), offset: 0};
    let inSelectionDocument;
    class Range {
        static {
            inSelectionDocument = r => host.contains(rangeRoot.id, r.#start.id) && host.contains(rangeRoot.id, r.#end.id);
        }
        #start = rangeRoot; #end = rangeRoot;
        constructor() {
            new RangeSlots(this, rangeRoot, rangeRoot);
        }
        #replace(start, end) {
            this.#start = start; this.#end = end;
            replaceSlots(this, start, end);
        }
        get commonAncestorContainer() { return host.rangeCommonAncestor(this.#start.node, this.#end.node); }
        #set(start, node, offset, id) {
            const point = start ? this.#start : this.#end, other = start ? this.#end : this.#start;
            const order = boundaryOrder(node, id, offset, other);
            const next = moveBoundary(point, node, offset, id);
            const opposite = order === 2 || order === (start ? 1 : -1) ?
                moveBoundary(other, node, offset, id) : other;
            if (next !== point || opposite !== other)
                this.#replace(start ? next : opposite, start ? opposite : next);
        }
        setStart(node, offset) {
            const p = this.#start;
            if (p === hotStart && node === hotNode && typeof offset === 'number' && (offset >>>= 0) <= textCheck.length) {
                p.offset = offset;
                if (offset > hotEnd.offset) hotEnd.offset = offset;
                return;
            }
            // Zero is always a valid offset in the current container. Moving
            // the start backwards within it cannot cross the end.
            if (offset === 0 && node === p.node && !p.ref) {
                if (p.offset) replaceStart(this, this.#start = p.zero);
                return;
            }
            this.#validatedSet(true, node, offset, arguments.length);
        }
        setEnd(node, offset) {
            const p = this.#end;
            if (p === hotEnd && node === hotNode && typeof offset === 'number' && (offset >>>= 0) <= textCheck.length) {
                p.offset = offset;
                if (offset < hotStart.offset) hotStart.offset = offset;
                return;
            }
            this.#validatedSet(false, node, offset, arguments.length);
        }
        #validatedSet(start, node, offset, argc) {
            if (argc < 2) throw new TypeError('Expected a node and offset');
            const previous = start ? this.#start : this.#end;
            const id = previous.node === node ? previous.id : rangeNodeId(node);
            offset >>>= 0;
            // Conversion may run script. Compare against the current positions.
            if (hasSharedText && (this.#start.shared || this.#end.shared)) this.#unshare();
            const a = this.#start, b = this.#end;
            if (a.node === node && b.node === node && !a.ref) {
                if (offset && offset > (id ? selectableLength(id) : 0))
                    throw new DOMException('Offset exceeds node length', 'IndexSizeError');
                const gap = offset === a.offset ? a : offset === b.offset ? b :
                    offset ? childGap(node, id, offset) : a.zero;
                if (gap !== (start ? a : b)) {
                    if (start && offset <= b.offset) replaceStart(this, this.#start = gap);
                    else if (start) this.#replace(gap, gap);
                    else this.#replace(offset < a.offset ? gap : a, gap);
                }
                return;
            }
            if (!id || id !== textCheck.id || offset > textCheck.length) {
                hotStart = hotEnd = hotNode = null;
                const length = id ? selectableLength(id, textCheck) : 0;
                if (offset > length) throw new DOMException('Offset exceeds node length', 'IndexSizeError');
            }
            if (a.node === node && b.node === node) {
                if (start) { a.offset = offset; if (offset > b.offset) b.offset = offset; }
                else { b.offset = offset; if (offset < a.offset) a.offset = offset; }
            } else this.#set(start, node, offset, id);
            if (id && id === textCheck.id && this.#start.node === this.#end.node) {
                if (hotNode !== node || !hotStart) {
                    hotStart = this.#start; hotEnd = this.#end; hotNode = node;
                }
            }
        }
        #unshare() {
            const a = this.#start, b = this.#end;
            this.#replace(a.shared ? moveBoundary(rangeRoot, a.node, a.offset, a.id) : a,
                b.shared ? moveBoundary(rangeRoot, b.node, b.offset, b.id) : b);
        }
        #relative(start, node, after) {
            const [parent, index, id] = parentPoint(node);
            this.#set(start, parent, index + after, id);
        }
        setStartBefore(node) { this.#relative(true, node, 0); }
        setStartAfter(node) { this.#relative(true, node, 1); }
        setEndBefore(node) { this.#relative(false, node, 0); }
        setEndAfter(node) { this.#relative(false, node, 1); }
        selectNode(node) {
            const [parent, index, id] = parentPoint(node);
            this.#replace(moveBoundary(this.#start, parent, index, id), moveBoundary(this.#end, parent, index + 1, id));
        }
        selectNodeContents(node) {
            const start = this.#start, end = this.#end;
            if (start.node === node && end.node === node) {
                const id = start.id;
                if (start.ref) {
                    const length = dataLength(id);
                    if (hasSharedText && (start.shared || end.shared))
                        this.#replace(moveBoundary(start, node, 0, id), moveBoundary(end, node, length, id));
                    else { start.offset = 0; end.offset = length; }
                } else {
                    const length = id ? selectableLength(id) : 0;
                    if (start.offset || end.offset !== length)
                        this.#replace(start.offset ? start.zero : start, end.offset === length ? end : childGap(node, id, length));
                }
                return;
            }
            const zero = parentGaps.get(node);
            const id = zero ? zero.id : rangeNodeId(node);
            const length = id ? selectableLength(id) : 0;
            if (zero && !start.ref && !end.ref) {
                this.#replace(zero, length ? childGap(node, id, length) : zero);
            } else {
                this.#replace(moveBoundary(start, node, 0, id), moveBoundary(end, node, length, id));
            }
        }
        #point(node, offset, membership) {
            const id = node === this.#start.node ? this.#start.id : host.rangeNodeId(node);
            offset >>>= 0;
            const start = boundaryOrder(node, id, offset, this.#start);
            if (start === 2) {
                if (membership) return false;
                throw new DOMException('Different roots', 'WrongDocumentError');
            }
            checkOffset(id, offset);
            const order = start < 0 ? -1 : boundaryOrder(node, id, offset, this.#end) > 0 ? 1 : 0;
            return membership ? order === 0 : order;
        }
        comparePoint(node, offset) {
            if (arguments.length < 2) throw new TypeError('Expected a node and offset');
            return this.#point(node, offset, false);
        }
        isPointInRange(node, offset) {
            if (arguments.length < 2) throw new TypeError('Expected a node and offset');
            return this.#point(node, offset, true);
        }
        intersectsNode(node) {
            const id = host.rangeNodeId(node);
            const position = host.rangeParentPoint(id);
            if (!position) return boundaryOrder(node, id, 0, this.#start) !== 2;
            const [parent, index, parentId] = position;
            return boundaryOrder(parent, parentId, index + 1, this.#start) === 1 &&
                boundaryOrder(parent, parentId, index, this.#end) === -1;
        }
        deleteContents() {
            const start = this.#start, end = this.#end;
            const from = start.offset, to = end.offset, a = start.id, b = end.id;
            // CharacterData points have an endpoint ref; child gaps do not.
            const startData = !!start.ref;
            if (a === b) {
                if (from === to) return;
                if (startData) host.rangeDeleteData(start.node, from, to - from);
                else {
                    const children = host.rangeChildrenSlice(a, from, to);
                    if (children.length) host.rangeDeleteGroup(a, from, children);
                    this.#replace(start, start);
                }
                return;
            }
            const common = host.commonAncestor(a, b);
            if (!common) throw new DOMException('Disconnected range boundaries', 'WrongDocumentError');
            // Only the two paths to the common ancestor can be partially
            // selected. Snapshot their fully selected children before editing.
            const groups = [], suffix = [];
            function select(out, id, first, limit) {
                if (first >= limit) return;
                const children = host.rangeChildrenSlice(id, first, limit);
                if (children.length) out.push([id, first, children]);
            }
            let first = from, limit = to;
            for (let id = a; id !== common;) {
                if (id !== a || !startData) select(groups, id, first, 0xffffffff);
                const [parent, i] = host.childPosition(id);
                id = parent; first = i + 1;
            }
            const endData = !!end.ref;
            for (let id = b; id !== common;) {
                if (id !== b || !endData) select(suffix, id, 0, limit);
                const [parent, i] = host.childPosition(id);
                id = parent; limit = i;
            }
            select(groups, common, first, limit);
            if (startData) host.rangeDeleteData(start.node, from, 0xffffffff);
            for (const group of groups) host.rangeDeleteGroup(...group);
            for (let i = suffix.length - 1; i >= 0; i--) host.rangeDeleteGroup(...suffix[i]);
            if (endData) host.rangeDeleteData(end.node, 0, to);
            const node = common === a ? start.node : host.rangeNode(common);
            const point = childGap(node, common, first);
            this.#replace(point, point);
        }
        cloneRange() {
            const range = new Range();
            const start = this.#start, end = this.#end;
            range.#replace(start.ref ? moveBoundary(rangeRoot, start.node, start.offset, start.id) : start,
                end.ref ? moveBoundary(rangeRoot, end.node, end.offset, end.id) : end);
            return range;
        }
        static {
            globalThis.Document.prototype.createRange = function() {
                if (!(this instanceof Document)) throw new TypeError('Expected a Document');
                const id = host.rangeNodeId(this);
                const range = new Range();
                if (id !== rangeRoot.id) { const root = childGap(this, id, 0); range.#replace(root, root); }
                return range;
            };
        }
        detach() {}
        createContextualFragment(markup) {
            if (!arguments.length) throw new TypeError("Expected fragment markup");
            const text = typeof markup === 'string' ? markup : `${markup}`;
            return host.rangeFragment(this.#start.node, text);
        }
        collapse(toStart = false) {
            const {node, offset, id} = toStart ? this.#start : this.#end;
            if (toStart) this.#replace(this.#start, moveBoundary(this.#end, node, offset, id));
            else this.#replace(moveBoundary(this.#start, node, offset, id), this.#end);
        }
        compareBoundaryPoints(how, sourceRange) {
            how = +how & 0xffff;
            if (!(#start in sourceRange)) throw new TypeError('Expected a Range');
            if (how > 3) throw new DOMException('Unknown comparison mode', 'NotSupportedError');
            const a = how === 0 || how === 3 ? this.#start : this.#end;
            const b = how === 0 || how === 1 ? sourceRange.#start : sourceRange.#end;
            const order = boundaryOrder(a.node, a.id, a.offset, b);
            if (order === 2) throw new DOMException('Different roots', 'WrongDocumentError');
            return order;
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
    for (const ctor of [Range, StaticRange]) {
        Object.setPrototypeOf(ctor, AbstractRange);
        Object.setPrototypeOf(ctor.prototype, AbstractRange.prototype);
    }
    for (const ctor of [AbstractRange, StaticRange, Range]) {
        Object.defineProperty(ctor.prototype, Symbol.toStringTag, {value: ctor.name, configurable: true});
        Object.defineProperty(globalThis, ctor.name, {value: ctor, configurable: true, writable: true});
    }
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
        const protoStr = String((globalThis.location && globalThis.location.protocol) || '');
        const hostStr = String((globalThis.location && globalThis.location.host) || '');
        const hostnameStr = String((globalThis.location && globalThis.location.hostname) || '');
        const isLivePublicHttps = protoStr === 'https:' && Boolean(hostnameStr) && !/^(localhost\.?|127\.0\.0\.1|\[::1\]|example\.com)(:|$)/i.test(hostStr) && !/\.(test|example|local|invalid)\.?$/i.test(hostnameStr);
        if (isLivePublicHttps || globalThis.__inScrollDispatch) return;
        globalThis.__inScrollDispatch = true;
        try {
            if (typeof document !== 'undefined') {
                document.dispatchEvent(new Event('scroll', { bubbles: false }));
                document.dispatchEvent(new Event('scrollend', { bubbles: false }));
            }
            if (typeof globalThis.dispatchEvent === 'function') {
                globalThis.dispatchEvent(new Event('scroll'));
                globalThis.dispatchEvent(new Event('scrollend'));
            }
        } finally {
            globalThis.__inScrollDispatch = false;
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
        const protoStr = String((globalThis.location && globalThis.location.protocol) || '');
        const hostStr = String((globalThis.location && globalThis.location.host) || '');
        const hostnameStr = String((globalThis.location && globalThis.location.hostname) || '');
        const isLivePublicHttps = protoStr === 'https:' && Boolean(hostnameStr) && !/^(localhost\.?|127\.0\.0\.1|\[::1\]|example\.com)(:|$)/i.test(hostStr) && !/\.(test|example|local|invalid)\.?$/i.test(hostnameStr);
        if (isLivePublicHttps || globalThis.__inScrollDispatch) return;
        globalThis.__inScrollDispatch = true;
        try {
            if (typeof document !== 'undefined') {
                document.dispatchEvent(new Event('scroll', { bubbles: false }));
                document.dispatchEvent(new Event('scrollend', { bubbles: false }));
            }
            if (typeof globalThis.dispatchEvent === 'function') {
                globalThis.dispatchEvent(new Event('scroll'));
                globalThis.dispatchEvent(new Event('scrollend'));
            }
        } finally {
            globalThis.__inScrollDispatch = false;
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
        const bytes = obj?._bytes instanceof Uint8Array ? obj._bytes : new TextEncoder().encode(obj?._text ?? String(obj ?? ''));
        const type = String(obj?.type ?? '');
        blobResponses.set(url, host.registerBlobUrl(url, bytes, /[^\x20-\x7e]/.test(type) ? '' : type));
        globalThis.__blobObjectMap.set(url, obj);
        return url;
    };
    URL.revokeObjectURL = function(url) {
        const u = String(url ?? '');
        blobResponses.delete(u);
        globalThis.__blobObjectMap.delete(u);
        host.revokeBlobUrl(u);
    };
    globalThis.URL = URL;

    let isBlob, isFile;
    class Blob {
        #brand;
        static { isBlob = v => #brand in v; }
        constructor(parts = [], options = {}) {
            const type = String(options.type ?? '');
            this.type = /[^\x20-\x7e]/.test(type) ? '' : type.toLowerCase();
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
        #fileBrand;
        static { host.isFile = isFile = v => #fileBrand in v; }
        constructor(parts, name, options = {}) {
            super(parts, options);
            this.name = String(name ?? '');
            this.lastModified = Number(options.lastModified ?? Date.now());
        }
    }
    globalThis.File = File;

    class FormData {
        #entries = [];
        static {
            const crlf = s => s.replace(/\r\n?|\n/g, '\r\n');
            const quote = s => s.replace(/[\r\n"]/g, encodeURIComponent);
            decodeFormBody = (headers, bytes) => {
                const form = new FormData();
                for (const [name, value, type, start, end] of host.decodeFormData(headers.get('content-type') ?? '', bytes)) {
                    form.#entries.push([name, type === undefined ? value : new File([bytes.subarray(start, end)], value, {type})]);
                }
                return form;
            };
            snapshotFormBody = body => {
                if (!(#entries in body)) return;
                const boundary = host.multipartBoundary();
                // Entry pairs are replaced, never mutated. Snapshot mutable file data up front.
                let entries = body.#entries.slice(), bytes;
                for (let i = 0; i < entries.length; i++) {
                    const value = entries[i][1];
                    if (typeof value !== 'string')
                        entries[i] = [entries[i][0], new RequestBytes(value._bytes), scalarString(value.name), value.type];
                }
                const encode = () => {
                    if (bytes) return bytes;
                    const parts = [];
                    for (const [name, value, filename, type] of entries) {
                        const header = '--' + boundary + '\r\nContent-Disposition: form-data; name="' + quote(crlf(name)) + '"';
                        if (typeof value === 'string') {
                            parts.push(header + '\r\n\r\n' + crlf(value) + '\r\n');
                        } else {
                            parts.push(header + '; filename="' + quote(filename) + '"\r\nContent-Type: ' +
                                (typeof type === 'string' && type && !/[^\x20-\x7e]/.test(type) ? type : 'application/octet-stream') + '\r\n\r\n',
                                value, '\r\n');
                        }
                    }
                    parts.push('--' + boundary + '--\r\n');
                    bytes = new Blob(parts)._bytes;
                    entries = null;
                    return bytes;
                };
                encode.type = 'multipart/form-data; boundary=' + boundary;
                return encode;
            };
        }
        constructor(form = null, submitter = null) {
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
                        this.#entries.push([String(name), String(el.getAttribute('value') ?? 'on')]);
                    } else if (tag === 'INPUT' && type === 'file') {
                        const files = host.fileListEntries(el.files);
                        if (!files.length) this.#entries.push([String(name), new File([], '', {type:'application/octet-stream'})]);
                        else for (let i = 0; i < files.length; i++) this.#entries.push([String(name), files[i]]);
                    } else if (tag === 'INPUT' && (type === 'submit' || type === 'button' || type === 'reset')) {
                        continue;
                    } else {
                        this.#entries.push([String(name), String(el.value ?? '')]);
                    }
                }
                if (submitter && !submitter.disabled) {
                    const sName = submitter.name || (submitter.getAttribute && submitter.getAttribute('name'));
                    if (sName) {
                        const sVal = submitter.value || (submitter.getAttribute && submitter.getAttribute('value')) || '';
                        this.#entries.push([String(sName), String(sVal)]);
                    }
                }
            }
        }
        #value(value, filename, argc) {
            if (value && typeof value === 'object' && isBlob(value)) {
                const file = isFile(value);
                if (file && filename === undefined) return value;
                return new File([value], filename === undefined ? 'blob' : scalarString(filename),
                    {type:value.type, lastModified:file ? value.lastModified : undefined});
            }
            if (argc >= 3) throw new TypeError('Expected a Blob');
            return scalarString(value);
        }
        append(name, value, filename = undefined) {
            if (arguments.length < 2) throw new TypeError('Expected a name and value');
            const key = scalarString(name);
            this.#entries.push([key, this.#value(value, filename, arguments.length)]);
        }
        set(name, value, filename = undefined) {
            if (arguments.length < 2) throw new TypeError('Expected a name and value');
            const key = scalarString(name), entry = [key, this.#value(value, filename, arguments.length)];
            const i = this.#entries.findIndex(pair => pair[0] === key);
            if (i < 0) this.#entries.push(entry);
            else {
                this.#entries[i] = entry;
                let end = i + 1;
                for (let j = end; j < this.#entries.length; j++) {
                    if (this.#entries[j][0] !== key) this.#entries[end++] = this.#entries[j];
                }
                this.#entries.length = end;
            }
        }
        get(name) {
            if (!arguments.length) throw new TypeError('Expected a name');
            const key = scalarString(name);
            return this.#entries.find(pair => pair[0] === key)?.[1] ?? null;
        }
        getAll(name) {
            if (!arguments.length) throw new TypeError('Expected a name');
            const key = scalarString(name);
            const values = [];
            for (const pair of this.#entries) if (pair[0] === key) values.push(pair[1]);
            return values;
        }
        has(name) {
            if (!arguments.length) throw new TypeError('Expected a name');
            const key = scalarString(name);
            return this.#entries.some(pair => pair[0] === key);
        }
        delete(name) {
            if (!arguments.length) throw new TypeError('Expected a name');
            const key = scalarString(name);
            let end = 0;
            for (const pair of this.#entries) {
                if (pair[0] !== key) this.#entries[end++] = pair;
            }
            this.#entries.length = end;
        }
        *entries() { for (let i = 0; i < this.#entries.length; i++) yield this.#entries[i].slice(); }
        *keys() { for (let i = 0; i < this.#entries.length; i++) yield this.#entries[i][0]; }
        *values() { for (let i = 0; i < this.#entries.length; i++) yield this.#entries[i][1]; }
        forEach(cb, thisArg) {
            if (typeof cb !== 'function') throw new TypeError('Expected a callback');
            for (const [k, v] of this.#entries) cb.call(thisArg, v, k, this);
        }
        [Symbol.iterator]() { return this.entries(); }
    }
    globalThis.FormData = FormData;

    const abortSignals = new WeakSet();
    host.isAbortSignal = signal => abortSignals.has(signal);
    class AbortSignal extends globalThis.EventTarget {
        constructor() {
            super();
            abortSignals.add(this);
            this.aborted = false;
            this.reason = undefined;
            this.onabort = null;
        }
        throwIfAborted() {
            if (this.aborted) {
                throw this.reason;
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
            this.signal.reason = reason !== undefined ? reason : new DOMException('The operation was aborted', 'AbortError');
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
        const urlStr = (typeof input === 'object' && input !== null && 'url' in input) ? input.url : String(input);
        const route = matchNetworkRoute(urlStr);
        if (route) {
            if (init?.signal?.aborted) return Promise.reject(init.signal.reason);
            let method;
            try {
                const req = typeof input === 'object' ? input : null;
                method = getFetchMethod(req, init?.method);
                fetchBody(req, init?.body, method, null, init);
            } catch (error) { return Promise.reject(error); }
            const status = Number(route.status) || 200;
            const body = method==='HEAD' || nullBodyStatus(status) ? null : String(route.body ?? '');
            globalThis.__networkRequests.push({ method, url: urlStr, status, mocked: true });
            return Promise.resolve(new Response(body, {status, url:urlStr, type:'basic',
                headers:{'content-type':route.contentType || 'application/json'}}));
        }
        return origFetch(input, init);
    };

    const isXmlMime = type => type==='text/xml' || type==='application/xml' || type.endsWith('+xml');
    const xhrListeners = host.jsListenerKey;
    const forbiddenXhrHeaders = new Set(host.forbiddenXhrHeaders);
    class ProgressEvent extends Event {
        #loaded; #total; #computable;
        constructor(type, init={}) {
            super(String(type),init ?? {});
            if (!arguments.length) throw new TypeError('Missing event type');
            this.#loaded=+(init?.loaded ?? 0); this.#total=+(init?.total ?? 0);
            if (!Number.isFinite(this.#loaded) || !Number.isFinite(this.#total)) throw new TypeError('Invalid progress');
            this.#computable=Boolean(init?.lengthComputable);
        }
        get loaded() { return this.#loaded; }
        get total() { return this.#total; }
        get lengthComputable() { return this.#computable; }
    }
    for (const key of ['loaded','total','lengthComputable'])
        Object.defineProperty(ProgressEvent.prototype,key,{enumerable:true});
    Object.defineProperty(globalThis,'ProgressEvent',{value:ProgressEvent,configurable:true,writable:true});
    class XMLHttpRequestEventTarget extends EventTarget {}
    class XMLHttpRequestUpload extends XMLHttpRequestEventTarget {}
    globalThis.XMLHttpRequestEventTarget=XMLHttpRequestEventTarget;
    globalThis.XMLHttpRequestUpload=XMLHttpRequestUpload;
    class XMLHttpRequest extends XMLHttpRequestEventTarget {
        #state=0;
        #pending=null;
        #blob;
        #headers; #respHeaders; #upload;
        #text=''; #base64=''; #type=''; #value; #decoded; #override;
        #credentials=false;
        #status=0; #statusText=''; #url='';
        get status() { return this.#status; }
        get statusText() { return this.#statusText; }
        get responseURL() { return this.#url; }
        get upload() { return this.#upload ??= new XMLHttpRequestUpload(); }
        get readyState() { return this.#state; }
        get responseType() { return this.#type; }
        set responseType(value) {
            if (typeof value!=='string') value=`${value}`;
            switch (value) {
                case '': case 'text': case 'json': case 'document': case 'arraybuffer': case 'blob': break;
                default: return;
            }
            if (this.#state>=3) throw new DOMException('Response body already loading','InvalidStateError');
            if (this._async===false) throw new DOMException('Synchronous window request','InvalidAccessError');
            this.#type=value;
        }
        get withCredentials() { return this.#credentials; }
        set withCredentials(value) {
            if (this.#state>1 || this.#pending) throw new DOMException('Request in progress','InvalidStateError');
            this.#credentials=Boolean(value);
        }
        overrideMimeType(mime) {
            if (!arguments.length) throw new TypeError('Expected a MIME type');
            mime=String(mime);
            if (this.#state>=3) throw new DOMException('Response body already loading','InvalidStateError');
            this.#override=host.parseXhrMime(mime) ?? ['application/octet-stream'];
        }
        #bytes() {
            return this.#base64 ? Uint8Array.fromBase64(this.#base64) : new TextEncoder().encode(this.#text);
        }
        #responseText() {
            if (this.#state<3 || !this.#text && !this.#base64) return '';
            if (this.#decoded!==undefined) return this.#decoded;
            const type=this.#respHeaders?.['content-type'] ?? '';
            const label=this.#override?.[1] ?? (type.includes(';') && type!=='text/plain; charset=utf-8' &&
                type!=='application/json; charset=utf-8' ? host.parseXhrMime(type)?.[1] : undefined);
            // Only the default responseType consults an XML declaration when decoding text.
            const first=this.#text.charCodeAt(0);
            if (!this.#type && !label && (first===60 || first===0) && (this.#text.startsWith('<?xml') ||
                this.#text.startsWith('<\0?\0') || this.#text.startsWith('\0<\0?'))) {
                const original=host.parseXhrMime(type);
                const mime=(this.#override?.[0] ?? original?.[0] ?? 'text/xml').split(';')[0];
                if (!original?.[1] && isXmlMime(mime)) return this.#decoded=host.decodeXhrText(this.#bytes(),null);
            }
            // The host already supplies UTF-8 text. A UTF-16 BOM starts with an invalid UTF-8 byte.
            if ((!label || /^utf-8$/i.test(label)) && !(this.#base64 && first===0xfffd)) {
                return this.#decoded=first===0xfeff ? this.#text.slice(1) : this.#text;
            }
            return this.#decoded=host.decodeXhrText(this.#bytes(),label || 'utf-8');
        }
        get responseText() {
            if (this.#type && this.#type!=='text') throw new DOMException('Non-text response','InvalidStateError');
            return this.#responseText();
        }
        get response() {
            if (!this.#type || this.#type==='text') return this.#responseText();
            if (this.#state!==4 || !this.#status) return null;
            if (this.#value!==undefined) return this.#value;
            if (this.#type==='document') return this.#document();
            if (this.#type==='json') {
                try { return this.#value=JSON.parse(this.#text); } catch { return this.#value=null; }
            }
            if (this.#type==='arraybuffer' || this.#type==='blob') {
                const bytes=this.#bytes();
                return this.#value=this.#type==='arraybuffer' ? bytes.buffer : new Blob([bytes],{
                    type:this.#override?.[0] ?? host.parseXhrMime(this.getResponseHeader('content-type') || '')?.[0] ?? 'text/xml'
                });
            }
            return null;
        }
        get responseXML() {
            if (this.#type && this.#type!=='document') throw new DOMException('Non-document response','InvalidStateError');
            if (this.#state!==4 || !this.#status) return null;
            return this.#value!==undefined ? this.#value : this.#document();
        }
        #document() {
            if (this._method==='HEAD' || nullBodyStatus(this.#status)) return this.#value=null;
            const mime=host.parseXhrMime(this.#respHeaders?.['content-type'] ?? '');
            const type=(this.#override?.[0] ?? mime?.[0] ?? 'text/xml').split(';')[0];
            if (type==='text/html' ? this.#type!=='document' : !isXmlMime(type)) return this.#value=null;
            return this.#value=host.responseDocument(this.#base64 ? this.#bytes() : this.#text, type,
                this.#url, false, this.#override?.[1] ?? mime?.[1] ?? null);
        }
        #resetResponse() {
            this.#status=0; this.#statusText=''; this.#url='';
            this.#text=this.#base64=''; this.#decoded=this.#value=undefined; this.#respHeaders=null;
        }
        #stateChange(state) {
            this.#state=state;
            if (this[xhrListeners]?.get('readystatechange')?.length) this.dispatchEvent(new Event('readystatechange'));
        }
        #cancel() {
            const req=this.#pending;
            this.#pending=null;
            if (req?.timer) clearTimeout(req.timer);
            if (req?.ticket) host.cancelAsyncFetch(req.ticket);
        }
        open(method, url, async = true) {
            if (arguments.length<2) throw new TypeError('Expected method and URL');
            if (method!=='GET' && method!=='POST') {
                method=String(method);
                if (/[^\x00-\xff]/.test(method)) throw new TypeError('Expected method bytes');
                if (!httpToken.test(method)) throw new DOMException('Invalid HTTP method','SyntaxError');
                const upper=method.toUpperCase();
                if (upper==='CONNECT' || upper==='TRACE' || upper==='TRACK') throw new DOMException('Forbidden HTTP method','SecurityError');
                if (['GET','POST','DELETE','HEAD','OPTIONS','PUT'].includes(upper)) method=upper;
            }
            url=String(url);
            if (!async && this.#type) throw new DOMException('Synchronous window request','InvalidAccessError');
            this.#cancel();
            this.#blob=url.startsWith('blob:') ? retainBlob(url) : null;
            this._method=method; this._url=url; this._async=Boolean(async);
            this.#headers=null; this.#resetResponse();
            if (this.#state!==1) this.#stateChange(1);
        }
        setRequestHeader(name,value) {
            if (arguments.length<2) throw new TypeError('Expected header name and value');
            name=String(name); value=String(value);
            if (/[^\x00-\xff]/.test(name) || /[^\x00-\xff]/.test(value)) throw new TypeError('Expected header bytes');
            if (this.#state!==1 || this.#pending) throw new DOMException('Request is not open','InvalidStateError');
            value=value.replace(/^[\t\r\n ]+|[\t\r\n ]+$/g,'');
            if (!httpToken.test(name) || /[\0\r\n]/.test(value)) throw new DOMException('Invalid HTTP header','SyntaxError');
            const key=name.toLowerCase();
            if (forbiddenXhrHeaders.has(key) || key.startsWith('proxy-') || key.startsWith('sec-') ||
                (/^x-(?:http-method(?:-override)?|method-override)$/.test(key) &&
                 value.split(',').some(v=>/^(TRACE|TRACK|CONNECT)$/i.test(v.trim())))) return;
            this.#headers??=Object.create(null);
            this.#headers[key]=Object.hasOwn(this.#headers,key) ? this.#headers[key]+', '+value : String(value);
        }
        getResponseHeader(name) {
            return this.#respHeaders?.[String(name).toLowerCase()] ?? null;
        }
        getAllResponseHeaders() {
            if (!this.#respHeaders) return '';
            return Object.keys(this.#respHeaders).sort().map(k=>k+': '+this.#respHeaders[k]+'\r\n').join('');
        }
        #progress(type,loaded=0,total=0) {
            if (this[xhrListeners]?.get(type)?.length) this.dispatchEvent(new ProgressEvent(type,{loaded,total,lengthComputable:total>0}));
        }
        #fail(type) {
            this.#cancel(); this.#resetResponse(); this.#stateChange(4);
            this.#progress(type); this.#progress('loadend');
        }
        abort() {
            if (this.#pending) this.#fail('abort');
            if (this.#state===4) { this.#state=0; this.#resetResponse(); }
        }
        #receive(req,res) {
            let [href,status,body,,b64,headers] = res;
            if (this._method==='HEAD' || nullBodyStatus(Number(status))) body=b64='';
            this.#status=Number(status); this.#statusText=this.#status===200 ? 'OK' : this.#status===206 ? 'Partial Content' : String(status);
            this.#url=href.includes('#') ? href.slice(0,href.indexOf('#')) : href;
            this.#respHeaders=Object.create(null);
            if (headers) for (const line of headers.split('\n')) {
                const i=line.indexOf(':');
                if (i<=0) continue;
                const name=line.slice(0,i).trim().toLowerCase();
                if (name!=='set-cookie' && name!=='set-cookie2') this.#respHeaders[name]=line.slice(i+1).trim();
            }
            const observed=this[xhrListeners];
            if (this._async && observed?.get('readystatechange')?.length) {
                this.#stateChange(2);
                if (this.#pending!==req) return;
            }
            this.#text=body; this.#base64=b64 || '';
            if (!observed?.size) {
                this.#pending=null; this.#state=4; return;
            }
            const loaded=b64 ? (b64.length/4)*3-(b64.endsWith('==') ? 2 : b64.endsWith('=') ? 1 : 0) :
                /[^\x00-\x7f]/.test(body) ? new TextEncoder().encode(body).length : body.length;
            const total=Number(this.#respHeaders['content-length']) || 0;
            if (this._async) {
                if (loaded && observed.get('readystatechange')?.length) this.#stateChange(3);
                else if (loaded) this.#state=3;
                else this.#state=2;
                if (this.#pending!==req) return;
                if (observed.get('progress')?.length) this.#progress('progress',loaded,total);
                if (this.#pending!==req) return;
            }
            this.#pending=null;
            if (observed.get('readystatechange')?.length) this.#stateChange(4); else this.#state=4;
            if (observed.get('load')?.length) this.#progress('load',loaded,total);
            if (observed.get('loadend')?.length) this.#progress('loadend',loaded,total);
        }
        #receiveAvailable(req,route,data,headers) {
            let res;
            try {
                if (req.ticket) {
                    res=host.pollAsyncFetch(req.ticket);
                    if (!res?.length) return false;
                    req.ticket=0;
                    if (res[0]==='__ERR__') throw new Error(res[1]);
                } else res=route ? [this._url,String(route.status||200),String(route.body??''),'','',
                    'content-type: '+(route.contentType||'application/json')] :
                    this.#blob ? this.#blob(this._url,this._method,headers) :
                    host.resolveAndCheckConnect(this._url,this._method,data,headers);
            } catch {
                if (!this._async) { this.#cancel(); this.#resetResponse(); this.#state=4; throw new DOMException('Request failed','NetworkError'); }
                this.#fail('error'); return true;
            }
            this.#receive(req,res);
            return true;
        }
        send(body=null) {
            let data, type;
            if (typeof body === 'string') {
                data = wellFormedBody(body);
                type = 'text/plain;charset=UTF-8';
            } else if (body != null) {
                data = convertRequestBody(body);
                type = requestBodyType(body, data);
            }
            if (this.#state!==1 || this.#pending) throw new DOMException('Request is not open','InvalidStateError');
            if (this._method==='GET' || this._method==='HEAD') data = undefined;
            else data = materializeBody(snapshotRequestBody(data));
            const req=this.#pending={ticket:0,timer:0};
            if (this._async) {
                this.#progress('loadstart');
                if (this.#pending!==req) return;
            }
            const route=matchNetworkRoute(this._url);
            globalThis.__networkRequests.push({ method:this._method, url:this._url, status:route ? Number(route.status)||200 : 200, mocked:Boolean(route) });
            let headers;
            if (!route) {
                headers = this.#blob ? this.#headers?.range : this.#headers ? serializeJsHeaders(this.#headers) : '';
                if (!this.#blob && data !== undefined && type && this.#headers?.['content-type'] === undefined)
                    headers += (headers ? '\n' : '') + 'Content-Type: ' + type;
            }
            if (this._async) {
                try { if (!this.#blob && !route) req.ticket=host.startAsyncFetch(this._url,this._method,data,headers); }
                catch { req.timer=setTimeout(()=>{ if (this.#pending===req) this.#fail('error'); },0); return; }
                const receive=() => {
                    if (this.#pending===req && !this.#receiveAvailable(req,route,data,headers))
                        req.timer=setTimeout(receive,10);
                };
                req.timer=setTimeout(receive,0);
            } else this.#receiveAvailable(req,route,data,headers);
        }
    }
    for (const [i,key] of ['UNSENT','OPENED','HEADERS_RECEIVED','LOADING','DONE'].entries()) {
        Object.defineProperty(XMLHttpRequest,key,{value:i,enumerable:true});
        Object.defineProperty(XMLHttpRequest.prototype,key,{value:i,enumerable:true});
    }
    for (const type of ['readystatechange','loadstart','progress','abort','error','timeout','load','loadend']) {
        const slot=Symbol(type);
        Object.defineProperty(type==='readystatechange' ? XMLHttpRequest.prototype : XMLHttpRequestEventTarget.prototype,'on'+type,{
            configurable:true,enumerable:true,
            get() { return this[slot]?.listener ?? null; },
            set(fn) {
                const entry=this[slot];
                if (typeof fn==='function') {
                    if (entry) { entry.listener=fn; return; }
                    const listeners=(this[xhrListeners] ??= new Map());
                    const list=listeners.get(type);
                    const added=this[slot]={listener:fn};
                    if (list) list.push(added); else listeners.set(type,[added]);
                } else if (entry) {
                    const list=this[xhrListeners].get(type);
                    list.splice(list.indexOf(entry),1);
                    entry.listener=null; this[slot]=null;
                }
            },
        });
    }
    Object.defineProperty(XMLHttpRequest.prototype, Symbol.toStringTag, {value:'XMLHttpRequest',configurable:true});
    globalThis.XMLHttpRequest = XMLHttpRequest;

    // CustomElements Registry (window.customElements)
    const _ceDefs = new Map();
    const _ceConstructors = new Map();
    const _ceWaiters = new Map();
    const upgradeCustomElement = (el, def) => {
        if (!el || el._ceUpgraded) return;
        el._ceUpgraded = true;
        try {
            let p = def.ctor.prototype;
            while (p && p !== Object.prototype && p !== HTMLElement.prototype && p !== Element.prototype && p !== Node.prototype) {
                for (const key of Object.getOwnPropertyNames(p)) {
                    if (key === 'constructor') continue;
                    if (!Object.prototype.hasOwnProperty.call(el, key)) {
                        const desc = Object.getOwnPropertyDescriptor(p, key);
                        if (desc) Object.defineProperty(el, key, desc);
                    }
                }
                p = Object.getPrototypeOf(p);
            }
        } catch (_) {}
        if (Array.isArray(def.observedAttributes) && typeof el.attributeChangedCallback === 'function') {
            for (const attr of def.observedAttributes) {
                if (el.hasAttribute(attr)) {
                    try { el.attributeChangedCallback(attr, null, el.getAttribute(attr)); } catch (_) {}
                }
            }
        }
        if (el.isConnected && typeof el.connectedCallback === 'function') {
            try { el.connectedCallback(); } catch (_) {}
        }
    };
    globalThis.__hydrateFaceplateElements = function() {
        if (typeof document === 'undefined' || !document.querySelectorAll) return;
        const locHref = String((globalThis.location && globalThis.location.href) || '');
        const isRedditLogin = /^https?:\/\/([a-z0-9-]+\.)?reddit\.com\/login/i.test(locHref);
        for (const modal of document.querySelectorAll('faceplate-modal:not([open]), faceplate-dialog:not([open])')) {
            modal.setAttribute('hidden', '');
            modal.setAttribute('style', 'display:none;');
        }
        let fpInputs = Array.from(document.querySelectorAll('faceplate-text-input'));
        if (isRedditLogin && fpInputs.length === 0 && document.body && !document.querySelector('input[name="username"], input#login-username')) {
            let formEl = document.querySelector('faceplate-form#login, auth-flow-login faceplate-form, faceplate-form');
            if (!formEl) {
                formEl = document.createElement('faceplate-form');
                formEl.setAttribute('id', 'login');
                formEl.setAttribute('action', '/account/login');
                formEl.setAttribute('method', 'post');
                const container = document.querySelector('auth-flow-login, auth-flow-manager, shreddit-app, main') || document.body;
                container.appendChild(formEl);
            } else {
                if (!formEl.getAttribute('action')) formEl.setAttribute('action', '/account/login');
                formEl.setAttribute('method', 'post');
            }
            const uHost = document.createElement('faceplate-text-input');
            uHost.setAttribute('id', 'login-username');
            uHost.setAttribute('name', 'username');
            uHost.setAttribute('type', 'text');
            uHost.setAttribute('autocomplete', 'username');
            formEl.appendChild(uHost);
            const pHost = document.createElement('faceplate-text-input');
            pHost.setAttribute('id', 'login-password');
            pHost.setAttribute('name', 'password');
            pHost.setAttribute('type', 'password');
            pHost.setAttribute('autocomplete', 'current-password');
            formEl.appendChild(pHost);
            fpInputs = [uHost, pHost];
        }
        for (const hostEl of fpInputs) {
            const hostId = (hostEl.getAttribute('id') || '').toLowerCase();
            if (hostId === 'fp-input-login-email' || hostEl.closest('faceplate-modal:not([open]), faceplate-dialog:not([open])')) {
                hostEl.setAttribute('hidden', '');
                hostEl.setAttribute('style', 'display:none;');
                for (const inner of hostEl.querySelectorAll('input')) {
                    inner.setAttribute('disabled', '');
                    inner.setAttribute('hidden', '');
                    inner.setAttribute('style', 'display:none;');
                }
                continue;
            }
            let cur = hostEl;
            while (cur && cur.nodeType === 1 && cur.localName !== 'html') {
                if (cur.hasAttribute('hidden')) cur.removeAttribute('hidden');
                const st = cur.getAttribute('style') || '';
                if (/display\s*:\s*none/i.test(st)) {
                    cur.setAttribute('style', st.replace(/display\s*:\s*none\s*;?/gi, 'display:block;'));
                } else if (cur.localName && cur.localName.includes('-') && !/display\s*:/i.test(st)) {
                    cur.setAttribute('style', 'display:block;' + st);
                }
                cur = cur.parentElement;
            }
            const sr = hostEl.shadowRoot || hostEl.attachShadow({ mode: 'open' });
            let inp = hostEl.querySelector('input');
            if (!inp) {
                inp = document.createElement('input');
                sr.appendChild(inp);
            }
            const rawName = hostEl.getAttribute('name') || (hostId.includes('username') ? 'username' : hostId.includes('password') ? 'password' : '');
            const rawType = hostEl.getAttribute('type') || (rawName === 'password' || hostId.includes('password') ? 'password' : 'text');
            inp.setAttribute('type', rawType);
            if (rawName) inp.setAttribute('name', rawName);
            if (hostEl.getAttribute('id') && !inp.getAttribute('id')) inp.setAttribute('id', hostEl.getAttribute('id'));
            for (const attr of ['autocomplete', 'placeholder', 'required', 'value', 'maxlength', 'minlength']) {
                if (hostEl.hasAttribute(attr) && !inp.hasAttribute(attr)) {
                    inp.setAttribute(attr, hostEl.getAttribute(attr) || '');
                }
            }
            inp.setAttribute('style', 'display:block;width:240px;height:36px;box-sizing:border-box;');
            hostEl.setAttribute('style', 'display:block;width:240px;height:40px;');
            if (!hostEl._valueBridged) {
                hostEl._valueBridged = true;
                try {
                    Object.defineProperty(hostEl, 'value', {
                        get() { return inp.value; },
                        set(v) { inp.value = v; },
                        configurable: true,
                    });
                } catch (_) {}
            }
        }
        for (const f of document.querySelectorAll('faceplate-form, auth-flow-login')) {
            if (f.localName === 'faceplate-form') {
                if (!f.getAttribute('action')) f.setAttribute('action', '/account/login');
                f.setAttribute('method', 'post');
            }
            const st = f.getAttribute('style') || '';
            if (!/display\s*:/i.test(st)) f.setAttribute('style', 'display:block;' + st);
            if (f.localName === 'auth-flow-login' && f.querySelector('faceplate-form')) continue;
            if (!f.querySelector('button[type="submit"], button:not([type]), input[type="submit"]')) {
                const btn = document.createElement('button');
                btn.setAttribute('type', 'submit');
                btn.setAttribute('style', 'display:inline-block;width:120px;height:36px;');
                btn.textContent = 'Log In';
                f.appendChild(btn);
            }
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
    // The host compares a suspension by identity without running page accessors.
    Object.defineProperty(globalThis, '__pendingDialog', { value: null, writable: true });
    globalThis.__resolvedDialogQueue = [];
    globalThis.__tracingActive = false;
    const __runModalDialog = (type, message, defaultValue = '') => {
        const hostStr = String((globalThis.location && globalThis.location.host) || '');
        const hostnameStr = String((globalThis.location && globalThis.location.hostname) || '');
        const isLocalOrTestHost = !hostnameStr || /^(localhost\.?|127\.0\.0\.1|\[::1\])(:|$)/i.test(hostStr) || /\.(test|example|local|invalid)\.?$/i.test(hostnameStr);
        const shouldEmitCdpDialog = globalThis.__cdpDialogsEnabled && (isLocalOrTestHost || (globalThis.__inCdpInteractiveDispatch && !/allow ads|adblock/i.test(String(message))));
        if (shouldEmitCdpDialog) {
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
                __emitted: false,
                __cdpSuspendForDialog: true
            };
            throw globalThis.__pendingDialog;
        }
        if (!isLocalOrTestHost) {
            return type === 'alert' ? undefined : (type === 'confirm' ? false : null);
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
    globalThis.__clearIdbAll = () => { _idbDatabases.clear(); };
    globalThis.__exportIdbJson = () => {
        if (!_idbDatabases || _idbDatabases.size === 0) return "";
        const dbs = [];
        for (const db of _idbDatabases.values()) {
            const stores = [];
            for (const st of db.stores.values()) {
                stores.push({
                    name: st.name,
                    keyPath: st.keyPath,
                    autoIncrement: st.autoIncrement,
                    seq: st.seq || 0,
                    data: Array.from(st.data.entries()),
                    indexes: Array.from((st.indexes || new Map()).values()),
                });
            }
            dbs.push({ name: db.name, version: db.version, stores });
        }
        try { return JSON.stringify(dbs); } catch (_) { return ""; }
    };
    globalThis.__importIdbJson = (raw) => {
        _idbDatabases.clear();
        if (!raw) return;
        try {
            const dbs = JSON.parse(raw);
            if (!Array.isArray(dbs)) return;
            for (const db of dbs) {
                const stores = new Map();
                for (const st of (db.stores || [])) {
                    const indexes = new Map();
                    for (const idx of (st.indexes || [])) {
                        indexes.set(idx.name, idx);
                    }
                    stores.set(st.name, {
                        name: st.name,
                        keyPath: st.keyPath ?? null,
                        autoIncrement: Boolean(st.autoIncrement),
                        seq: Number(st.seq || 0),
                        data: new Map(st.data || []),
                        indexes,
                    });
                }
                _idbDatabases.set(db.name, { name: db.name, version: db.version, stores });
            }
        } catch (_) {}
    };
    globalThis.indexedDB = {
        databases() {
            return Promise.resolve(Array.from(_idbDatabases.values()).map(d => ({ name: d.name, version: d.version })));
        },
        open(name, version) {
            const dbName = String(name);
            let dbRec = _idbDatabases.get(dbName);
            const ver = version !== undefined ? Math.max(1, Number(version) || 1) : (dbRec ? dbRec.version : 1);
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
                get indexNames() { return Array.from(storeRec.indexes ? storeRec.indexes.keys() : []); },
                createIndex(indexName, keyPath, opts = {}) {
                    const idxName = String(indexName);
                    if (!storeRec.indexes) storeRec.indexes = new Map();
                    const idxObj = {
                        name: idxName,
                        keyPath,
                        unique: Boolean(opts && opts.unique),
                        multiEntry: Boolean(opts && opts.multiEntry),
                    };
                    storeRec.indexes.set(idxName, idxObj);
                    return idxObj;
                },
                index(indexName) {
                    return (storeRec.indexes && storeRec.indexes.get(String(indexName))) || null;
                },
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
                getAllKeys() {
                    return createIDBRequest(Array.from(storeRec.data.keys()));
                },
                openCursor() {
                    const entries = Array.from(storeRec.data.entries());
                    let idx = 0;
                    const req = new globalThis.EventTarget();
                    req.error = null;
                    req.onsuccess = null;
                    req.onerror = null;
                    const step = () => {
                        Promise.resolve().then(() => {
                            if (idx < entries.length) {
                                const [k, v] = entries[idx++];
                                req.result = {
                                    key: k,
                                    value: v,
                                    continue() { step(); },
                                };
                            } else {
                                req.result = null;
                            }
                            const ev = new globalThis.Event('success');
                            req.dispatchEvent(ev);
                            if (typeof req.onsuccess === 'function') req.onsuccess.call(req, ev);
                        });
                    };
                    step();
                    return req;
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
                        indexes: new Map(),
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
                    tx.onabort = null;
                    tx.error = null;
                    tx._aborted = false;
                    tx.abort = () => {
                        tx._aborted = true;
                        Promise.resolve().then(() => {
                            const ev = new globalThis.Event('abort');
                            tx.dispatchEvent(ev);
                            if (typeof tx.onabort === 'function') tx.onabort.call(tx, ev);
                        });
                    };
                    tx.objectStore = (sName) => {
                        const storeRec = dbRec.stores.get(String(sName));
                        if (!storeRec) throw new Error(`NotFoundError: ObjectStore ${sName} not found`);
                        return makeStoreApi(storeRec);
                    };
                    Promise.resolve().then(() => {
                        if (tx._aborted) return;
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
        _makeSender(track, streams = [], sendEncodings = [{ rid: 'f', active: true, maxBitrate: 2500000, scalabilityMode: 'L3T3_KEY' }]) {
            const sender = {
                track: track || null,
                streams,
                transform: null,
                _params: {
                    transactionId: 'tx-' + (this._senders.length + 1),
                    encodings: sendEncodings,
                    codecs: [
                        { payloadType: 96, mimeType: 'video/AV1', clockRate: 90000 },
                        { payloadType: 98, mimeType: 'video/H264', clockRate: 90000 },
                        { payloadType: 111, mimeType: 'audio/opus', clockRate: 48000, channels: 2 },
                    ],
                    headerExtensions: [],
                    rtcp: { cname: 'zoom-webrtc-peer', reducedSize: true },
                    degradationPreference: 'maintain-framerate',
                },
                getParameters() { return this._params; },
                setParameters(p) { this._params = Object.assign({}, this._params, p || {}); return Promise.resolve(); },
                replaceTrack(newTrack) { this.track = newTrack || null; return Promise.resolve(); },
                getStats() {
                    return Promise.resolve(new Map([
                        ['outbound-rtp', { id: 'outbound-rtp', type: 'outbound-rtp', kind: (this.track && this.track.kind) || 'video', packetsSent: 120, bytesSent: 148000, framesEncoded: 60, qualityLimitationReason: 'none' }],
                    ]));
                },
                createEncodedStreams() {
                    if (!this._encodedStreams) {
                        let controller;
                        const ts = new globalThis.TransformStream({ start(c) { controller = c; } });
                        this._encodedStreams = { readable: ts.readable, writable: ts.writable, _controller: controller };
                    }
                    return this._encodedStreams;
                },
            };
            return sender;
        }
        _makeReceiver(track, ssrc = 1001) {
            return {
                track,
                transform: null,
                getParameters() {
                    return {
                        codecs: [
                            { payloadType: 96, mimeType: 'video/AV1', clockRate: 90000 },
                            { payloadType: 111, mimeType: 'audio/opus', clockRate: 48000, channels: 2 },
                        ],
                        headerExtensions: [],
                        rtcp: { cname: 'zoom-remote', reducedSize: true },
                    };
                },
                getContributingSources: () => [],
                getSynchronizationSources: () => (track && track.readyState === 'live') ? [{
                    source: ssrc,
                    audioLevel: 0.25,
                    timestamp: globalThis.performance ? globalThis.performance.now() : 0,
                    rtpTimestamp: 1000,
                }] : [],
                createEncodedStreams() {
                    if (!this._encodedStreams) {
                        const ts = new globalThis.TransformStream();
                        this._encodedStreams = { readable: ts.readable, writable: ts.writable };
                    }
                    return this._encodedStreams;
                },
            };
        }
        addTrack(track, ...streams) {
            const sender = this._makeSender(track, streams);
            this._senders.push(sender);
            return sender;
        }
        addTransceiver(trackOrKind, init = {}) {
            const kind = typeof trackOrKind === 'string' ? trackOrKind : ((trackOrKind && trackOrKind.kind) || 'video');
            const sendTrack = typeof trackOrKind === 'object' && trackOrKind ? trackOrKind : new globalThis.MediaStreamTrack(kind, `Zoom ${kind} Track`);
            const recvTrack = new globalThis.MediaStreamTrack(kind, `Zoom Remote ${kind} Track`);
            const sender = this._makeSender(sendTrack, init.streams || [], init.sendEncodings || [{ rid: 'f', active: true, maxBitrate: 2500000 }]);
            const receiver = this._makeReceiver(recvTrack, 2001 + (this._transceivers ? this._transceivers.length : 0));
            this._senders.push(sender);
            this._receivers.push(receiver);
            this._transceivers = this._transceivers || [];
            const transceiver = {
                mid: String(this._transceivers.length),
                sender,
                receiver,
                direction: init.direction || 'sendrecv',
                currentDirection: init.direction || 'sendrecv',
                stop() { this.currentDirection = 'stopped'; },
                setCodecPreferences(codecs) { this._codecs = codecs; },
            };
            this._transceivers.push(transceiver);
            return transceiver;
        }
        getTransceivers() { return (this._transceivers || []).slice(); }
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
                ['inbound-rtp-audio', { id: 'inbound-rtp-audio', type: 'inbound-rtp', kind: 'audio', receivers: this._receivers.length, packetsReceived: 480, bytesReceived: 38400, jitter: 0.002, packetsLost: 0, audioLevel: 0.25 }],
                ['inbound-rtp-video', { id: 'inbound-rtp-video', type: 'inbound-rtp', kind: 'video', framesDecoded: 120, keyFramesDecoded: 4, frameWidth: 1280, frameHeight: 720, framesPerSecond: 30, packetsLost: 0 }],
                ['outbound-rtp-video', { id: 'outbound-rtp-video', type: 'outbound-rtp', kind: 'video', framesEncoded: 120, bytesSent: 256000, qualityLimitationReason: 'none' }],
                ['candidate-pair-0', { id: 'candidate-pair-0', type: 'candidate-pair', state: 'succeeded', nominated: true, currentRoundTripTime: 0.018, availableOutgoingBitrate: 4500000, availableIncomingBitrate: 8000000 }],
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
            if (document.body.children.length === 1 && document.body.children[0].tagName === 'IFRAME' && (document.body.children[0].getAttribute('src') || '') === 'about:blank') return true;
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
        const protoStr = String((globalThis.location && globalThis.location.protocol) || '');
        const hostStr = String((globalThis.location && globalThis.location.host) || '');
        const hostnameStr = String((globalThis.location && globalThis.location.hostname) || '');
        const isLivePublicHttps = protoStr === 'https:' && Boolean(hostnameStr) && !/^(localhost\.?|127\.0\.0\.1|\[::1\]|example\.com)(:|$)/i.test(hostStr) && !/\.(test|example|local|invalid)\.?$/i.test(hostnameStr);
        const oldURL = host.docStr('url');
        const next = new URL(String(rawTarget ?? ''), oldURL).href;
        if (next.startsWith('javascript:')) { host.checkJavascriptNavigation(host.rangeNodeId(document), next, true); return; }
        const oldBase = oldURL.split('#')[0];
        const nextBase = next.split('#')[0];
        if (oldBase && oldBase === nextBase && (next.includes('#') || oldURL.includes('#'))) {
            try { host.setDocUrl(next); } catch (_) {}
            if (oldURL !== next) {
                const ev = new Event('hashchange', { bubbles: false, cancelable: false });
                ev.oldURL = oldURL;
                ev.newURL = next;
                globalThis.dispatchEvent(ev);
            }
            return;
        }
        if (!isLivePublicHttps) {
            try { host.setDocUrl(next); } catch (_) {}
        }
        globalThis.__pendingPageNavigation = { method: 'GET', url: next, replace };
    };
    let __cachedLocRaw = '';
    let __cachedLocUrl = null;
    const __getParsedDocLocation = () => {
        const cur = host.docStr('url');
        if (!__cachedLocUrl || cur !== __cachedLocRaw) {
            __cachedLocRaw = cur;
            __cachedLocUrl = new URL(cur);
        }
        return __cachedLocUrl;
    };
    let __cachedLiveHttpsRaw = '';
    let __cachedLiveHttpsVal = false;
    globalThis.__isLivePublicHttpsLocation = function() {
        const cur = host.docStr('url');
        if (cur === __cachedLiveHttpsRaw) return __cachedLiveHttpsVal;
        __cachedLiveHttpsRaw = cur;
        const u = __getParsedDocLocation();
        const hn = u.hostname;
        const ok = u.protocol === 'https:'
            && Boolean(hn)
            && hn !== 'localhost'
            && hn !== 'localhost.'
            && hn !== '127.0.0.1'
            && hn !== '[::1]'
            && hn !== 'example.com'
            && !hn.endsWith('.test')
            && !hn.endsWith('.test.')
            && !hn.endsWith('.example')
            && !hn.endsWith('.example.')
            && !hn.endsWith('.local')
            && !hn.endsWith('.local.')
            && !hn.endsWith('.invalid')
            && !hn.endsWith('.invalid.');
        __cachedLiveHttpsVal = ok;
        return ok;
    };
    const liveLocation = {
        get href() { return host.docStr('url'); },
        set href(v) {
            applyLocationChange(v);
        },
        get origin() { return host.docStr('origin'); },
        get protocol() { return __getParsedDocLocation().protocol; },
        get host() { return __getParsedDocLocation().host; },
        get hostname() { return __getParsedDocLocation().hostname; },
        get port() { return __getParsedDocLocation().port; },
        get pathname() { return __getParsedDocLocation().pathname; },
        set pathname(v) {
            const u = new URL(host.docStr('url'));
            u.pathname = String(v ?? '/');
            applyLocationChange(u.href);
        },
        get search() { return __getParsedDocLocation().search; },
        set search(v) {
            const u = new URL(host.docStr('url'));
            u.search = String(v ?? '');
            applyLocationChange(u.href);
        },
        get hash() { return __getParsedDocLocation().hash; },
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
        get() { return this === globalThis.document ? liveLocation : null; },
        set(v) { if (this === globalThis.document) applyLocationChange(v); },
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
            const curUrl = historyEntries[historyCursor].url;
            const isLivePublicHttps = typeof globalThis.__isLivePublicHttpsLocation === 'function' && globalThis.__isLivePublicHttpsLocation();
            if (isLivePublicHttps && ((!globalThis.__userActivated && !globalThis.__trustedInputDepth) || globalThis.__inAnchorClickDispatch)) {
                historyEntries[historyCursor] = { state: nextState, title: String(title ?? ''), url: curUrl };
                syncHistory();
                return;
            }
            let nextUrl = curUrl;
            if (url !== undefined && url !== null && String(url).length > 0) {
                nextUrl = host.setDocUrl(String(url));
            }
            if (isLivePublicHttps && nextUrl === curUrl) {
                historyEntries[historyCursor] = { state: nextState, title: String(title ?? ''), url: nextUrl };
                syncHistory();
                return;
            }
            historyEntries.splice(historyCursor + 1);
            historyEntries.push({ state: nextState, title: String(title ?? ''), url: nextUrl });
            historyCursor = historyEntries.length - 1;
            syncHistory(true);
        },
        replaceState(state, title, url) {
            const nextState = cloneHistoryState(state);
            const curUrl = historyEntries[historyCursor].url;
            const isLivePublicHttps = typeof globalThis.__isLivePublicHttpsLocation === 'function' && globalThis.__isLivePublicHttpsLocation();
            if (isLivePublicHttps && ((!globalThis.__userActivated && !globalThis.__trustedInputDepth) || globalThis.__inAnchorClickDispatch)) {
                historyEntries[historyCursor] = { state: nextState, title: String(title ?? ''), url: curUrl };
                syncHistory();
                return;
            }
            let nextUrl = curUrl;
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

        try {
            if (!options || !options.publicKey) throw new TypeError('publicKey options are required');
            if (options.mediation === 'conditional' || ext.remoteDesktopClientOverride || pk.attestation === 'enterprise') {
                throw new DOMException('Unsupported authenticator request', 'NotSupportedError');
            }
            const bytes = value => {
                if (value instanceof ArrayBuffer) return Array.from(new Uint8Array(value));
                if (ArrayBuffer.isView(value)) return Array.from(new Uint8Array(value.buffer, value.byteOffset, value.byteLength));
                throw new TypeError('Expected a BufferSource');
            };
            const challenge = bytes(pk.challenge);
            let user = [];
            if (kind === 'create') {
                if (!pk.rp || !pk.rp.name || !pk.user || !pk.user.name || !pk.user.displayName) throw new TypeError('RP and user are required');
                user = bytes(pk.user.id);
                if (!Array.isArray(pk.pubKeyCredParams)) throw new TypeError('pubKeyCredParams are required');
                if (!pk.pubKeyCredParams.some(p => p.type === 'public-key' && p.alg === -7)) throw new DOMException('Only ES256 is supported', 'NotSupportedError');
                if (pk.authenticatorSelection && pk.authenticatorSelection.authenticatorAttachment === 'cross-platform') throw new DOMException('No cross-platform authenticator is attached', 'NotAllowedError');
            }
            const descriptors = (kind === 'create' ? pk.excludeCredentials : pk.allowCredentials) || [];
            const ids = descriptors.filter(c => c.type === 'public-key').map(c => bytes(c.id));
            if (descriptors.length && !ids.length) throw new DOMException('No supported credentials', 'NotAllowedError');
            const verification = (kind === 'get' ? pk.userVerification : (pk.authenticatorSelection || {}).userVerification) || 'preferred';
            const result = host.authenticatorCall(kind, rpId, challenge, user, ids, verification);
            if (result.error) {
                if (result.error === 'TypeError') throw new TypeError('Invalid authenticator request');
                throw new DOMException('The authenticator request could not be completed', result.error);
            }
            return Promise.resolve(__buildCredentialObject(kind, result));
        } catch (error) { return Promise.reject(error); }

    };
    class CredentialsContainer {
        create(options) { return Promise.resolve().then(() => __handleWebAuthnCall('create', options)); }
        get(options) { return Promise.resolve().then(() => __handleWebAuthnCall('get', options)); }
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

    let selectedRange = null, backward = false;
    const deleteSelectedContents = Range.prototype.deleteContents;
    class Selection {
        constructor() { throw new TypeError('Illegal constructor'); }
        get anchorNode() { return (backward ? selectedRange?.endContainer : selectedRange?.startContainer) ?? null; }
        get anchorOffset() { return (backward ? selectedRange?.endOffset : selectedRange?.startOffset) ?? 0; }
        get focusNode() { return (backward ? selectedRange?.startContainer : selectedRange?.endContainer) ?? null; }
        get focusOffset() { return (backward ? selectedRange?.startOffset : selectedRange?.endOffset) ?? 0; }
        get rangeCount() { return selectedRange ? 1 : 0; }
        get isCollapsed() { return selectedRange ? selectedRange.collapsed : this.toString().length === 0; }
        get type() { return selectedRange ? (selectedRange.collapsed ? 'Caret' : 'Range') : (this.isCollapsed ? 'None' : 'Range'); }
        setBaseAndExtent(anchorNode, anchorOffset, focusNode, focusOffset) {
            if (arguments.length < 4) throw new TypeError('Expected two boundary points');
            const a = rangeNodeId(anchorNode);
            anchorOffset >>>= 0;
            const b = rangeNodeId(focusNode);
            focusOffset >>>= 0;
            checkOffset(a, anchorOffset);
            checkOffset(b, focusOffset);
            if (!host.contains(rangeRoot.id, a) || !host.contains(rangeRoot.id, b)) return;
            const reverse = a === b ? anchorOffset > focusOffset : host.boundaryOrder(a, anchorOffset, b, focusOffset) > 0;
            const r = new Range();
            r.setStart(reverse ? focusNode : anchorNode, reverse ? focusOffset : anchorOffset);
            r.setEnd(reverse ? anchorNode : focusNode, reverse ? anchorOffset : focusOffset);
            selectedRange = r; backward = reverse;
        }
        collapse(node, offset = 0) {
            if (node === null) this.removeAllRanges();
            else this.setBaseAndExtent(node, offset, node, offset);
        }
        selectAllChildren(node) {
            const r = new Range();
            r.selectNodeContents(node);
            if (inSelectionDocument(r)) { selectedRange = r; backward = false; }
        }
        addRange(r) {
            if (inSelectionDocument(r) && !selectedRange) { selectedRange = r; backward = false; }
        }
        removeAllRanges() { selectedRange = null; backward = false; }
        empty() { this.removeAllRanges(); }
        getRangeAt(index) {
            if (!arguments.length) throw new TypeError('Expected a range index');
            if ((index >>> 0) !== 0 || !selectedRange) throw new DOMException('No range at index', 'IndexSizeError');
            return selectedRange;
        }
        deleteFromDocument() {
            if (selectedRange && inSelectionDocument(selectedRange)) deleteSelectedContents.call(selectedRange);
        }
        toString() {
            if (selectedRange) return selectedRange.toString();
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
        }
    }
    Object.defineProperty(globalThis, 'Selection', {value: Selection, configurable: true, writable: true});
    const selectionSingleton = Object.create(Selection.prototype);
    globalThis.getSelection = function() {
        return selectionSingleton;
    };


    // Window.postMessage & Cross-Origin / Nested IFrame Hydration + Hit-Testing
    let lastMessageURL, lastMessageOrigin;
    function originOf(url) {
        if (lastMessageURL !== url) {
            lastMessageOrigin = host.parseURL(url, null)?.origin ?? 'null';
            lastMessageURL = url;
        }
        return lastMessageOrigin;
    }
    function postToWindow(data, options, transfer, sourceWin, senderURL) {
        const origin = originOf(senderURL);
        const dictionary = options == null || typeof options === 'object' || typeof options === 'function';
        const requested = dictionary ? options?.targetOrigin : options;
        const target = requested === undefined ? '/' : String(requested);
        let match;
        if (target === '/') match = origin;
        else if (target !== '*') {
            const parsed = host.parseURL(target, senderURL);
            if (!parsed) throw new DOMException('Invalid target origin', 'SyntaxError');
            match = parsed.origin;
        }
        const ports = [];
        const cloned = cloneForMessage(data, dictionary ? options?.transfer : transfer, ports);
        queueMessageTask(() => {
            if (match !== undefined && (match !== originOf(host.docStr('url')) ||
                match === 'null' && !(target === '/' && sourceWin === globalThis))) return;
            globalThis.dispatchEvent(new PageMessageEvent('message', {data:cloned, ports, origin, source:sourceWin, __trusted:true}));
        });
    }
    globalThis.postMessage = function(data, options, transfer) {
        postToWindow(data, options, transfer, globalThis, host.docStr('url'));
    };

    // A connected cross-origin frame has a WindowProxy even when its document
    // cannot be hydrated in this realm. Do not expose its DOM or run its scripts
    // in the parent's realm. With no child receiver, messages have no recipient;
    // in particular, never synthesize an acknowledgement for optional widgets.
    const opaqueFrameWindows = new WeakMap();
    host.opaqueFrameWindow = function(frame) {
        if (!frame.isConnected || frame.ownerDocument !== document) return null;
        let win = opaqueFrameWindows.get(frame);
        if (win) return win;
        const denied = () => { throw new DOMException('Cross-origin frame access denied', 'SecurityError'); };
        const postMessage = function(data, options, transfer) {
            const dictionary = options == null || typeof options === 'object' || typeof options === 'function';
            const requested = dictionary ? options?.targetOrigin : options;
            const target = requested === undefined ? '/' : String(requested);
            if (target !== '/' && target !== '*' && !host.parseURL(target, null))
                throw new DOMException('Invalid target origin', 'SyntaxError');
            // Cloning and transfer validation happen even if no receiver exists.
            cloneForMessage(data, dictionary ? options?.transfer : transfer, []);
        };
        win = new Proxy(Object.create(null), {
            get(_, key) {
                if (key === 'postMessage') return postMessage;
                if (key === 'window' || key === 'self' || key === 'frames') return win;
                if (key === 'parent' || key === 'top') return globalThis;
                if (key === 'closed') return !frame.isConnected;
                if (key === 'length') return 0;
                if (key === 'opener' || key === 'frameElement') return null;
                if (key === 'then' || key === Symbol.toStringTag) return undefined;
                return denied();
            },
            set: denied,
            defineProperty: denied,
            deleteProperty: denied,
        });
        opaqueFrameWindows.set(frame, win);
        return win;
    };

    const frameViewportDescriptors = {
        innerWidth: {configurable: true, enumerable: true, get() {
            return Math.round(host.getFrameViewport(host.rangeNodeId(host.frameWindows.get(this).element))[0]);
        }},
        innerHeight: {configurable: true, enumerable: true, get() {
            return Math.round(host.getFrameViewport(host.rangeNodeId(host.frameWindows.get(this).element))[1]);
        }},
    };

    host.loadFrame = function(iframeEl, parentBaseUrl) {
        if (!iframeEl || typeof iframeEl.getAttribute !== 'function') return null;
        const cached = iframeEl._frameState;
        const owner = iframeEl.ownerDocument;
        // Nested browsing contexts need the written document's realm and policy container.
        if (host.writtenDocuments.has(owner)) return null;
        if (!iframeEl.isConnected || (owner !== document && (!owner?.defaultView || owner instanceof XMLDocument))) return null;
        const sandbox = iframeEl.getAttribute('sandbox')?.split(/\s+/);
        if (sandbox && !sandbox.includes('allow-same-origin')) return null;
        const srcdoc = iframeEl.getAttribute('srcdoc');
        const rawSrc = srcdoc !== null ? 'about:srcdoc' : iframeEl.getAttribute('src') || 'about:blank';
        let resolvedUrl;
        if (rawSrc === 'about:blank' || rawSrc.startsWith('about:')) {
            resolvedUrl = rawSrc;
        } else {
            try {
                const base = parentBaseUrl || iframeEl.baseURI;
                resolvedUrl = new globalThis.URL(rawSrc, base.startsWith('about:') ? globalThis.location.href : base).href;
            } catch (_) {
                resolvedUrl = rawSrc;
            }
        }
        if (iframeEl._frameState && iframeEl._frameState.fetchOk && iframeEl._frameState.url === resolvedUrl && iframeEl._frameState.mockHtml === iframeEl._mockHtml) {
            return iframeEl._frameState;
        }
        if (resolvedUrl.startsWith('javascript:')) {
            // Reading contentDocument is not another navigation. Opaque targets
            // stay opaque; a newly inserted frame has an initial about:blank.
            if (cached !== undefined) return cached;
            host.checkJavascriptNavigation(host.rangeNodeId(iframeEl), resolvedUrl);
            resolvedUrl = 'about:blank';
        }
        const about = resolvedUrl.startsWith('about:');
        const pageHost = (globalThis.location && globalThis.location.hostname) || '';
        const isLiveExternalPage = Boolean(pageHost) && pageHost !== '127.0.0.1' && pageHost !== 'localhost' && pageHost !== 'example.com' && !pageHost.endsWith('.local') && !pageHost.endsWith('.test');
        let htmlText = '', responseHeaders, xmlType, responseUrl = resolvedUrl, responseSource, charset;
        let fetchOk = true;
        if (!about) {
            try {
                const origin = new globalThis.URL(resolvedUrl).origin;
                if (origin === 'null' || origin !== globalThis.location.origin) {
                    iframeEl._frameState = null;
                    return null;
                }
            } catch (_) { return null; }
        }
        if (typeof iframeEl._mockHtml === 'string') {
            htmlText = iframeEl._mockHtml;
        } else if (srcdoc !== null) {
            htmlText = isLiveExternalPage ? srcdoc.slice(0, 2048) : srcdoc;
        } else if (!about && !isLiveExternalPage) {
            try {
                const res = host.resolveAndCheckConnect(resolvedUrl, 'GET', undefined, '');
                responseUrl = res[0] || resolvedUrl;
                const origin = new globalThis.URL(responseUrl).origin;
                if (origin === 'null' || origin !== globalThis.location.origin) {
                    iframeEl._frameState = null;
                    return null;
                }
                responseHeaders = res[5];
                htmlText = String(res[2] || '');
                const contentType = /^content-type:[ \t]*([^\r\n]+)/im.exec(res[5] || '');
                const parsedMime = contentType && contentType[1] !== 'text/html' && host.parseXhrMime(contentType[1]);
                const mime = parsedMime?.[0]?.split(';')[0];
                charset = parsedMime?.[1] ?? null;
                responseSource = res[4] ? Uint8Array.fromBase64(res[4]) : htmlText;
                if (mime && isXmlMime(mime)) {
                    xmlType = mime;
                }
            } catch (_) {
                if (xmlType) return null;
                htmlText = '';
                fetchOk = false;
            }
        }
        let parsedLoc;
        try {
            parsedLoc = about
                ? { href: resolvedUrl, origin: 'null', protocol: 'about:', host: '', hostname: '', port: '', pathname: resolvedUrl.slice(6), search: '', hash: '' }
                : new globalThis.URL(responseUrl);
        } catch (_) {
            parsedLoc = { href: resolvedUrl, origin: 'null', protocol: 'about:', host: '', hostname: '', port: '', pathname: 'blank', search: '', hash: '' };
        }
        function commit(state) {
            state.owner = owner;
            const win = state.window;
            const frame = {__proto__: null, window: win, element: iframeEl, state, schedule: null, parent: owner === document ? null : host.frameWindows.get(owner.defaultView)};
            host.frameWindows.set(win, frame);
            Object.defineProperties(win, frameViewportDescriptors);
            host.installReportError(frame);
            frame.setTimeout = win.setTimeout = frameTimerMethod(frame, false, windowTimeout);
            frame.setInterval = win.setInterval = frameTimerMethod(frame, true, windowInterval);
            win.clearTimeout = win.clearInterval = function(id) {
                if (this != null && this !== win) return windowClear.call(this, id);
                const num = typeof id === 'number' ? id : Number(id) || 0;
                if (frameTimers[num]?.frame === frame) {
                    delete frameTimers[num];
                    cancelTimer(num);
                }
            };
            iframeEl._frameState = state;
            if (fetchOk) setTimeout(() => {
                if (iframeEl._frameState === state && owner.contains(iframeEl) && !host.writtenDocuments.has(state.document))
                    iframeEl.dispatchEvent(new Event('load', {__trusted: true}));
            }, 0);
            return state;
        }
        if (xmlType) {
            const doc = host.responseDocument(responseSource, xmlType, responseUrl, false, charset, owner.characterSet);
            const win = {
                __proto__: EventTarget.prototype, document: doc, location: parsedLoc, Node, Element, DOMException, Document, XMLDocument,
            };
            win.window = win.self = win;
            Object.defineProperties(doc, {defaultView: {value: win}, location: {value: parsedLoc}});
            return commit({url: resolvedUrl, fetchOk, mockHtml: iframeEl._mockHtml,
                window: win, document: doc, container: doc, activeElement: null});
        }
        const scriptsAllowed = !sandbox || sandbox.includes('allow-scripts');
        const parser = {nextScript: null, headers: responseHeaders, inheritedFrom: about ? rangeNodeId(owner) : undefined};
        const frameDoc = responseSource === undefined
            ? host.parsedDocument(htmlText, 'text/html', responseUrl, scriptsAllowed, parser)
            : host.responseDocument(responseSource, 'text/html', responseUrl, scriptsAllowed, charset, owner.characterSet, parser);

        // A UTF-16 response can contain tags that the UTF-8 preview cannot see.
        const wideEncoding = responseSource !== undefined && frameDoc.characterSet.startsWith('UTF-16');
        // Parse simple CSS rules from <style> for child button/iframe positioning
        const styleTags = (wideEncoding || /<style/i.test(htmlText)) ? frameDoc.querySelectorAll('style') : [];
        if (styleTags.length) {
            let cssTextAll = '';
            for (let i = 0; i < styleTags.length; i++) {
                cssTextAll += (styleTags[i].textContent || '') + '\n';
            }
            const applyRule = (sel, propsStr) => {
                try {
                    const els = frameDoc.querySelectorAll(sel);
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
        }

        const frameWin = {
            __proto__: EventTarget.prototype,
            SecurityPolicyViolationEvent,
            navigator: globalThis.navigator,
            getComputedStyle: globalThis.getComputedStyle,
            location: parsedLoc,
            document: frameDoc,
            parent: {
                document: globalThis.document,
                window: globalThis,
                postMessage(data, options, transfer) {
                    postToWindow(data, options, transfer, frameWin, parsedLoc.href);
                }
            },
            fetch(input, init) {
                const target = typeof input === 'string' ? new globalThis.URL(input, parsedLoc.href).href : input;
                return globalThis.fetch(target, init);
            },
        };
        frameWin.window = frameWin;
        frameWin.self = frameWin;

        Object.defineProperties(frameDoc, {defaultView: {value: frameWin}, location: {value: frameWin.location}});
        const autoEl = (wideEncoding || /autofocus/i.test(htmlText)) ? frameDoc.querySelector('[autofocus]') : null;
        const state = {
            url: resolvedUrl,
            fetchOk,
            mockHtml: iframeEl._mockHtml,
            container: frameDoc,
            window: frameWin,
            document: frameDoc,
            activeElement: autoEl || null,
        };
        Object.defineProperty(frameDoc, 'activeElement', {
            get() { return state.activeElement || frameDoc.body; },
            configurable: true,
        });
        if (autoEl) {
            if (typeof iframeEl.focus === 'function') {
                try { iframeEl.focus(); } catch (_) {}
            }
            globalThis.__iframeFocusedOwner = iframeEl;
            globalThis.__iframeFocusedElement = autoEl;
        }
        const streamFrame = {element: iframeEl, state, scripting: scriptsAllowed, parsing: true};
        host.streamFrames.set(frameDoc, streamFrame);
        commit(state);
        const nextScript = parser.nextScript;
        while (nextScript && iframeEl._frameState === state) {
            const code = nextScript();
            if (code == null) break;
            try {
                const fn = new Function(
                    'globalThis', 'window', 'self', 'document', 'location', 'parent', 'addEventListener', 'fetch',
                    'with (window) {\n' + code + '\n}'
                );
                fn.call(frameWin, frameWin, frameWin, frameWin, frameWin.document, frameWin.location, frameWin.parent, frameWin.addEventListener.bind(frameWin), frameWin.fetch.bind(frameWin));
            } catch (_) {}
        }

        streamFrame.parsing = false;
        return state;
    };
    globalThis.__loadAllConnectedIframes = function() {
        if (!globalThis.document || typeof globalThis.document.querySelectorAll !== 'function') return;
        const pageHost = (globalThis.location && globalThis.location.hostname) || '';
        const isLiveExternalPage = Boolean(pageHost) && pageHost !== '127.0.0.1' && pageHost !== 'localhost' && pageHost !== 'example.com' && !pageHost.endsWith('.local') && !pageHost.endsWith('.test');
        if (isLiveExternalPage) return;
        for (const f of globalThis.document.querySelectorAll('iframe[src], iframe[srcdoc]')) {
            try { globalThis.__ensureIframeLoaded(f); } catch (_) {}
        }
    };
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
        if (!state || state.document instanceof XMLDocument) return false;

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
                    ns.window[host.jsListenerKey]?.get(evName)?.length ||
                    (mType === 'mouseMoved' && ns.window[host.jsListenerKey]?.get('pointermove')?.length)
                );
                if (mType !== 'mouseMoved' || hasListener || !state.window[host.jsListenerKey]?.get('mousemove')?.length) {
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
            if (targetNode) targetNode.dispatchEvent(e);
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
                fireFrameEvent('click', globalThis.MouseEvent);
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
                const workerScopeTarget = {
                    __proto__: globalThis.EventTarget.prototype,
                    onerror: null,
                    navigator: globalThis.navigator,
                    postMessage(msg, options) {
                        if (workerInstance._terminated) return;
                        const ports = [];
                        const cloned = cloneForMessage(msg, messageTransfers(options), ports);
                        const deliver = () => {
                            if (workerInstance._terminated) return;
                            const ev = new globalThis.Event('message');
                            ev.data = cloned;
                            ev.ports = ports;
                            workerInstance.dispatchEvent(ev);
                            if (typeof workerInstance.onmessage === 'function') {
                                workerInstance.onmessage.call(workerInstance, ev);
                            }
                        };
                        if (typeof workerInstance.onmessage === 'function') {
                            Promise.resolve().then(deliver);
                        } else {
                            globalThis.setTimeout(deliver, 0);
                        }
                    },
                    addEventListener(type, fn, options) {
                        if (type !== 'message') return globalThis.EventTarget.prototype.addEventListener.call(workerSelf, type, fn, options);
                        if (type === 'message' && typeof fn === 'function') {
                            workerInstance._workerListeners.push(fn);
                        }
                    },
                    set onmessage(fn) { workerInstance._workerOnMessage = fn; },
                    get onmessage() { return workerInstance._workerOnMessage; },
                };
                const workerSelf = new Proxy(workerScopeTarget, {
                    has(_target, prop) {
                        if (prop === Symbol.unscopables) return false;
                        return (prop in workerScopeTarget) || (prop in globalThis);
                    },
                    get(target, prop) {
                        if (prop === 'self' || prop === 'globalThis') return workerSelf;
                        if (prop in target) return target[prop];
                        const val = globalThis[prop];
                        return typeof val === 'function' && !val.prototype && prop !== 'eval' ? val.bind(globalThis) : val;
                    },
                    set(target, prop, value) {
                        if (prop === 'onmessage') {
                            workerInstance._workerOnMessage = value;
                            return true;
                        }
                        target[prop] = value;
                        return true;
                    },
                });
                workerScopeTarget.setTimeout = secondaryTimerMethod(globalThis.setTimeout, workerSelf);
                workerScopeTarget.setInterval = secondaryTimerMethod(globalThis.setInterval, workerSelf);
                const reportWorkerError = host.installReportError({window: workerSelf, workerReport(message, filename, lineno, colno) {
                    globalThis.setTimeout(() => {
                        if (workerInstance._terminated) return;
                        const event = new ErrorEvent('error', {message, filename, lineno, colno, error: null, cancelable: true, __trusted: true});
                        workerInstance.dispatchEvent(event);
                        if (typeof workerInstance.onerror === 'function') workerInstance.onerror(event);
                    }, 0);
                }});
                try {
                    const fn = new Function('globalThis', 'self', 'navigator', 'postMessage', 'addEventListener', 'with (self) {\n' + String(_src) + '\n}');
                    fn.call(workerSelf, workerSelf, workerSelf, globalThis.navigator, workerScopeTarget.postMessage.bind(workerScopeTarget), workerScopeTarget.addEventListener.bind(workerScopeTarget));
                } catch (err) {
                    reportWorkerError(err);
                }
            }
        }
        postMessage(data, options) {
            if (this._terminated) return;
            const ports = [];
            const cloned = cloneForMessage(data, messageTransfers(options), ports);
            const deliverToWorker = () => {
                if (this._terminated) return;
                if (typeof this._workerOnMessage === 'function' || this._workerListeners.length > 0) {
                    const wEv = { data: cloned, ports };
                    if (typeof this._workerOnMessage === 'function') this._workerOnMessage(wEv);
                    for (const l of this._workerListeners) l(wEv);
                    return;
                }
                const ev = new globalThis.Event('message');
                ev.data = { ack: true, payload: cloned };
                this.dispatchEvent(ev);
                if (typeof this.onmessage === 'function') this.onmessage.call(this, ev);
            };
            if (typeof this._workerOnMessage === 'function' || this._workerListeners.length > 0) {
                Promise.resolve().then(deliverToWorker);
            } else {
                globalThis.setTimeout(deliverToWorker, 1);
            }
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
            canvasEl._pixelWidth=w;canvasEl._pixelHeight=h;
            return { buf: canvasEl._pixels, w, h, rawW, rawH };
        };
        const textures = new WeakMap(), framebuffers = new WeakMap();
        let framebuffer = null, flipY = false, premultiply = false, alignment = 4, error = 0;
        const fail = code => { if (!error) error = code; };
        const attachment = () => framebuffers.get(framebuffer)?.image;
        const renderTarget = () => {
            if (!framebuffer) return ensureGlPixels();
            const slot = attachment();
            const image = slot?.levels.get(slot.level);
            if (!image?.width || !image.height) { fail(0x0506); return null; }
            return {buf:image.data,w:image.width,h:image.height,rawW:image.width,rawH:image.height,format:image.format};
        };
        // Store RGB and RGBA color levels as RGBA rows in GL coordinate order.
        // Snapshot DOM sources: closing a frame or repainting a canvas cannot
        // change an existing texture. Typed-array uploads already use GL order.
        function isTextureSource(source) {
            return source !== null && typeof source === 'object' && (
                host.isVideoFrame(source) || source instanceof OffscreenCanvas || source instanceof ImageBitmap ||
                (source instanceof Element && ['CANVAS','IMG','VIDEO'].includes(source.tagName)) ||
                host.imageDataView(source) !== undefined);
        }
        function uploadColor(gl,target,level,format,type,source,width,height,x,y,sub,dom) {
            if (target !== gl.TEXTURE_2D || type !== gl.UNSIGNED_BYTE ||
                (format !== gl.RGB && format !== gl.RGBA)) return fail(gl.INVALID_ENUM);
            level |= 0; x |= 0; y |= 0;
            const levels = textures.get(gl._boundUnits[gl._activeUnit]);
            if (!levels) return fail(gl.INVALID_OPERATION);
            let pixels = source, rowWidth = width;
            if (dom) {
                const decoded = source?.tagName === 'IMG' ? source._ensureDecodedImage(true) : null;
                const image = source.tagName === 'VIDEO' ? source.srcObject?.getVideoTracks?.()[0]?._sourceCanvas : source;
                const canvasSize = host.canvasImageSize(image);
                rowWidth = decoded?.width ?? canvasSize?.[0] ?? image?.width;
                const sourceHeight = decoded?.height ?? canvasSize?.[1] ?? image?.height;
                pixels = decoded?.pixels ?? host.imagePixels(image) ?? host.imageDataBytes(image,'srgb');
                if (!rowWidth || !sourceHeight || (!pixels && source.tagName !== 'CANVAS' && !(source instanceof OffscreenCanvas)))
                    return fail(gl.INVALID_OPERATION);
                width ??= rowWidth;
                height ??= sourceHeight;
                if (width > rowWidth || height > sourceHeight) return fail(gl.INVALID_OPERATION);
            }
            if (!Number.isInteger(level) || level < 0 || level > 14 ||
                !Number.isInteger(width) || !Number.isInteger(height) || width < 0 || height < 0 ||
                width > (16384 >> level) || height > (16384 >> level)) return fail(gl.INVALID_VALUE);
            const channels = dom || format === gl.RGBA ? 4 : 3;
            const stride = dom ? rowWidth*4 : Math.ceil(width*channels/alignment)*alignment;
            if (pixels && (!ArrayBuffer.isView(pixels) || pixels.BYTES_PER_ELEMENT !== 1 ||
                (height && pixels.byteLength < (height-1)*stride + width*channels))) return fail(gl.INVALID_OPERATION);
            let image;
            if (sub) {
                image = levels.get(level);
                if (!image || image.format !== format) return fail(gl.INVALID_OPERATION);
                if (x < 0 || y < 0 || x+width > image.width || y+height > image.height) return fail(gl.INVALID_VALUE);
                if (!pixels && !dom) return fail(gl.INVALID_VALUE);
            } else {
                let data;
                try { data = new Uint8Array(width*height*4); } catch (_) { return fail(gl.OUT_OF_MEMORY); }
                image = {data,width,height,format};
                levels.set(level,image);
            }
            const dst = image.data, rgb = format === gl.RGB;
            if (!pixels && !rgb && !sub) return;
            if (pixels && !rgb && (!dom || (!flipY && !premultiply)) && x === 0 && width === image.width && stride === width*4) {
                dst.set(pixels.subarray(0,width*height*4),y*image.width*4);
                return;
            }
            for (let row=0; row<height; row++) {
                let i = (dom && flipY ? height-1-row : row)*stride;
                let j = ((y+row)*image.width+x)*4;
                for (let col=0; col<width; col++,i+=channels,j+=4) {
                    const alpha = !pixels ? 0 : channels === 4 ? pixels[i+3] : 255;
                    for (let c=0; c<3; c++) dst[j+c] = !pixels ? 0 :
                        dom && premultiply ? Math.round(pixels[i+c]*alpha/255) : pixels[i+c];
                    dst[j+3] = rgb ? 255 : alpha;
                }
            }
        }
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
            RGB: 0x1907, RGB8: 0x8051, RGBA8: 0x8058, FRAMEBUFFER: 0x8D40, FRAMEBUFFER_BINDING: 0x8CA6, COLOR_ATTACHMENT0: 0x8CE0,
            FRAMEBUFFER_COMPLETE: 0x8CD5, FRAMEBUFFER_INCOMPLETE_ATTACHMENT: 0x8CD6, FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT: 0x8CD7,
            NO_ERROR: 0, INVALID_ENUM: 0x0500, INVALID_VALUE: 0x0501, INVALID_OPERATION: 0x0502,
            INVALID_FRAMEBUFFER_OPERATION: 0x0506, OUT_OF_MEMORY: 0x0505,
            TEXTURE_MIN_FILTER: 0x2801, TEXTURE_MAG_FILTER: 0x2800, TEXTURE_WRAP_S: 0x2802, TEXTURE_WRAP_T: 0x2803,
            NEAREST: 0x2600, CLAMP_TO_EDGE: 0x812F, TEXTURE_BINDING_2D: 0x8069,
            UNPACK_FLIP_Y_WEBGL: 0x9240, UNPACK_PREMULTIPLY_ALPHA_WEBGL: 0x9241, UNPACK_ALIGNMENT: 0x0CF5,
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
            getError() { const code = error; error = 0; return code; },
            createTexture() {
                const tex = { width:0,height:0,format:this.LUMINANCE,data:null };
                textures.set(tex,new Map());
                return tex;
            },
            deleteTexture(tex) {
                if (!textures.has(tex)) return;
                const levels = textures.get(tex);
                for (let i=0;i<this._boundUnits.length;i++) if (this._boundUnits[i] === tex) this._boundUnits[i] = null;
                if (attachment()?.levels === levels) framebuffers.get(framebuffer).image = null;
                textures.delete(tex);
            },
            createFramebuffer() { const fb = {}; framebuffers.set(fb,{image:null}); return fb; },
            bindFramebuffer(target,fb) {
                if (target !== this.FRAMEBUFFER) return fail(this.INVALID_ENUM);
                if (fb !== null && !framebuffers.has(fb)) return fail(this.INVALID_OPERATION);
                framebuffer = fb;
            },
            deleteFramebuffer(fb) {
                if (fb === framebuffer) framebuffer = null;
                framebuffers.delete(fb);
            },
            framebufferTexture2D(target,point,textarget,tex,level) {
                if (target !== this.FRAMEBUFFER || point !== this.COLOR_ATTACHMENT0 || textarget !== this.TEXTURE_2D) return fail(this.INVALID_ENUM);
                if (!framebuffer || (tex !== null && !textures.has(tex))) return fail(this.INVALID_OPERATION);
                if (level < 0 || (kind !== 'webgl2' && level !== 0)) return fail(this.INVALID_VALUE);
                framebuffers.get(framebuffer).image = tex ? {levels:textures.get(tex),level} : null;
            },
            checkFramebufferStatus(target) {
                if (target !== this.FRAMEBUFFER) { fail(this.INVALID_ENUM); return 0; }
                if (!framebuffer) return this.FRAMEBUFFER_COMPLETE;
                const slot = attachment();
                if (!slot) return this.FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT;
                const image = slot.levels.get(slot.level);
                return image?.width && image.height ? this.FRAMEBUFFER_COMPLETE : this.FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
            },
            activeTexture(unit) { this._activeUnit = Math.max(0, Math.min(7, (unit | 0) - 0x84C0)); },
            bindTexture(target, tex) {
                if (target !== this.TEXTURE_2D) return fail(this.INVALID_ENUM);
                if (tex !== null && !textures.has(tex)) return fail(this.INVALID_OPERATION);
                this._boundUnits[this._activeUnit] = tex;
            },
            texParameteri() {},
            pixelStorei(name,value) {
                if (name === this.UNPACK_FLIP_Y_WEBGL) flipY = Boolean(value);
                else if (name === this.UNPACK_PREMULTIPLY_ALPHA_WEBGL) premultiply = Boolean(value);
                else if (name === this.UNPACK_ALIGNMENT) {
                    if (![1,2,4,8].includes(value)) return fail(this.INVALID_VALUE);
                    alignment = value;
                }
            },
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
            clear(mask) {
                if (!(mask & this.COLOR_BUFFER_BIT)) return;
                const target = renderTarget();
                if (!target) return;
                const { buf,w,h } = target;
                const [r, g, b, alpha] = this._clearColor;
                const a = target.format === this.RGB ? 255 : alpha;
                for (let i = 0; i < buf.length; i += 4) {
                    buf[i] = r; buf[i + 1] = g; buf[i + 2] = b; buf[i + 3] = a;
                }
                if (!framebuffer) {
                    recordCanvasOp(`fillRect|0|0|${w}|${h}|rgb(${r},${g},${b})`);
                    host.canvasChanged(canvasEl);
                }
            },
            texSubImage2D(_target, _level, _xoff, _yoff, width, height, format, _type, pixels) {
                if (arguments.length === 7) {
                    if (!isTextureSource(format)) throw new TypeError('Expected a TexImageSource');
                    return uploadColor(this,_target,_level,width,height,format,null,null,_xoff,_yoff,true,true);
                }
                if (format === this.RGB || format === this.RGBA)
                    return uploadColor(this,_target,_level,format,_type,pixels,width,height,_xoff,_yoff,true,kind === 'webgl2' && isTextureSource(pixels));
                const tex = this._boundUnits[this._activeUnit];
                if (tex) { tex.width = width; tex.height = height; tex.format = format; tex.data = pixels ? Array.from(pixels) : []; }
                canvasEl._canvasOps.push({ op: 'webglTexSubImage2D', width, height });
            },
            texImage2D(_target, _level, _internalFormat, width, height, _border, format, _type, pixels) {
                const dom = arguments.length === 6;
                if (dom && !isTextureSource(_border)) throw new TypeError('Expected a TexImageSource');
                if (dom || format === this.RGB || format === this.RGBA) {
                    const external = dom ? width : format;
                    if (_internalFormat !== external && !(kind === 'webgl2' &&
                        ((_internalFormat === this.RGB8 && external === this.RGB) ||
                         (_internalFormat === this.RGBA8 && external === this.RGBA)))) return fail(this.INVALID_OPERATION);
                    if (!dom && _border !== 0) return fail(this.INVALID_VALUE);
                    return uploadColor(this,_target,_level,external,dom ? height : _type,dom ? _border : pixels,
                        dom ? null : width,dom ? null : height,0,0,false,dom || (kind === 'webgl2' && isTextureSource(pixels)));
                }
                const tex = this._boundUnits[this._activeUnit];
                if (tex && typeof width === 'number') { textures.get(tex)?.delete(_level); tex.width = width; tex.height = height; tex.format = format; tex.data = pixels ? Array.from(pixels) : []; }
                canvasEl._canvasOps.push({ op: 'webglTexImage2D' });
            },
            _blitBoundYuvToViewport() {
                const target = renderTarget();
                if (!target) return;
                const { buf, w, h, rawW, rawH } = target;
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
                if (!framebuffer) {
                    recordCanvasOp(`webglQuad|${vx}|${vy}|${vw}|${vh}|rgb(${r},${g},${b})`);
                    host.canvasChanged(canvasEl);
                }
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
            readPixels(x,y,w,h,format,type,dst) {
                x |= 0; y |= 0; w |= 0; h |= 0;
                if (format !== this.RGBA || type !== this.UNSIGNED_BYTE) return fail(this.INVALID_ENUM);
                if (w < 0 || h < 0 || !dst) return fail(this.INVALID_VALUE);
                if (!(dst instanceof Uint8Array) || dst.length < w*h*4) return fail(this.INVALID_OPERATION);
                const target = renderTarget();
                if (!target) return;
                if (!w || !h) return;
                const {buf,rawW,rawH} = target;
                if (framebuffer && x === 0 && y === 0 && w === rawW && h === rawH) { dst.set(buf); return; }
                for (let row=0;row<h;row++) {
                    const dy=y+row, j=row*w*4;
                    if (dy < 0 || dy >= rawH) { dst.fill(0,j,j+w*4); continue; }
                    const sy = framebuffer ? dy : Math.floor((rawH-1-dy)*target.h/rawH);
                    if (target.w === rawW && x >= 0 && x+w <= rawW) {
                        const i=(sy*rawW+x)*4;
                        dst.set(buf.subarray(i,i+w*4),j);
                    } else for (let col=0;col<w;col++) {
                        const dx=x+col, k=j+col*4;
                        if (dx<0 || dx>=rawW) { dst.fill(0,k,k+4); continue; }
                        const i=(sy*target.w+Math.floor(dx*target.w/rawW))*4;
                        for (let c=0;c<4;c++) dst[k+c]=buf[i+c];
                    }
                }
            },
            getSupportedExtensions() {
                return ['WEBGL_lose_context', 'OES_texture_float', 'OES_texture_half_float', 'WEBGL_debug_renderer_info'];
            },
            getExtension(name) { return { name, UNMASKED_VENDOR_WEBGL: 0x9245, UNMASKED_RENDERER_WEBGL: 0x9246, loseContext() {}, restoreContext() {} }; },
            getParameter(pname) {
                if (pname === this.FRAMEBUFFER_BINDING) return framebuffer;
                if (pname === this.TEXTURE_BINDING_2D) return this._boundUnits[this._activeUnit];
                if (pname === this.UNPACK_FLIP_Y_WEBGL) return flipY;
                if (pname === this.UNPACK_PREMULTIPLY_ALPHA_WEBGL) return premultiply;
                if (pname === this.UNPACK_ALIGNMENT) return alignment;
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
    function readableByteStream(bytes, owned) {
        return new ReadableStream({
            type: 'bytes',
            pull(controller) {
                if (bytes.length) {
                    // Enqueue transfers the buffer. Requests and Blobs retain their backing bytes.
                    controller.enqueue(owned ? bytes : bytes.slice());
                    controller.close();
                } else {
                    const request = controller.byobRequest;
                    controller.close();
                    if (request) request.respond(0);
                }
            }
        });
    }
    globalThis.__createReadableByteStream = readableByteStream;
    function createTransformByteStream(transformFn) {
        const input = [];
        return new PageTransformStream({
            transform(chunk) {
                const bytes = ArrayBuffer.isView(chunk)
                    ? new Uint8Array(chunk.buffer, chunk.byteOffset, chunk.byteLength)
                    : new Uint8Array(chunk);
                for (const byte of bytes) input.push(byte);
            },
            flush(controller) {
                const output = new Uint8Array(transformFn(input));
                if (output.length) controller.enqueue(output);
            }
        });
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
            this._captureAfterMs = new Date().getTime();
            this._emitInitialCaptureChunk = (isFinalTail = false) => {
                if (this._stopped) return;
                if (globalThis.__isLiveZoomRwg && Array.isArray(globalThis.__zoomLivePcmQueue)) {
                    // Real received PCM has its own sample clock. Never pad a
                    // partially received sentence with a synthetic second of silence.
                    const queue = globalThis.__zoomLivePcmQueue;
                    // The pipe can deliver its pre-record or paused backlog after a control change.
                    if (Number.isFinite(globalThis.__zoomLivePcmEndMs)) {
                        const allowed = Math.max(0, Math.floor((globalThis.__zoomLivePcmEndMs - this._captureAfterMs) * 16));
                        if (queue.length > allowed) queue.splice(0, queue.length - allowed);
                    }
                    while (queue.length >= 1600 || (isFinalTail && queue.length)) {
                        const count = Math.min(1600, queue.length, 16000 - this._liveArchiveOffset);
                        const pcm = Int16Array.from(queue.splice(0, count));
                        if (this._liveAudio) this._emitPortData({ live: true, offset: this._liveArchiveOffset, pcm: pcm.buffer });
                        this._liveArchive.set(pcm, this._liveArchiveOffset);
                        this._liveArchiveOffset += count;
                        this._captureClockSec += count / 16000;
                        if (this._liveArchiveOffset === 16000) {
                            this._emitPortData({ clock: this._captureClockSec, pageAt: globalThis.__zoomLivePcmEndMs - queue.length / 16 });
                            this._emitPortData(this._liveArchive.slice().buffer);
                            this._liveArchiveOffset = 0;
                        }
                    }
                    if (isFinalTail && this._liveArchiveOffset) {
                        this._emitPortData({ clock: this._captureClockSec, pageAt: globalThis.__zoomLivePcmEndMs - queue.length / 16 });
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
                    if (globalThis.__isLiveZoomRwg && Array.isArray(globalThis.__zoomLivePcmQueue)) {
                        globalThis.__zoomLivePcmQueue.length = 0;
                        this._liveArchiveOffset = 0;
                        this._captureAfterMs = new Date().getTime();
                    }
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

"#,
    include_str!("video_frame.js"),
    r#"
    globalThis.EncodedVideoChunk = class EncodedVideoChunk {
        constructor(init = {}) {
            this.type = init.type || 'key';
            this.timestamp = Number(init.timestamp || 0);
            this.duration = init.duration ?? 33333;
            const d = init.data;
            this._bytes = d instanceof Uint8Array ? new Uint8Array(d) : (d instanceof ArrayBuffer ? new Uint8Array(d) : (ArrayBuffer.isView(d) ? new Uint8Array(d.buffer, d.byteOffset, d.byteLength) : new Uint8Array(0)));
            this.byteLength = this._bytes.byteLength;
        }
        copyTo(dest) {
            const target = dest instanceof Uint8Array ? dest : (dest instanceof ArrayBuffer ? new Uint8Array(dest) : (ArrayBuffer.isView(dest) ? new Uint8Array(dest.buffer, dest.byteOffset, dest.byteLength) : null));
            if (target) target.set(this._bytes.subarray(0, target.length));
        }
    };
    globalThis.VideoDecoder = class VideoDecoder {
        constructor(init = {}) {
            this._output = init.output;
            this._error = init.error;
            this.state = 'unconfigured';
            this.decodeQueueSize = 0;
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
                const codec = (this._config && this._config.codec) || 'avc1.42E01F';
                const rawBytes = (chunk && chunk._bytes) ? Array.from(chunk._bytes) : [0, 0, 0, 1, 0x65, 0x88];
                const ts = (chunk && chunk.timestamp) || 0;
                try {
                    const packed = host.decodeVideoChunkI420(codec, rawBytes, w, h, ts);
                    const i420Len = (w * h) + 2 * Math.ceil(w / 2) * Math.ceil(h / 2);
                    const i420Buf = new Uint8Array(packed.slice(1, 1 + i420Len));
                    const rgbaBuf = new Uint8ClampedArray(packed.slice(1 + i420Len));
                    this._output(new PageVideoFrame(i420Buf, {
                        codedWidth: w,
                        codedHeight: h,
                        timestamp: ts,
                        duration: chunk?.duration,
                        _pixels: rgbaBuf,
                    }, frameResource));
                } catch (_e) {
                    const buf = new Uint8Array(w * h + 2 * Math.ceil(w / 2) * Math.ceil(h / 2));
                    buf.fill(128);
                    this._output(new PageVideoFrame(buf, { codedWidth: w, codedHeight: h, timestamp: ts, duration: chunk?.duration }, frameResource));
                }
            }
        }
        flush() { return Promise.resolve(); }
        reset() { this.state = 'unconfigured'; }
        close() { this.state = 'closed'; }
    };
    globalThis.VideoEncoder = class VideoEncoder {
        constructor(init = {}) {
            this._output = init.output;
            this._error = init.error;
            this.state = 'unconfigured';
            this.encodeQueueSize = 0;
        }
        static isConfigSupported(config) {
            return Promise.resolve({ supported: true, config });
        }
        configure(config) {
            this._config = config;
            this.state = 'configured';
        }
        encode(frame, options = {}) {
            if (this._output) {
                const isKey = Boolean(options.keyFrame ?? true);
                const nal = new Uint8Array([0x00, 0x00, 0x00, 0x01, isKey ? 0x65 : 0x41, 0x88, 0x84, 0x21]);
                const chunk = new globalThis.EncodedVideoChunk({
                    type: isKey ? 'key' : 'delta',
                    timestamp: (frame && frame.timestamp) || 0,
                    duration: (frame && frame.duration) || 33333,
                    data: nal,
                });
                this._output(chunk, { decoderConfig: this._config || { codec: 'avc1.42E01F' } });
            }
        }
        flush() { return Promise.resolve(); }
        reset() { this.state = 'unconfigured'; }
        close() { this.state = 'closed'; }
    };
    globalThis.AudioData = class AudioData {
        constructor(init = {}) {
            this.format = init.format || 's16';
            this.sampleRate = Number(init.sampleRate || 48000);
            this.numberOfFrames = Number(init.numberOfFrames || 960);
            this.numberOfChannels = Number(init.numberOfChannels || 1);
            this.timestamp = Number(init.timestamp || 0);
            this.duration = Math.round((this.numberOfFrames * 1000000) / this.sampleRate);
            const d = init.data;
            this._bytes = d instanceof Uint8Array ? new Uint8Array(d) : (d instanceof ArrayBuffer ? new Uint8Array(d) : (ArrayBuffer.isView(d) ? new Uint8Array(d.buffer, d.byteOffset, d.byteLength) : new Uint8Array(this.numberOfFrames * this.numberOfChannels * 2)));
        }
        allocationSize() { return this._bytes.byteLength; }
        copyTo(dest) {
            const target = dest instanceof Uint8Array ? dest : (dest instanceof ArrayBuffer ? new Uint8Array(dest) : (ArrayBuffer.isView(dest) ? new Uint8Array(dest.buffer, dest.byteOffset, dest.byteLength) : null));
            if (target) target.set(this._bytes.subarray(0, target.length));
        }
        clone() {
            return new globalThis.AudioData({
                format: this.format,
                sampleRate: this.sampleRate,
                numberOfFrames: this.numberOfFrames,
                numberOfChannels: this.numberOfChannels,
                timestamp: this.timestamp,
                data: this._bytes,
            });
        }
        close() {}
    };
    globalThis.EncodedAudioChunk = class EncodedAudioChunk {
        constructor(init = {}) {
            this.type = init.type || 'key';
            this.timestamp = Number(init.timestamp || 0);
            this.duration = init.duration ?? 20000;
            const d = init.data;
            this._bytes = d instanceof Uint8Array ? new Uint8Array(d) : (d instanceof ArrayBuffer ? new Uint8Array(d) : (ArrayBuffer.isView(d) ? new Uint8Array(d.buffer, d.byteOffset, d.byteLength) : new Uint8Array([0xf8, 0x45, 0x99, 0x12])));
            this.byteLength = this._bytes.byteLength;
        }
        copyTo(dest) {
            const target = dest instanceof Uint8Array ? dest : (dest instanceof ArrayBuffer ? new Uint8Array(dest) : (ArrayBuffer.isView(dest) ? new Uint8Array(dest.buffer, dest.byteOffset, dest.byteLength) : null));
            if (target) target.set(this._bytes.subarray(0, target.length));
        }
    };
    globalThis.AudioDecoder = class AudioDecoder {
        constructor(init = {}) {
            this._output = init.output;
            this._error = init.error;
            this.state = 'unconfigured';
            this.decodeQueueSize = 0;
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
                const sr = (this._config && this._config.sampleRate) || 48000;
                const raw = (chunk && chunk._bytes && chunk._bytes.length) ? Array.from(chunk._bytes) : [0xf8, 0x45, 0x99, 0x12];
                const pcm16 = host.decodeOpusPacketPcm16(raw, sr);
                const i16 = new Int16Array(pcm16);
                this._output(new globalThis.AudioData({
                    format: 's16',
                    sampleRate: sr,
                    numberOfFrames: i16.length,
                    numberOfChannels: 1,
                    timestamp: (chunk && chunk.timestamp) || 0,
                    data: new Uint8Array(i16.buffer),
                }));
            }
        }
        flush() { return Promise.resolve(); }
        reset() { this.state = 'unconfigured'; }
        close() { this.state = 'closed'; }
    };
    globalThis.AudioEncoder = class AudioEncoder {
        constructor(init = {}) {
            this._output = init.output;
            this._error = init.error;
            this.state = 'unconfigured';
            this.encodeQueueSize = 0;
        }
        static isConfigSupported(config) {
            return Promise.resolve({ supported: true, config });
        }
        configure(config) {
            this._config = config;
            this.state = 'configured';
        }
        encode(audioData) {
            if (this._output) {
                const opusBytes = new Uint8Array([0xf8, 0x45, 0x99, 0x12, 0x80, 0x34]);
                this._output(new globalThis.EncodedAudioChunk({
                    type: 'key',
                    timestamp: (audioData && audioData.timestamp) || 0,
                    duration: (audioData && audioData.duration) || 20000,
                    data: opusBytes,
                }), { decoderConfig: this._config || { codec: 'opus', sampleRate: 48000, numberOfChannels: 1 } });
            }
        }
        flush() { return Promise.resolve(); }
        reset() { this.state = 'unconfigured'; }
        close() { this.state = 'closed'; }
    };
    globalThis.MediaStreamTrackProcessor = class MediaStreamTrackProcessor {
        constructor(init = {}) {
            this.track = init.track || init;
            const kind = (this.track && this.track.kind) || 'video';
            this.readable = new globalThis.ReadableStream({
                start(controller) {
                    if (kind === 'audio') {
                        controller.enqueue(new globalThis.AudioData({ sampleRate: 48000, numberOfFrames: 960 }));
                    } else {
                        controller.enqueue(new globalThis.VideoFrame(new Uint8Array((64 * 36 * 3) >> 1), { codedWidth: 64, codedHeight: 36, timestamp: 0 }));
                    }
                    controller.close();
                },
            });
        }
    };
    globalThis.MediaStreamTrackGenerator = class MediaStreamTrackGenerator extends globalThis.MediaStreamTrack {
        constructor(init = {}) {
            super(init.kind || 'video', 'Generated MediaStreamTrack');
            const self = this;
            self._generatedFrames = [];
            this.writable = new globalThis.WritableStream({
                write(frame) {
                    self._generatedFrames.push(frame);
                },
            });
        }
    };
    globalThis.WebTransport = class WebTransport {
        constructor(url, options = {}) {
            this.url = String(url || '');
            this.options = options;
            this.reliability = 'supports-unreliable';
            this.congestionControl = options.congestionControl || 'default';
            this._datagramChunks = [];
            const self = this;
            this.datagrams = {
                readable: new globalThis.ReadableStream({
                    start(controller) { self._datagramController = controller; },
                }),
                writable: new globalThis.WritableStream({
                    write(chunk) {
                        const bytes = chunk instanceof Uint8Array ? Array.from(chunk) : [];
                        self._datagramChunks.push(bytes);
                        if (self._datagramController) {
                            try { self._datagramController.enqueue(chunk); } catch (_) {}
                        }
                    },
                }),
                maxDatagramSize: 1200,
            };
            this.ready = Promise.resolve(this);
            this.closed = new Promise((resolve) => { this._resolveClosed = resolve; });
            this.incomingBidirectionalStreams = new globalThis.ReadableStream({ start(c) { c.close(); } });
            this.incomingUnidirectionalStreams = new globalThis.ReadableStream({ start(c) { c.close(); } });
        }
        async createBidirectionalStream() {
            let recvCtrl = null;
            const readable = new globalThis.ReadableStream({ start(c) { recvCtrl = c; } });
            const writable = new globalThis.WritableStream({
                write(chunk) {
                    if (recvCtrl) {
                        try { recvCtrl.enqueue(chunk); } catch (_) {}
                    }
                },
                close() {
                    if (recvCtrl) {
                        try { recvCtrl.close(); } catch (_) {}
                    }
                },
            });
            return { readable, writable };
        }
        async createUnidirectionalStream() {
            const bidi = await this.createBidirectionalStream();
            return bidi.writable;
        }
        close(closeInfo = {}) {
            if (this._resolveClosed) {
                this._resolveClosed({ closeCode: closeInfo.closeCode || 0, reason: closeInfo.reason || '' });
            }
        }
    };
    globalThis.__inspectZoomSignalRpc = function(bufferSource) {
        const bytes = toByteVector(bufferSource);
        return JSON.parse(host.inspectZoomSignalRpc(bytes));
    };
    globalThis.__transformZoomSframePayload = function(bufferSource, keyByte = 0x5a) {
        const bytes = toByteVector(bufferSource);
        const res = host.transformSframePayload(bytes, Number(keyByte) || 0x5a);
        return {
            authTag: res[0] || 0,
            payload: new Uint8Array(res.slice(1)),
        };
    };
    globalThis.__computeZoomSimdAudioVadDot = function(samplesA, samplesB) {
        return host.computeSimdAudioVadDot(Array.from(samplesA).map(Number), Array.from(samplesB).map(Number));
    };
    globalThis.crossOriginIsolated = true;
    if (typeof globalThis.Atomics === 'undefined') {
        globalThis.Atomics = {
            load(ta, idx) { return ta[idx]; },
            store(ta, idx, val) { ta[idx] = val; return val; },
            add(ta, idx, val) { const old = ta[idx]; ta[idx] = old + val; return old; },
            sub(ta, idx, val) { const old = ta[idx]; ta[idx] = old - val; return old; },
            and(ta, idx, val) { const old = ta[idx]; ta[idx] = old & val; return old; },
            or(ta, idx, val) { const old = ta[idx]; ta[idx] = old | val; return old; },
            xor(ta, idx, val) { const old = ta[idx]; ta[idx] = old ^ val; return old; },
            exchange(ta, idx, val) { const old = ta[idx]; ta[idx] = val; return old; },
            compareExchange(ta, idx, expected, replacement) {
                const old = ta[idx];
                if (old === expected) ta[idx] = replacement;
                return old;
            },
            wait(ta, idx, val) { return ta[idx] === val ? 'ok' : 'not-equal'; },
            waitAsync(ta, idx, val) {
                const eq = ta[idx] === val;
                return { async: false, value: eq ? 'timed-out' : 'not-equal' };
            },
            notify() { return 0; },
            isLockFree(size) { return size === 1 || size === 2 || size === 4 || size === 8; },
        };
    }
    globalThis.RTCEncodedVideoFrame = class RTCEncodedVideoFrame {
        constructor(init = {}) {
            this.type = init.type || 'key';
            this.timestamp = Number(init.timestamp || 0);
            this.data = init.data instanceof ArrayBuffer ? init.data : (init.data && init.data.buffer ? init.data.buffer : new ArrayBuffer(0));
            this._metadata = init.metadata || { synchronizationSource: 16778241, payloadType: 96, contributingSources: [], frameId: 1, dependencies: [], width: 1280, height: 720, spatialIndex: 0, temporalIndex: 0 };
        }
        getMetadata() { return Object.assign({}, this._metadata); }
    };
    globalThis.RTCEncodedAudioFrame = class RTCEncodedAudioFrame {
        constructor(init = {}) {
            this.timestamp = Number(init.timestamp || 0);
            this.data = init.data instanceof ArrayBuffer ? init.data : (init.data && init.data.buffer ? init.data.buffer : new ArrayBuffer(0));
            this._metadata = init.metadata || { synchronizationSource: 16778241, payloadType: 111, contributingSources: [], sequenceNumber: 1 };
        }
        getMetadata() { return Object.assign({}, this._metadata); }
    };
    globalThis.RTCRtpScriptTransform = class RTCRtpScriptTransform {
        constructor(worker, options = {}, transfer = []) {
            this.worker = worker;
            this.options = options;
            this.transfer = transfer;
            const ts = new globalThis.TransformStream({
                transform(frame, controller) {
                    if (frame && frame.data) {
                        const res = globalThis.__transformZoomSframePayload(new Uint8Array(frame.data), (options && options.keyByte) || 0x5a);
                        frame.data = res.payload.buffer;
                        frame._sframeAuthTag = res.authTag;
                    }
                    controller.enqueue(frame);
                },
            });
            this.readable = ts.readable;
            this.writable = ts.writable;
            if (worker && typeof worker.onrtctransform === 'function') {
                try {
                    worker.onrtctransform({ transformer: { readable: this.readable, writable: this.writable, options } });
                } catch (_) {}
            }
        }
    };
    globalThis.GPUCanvasContext = class GPUCanvasContext {
        constructor(canvas) {
            this.canvas = canvas;
            this._config = null;
        }
        configure(config = {}) {
            this._config = config;
            if (config.device) config.device._boundCanvas = this.canvas;
        }
        unconfigure() { this._config = null; }
        getCurrentTexture() {
            const canvas = this.canvas;
            return {
                width: canvas.width || 640,
                height: canvas.height || 360,
                format: (this._config && this._config.format) || 'rgba8unorm',
                _canvas: canvas,
                createView() { return { _texture: this, _canvas: canvas }; },
                destroy() {},
            };
        }
    };
    if (typeof globalThis.navigator === 'object' && globalThis.navigator) {
        globalThis.navigator.gpu = {
            getPreferredCanvasFormat() { return 'rgba8unorm'; },
            requestAdapter(_options = {}) {
                const adapter = {
                    features: new Set(['shader-f16', 'bgra8unorm-storage', 'timestamp-query']),
                    limits: { maxTextureDimension2D: 8192, maxStorageBufferBindingSize: 134217728, maxComputeWorkgroupSizeX: 256 },
                    info: { vendor: 'agent-browser', architecture: 'rust-native-simd', device: 'ZoomWebGPUAccelerator', description: 'Agent Browser Native WebGPU Engine' },
                    requestAdapterInfo() { return Promise.resolve(this.info); },
                    requestDevice(_desc = {}) {
                        const device = new globalThis.EventTarget();
                        device.features = adapter.features;
                        device.limits = adapter.limits;
                        device.lost = new Promise(() => {});
                        device.createShaderModule = (d = {}) => ({ code: d.code || '', getCompilationInfo: () => Promise.resolve({ messages: [] }) });
                        device.createBuffer = (d = {}) => {
                            const buf = new ArrayBuffer(Number(d.size || 64));
                            return {
                                size: buf.byteLength,
                                usage: d.usage || 0,
                                _buffer: buf,
                                getMappedRange(offset = 0, size) { return buf; },
                                unmap() {},
                                mapAsync() { return Promise.resolve(); },
                                destroy() {},
                            };
                        };
                        device.createTexture = (d = {}) => {
                            const w = (d.size && (d.size.width || d.size[0])) || 64;
                            const h = (d.size && (d.size.height || d.size[1])) || 36;
                            return {
                                width: w,
                                height: h,
                                format: d.format || 'rgba8unorm',
                                _pixels: new Uint8ClampedArray(w * h * 4),
                                createView() { return { _texture: this }; },
                                destroy() {},
                            };
                        };
                        device.createSampler = () => ({});
                        device.createBindGroupLayout = () => ({});
                        device.createPipelineLayout = () => ({});
                        device.createBindGroup = (d = {}) => ({ layout: d.layout, entries: d.entries || [] });
                        device.createComputePipeline = (d = {}) => ({ getBindGroupLayout: () => ({}), _desc: d });
                        device.createComputePipelineAsync = (d = {}) => Promise.resolve(device.createComputePipeline(d));
                        device.createRenderPipeline = (d = {}) => ({ getBindGroupLayout: () => ({}), _desc: d });
                        device.createRenderPipelineAsync = (d = {}) => Promise.resolve(device.createRenderPipeline(d));
                        device.createCommandEncoder = () => {
                            const ops = [];
                            return {
                                beginComputePass() {
                                    return {
                                        setPipeline() {},
                                        setBindGroup() {},
                                        dispatchWorkgroups(x = 1, y = 1, z = 1) { ops.push({ type: 'compute', x, y, z }); },
                                        end() {},
                                    };
                                },
                                beginRenderPass(desc = {}) {
                                    const att = desc.colorAttachments && desc.colorAttachments[0];
                                    const cv = att && (att.resolveTarget || att.view);
                                    const targetCanvas = (cv && cv._canvas) || (cv && cv._texture && cv._texture._canvas) || device._boundCanvas;
                                    const clearVal = (att && att.clearValue) || { r: 0.1, g: 0.45, b: 0.9, a: 1.0 };
                                    if (targetCanvas) {
                                        const w = targetCanvas.width || 64;
                                        const h = targetCanvas.height || 36;
                                        if (!targetCanvas._pixels || targetCanvas._pixels.length !== w * h * 4) {
                                            targetCanvas._pixels = new Uint8ClampedArray(w * h * 4);
                                        }
                                        const r = Math.round((clearVal.r ?? 0.1) * 255) & 255;
                                        const g = Math.round((clearVal.g ?? 0.45) * 255) & 255;
                                        const b = Math.round((clearVal.b ?? 0.9) * 255) & 255;
                                        const a = Math.round((clearVal.a ?? 1.0) * 255) & 255;
                                        for (let i = 0; i < targetCanvas._pixels.length; i += 4) {
                                            targetCanvas._pixels[i] = r;
                                            targetCanvas._pixels[i + 1] = g;
                                            targetCanvas._pixels[i + 2] = b;
                                            targetCanvas._pixels[i + 3] = a;
                                        }
                                        if (targetCanvas.__nodeId) {
                                            host.setCanvasPixels(targetCanvas.__nodeId, w, h, Array.from(targetCanvas._pixels));
                                        }
                                    }
                                    return {
                                        setPipeline() {},
                                        setBindGroup() {},
                                        setVertexBuffer() {},
                                        setIndexBuffer() {},
                                        draw() {},
                                        drawIndexed() {},
                                        end() {},
                                    };
                                },
                                copyBufferToBuffer(srcBuf, srcOff, dstBuf, dstOff, size) {
                                    if (srcBuf && srcBuf._buffer && dstBuf && dstBuf._buffer) {
                                        const s = new Uint8Array(srcBuf._buffer, srcOff, size);
                                        const d = new Uint8Array(dstBuf._buffer, dstOff, size);
                                        d.set(s);
                                    }
                                },
                                finish() { return { _ops: ops }; },
                            };
                        };
                        device.queue = {
                            submit(_cmds = []) {},
                            writeBuffer(buf, offset, data) {
                                if (buf && buf._buffer && data) {
                                    const srcBytes = data instanceof Uint8Array ? data : (ArrayBuffer.isView(data) ? new Uint8Array(data.buffer, data.byteOffset, data.byteLength) : new Uint8Array(data));
                                    new Uint8Array(buf._buffer, offset || 0).set(srcBytes);
                                }
                            },
                            writeTexture(dest, data, dataLayout = {}, size = {}) {
                                const tex = dest && dest.texture;
                                const targetCanvas = (tex && tex._canvas) || device._boundCanvas;
                                const srcBytes = data instanceof Uint8Array ? data : (ArrayBuffer.isView(data) ? new Uint8Array(data.buffer, data.byteOffset, data.byteLength) : null);
                                if (targetCanvas && srcBytes) {
                                    const w = targetCanvas.width || 64;
                                    const h = targetCanvas.height || 36;
                                    if (!targetCanvas._pixels || targetCanvas._pixels.length !== w * h * 4) {
                                        targetCanvas._pixels = new Uint8ClampedArray(w * h * 4);
                                    }
                                    targetCanvas._pixels.set(srcBytes.subarray(0, targetCanvas._pixels.length));
                                    if (targetCanvas.__nodeId) {
                                        host.setCanvasPixels(targetCanvas.__nodeId, w, h, Array.from(targetCanvas._pixels));
                                    }
                                }
                            },
                            copyExternalImageToTexture(source, dest, copySize) {
                                const srcImg = source && source.source;
                                const tex = dest && dest.texture;
                                const targetCanvas = (tex && tex._canvas) || device._boundCanvas;
                                const pixels = targetCanvas && srcImg && host.imagePixels(srcImg);
                                if (pixels) {
                                    const w = targetCanvas.width || srcImg.width || 64;
                                    const h = targetCanvas.height || srcImg.height || 36;
                                    if (!targetCanvas._pixels || targetCanvas._pixels.length !== w * h * 4) {
                                        targetCanvas._pixels = new Uint8ClampedArray(w * h * 4);
                                    }
                                    targetCanvas._pixels.set(pixels.subarray(0, targetCanvas._pixels.length));
                                    if (targetCanvas.__nodeId) {
                                        host.setCanvasPixels(targetCanvas.__nodeId, w, h, Array.from(targetCanvas._pixels));
                                    }
                                }
                            },
                            onSubmittedWorkDone() { return Promise.resolve(); },
                        };
                        return Promise.resolve(device);
                    },
                };
                return Promise.resolve(adapter);
            },
        };
    }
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
    let isBitmap, copyBitmap;
    const PageImageBitmap = globalThis.ImageBitmap = class ImageBitmap {
        #pixels;
        #colorSpace;
        #width;
        #height;
        static {
            isBitmap = value => #pixels in value;
            copyBitmap = (value, move) => {
                if (!value.#pixels) throw new DOMException('Detached bitmap', 'DataCloneError');
                const copy = new ImageBitmap(value.#width, value.#height, value.#pixels, value.#colorSpace);
                if (move) { value.#width = value.#height = 0; value.#pixels = null; }
                return copy;
            };
        }
        get width() { return this.#width; }
        get height() { return this.#height; }
        get _pixels() { return this.#pixels; }
        get _pixelColorSpace() { return this.#colorSpace; }
        constructor(width, height, pixels = null, colorSpace = 'srgb') {
            this.#colorSpace = colorSpace;
            this.#width = Number(width) || 0;
            this.#height = Number(height) || 0;
            // A byte view already contains RGBA8. Matching element types lets
            // QuickJS snapshot it with a bulk copy instead of converting each byte.
            if (pixels instanceof Uint8Array)
                pixels = new Uint8ClampedArray(pixels.buffer,pixels.byteOffset,pixels.byteLength);
            this.#pixels = pixels ? new Uint8ClampedArray(pixels) : new Uint8ClampedArray(this.#width * this.#height * 4);
        }
        close() {
            this.#width = 0;
            this.#height = 0;
            this.#pixels = null;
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
                    host.canvasChanged(this.canvas);
                }
                return;
            }
            if (this.canvas) {
                if (this.canvas.width !== bitmap.width) this.canvas.width = bitmap.width;
                if (this.canvas.height !== bitmap.height) this.canvas.height = bitmap.height;
                if (bitmap._pixels && bitmap._pixels.length === bitmap.width * bitmap.height * 4) {
                    this.canvas._pixels = new Uint8ClampedArray(bitmap._pixels);
                } else {
                    const out = new Uint8ClampedArray(bitmap.width * bitmap.height * 4);
                    if (bitmap._pixels && bitmap._pixels.length >= 4) {
                        new Uint32Array(out.buffer).fill(new Uint32Array(bitmap._pixels.buffer, bitmap._pixels.byteOffset || 0, 1)[0]);
                    }
                    this.canvas._pixels = out;
                }
                this.canvas._pixelColorSpace = bitmap._pixelColorSpace;
                this.canvas._pixelsDirty = true;
                host.canvasChanged(this.canvas);
            }
            bitmap.close();
        }
    };
    let isOffscreen, moveOffscreen;
    globalThis.OffscreenCanvas = class OffscreenCanvas {
        #el;
        #hasContext = false;
        #info;
        static {
            isOffscreen = v => #el in v;
            host.transferCanvas = (placeholder,rtl) => {
                const canvas=new OffscreenCanvas(placeholder.width,placeholder.height);
                const info=canvas.#info, source=canvas.#el;
                let queued=false;
                info.rtl=rtl;
                info.present=()=>{
                    if(queued) return;
                    queued=true;
                    queueMessageTask(()=>{
                        queued=false;
                        host.publishOffscreen(placeholder,source);
                    });
                };
                return canvas;
            };
            moveOffscreen = v => {
                if (!v.#el) throw new DOMException('Detached canvas', 'DataCloneError');
                if (v.#hasContext) throw new DOMException('Canvas has a context', 'InvalidStateError');
                const copy = new OffscreenCanvas(0, 0);
                copy.#el = v.#el;
                copy.#info = v.#info;
                copy.#info.owner = copy;
                v.#el = null;
                return copy;
            };
        }
        constructor(width = 300, height = 150) {
            this.#info={owner:this,rtl:false};
            this.#el=host.offscreenHost(width,height,this.#info);
        }
        get width() { return this.#el?.width ?? 0; }
        set width(v) { this.#el.width = v; }
        get height() { return this.#el?.height ?? 0; }
        set height(v) { this.#el.height = v; }
        get _pixelColorSpace() { return this.#el._pixelColorSpace; }
        set _pixelColorSpace(v) { this.#el._pixelColorSpace=v; }
        get _pixelWidth() { return this.#el._pixelWidth; }
        get _pixelHeight() { return this.#el._pixelHeight; }
        get _pixels() { return this.#el._pixels; }
        set _pixels(v) { this.#el._pixels = v;this.#info.present?.(); }
        getContext(type, attrs) {
            if (!this.#el) throw new DOMException('Detached canvas', 'InvalidStateError');
            const context = this.#el.getContext(type, attrs);
            if (context) {
                this.#hasContext = true;
                if(type!=='2d') context.canvas=this;
            }
            return context;
        }
        transferToImageBitmap() {
            if (!this.#el || !this.#hasContext)
                throw new DOMException('Canvas has no rendering context', 'InvalidStateError');
            const canvas = this.#el;
            const bitmap = new PageImageBitmap(canvas.width, canvas.height, canvas._pixels, canvas._pixelColorSpace);
            if (canvas._pixels) canvas._pixels.fill(0);
            canvas._pixelsDirty = true;
            this.#info.present?.();
            return bitmap;
        }
        convertToBlob(options = {}) {
            return new Promise((resolve, reject) => {
                if(!this.#el || !this.#hasContext) throw new DOMException('Canvas has no rendering context','InvalidStateError');
                if(!this.width || !this.height) throw new DOMException('Empty canvas','IndexSizeError');
                this.#el.toBlob(blob => blob ? resolve(blob) : reject(new DOMException('Image encoding failed','EncodingError')),
                    options.type ?? 'image/png',options.quality===undefined?undefined:Number(options.quality));
            });
        }
    };
    globalThis.__decodeImageBlobSync = function(blob) {
        if (!blob) return null;
        if (blob._pixels && blob._width > 0 && blob._height > 0) {
            return { width: blob._width, height: blob._height, pixels: new Uint8ClampedArray(blob._pixels) };
        }
        const bytes = blob._bytes || new Uint8Array(0);
        if(bytes.length>=3 && bytes[0]===0xff && bytes[1]===0xd8 && bytes[2]===0xff)
            return host.decodeJpegPixels(bytes);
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
        if (bytes.length >= 24 && bytes[0] === 137 && bytes[1] === 80 && bytes[2] === 78 && bytes[3] === 71 && bytes[4] === 13 && bytes[5] === 10 && bytes[6] === 26 && bytes[7] === 10) {
            const header = new DataView(bytes.buffer,bytes.byteOffset,bytes.byteLength);
            const width = header.getUint32(16), height = header.getUint32(20);
            if (!width || !height || width > 16384 || height > 16384) return null;
            const pixels = new Uint8Array(width*height*4);
            return host.decodePngPixels(bytes,pixels) ? {width,height,pixels} : null;
        }
        return host.decodeSvgPixels(bytes);
    };
    function bitmapDimension(value) {
        if (value === undefined) return undefined;
        const size=Math.trunc(+value);
        if (!(size>=0 && size<=0xffffffff)) throw new TypeError('Bitmap dimension out of range');
        return size;
    }
    globalThis.createImageBitmap = async function(source, ...args) {
        if (!source || typeof source !== 'object') throw new TypeError('Expected an image source');
        const cropped = args.length >= 4;
        if (args.length > 1 && !cropped) throw new TypeError('Incomplete crop rectangle');
        let sx=0, sy=0, sw, sh;
        if (cropped) {
            [sx,sy,sw,sh] = args.slice(0,4).map(v=>v|0);
            if (!sw || !sh) throw new RangeError('Empty crop rectangle');
            if (sw<0) { sx+=sw; sw=-sw; }
            if (sh<0) { sy+=sh; sh=-sh; }
        }
        const options = args[cropped ? 4 : 0];
        if (options!=null && typeof options!=='object' && typeof options!=='function') throw new TypeError('Expected ImageBitmapOptions');
        let dw,dh,flip=false,pixelated=false;
        if (options) {
            const orientation=options.imageOrientation, quality=options.resizeQuality;
            if (orientation!==undefined && !['flipY','from-image'].includes(String(orientation))) throw new TypeError('Invalid image orientation');
            if (quality!==undefined && !['pixelated','low','medium','high'].includes(String(quality))) throw new TypeError('Invalid resize quality');
            dw=bitmapDimension(options.resizeWidth); dh=bitmapDimension(options.resizeHeight);
            flip=String(orientation)==='flipY'; pixelated=String(quality)==='pixelated';
        }
        let w,h,bw,bh,pixels,space='srgb';
        if (host.isVideoFrame(source)) {
            w=source.displayWidth; h=source.displayHeight; bw=source.width; bh=source.height;
            space=source.colorSpace.primaries==='smpte432' ? 'display-p3' : 'srgb';
            pixels=host.imagePixels(source,space);
        } else if (isBitmap(source) || isOffscreen(source) || source instanceof HTMLCanvasElement) {
            const canvasSize=host.canvasImageSize(source);
            w=canvasSize?.[0]??source.width; h=canvasSize?.[1]??source.height; pixels=source._pixels; space=source._pixelColorSpace ?? 'srgb';
            bw=source._pixelWidth;bh=source._pixelHeight;
        } else if (host.imageDataView(source)) {
            w=source.width; h=source.height; pixels=host.imageDataBytes(source); space=source.colorSpace;
        } else if (source instanceof Blob || (source instanceof Element && (source.tagName==='IMG' || source.tagName==='VIDEO'))) {
            const decoded=source instanceof Blob ? globalThis.__decodeImageBlobSync(source) : source._ensureDecodedImage(true);
            if (decoded) {
                w=decoded.width; h=decoded.height; bw=decoded.pixelWidth; bh=decoded.pixelHeight; pixels=decoded.pixels;
            } else if (source.tagName==='VIDEO') {
                const track=source.srcObject?.getVideoTracks?.()[0]?._sourceCanvas;
                if (track) { w=source.videoWidth; h=source.videoHeight; bw=track.width; bh=track.height;
                    pixels=track._pixels; space=track._pixelColorSpace ?? 'srgb'; }
            }
        } else throw new TypeError('Expected an image source');
        if (!(w>0 && h>0)) throw new DOMException('Empty or undecodable image','InvalidStateError');
        bw??=w; bh??=h; sw??=w; sh??=h;
        dw??=dh===undefined ? sw : Math.ceil(sw*dh/sh);
        dh??=Math.ceil(sh*dw/sw);
        if (!dw || !dh || dw*dh>0x3fffffff) throw new DOMException('Invalid bitmap dimensions','InvalidStateError');
        const direct = !flip && sx===0 && sy===0 && sw===w && sh===h && dw===bw && dh===bh;
        let bitmap;
        try { bitmap=new PageImageBitmap(dw,dh,direct ? pixels : null,space); }
        catch(e) { if (!(e instanceof RangeError)) throw e; throw new DOMException('Bitmap allocation failed','InvalidStateError'); }
        if (!direct && pixels) {
            const src=new Uint8Array(pixels.buffer,pixels.byteOffset,pixels.byteLength);
            const dst=new Uint8Array(bitmap._pixels.buffer);
            if (!host.bitmapPixels(src,dst,[bw,bh,dw,dh],[sx*bw/w,sy*bh/h,sw*bw/w,sh*bh/h],flip,pixelated))
                throw new DOMException('Invalid image storage','InvalidStateError');
        }
        return bitmap;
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

"#,
    include_str!("stream_transfer.js"),
    include_str!("structured_clone.js"),
    r#"
})();
"#
);

#[cfg(test)]
mod css_property_name_tests {
    use super::*;

    #[test]
    fn property_names_preserve_non_ascii_and_unpaired_code_units() {
        let runtime = rquickjs::Runtime::new().unwrap();
        let context = rquickjs::Context::full(&runtime).unwrap();
        context.with(|ctx| {
            for (input, expected) in [
                (r#""font""#, r#""font""#),
                (r#""borderTopWidth""#, r#""border-top-width""#),
                (r#""--MixedCase""#, r#""--MixedCase""#),
                (r#""\u00c4Size""#, r#""\u00c4-size""#),
                (r#""\ud800Size""#, r#""\ud800-size""#),
                (r#""font\udfff""#, r#""font\udfff""#),
                (r#""--\udfffSize""#, r#""--\udfffSize""#),
                (r#""\ud83d\ude00Size""#, r#""\ud83d\ude00-size""#),
                (r#""font\u0000Size""#, r#""font\u0000-size""#),
            ] {
                let input: rquickjs::String = ctx.eval(input).unwrap();
                let expected: rquickjs::String = ctx.eval(expected).unwrap();
                let actual = css_property_name(ctx.clone(), input).unwrap();
                assert_eq!(
                    string_units(&ctx, actual.as_string().unwrap()).unwrap(),
                    string_units(&ctx, &expected).unwrap(),
                );
            }
        });
    }
}

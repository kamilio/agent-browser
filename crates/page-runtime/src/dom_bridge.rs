//! QuickJS <-> Rust DOM, Network/CSP/Cookies, ES6 Module Loader, and Event Loop bridge.

#[path = "fetch_upload.rs"]
mod fetch_upload;
#[path = "offline_audio.rs"]
mod offline_audio;
#[path = "document_stream.rs"]
mod document_stream;
#[path = "inserted_scripts.rs"]
mod inserted_scripts;
pub(crate) use inserted_scripts::{PreparedKind, ResourceBody};

use agent_browser_dom::{
    DocumentEvents, DocumentQueries, DocumentTree, DomError, EventPhase, EventTargetId,
    ListenerOptions, NodeId, insert_adjacent_html,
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
        if let Some((previous, active)) = self.checked.get() && previous == revision {
            return active;
        }
        let active = self.containers.iter().all(|&(owner, element)| tree.contains(owner, element));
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
    animation_handle: Option<(u64, u32)>,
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

struct ParserBlank {
    owner: NodeId,
    base: Rc<str>,
    policy: ContentSecurityPolicy,
    sandbox: Option<String>,
}

pub struct DomState {
    pub(crate) range_text_check: Option<rquickjs::Persistent<Object<'static>>>,
    pub(crate) async_fetch: crate::async_fetch::AsyncFetchResponses,
    pub tree: DocumentTree,
    pub events: DocumentEvents,
    pub cookies: CookieJar,
    pub csp: ContentSecurityPolicy,
    frame_containers: HashMap<NodeId, (NodeId, NodeId)>,
    last_event_activity: std::cell::Cell<Option<(NodeId, u64, bool)>>,
    current_documents: HashMap<NodeId, NodeId>,
    // Parser-created blank frames inherit these at insertion, even if first read later.
    parser_blanks: HashMap<NodeId, ParserBlank>,
    parser_frame_load_listeners: bool,
    last_blank_base: Option<Rc<str>>,
    frame_policies: HashMap<NodeId, ContentSecurityPolicy>,
    // Inherited by about:blank/srcdoc; relative <base> URLs resolve against it.
    about_base_urls: HashMap<NodeId, String>,
    // Used only when a clone has no <base href> of its own.
    cloned_base_urls: HashMap<NodeId, String>,
    script_violations: HashMap<u64, ScriptViolation>,
    javascript_navigations: HashMap<u64, JavascriptNavigation>,
    pub network_policy: NetworkPolicy,
    pub modules: HashMap<String, String>,
    classic_sources: HashMap<String, String>,
    module_http_requests: usize,
    pub import_map: HashMap<String, String>,
    scoped_imports: BTreeMap<String, HashMap<String, String>>,
    source_url: String,
    cross_origin_redirects: std::collections::HashSet<String>,
    pub(crate) unstarted_scripts: HashSet<NodeId>,
    upgrade_tags: HashSet<String>,
    pub(crate) style_events: std::collections::VecDeque<(NodeId, NodeId, bool)>,
    pub(crate) pending_resources: Vec<inserted_scripts::PendingResource>,
    pub(crate) load_waiting_for_resources: bool,
    pub(crate) current_script: Option<NodeId>,
    frame_script_stack: Vec<(NodeId, NodeId)>,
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
    focus_styles: agent_browser_layout::style::FocusStyles,
    focus_checked_revision: Option<u64>,
    pub(crate) update_fonts: Option<rquickjs::Persistent<Function<'static>>>,
    pub(crate) font_delivery: Option<rquickjs::Persistent<Function<'static>>>,
    pub(crate) parser_script_delivery: Option<rquickjs::Persistent<Function<'static>>>,
    media_delivery: Option<rquickjs::Persistent<Function<'static>>>,
    media_revision: Option<u64>,
    media_due: Option<u64>,
    resize_delivery: Option<rquickjs::Persistent<Function<'static>>>,
    resize_revision: Option<u64>,
    render_frame_due: Option<(u64, u64)>,
    pub next_timer_id: u64,
    pub max_timers: usize,
    pub timer_queue: BTreeMap<(u64, u64), ScheduledTimer>,
    animation_index: HashMap<(u64, u32), (u64, u64)>,
    pub timer_index: HashMap<u64, (u64, u64)>,
    pub audio_hub: ParticipantAudioHub,
    pub max_wasm_memory_pages: u32,
    pub live_socket_enabled: bool,
    screen: agent_browser_layout::ScreenMetrics,
    pub viewport_width: f32,
    pub viewport_height: f32,
    pub evaluated_modules: std::collections::BTreeSet<String>,
    web_fonts: BTreeMap<u32,agent_browser_layout::font_face::LoadedFont>,
    viewport_scroll: (f32, f32),
    element_scroll: BTreeMap<NodeId, (f32, f32)>,
    frame_layouts: HashMap<NodeId, LayoutTree>,
    frame_layout_key: Option<(u64, u32, u32)>,
    // Consecutive class/style writes preserve parsed sheets. Keep the edited
    // node only when selector matching elsewhere cannot change.
    style_edit: Option<(u64, Option<NodeId>)>,
    pub cached_layout: Option<(u64, u32, u32, LayoutTree)>,
    pub navigation_history: Vec<(String, String)>,
    pub navigation_history_cursor: usize,
    pub navigation_history_revision: u64,
    pub navigation_history_truncates_forward: bool,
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
            frame_containers: HashMap::new(),
            last_event_activity: Default::default(),
            current_documents: HashMap::new(),
            parser_blanks: HashMap::new(),
            parser_frame_load_listeners: false,
            last_blank_base: None,
            frame_policies: HashMap::new(),
            about_base_urls: HashMap::new(),
            cloned_base_urls: HashMap::new(),
            script_violations: HashMap::new(),
            javascript_navigations: HashMap::new(),
            network_policy: NetworkPolicy::default(),
            modules: HashMap::new(),
            classic_sources: HashMap::new(),
            module_http_requests: 0,
            import_map: HashMap::new(),
            scoped_imports: BTreeMap::new(),
            source_url: initial_url.clone(),
            cross_origin_redirects: Default::default(),
            unstarted_scripts: HashSet::new(),
            upgrade_tags: HashSet::new(),
            style_events: Default::default(),
            pending_resources: Vec::new(),
            load_waiting_for_resources: false,
            current_script: None,
            frame_script_stack: Vec::new(),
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
            focus_styles: Default::default(),
            focus_checked_revision: None,
            update_fonts: None,
            font_delivery: None,
            parser_script_delivery: None,
            media_delivery: None,
            media_revision: None,
            media_due: None,
            resize_delivery: None,
            resize_revision: None,
            render_frame_due: None,
            next_timer_id: 1,
            max_timers: 1024,
            timer_queue: BTreeMap::new(),
            animation_index: HashMap::new(),
            timer_index: HashMap::new(),
            audio_hub: ParticipantAudioHub::new(16_000),
            max_wasm_memory_pages: DEFAULT_MAX_WASM_MEMORY_PAGES,
            live_socket_enabled: false,
            screen: agent_browser_layout::ScreenMetrics::new(1280., 720., 1.),
            viewport_width: 1280.0,
            viewport_height: 720.0,
            evaluated_modules: std::collections::BTreeSet::new(),
            web_fonts: Default::default(),
            viewport_scroll: (0., 0.),
            element_scroll: BTreeMap::new(),
            frame_layouts: HashMap::new(),
            frame_layout_key: None,
            style_edit: None,
            cached_layout: None,
            navigation_history: vec![(initial_url, "null".to_owned())],
            navigation_history_cursor: 0,
            navigation_history_revision: 0,
            navigation_history_truncates_forward: false,
        }
    }

    fn attribute_written(&mut self, previous: u64, id: NodeId, name: &str) {
        if matches!(name, "style" | "class")
            && let Some((revision, _, _, layout)) = &self.cached_layout
        {
            let prior = self.style_edit.filter(|(rev, _)| *rev == previous);
            if *revision == previous || prior.is_some() {
                let local = ((name == "style" || layout.class_edits_are_local())
                    && (*revision == previous || prior == Some((previous, Some(id))))).then_some(id);
                self.style_edit = Some((self.tree.revision(), local));
            }
        }
        if let Some((revision, width, height, layout)) = &mut self.cached_layout
            && *revision == previous
            && layout.ignores_attribute_write(name)
        {
            let current = self.tree.revision();
            *revision = current;
            let frames_unchanged = self.frame_layouts.is_empty() || (
                self.frame_layout_key == Some((previous, *width, *height)) &&
                self.frame_layouts.values().all(|frame| frame.ignores_attribute_write(name))
            );
            if frames_unchanged && !self.frame_layouts.is_empty() {
                self.frame_layout_key = Some((current, *width, *height));
            }
            if frames_unchanged
                && *width == self.viewport_width.to_bits()
                && *height == self.viewport_height.to_bits()
            {
                if self.resize_revision == Some(previous) {
                    self.resize_revision = Some(current);
                }
                if self.media_revision == Some(previous) {
                    self.media_revision = Some(current);
                }
            }
        }
    }

    pub fn layout(&mut self) -> &LayoutTree {
        self.layout_for_viewport(self.viewport_width, self.viewport_height)
    }

    fn restore_element_scroll(
        &mut self,
        doc: NodeId,
        layout: &mut LayoutTree,
        page_viewport: bool,
    ) {
        let viewport = if doc == self.tree.root() {
            self.viewport_scroll
        } else {
            (0., 0.)
        };
        if self.element_scroll.is_empty() && viewport == (0., 0.) {
            return;
        }
        self.element_scroll.retain(|&id, offset| {
            if self.tree.node_document(id) != doc {
                return true;
            }
            let clamped = layout.set_scroll_offset(&self.tree, id, *offset);
            if page_viewport {
                *offset = clamped;
            }
            *offset != (0., 0.)
        });
        if layout.update_auto_visibility(&self.tree, doc, &self.web_fonts, viewport)
            && page_viewport
        {
            self.element_scroll.retain(|&id, offset| {
                if self.tree.node_document(id) == doc {
                    *offset = layout.scroll_offset(id);
                }
                *offset != (0., 0.)
            });
        }
    }

    fn update_scroll_visibility(&mut self, doc: NodeId) {
        let main = doc == self.tree.root();
        let layout = if main {
            self.cached_layout.as_mut().map(|c| &mut c.3)
        } else {
            self.frame_layouts.get_mut(&doc)
        };
        if let Some(layout) = layout
            && layout.update_auto_visibility(
                &self.tree,
                doc,
                &self.web_fonts,
                if main { self.viewport_scroll } else { (0., 0.) },
            )
        {
            self.resize_revision = None;
            self.element_scroll.retain(|&id, offset| {
                if self.tree.node_document(id) == doc {
                    *offset = layout.scroll_offset(id);
                }
                *offset != (0., 0.)
            });
        }
    }

    fn ensure_frame_layout(&mut self, id: NodeId) -> Option<NodeId> {
        if self.current_documents.is_empty() {
            return None;
        }
        let doc = self.tree.node_document(id);
        if !self.frame_containers.contains_key(&doc)
            || !self.active_event_target(EventTargetId::Node(doc))
        {
            return None;
        }
        let key = (
            self.tree.revision(),
            self.viewport_width.to_bits(),
            self.viewport_height.to_bits(),
        );
        if self.frame_layout_key != Some(key) {
            self.frame_layouts.clear();
            self.frame_layout_key = Some(key);
        }
        if !self.frame_layouts.contains_key(&doc) {
            let mut path = Vec::new();
            let mut current = doc;
            while !self.frame_layouts.contains_key(&current) {
                let Some(&(owner, element)) = self.frame_containers.get(&current) else {
                    break;
                };
                path.push((owner, element, current));
                current = owner;
            }
            for (owner, element, child) in path.into_iter().rev() {
                let parent = if owner == self.tree.root() {
                    self.layout()
                } else {
                    &self.frame_layouts[&owner]
                };
                let r = parent.untranslated_rect_of(element);
                let Some(s) = parent.style_of(element) else {
                    return None;
                };
                if s.display == agent_browser_layout::Display::None
                    || !parent.boxes.contains_key(&element)
                {
                    return None;
                }
                let width = (r.width - s.padding.horizontal() - s.border.horizontal()).max(0.);
                let height = (r.height - s.padding.vertical() - s.border.vertical()).max(0.);
                let mut layout = LayoutTree::compute_document_on_screen(&self.tree, child, width, height, self.screen);
                self.restore_element_scroll(child, &mut layout, true);
                layout.forget_intrinsic_sizes(&mut self.tree);
                self.frame_layouts.insert(child, layout);
            }
        }
        Some(doc)
    }

    fn layout_for_node(&mut self, id: NodeId) -> (&DocumentTree, &mut LayoutTree) {
        if let Some(doc) = self.ensure_frame_layout(id) {
            (&self.tree, self.frame_layouts.get_mut(&doc).unwrap())
        } else {
            self.layout();
            (&self.tree, &mut self.cached_layout.as_mut().unwrap().3)
        }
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
            let edited = self.style_edit.take().filter(|(r, _)| *r == rev);
            let previous = self.cached_layout.take();
            let reused = match (edited, previous) {
                (Some((_, id)), Some((_, w, h, layout))) if w == vw_bits && h == vh_bits =>
                    match id {
                        Some(id) => layout.after_inline_edit(&self.tree, id, &self.web_fonts),
                        None => Some(layout.rematch_styles(&self.tree, &self.web_fonts)),
                    },
                _ => None,
            };
            let mut computed = reused.unwrap_or_else(|| LayoutTree::compute_with_fonts(&self.tree, self.tree.root(), width, height, self.screen, &self.web_fonts));
            self.restore_element_scroll(self.tree.root(), &mut computed, width == self.viewport_width && height == self.viewport_height);
            if width == self.viewport_width && height == self.viewport_height { computed.forget_intrinsic_sizes(&mut self.tree); }
            self.cached_layout = Some((rev, vw_bits, vh_bits, computed));
        }
        &self.cached_layout.as_ref().unwrap().3
    }

    pub fn close(&mut self) {
        self.async_fetch.close();
        self.web_fonts.clear();
        self.update_fonts = None;
        self.font_delivery = None;
        self.parser_script_delivery = None;
        self.media_delivery = None;
        self.resize_delivery = None;
        self.range_text_check = None;
        self.focus_styles = Default::default();
        self.element_scroll.clear();
        self.events.close();
        self.tree.close();
        self.cookies.clear();
        self.frame_layouts.clear();
        self.frame_containers.clear();
        self.current_documents.clear();
        self.parser_blanks.clear();
        self.last_blank_base = None;
        self.last_event_activity.set(None);
        self.frame_policies.clear();
        self.about_base_urls.clear();
        self.cloned_base_urls.clear();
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
        self.pending_resources.clear();
        self.style_events.clear();
        self.load_waiting_for_resources = false;
        self.inline_script_positions.clear();
        self.frame_script_stack.clear();
        self.blob_urls.clear();
        self.virtual_responses.clear();
        self.local_storage.clear();
        self.session_storage.clear();
        self.timer_queue.clear();
        self.animation_index.clear();
        self.timer_index.clear();
    }

    pub fn is_closed(&self) -> bool {
        self.tree.is_closed() || self.events.is_closed()
    }

    pub(crate) fn active_event_target(&self, target: EventTargetId) -> bool {
        let EventTargetId::Node(node) = target else {
            return true;
        };
        if self.frame_containers.is_empty() {
            return true;
        }
        let revision = self.tree.revision();
        if let Some((last, rev, active)) = self.last_event_activity.get()
            && last == node && rev == revision
        {
            return active;
        }
        // Adoption can change this between two listeners. Navigation can replace
        // a document even when its iframe is still in the same tree.
        let mut doc = self.tree.node_document(node);
        let mut active = true;
        while let Some(&(owner, container)) = self.frame_containers.get(&doc) {
            if self.current_documents.get(&container) != Some(&doc)
                || !self.tree.contains(owner, container)
            {
                active = false;
                break;
            }
            doc = owner;
        }
        self.last_event_activity.set(Some((node, revision, active)));
        active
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

    fn fallback_base<'a>(&'a self, doc: NodeId, url: &'a str) -> &'a str {
        self.about_base_urls.get(&doc).map_or(url, String::as_str)
    }

    // about:blank and srcdoc inherit the creator's origin, even when a base
    // element resolves relative URLs onto another origin.
    fn script_client_url(&self, mut doc: NodeId) -> Result<&str, DomError> {
        loop {
            let url = self.tree.document_url(doc)?;
            if matches!(url.split(['?', '#']).next(), Some("about:blank" | "about:srcdoc"))
                && let Some(&(owner, _)) = self.frame_containers.get(&doc)
            {
                doc = owner;
            } else {
                return Ok(url);
            }
        }
    }

    fn base_for_document(&self, doc: NodeId) -> Result<std::borrow::Cow<'_, str>, DomError> {
        let url = self.tree.document_url(doc)?;
        let fallback = self.fallback_base(doc, url);
        let Some(href) = self.tree.first_base_href_in(doc) else {
            return Ok(self.cloned_base_urls.get(&doc).map_or(fallback, String::as_str).into());
        };
        Ok(ada_url::Url::parse(href, Some(fallback)).ok()
            .filter(|base| {
                !matches!(base.protocol(), "data:" | "javascript:")
                    && self.script_policy(doc).is_none_or(|policy| self.script_client_url(doc)
                        .is_ok_and(|client| policy.allows_base_url(client, base.href())))
            })
            .map_or_else(|| fallback.into(), |base| base.href().to_owned().into()))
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
        self.check_timer_capacity()?;
        let key = self.enqueue_task(delay_ms, interval_ms, is_raf, None);
        self.timer_index.insert(key.1, key);
        Ok(key.1)
    }

    fn check_timer_capacity(&self) -> Result<(), DomError> {
        if self.is_closed() {
            return Err(DomError::Closed);
        }
        if self.timer_index.len() + self.animation_index.len() >= self.max_timers {
            return Err(DomError::ResourceLimit(
                "Active timer limit exceeded".to_owned(),
            ));
        }
        Ok(())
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

    pub(super) fn prepare_parser_blank(&mut self, id: NodeId) -> Result<bool, DomError> {
        let owner = self.tree.node_document(id);
        let node = self.tree.get(id)?;
        if self.current_documents.contains_key(&id)
            || self.parser_blanks.contains_key(&id)
            || !node.is_initial_blank_iframe()
            || !self.tree.contains(owner, id)
        {
            return Ok(false);
        }
        let notify =
            self.parser_frame_load_listeners || node.attribute_index_ns(None, "onload").is_some();
        let sandbox = node
            .attribute_index_ns(None, "sandbox")
            .map(|i| node.attributes[i].1.clone());
        let base = self.base_for_document(owner)?;
        let base = self
            .last_blank_base
            .as_ref()
            .filter(|s| s.as_ref() == base.as_ref())
            .cloned()
            .unwrap_or_else(|| Rc::from(base.as_ref()));
        let policy = self.script_policy(owner).cloned().unwrap_or_default();
        self.last_blank_base = Some(base.clone());
        self.parser_blanks.insert(
            id,
            ParserBlank {
                owner,
                base,
                policy,
                sandbox,
            },
        );
        Ok(notify)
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
            let key = self.enqueue_task(0, None, false, None);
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

    fn next_animation_frame(&self) -> u64 {
        self.now_ms.saturating_add(16 - self.now_ms % 16)
    }

    fn enqueue_task(
        &mut self,
        delay_ms: u64,
        interval_ms: Option<u64>,
        is_raf: bool,
        animation_handle: Option<(u64, u32)>,
    ) -> (u64, u64) {
        let id = self.allocate_task_id();
        let due_ms = if is_raf {
            self.next_animation_frame()
        } else {
            self.now_ms.saturating_add(delay_ms)
        };
        let key = (due_ms, id);
        self.timer_queue.insert(
            key,
            ScheduledTimer {
                id,
                due_ms,
                interval_ms,
                is_raf,
                animation_handle,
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

    // Resize and media-query notifications precede rAF, unlike ResizeObserver.
    pub(super) fn take_media_delivery(
        &mut self,
        target_ms: u64,
    ) -> Option<rquickjs::Persistent<Function<'static>>> {
        let callback = self.media_delivery.as_ref()?;
        let rev = self.tree.revision();
        if self.media_revision == Some(rev) {
            return None;
        }
        let due = self.media_due.unwrap_or_else(|| self.next_animation_frame());
        self.media_due = Some(due);
        if due > target_ms || self.timer_queue.first_key_value()
            .is_some_and(|((t, _), task)| *t < due || (*t == due && !task.is_raf))
        {
            return None;
        }
        self.now_ms = self.now_ms.max(due);
        self.media_revision = Some(rev);
        self.media_due = None;
        Some(callback.clone())
    }

    /// Finish a rendering opportunity after callbacks at its deadline, including
    /// when the document did not request an animation frame.
    pub(super) fn rendering_due(&mut self, target_ms: u64) -> bool {
        let revision = self.tree.revision();
        let dirty = (self.tree.focused_element().is_some()
            && self.focus_checked_revision != Some(revision))
            || (self.resize_revision != Some(revision) && (self.resize_delivery.is_some()
                || self.tree.may_remember_intrinsic_sizes()));
        let (due, cutoff) = match self.render_frame_due {
            Some(frame) => frame,
            None if dirty => {
                let frame = (self.next_animation_frame(), u64::MAX);
                self.render_frame_due = Some(frame);
                frame
            }
            None => return false,
        };
        if due > target_ms
            || self
                .timer_queue
                .first_key_value()
                .is_some_and(|(&key, _)| key <= (due, cutoff))
        {
            return false;
        }
        self.render_frame_due = None;
        if !dirty {
            return false;
        }
        self.now_ms = self.now_ms.max(due);
        true
    }

    pub(super) fn take_resize_delivery(
        &mut self,
    ) -> Option<rquickjs::Persistent<Function<'static>>> {
        let revision = self.tree.revision();
        if self.resize_revision == Some(revision) {
            return None;
        }
        self.resize_revision = Some(revision);
        if !self.tree.may_remember_intrinsic_sizes() {
            return self.resize_delivery.clone();
        }
        self.layout();
        self.cached_layout
            .as_ref()
            .unwrap()
            .3
            .remember_intrinsic_sizes(&mut self.tree);
        let docs: Vec<_> = self.current_documents.values().copied().collect();
        for doc in docs {
            if let Some(id) = self.ensure_frame_layout(doc) {
                self.frame_layouts[&id].remember_intrinsic_sizes(&mut self.tree);
            }
        }
        if !self.tree.remembered_sizes.is_empty() {
            let mut sizes = std::mem::take(&mut self.tree.remembered_sizes);
            sizes.retain(|id, _| {
                self.tree.contains(self.tree.node_document(*id), *id)
                    && self.active_event_target(EventTargetId::Node(*id))
            });
            self.tree.remembered_sizes = sizes;
        }
        self.resize_delivery.clone()
    }

    pub(super) fn focus_fixup(&mut self) -> Result<Option<NodeId>, DomError> {
        let revision = self.tree.revision();
        let Some(id) = self.tree.focused_element() else {
            return Ok(None);
        };
        if self.focus_checked_revision == Some(revision) {
            return Ok(None);
        }
        self.focus_checked_revision = Some(revision);
        let connected = self.tree.is_connected(id);
        if connected
            && !self.tree.is_disabled(id)
            && self.tree.get(id).is_ok_and(|node| {
                node.has_attribute("tabindex")
                    || self.tree.is_content_editable(id)
                    || match node.tag_name.as_str() {
                        "a" | "area" => node.has_attribute("href"),
                        "input" | "button" | "select" | "textarea" | "iframe" | "object"
                        | "summary" | "dialog" | "body" => true,
                        "audio" | "video" => node.has_attribute("controls"),
                        _ => false,
                    }
            })
            && self.focus_styles.is_rendered_on_screen(
                &self.tree,
                id,
                self.viewport_width,
                self.viewport_height,
                self.screen,
            )
        {
            return Ok(None);
        }
        self.tree.set_active_element(None)?;
        Ok(connected.then_some(id))
    }

    pub fn pop_next_due_timer(&mut self, target_ms: u64) -> Option<ScheduledTimer> {
        let first = self.timer_queue.first_entry()?;
        if first.key().0 > target_ms {
            return None;
        }
        let mut timer = first.remove();
        if let Some(handle) = timer.animation_handle {
            self.animation_index.remove(&handle);
        } else {
            self.timer_index.remove(&timer.id);
        }
        // A bounded pump can leave overdue tasks behind. Their callbacks run
        // at the current time, not at an old deadline that starves later timers.
        timer.due_ms = self.now_ms.max(timer.due_ms);
        self.now_ms = timer.due_ms;
        if timer.is_raf
            && !self
                .render_frame_due
                .is_some_and(|(due, cutoff)| due == self.now_ms && cutoff != u64::MAX)
        {
            // Callbacks already queued for this frame precede fixup. A task
            // posted by a callback (including a zero-delay timer) follows it.
            self.render_frame_due = Some((self.now_ms, self.next_timer_id - 1));
        }

        if let Some(interval) = timer.interval_ms {
            let step = interval.max(1);
            let mut next_due = self.now_ms.saturating_add(step);
            if self.live_socket_enabled
                && target_ms.saturating_sub(next_due) > step.saturating_mul(2)
            {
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
                let slot = unsafe { rquickjs::qjs::JS_GetModuleRequestDataSlot(ctx.as_raw().as_ptr()) };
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
                        return Err(dom.module_fetch_error(
                            ctx,
                            "Revoked or unknown Blob module URL",
                        ));
                    }
                    let snapshot = rquickjs::Class::<ImportBlob>::from_value(&data)?;
                    snapshot
                        .borrow()
                        .0
                        .module_source(self.source_bytes_limit)
                        .map_err(|e| dom.module_fetch_error(ctx, &e.to_string()))?
                }
            } else if name.starts_with("data:") {
                crate::data_script_source(name, true, self.source_bytes_limit, None, encoding_rs::UTF_8)
                    .map_err(|e| dom.module_fetch_error(ctx, &e.to_string()))?
            } else {
                let timeout = std::time::Duration::from_millis(800);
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
            return Err(state_rc.borrow().module_fetch_error(
                ctx,
                "Module exceeds the source byte limit",
            ));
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
        DomError::SyntaxError(msg) => Exception::throw_dom(ctx, "SyntaxError", &msg),
        DomError::NoModificationAllowed(msg) => {
            Exception::throw_dom(ctx, "NoModificationAllowedError", &msg)
        }
        DomError::Namespace(msg) => Exception::throw_dom(ctx, "NamespaceError", &msg),
        DomError::HierarchyRequest(msg) => Exception::throw_dom(ctx, "HierarchyRequestError", &msg),
        DomError::NotFound(msg) => Exception::throw_dom(ctx, "NotFoundError", &msg),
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

// QuickJS owns these bytes for the lifetime of the buffer; lone surrogates are WTF-8.
fn js_string_bytes<'a>(buffer: &'a rquickjs::CString<'_>) -> &'a [u8] {
    unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast(), buffer.len()) }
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
    match std::str::from_utf8(js_string_bytes(&buffer)) {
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

fn decoded_image_object<'js>(
    ctx: Ctx<'js>,
    image: agent_browser_layout::image_decoder::DecodedImage,
) -> JsResult<Object<'js>> {
    let object = Object::new(ctx.clone())?;
    object.set("width", image.width)?;
    if image.width != image.framebuffer.width || image.height != image.framebuffer.height {
        object.set("pixelWidth", image.framebuffer.width)?;
        object.set("pixelHeight", image.framebuffer.height)?;
    }
    object.set("height", image.height)?;
    object.set(
        "pixels",
        rquickjs::TypedArray::new(ctx, image.framebuffer.pixels.into_flattened())?,
    )?;
    Ok(object)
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

// The event path and listener snapshot are internal lists. Install the numbers as
// own array elements without invoking indexed setters on the page's Array.prototype.
pub(crate) fn event_array<'js>(
    ctx: Ctx<'js>,
    ids: impl Iterator<Item = i64>,
) -> JsResult<rquickjs::Value<'js>> {
    use rquickjs::qjs;
    let values: Vec<_> = ids.map(|id| qjs::JS_NewFloat64(id as f64)).collect();
    let count = i32::try_from(values.len())
        .map_err(|_| Exception::throw_range(&ctx, "Event list too large"))?;
    // The engine consumes the values on success and failure. Numbers hold no references.
    unsafe {
        let array = qjs::JS_NewArrayFrom(ctx.as_raw().as_ptr(), count, values.as_ptr());
        if qjs::JS_IsException(array) {
            return Err(JsError::Exception);
        }
        Ok(rquickjs::Value::from_raw(ctx, array))
    }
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
    Ok(Some(unsafe { bytes.as_bytes() }.unwrap_or_default().to_vec()))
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

// Plain messages containing only primitive data can be copied without a graph table.
// Inspect descriptors so falling back to the graph algorithm never runs a getter twice.
fn clone_flat_record<'js>(
    ctx: Ctx<'js>,
    input: Object<'js>,
    prototype: Object<'js>,
    destination: Object<'js>,
) -> JsResult<Option<Object<'js>>> {
    use rquickjs::qjs;
    let raw = ctx.as_raw().as_ptr();
    unsafe {
        if qjs::JS_GetClassID(input.as_raw()) != qjs::JS_GetClassID(prototype.as_raw())
            || input.get_prototype().is_some_and(|p| p != prototype)
        {
            return Ok(None);
        }
        let copy = Object::new_proto(ctx.clone(), Some(&destination))?;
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

#[inline]
fn child_mutation_work(
    dom: &DomState,
    pid: NodeId,
    cid: NodeId,
    removing: bool,
) -> Result<[Vec<u64>; 3], DomError> {
    let mut upgrades = Vec::new();
    let mut scripts = Vec::new();
    let mut frames = Vec::new();
    let node = dom.tree.get(cid)?;
    let pending_scripts = !removing && !dom.unstarted_scripts.is_empty();
    let pending_upgrades = !removing && !dom.upgrade_tags.is_empty() && dom.tree.custom_element_count() != 0;
    let can_upgrade = |n: &agent_browser_dom::DocumentNode| {
        pending_upgrades && !dom.tree.is_defined(n.id) && dom.upgrade_tags.contains(&n.tag_name)
    };
    if (pending_scripts
        || can_upgrade(node)
        || matches!(node.tag_name.as_str(), "iframe" | "link" | "meta")
        || !node.children.is_empty())
        && (removing || dom.tree.contains(dom.tree.node_document(pid), pid))
    {
        let mut stack = Vec::new();
        let mut next = Some(node);
        while let Some(node) = next {
            if can_upgrade(node) {
                upgrades.push(node.id.0);
            }
            if node.tag_name == "iframe" && node.is_html_element() {
                frames.push(node.id.0);
            } else if !removing && (node.stylesheet_href().is_some()
                || node.is_html_element() && node.tag_name == "meta")
                || pending_scripts && dom.unstarted_scripts.contains(&node.id)
            {
                scripts.push(node.id.0);
            }
            dom.tree.push_shadow_including_children(node, &mut stack);
            next = stack.pop().map(|id| dom.tree.get(id)).transpose()?;
        }
        if pending_scripts && dom.unstarted_scripts.contains(&pid) {
            scripts.push(pid.0);
        }
    }
    Ok([scripts, frames, upgrades])
}

fn frame_context<'js>(ctx: &Ctx<'js>, win: &Object<'js>, doc: NodeId) -> JsResult<Ctx<'js>> {
    // The Window and document ID must match. The caller holds their runtime lock.
    let raw = unsafe {
        rquickjs::qjs::JS_GetFrameContext(ctx.as_raw().as_ptr(), win.as_raw(), doc.0)
    };
    Ok(unsafe { Ctx::from_raw(std::ptr::NonNull::new(raw).ok_or(JsError::Exception)?) })
}

// QuickJS expects a terminated buffer but parses its explicit length, including NUL in literals.
pub(crate) fn eval_classic(
    ctx: &Ctx<'_>,
    mut source: Vec<u8>,
    filename: &std::ffi::CStr,
) -> JsResult<()> {
    use rquickjs::qjs;
    let len = source.len();
    source.push(0);
    unsafe {
        let raw = ctx.as_raw().as_ptr();
        let value = qjs::JS_Eval(
            raw, source.as_ptr().cast(), len as _, filename.as_ptr(), qjs::JS_EVAL_TYPE_GLOBAL as _,
        );
        if qjs::JS_IsException(value) {
            return Err(JsError::Exception);
        }
        qjs::JS_FreeValue(raw, value);
    }
    Ok(())
}

fn add_response_csp(policy: &mut ContentSecurityPolicy, headers: Option<&str>) {
    for (key, value) in headers
        .into_iter()
        .flat_map(str::lines)
        .filter_map(|s| s.split_once(':'))
    {
        if key.eq_ignore_ascii_case("content-security-policy") {
            policy.add_policy_header(value);
        }
    }
}

fn parse_frame<'js>(
    state: &Rc<RefCell<DomState>>,
    ctx: &Ctx<'js>,
    markup: String,
    url: &str,
    scripting: bool,
    container: Option<NodeId>,
    headers: Option<&str>,
    source_limit: usize,
) -> JsResult<(NodeId, Option<Function<'js>>, bool)> {
    let mut dom = state.borrow_mut();
    let inherited_from = container.map(|id| dom.tree.node_document(id));
    let snapshot = container.and_then(|id| dom.parser_blanks.remove(&id)).filter(|blank| {
        Some(blank.owner) == inherited_from && url.split(['?', '#']).next() == Some("about:blank")
    });
    let initial_load_fired = snapshot.is_some();
    let (base, mut policy) = match snapshot {
        Some(blank) => (Some(blank.base), blank.policy),
        None => (None, inherited_from.and_then(|doc| dom.script_policy(doc)).cloned().unwrap_or_default()),
    };
    add_response_csp(&mut policy, headers);
    let (doc, parser) = dom
        .tree
        .start_frame_parser_with_scripting(markup, url, scripting)
        .map_err(|e| throw_dom_err(ctx, e))?;
    if let Some(owner) = inherited_from
        && matches!(
            url.split(['?', '#']).next(),
            Some("about:blank" | "about:srcdoc")
        )
    {
        let base = match base {
            Some(base) => base.to_string(),
            None => dom.base_for_document(owner).map_err(|e| throw_dom_err(ctx, e))?.into_owned(),
        };
        dom.about_base_urls.insert(doc, base);
    }
    if !policy.is_empty() {
        dom.frame_policies.insert(doc, policy);
    }
    let Some(mut parser) = parser else {
        return Ok((doc, None, initial_load_fired));
    };
    drop(dom);
    let state = state.clone();
    let parse_deadline = std::time::Instant::now() + std::time::Duration::from_millis(900);
    let filename = std::ffi::CString::new(url)?;
    let run = Function::new(
        ctx.clone(),
        rquickjs::function::MutFn::new(move |ctx: Ctx<'js>, win: Object<'js>, fire_script: Function<'js>, blank_frame: Function<'js>, shadows: Function<'js>| {
            use rquickjs::qjs;
            let mut dom = state.borrow_mut();
            loop {
                let next = parser.advance(&mut dom.tree).map_err(|e| throw_dom_err(&ctx, e))?;
                if !dom.tree.pending_shadow_roots.is_empty() {
                    drop(dom);
                    shadows.call::<_, ()>(())?;
                    dom = state.borrow_mut();
                }
                let Some(id) = next else { break };
                let node = dom.tree.get(id).map_err(|e| throw_dom_err(&ctx, e))?;
                if node.tag_name == "iframe" {
                    if !dom.prepare_parser_blank(id).map_err(|e| throw_dom_err(&ctx, e))? { continue; }
                    drop(dom);
                    blank_frame.call::<_, ()>((id.0,))?;
                    dom = state.borrow_mut();
                    if !dom.active_event_target(EventTargetId::Node(doc)) { break; }
                    continue;
                }
                if node.tag_name == "link" {
                    dom.load_linked_style(id, source_limit, Some(parse_deadline.saturating_duration_since(std::time::Instant::now())));
                    continue;
                }
                if node.tag_name == "meta" {
                    let value = node.get_attribute("content").unwrap_or("").to_owned();
                    let policy = dom.frame_policies.entry(doc).or_default();
                    let was_allowed = policy.allows_eval();
                    policy.add_policy(&value);
                    if was_allowed && !policy.allows_eval() {
                        let reporter = eval_reporter(&ctx, state.clone(), doc);
                        // Deny eval even if allocating the violation reporter failed.
                        let result = unsafe {
                            qjs::JS_SetFrameEvalReporter(ctx.as_raw().as_ptr(), win.as_raw(), doc.0,
                                reporter.as_ref().map_or(qjs::JS_NULL, |f| f.as_raw()))
                        };
                        if result < 0 { return Err(JsError::Exception); }
                        reporter?;
                    }
                    continue;
                }
                if !scripting || !dom.tree.contains(doc, id)
                    || crate::script_kind(node) != Some(crate::ScriptKind::Classic)
                    || crate::skip_classic_script(node)
                {
                    continue;
                }
                let external = node.script_src().is_some();
                let loaded;
                let (code, filename, options, muted) = if let Some(src) = node.script_src() {
                    // Async and deferred scripts do not execute at parser checkpoints.
                    if node.is_html_element() && (node.has_attribute("async") || node.has_attribute("defer")) {
                        continue;
                    }
                    let base = dom.base_for_document(doc).map_err(|e| throw_dom_err(&ctx, e))?;
                    let resolved = (!src.is_empty()).then(|| ada_url::Url::parse(src, Some(&base)).ok()).flatten();
                    let client = dom.script_client_url(doc).map_err(|e| throw_dom_err(&ctx, e))?;
                    let fetched = ParsedUrl::parse(client).ok().zip(resolved).and_then(|(client, url)| {
                        dom.fetch_registered_classic(id, client, url.href().to_owned(), source_limit,
                            std::time::Duration::from_millis(900)).ok()
                    });
                    let Some(script) = fetched else {
                        drop(dom);
                        fire_script.call::<_, ()>((win.clone(), id.0, "error"))?;
                        dom = state.borrow_mut();
                        if !dom.active_event_target(EventTargetId::Node(doc)) { break; }
                        continue;
                    };
                    loaded = std::ffi::CString::new(script.url)?;
                    (script.code, &loaded, Some(script.fetch_options), script.muted)
                } else {
                    let code = dom.tree.child_text_content(id).map_err(|e| throw_dom_err(&ctx, e))?;
                    if code.is_empty() || code.len() > source_limit { continue; }
                    if dom.frame_policies.contains_key(&doc) {
                        let nonce = inserted_scripts::script_attribute(node, "nonce").map(str::to_owned);
                        if !dom.check_inline_script(doc, id, nonce.as_deref(), &code)
                            .map_err(|e| throw_dom_err(&ctx, e))? { continue; }
                    }
                    (code, &filename, None, false)
                };
                let child = frame_context(&ctx, &win, doc)?;
                dom.frame_script_stack.push((doc, id));
                drop(dom);
                let result = compile_with_fetch_options(&child, options.as_ref(), || {
                    eval_classic(&child, code.into_bytes(), filename)
                });
                state.borrow_mut().frame_script_stack.pop();
                if let Err(err) = result {
                    if !matches!(err, JsError::Exception) { return Err(err); }
                    let location = if muted { None } else {
                        state.borrow().error_location(&child, qjs::JS_EXCEPTION)?
                    };
                    let thrown = child.catch();
                    let value = if muted { rquickjs::Value::new_null(ctx.clone()) } else { thrown };
                    ctx.globals().get::<_, Function>("__agentBrowserReportError")?.call::<_, ()>((
                        value, location, muted, win.clone(),
                    ))?;
                }
                if external && state.borrow().active_event_target(EventTargetId::Node(doc)) {
                    fire_script.call::<_, ()>((win.clone(), id.0, "load"))?;
                }
                dom = state.borrow_mut();
                if !dom.active_event_target(EventTargetId::Node(doc)) { break; }
            }
            Ok(())
        }),
    )?;
    Ok((doc, Some(run), initial_load_fired))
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

// Policies accumulate in the document, not on the element. Removing or editing
// an already applied meta element must never revoke an earlier restriction.
fn csp_meta_content(tree: &DocumentTree, id: NodeId) -> Option<&str> {
    let node = tree.get(id).ok()?;
    let attr = |name| {
        node.attribute_index_ns(None, name)
            .map(|i| node.attributes[i].1.as_str())
    };
    if !node.is_html_element()
        || node.tag_name != "meta"
        || !attr("http-equiv")?.eq_ignore_ascii_case("content-security-policy")
        || !tree.contains_in_scope(tree.node_document(id), id, false)
    {
        return None;
    }
    let mut parent = node.parent;
    while let Some(id) = parent {
        let ancestor = tree.get(id).ok()?;
        if ancestor.is_html_element() && ancestor.tag_name == "head" {
            return attr("content");
        }
        parent = ancestor.parent;
    }
    None
}

fn apply_meta_policy<'js>(
    ctx: &Ctx<'js>,
    state: &Rc<RefCell<DomState>>,
    host: &Object<'js>,
    id: NodeId,
) -> JsResult<()> {
    let dom = state.borrow();
    if csp_meta_content(&dom.tree, id).is_none() {
        return Ok(());
    }
    let doc = dom.tree.node_document(id);
    let main = doc == dom.tree.root();
    drop(dom);
    let frame = if main {
        None
    } else {
        let script_window: Function = host.get("scriptWindow")?;
        let Some(window) = script_window.call::<_, Option<Object>>((doc.0,))? else {
            return Ok(());
        };
        Some(window)
    };
    let mut dom = state.borrow_mut();
    if dom.tree.node_document(id) != doc {
        return Ok(());
    }
    let Some(content) = csp_meta_content(&dom.tree, id).map(str::to_owned) else {
        return Ok(());
    };
    let policy = if main {
        &mut dom.csp
    } else {
        dom.frame_policies.entry(doc).or_default()
    };
    let was_allowed = policy.allows_eval();
    policy.add_policy(&content);
    let block = was_allowed && !policy.allows_eval();
    drop(dom);
    if block {
        if let Some(window) = frame {
            let reporter = eval_reporter(ctx, state.clone(), doc);
            // Deny compilation even if the reporting callback cannot be allocated.
            let result = unsafe {
                rquickjs::qjs::JS_SetFrameEvalReporter(
                    ctx.as_raw().as_ptr(),
                    window.as_raw(),
                    doc.0,
                    reporter
                        .as_ref()
                        .map_or(rquickjs::qjs::JS_NULL, |f| f.as_raw()),
                )
            };
            if result < 0 {
                return Err(JsError::Exception);
            }
            reporter?;
        } else {
            block_eval(ctx, state.clone())?;
        }
    }
    Ok(())
}

pub(crate) fn deliver_parser_script<'js>(
    ctx: &Ctx<'js>,
    state: &Rc<RefCell<DomState>>,
    id: NodeId,
    doc: NodeId,
    loaded: Option<inserted_scripts::Loaded>,
) -> JsResult<()> {
    let delivery = state
        .borrow()
        .parser_script_delivery
        .clone()
        .ok_or(JsError::Unknown)?;
    let st = state.clone();
    // The source stays in Rust. The private delivery callback supplies the live
    // frame and resumes the stream only after execution and the element event.
    let run = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, window: Option<Object<'js>>| {
            let Some(script) = &loaded else {
                return Ok(false);
            };
            let filename = std::ffi::CString::new(script.url.as_str())?;
            let child;
            let mut dom = st.borrow_mut();
            let (realm, outer) = if let Some(window) = &window {
                child = frame_context(&ctx, window, doc)?;
                dom.frame_script_stack.push((doc, id));
                (&child, None)
            } else {
                (&ctx, dom.current_script.replace(id))
            };
            drop(dom);
            let result = compile_with_fetch_options(realm, Some(&script.fetch_options), || {
                eval_classic(realm, script.code.as_bytes().to_vec(), &filename)
            })
            .or_else(|error| {
                if !matches!(error, JsError::Exception) {
                    return Err(error);
                }
                let location = if script.muted {
                    None
                } else {
                    st.borrow().error_location(realm, rquickjs::qjs::JS_EXCEPTION)?
                };
                let thrown = realm.catch();
                let value = if script.muted {
                    rquickjs::Value::new_null(ctx.clone())
                } else {
                    thrown
                };
                ctx.globals()
                    .get::<_, Function>("__agentBrowserReportError")?
                    .call::<_, ()>((value, location, script.muted, window.clone()))
            });
            let mut dom = st.borrow_mut();
            if window.is_some() {
                dom.frame_script_stack.pop();
            } else {
                dom.current_script = outer;
            }
            drop(dom);
            result?;
            Ok::<_, JsError>(true)
        },
    )?;
    delivery.restore(ctx)?.call((id.0, doc.0, run))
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
    extern "C" fn release_named_revision(revision: *const u64) {
        // Each named-properties object owns one strong reference to this page's counter.
        drop(unsafe { Rc::from_raw(revision.cast::<std::cell::Cell<u64>>()) });
    }
    let revision = state.borrow().tree.window_name_revision();
    host.set(
        "windowProperties",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, proto: Object<'js>, resolve: Function<'js>| unsafe {
                // Cell<u64> has the layout of u64. Rust and QuickJS access it on the same thread.
                let owner = Rc::into_raw(revision.clone()).cast::<u64>();
                let obj = rquickjs::qjs::JS_NewWindowProperties(
                    ctx.as_raw().as_ptr(),
                    proto.as_raw(),
                    resolve.as_raw(),
                    owner,
                    release_named_revision,
                );
                if rquickjs::qjs::JS_IsException(obj) {
                    release_named_revision(owner);
                    return Err(JsError::Exception);
                }
                Ok(rquickjs::Value::from_raw(ctx, obj))
            },
        )?,
    )?;
    let st = state.clone();
    host.set(
        "windowNamedItems",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, root: u64, key: rquickjs::String<'js>| {
                let buffer = key.clone().to_cstring()?;
                let dom = st.borrow();
                let items = match std::str::from_utf8(js_string_bytes(&buffer)) {
                    Ok(key) => dom.tree.window_named_items(NodeId(root), key, None),
                    Err(_) => {
                        let units = string_units(&ctx, &key)?;
                        dom.tree.window_named_items(
                            NodeId(root),
                            &String::from_utf16_lossy(&units),
                            Some(&units),
                        )
                    }
                }
                .map_err(|e| throw_dom_err(&ctx, e))?;
                match items {
                    Some(items) => event_array(ctx, items.into_iter()),
                    None => Ok(rquickjs::Value::new_null(ctx)),
                }
            },
        )?,
    )?;
    let st = state.clone();
    host.set(
        "frameName",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>,
                  doc: u64,
                  value: rquickjs::function::Opt<rquickjs::String<'js>>| {
                let mut dom = st.borrow_mut();
                let doc = NodeId(doc);
                let container = dom.frame_containers.get(&doc).map(|&(_, id)| id);
                if let Some(id) = container
                    && dom.current_documents.get(&id) == Some(&doc)
                {
                    if let Some(value) = value.0 {
                        let name = match value.to_string() {
                            Ok(name) => (name, None),
                            Err(JsError::Utf8(_)) => {
                                let units = string_units(&ctx, &value)?;
                                (String::from_utf16_lossy(&units), Some(units))
                            }
                            Err(e) => return Err(e),
                        };
                        dom.tree
                            .set_frame_name(id, Some(name))
                            .map_err(|e| throw_dom_err(&ctx, e))?;
                        return Ok(rquickjs::Value::new_undefined(ctx));
                    }
                    let (name, units) = dom.tree.frame_name(id);
                    if let Some(units) = units {
                        return js_utf16(ctx, units);
                    }
                    return Ok(rquickjs::String::from_str(ctx, name)?.into_value());
                }
                Ok(rquickjs::String::from_str(ctx, "")?.into_value())
            },
        )?,
    )?;
    let st = state.clone();
    host.set("newFrameWindow", Function::new(ctx.clone(), move |ctx: Ctx<'js>, fields: Object<'js>, accessors: Object<'js>, id: u64, attribute: Function<'js>, prototype: Function<'js>, names: Object<'js>| unsafe {
        let reporter = if st.borrow().frame_policies.get(&NodeId(id)).is_some_and(|p| !p.allows_eval()) {
            Some(eval_reporter(&ctx, st.clone(), NodeId(id))?)
        } else { None };
        let win = rquickjs::qjs::JS_NewFrameWindow(ctx.as_raw().as_ptr(), fields.as_raw(), accessors.as_raw(), id, attribute.as_raw(),
            reporter.as_ref().map_or(rquickjs::qjs::JS_UNDEFINED, |f| f.as_raw()), prototype.as_raw(), names.as_raw());
        if rquickjs::qjs::JS_IsException(win) { return Err(JsError::Exception); }
        Ok(rquickjs::Value::from_raw(ctx, win))
    })?)?;
    host.set("frameBuiltins", Function::new(ctx.clone(), |ctx: Ctx<'js>, win: Object<'js>, id: u64| unsafe {
        let value = rquickjs::qjs::JS_GetFrameBuiltins(ctx.as_raw().as_ptr(), win.as_raw(), id);
        if rquickjs::qjs::JS_IsException(value) { return Err(JsError::Exception); }
        Ok(rquickjs::Value::from_raw(ctx, value))
    })?)?;
    host.set("frameEventFactory", Function::new(ctx.clone(), |ctx: Ctx<'js>, win: Object<'js>, id: u64| {
        // Evaluate only the embedded factory. Page eval and Function stay subject to the frame's CSP.
        frame_context(&ctx, &win, NodeId(id))?.eval::<Function<'js>, _>(include_str!("event_interfaces.js"))
    })?)?;
    host.set("frameMediaFactory", Function::new(ctx.clone(), |ctx: Ctx<'js>, win: Object<'js>, id: u64| {
        frame_context(&ctx, &win, NodeId(id))?.eval::<Function<'js>, _>(include_str!("media_query_list.js"))
    })?)?;
    host.set("frameResizeFactory", Function::new(ctx.clone(), |ctx: Ctx<'js>, win: Object<'js>, id: u64| {
        frame_context(&ctx, &win, NodeId(id))?.eval::<Function<'js>, _>(include_str!("resize_interfaces.js"))
    })?)?;
    host.set("frameCanvasPathFactory", Function::new(ctx.clone(), |ctx: Ctx<'js>, win: Object<'js>, id: u64| {
        frame_context(&ctx, &win, NodeId(id))?.eval::<Function<'js>, _>(include_str!("canvas_path.js"))
    })?)?;
    host.set("frameGeometryFactory", Function::new(ctx.clone(), |ctx: Ctx<'js>, win: Object<'js>, id: u64| {
        frame_context(&ctx, &win, NodeId(id))?.eval::<Function<'js>, _>(include_str!("geometry_interfaces.js"))
    })?)?;
    host.set("frameStyleFactory", Function::new(ctx.clone(), |ctx: Ctx<'js>, win: Object<'js>, id: u64| {
        let realm = frame_context(&ctx, &win, NodeId(id))?;
        #[cfg(native_bootstrap)]
        {
            let module = unsafe { rquickjs::Module::load(realm, include_bytes!(concat!(env!("OUT_DIR"), "/style-interfaces.qjs"))) }?;
            let (module, evaluated) = module.eval()?;
            evaluated.finish::<()>()?;
            module.get::<_, Function<'js>>("default")
        }
        #[cfg(not(native_bootstrap))]
        realm.eval::<Function<'js>, _>(include_str!("style_interfaces.js"))
    })?)?;
    host.set("frameWindowConstructor", Function::new(ctx.clone(), |ctx: Ctx<'js>, win: Object<'js>, id: u64| {
        frame_context(&ctx, &win, NodeId(id))?.eval::<Function<'js>, _>(
            "(TypeError => class Window { constructor() { throw new TypeError('Illegal constructor'); } })"
        )
    })?)?;
    host.set("frameTargetFactory", Function::new(ctx.clone(), |ctx: Ctx<'js>, win: Object<'js>, id: u64| {
        frame_context(&ctx, &win, NodeId(id))?.eval::<Function<'js>, _>(include_str!("event_target.js"))
    })?)?;
    host.set("abortDependents", Function::new(ctx.clone(), |ctx: Ctx<'js>, set: Object<'js>| unsafe {
        let value = rquickjs::qjs::JS_GetWeakSetKeys(ctx.as_raw().as_ptr(), set.as_raw());
        if rquickjs::qjs::JS_IsException(value) { return Err(JsError::Exception); }
        Ok(rquickjs::Value::from_raw(ctx, value))
    })?)?;
    host.set("validateHtmlQName", Function::new(ctx.clone(), |ctx: Ctx<'js>, name: String| {
        DocumentTree::validate_qualified_name(Some(agent_browser_dom::HTML_NAMESPACE), &name)
            .map(|_| ()).map_err(|e| match e {
                DomError::InvalidInput(msg) => Exception::throw_dom(&ctx, "InvalidCharacterError", &msg),
                other => throw_dom_err(&ctx, other),
            })
    })?)?;
    let st = state.clone();
    host.set("checkCreatedElement", Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64, local: String, prefix: Option<String>| {
        let mut dom = st.borrow_mut();
        let tree = &mut dom.tree;
        let id = NodeId(id);
        let node = tree.get(id).map_err(|e| throw_dom_err(&ctx, e))?;
        if !node.is_html_element() {
            return Err(Exception::throw_type(&ctx, "Constructor must return an HTML element"));
        }
        if !node.attributes.is_empty() || !node.children.is_empty() || node.parent.is_some()
            || tree.node_document(id) != tree.root() || node.tag_name != local {
            return Err(Exception::throw_dom(&ctx, "NotSupportedError", "Constructor returned an element with unexpected state"));
        }
        if node.prefix() != prefix.as_deref() {
            tree.set_constructed_prefix(id, prefix.as_deref()).map_err(|e| throw_dom_err(&ctx, e))?;
        }
        Ok(())
    })?)?;
    host.set("validCustomName", Function::new(ctx.clone(), |name: String| {
        agent_browser_dom::tree::valid_custom_element_name(&name)
    })?)?;
    host.set(
        "isConstructor",
        Function::new(ctx.clone(), |value: rquickjs::Value<'js>| {
            value.is_constructor()
        })?,
    )?;
    let st = state.clone();
    host.set("registerUpgradeTag", Function::new(ctx.clone(), move |tag: String| {
        st.borrow_mut().upgrade_tags.insert(tag);
    })?)?;
    let st = state.clone();
    host.set(
        "customElementCandidates",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, root: u64, shadow: bool, tag: Option<String>| {
                let dom = st.borrow();
                let mut result = Vec::new();
                if tag.as_ref().map_or_else(|| dom.tree.custom_element_count() != 0,
                    |tag| dom.tree.has_custom_element_tag(tag)) {
                    let root = NodeId(root);
                    let mut stack = if shadow {
                        dom.tree
                            .children_of(root)
                            .map_err(|e| throw_dom_err(&ctx, e))?
                            .iter()
                            .rev()
                            .copied()
                            .filter(|id| dom.tree.is_shadow_child(*id))
                            .collect()
                    } else {
                        vec![root]
                    };
                    while let Some(id) = stack.pop() {
                        let node = dom.tree.get(id).map_err(|e| throw_dom_err(&ctx, e))?;
                        if id != root && node.kind == agent_browser_dom::NodeKind::Document {
                            continue;
                        }
                        if tag.as_ref().map_or_else(
                            || dom.upgrade_tags.contains(&node.tag_name),
                            |tag| tag == &node.tag_name,
                        ) && !dom.tree.is_defined(id)
                        {
                            result.push(id.0);
                        }
                        dom.tree.push_shadow_including_children(node, &mut stack);
                    }
                }
                Ok::<_, JsError>(result)
            },
        )?,
    )?;
    let st = state.clone();
    host.set("setIsValue", Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64, name: rquickjs::String<'js>| {
        st.borrow_mut().tree.initialize_is_value(NodeId(id), string_units(&ctx, &name)?).map_err(|e| throw_dom_err(&ctx, e))
    })?)?;
    let st = state.clone();
    host.set("isValue", Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64| {
        st.borrow().tree.is_value(NodeId(id)).map(|v| js_utf16(ctx, v)).transpose()
    })?)?;
    let st = state.clone();
    host.set("finishCustomElement", Function::new(ctx.clone(), move |id: u64, form: bool| {
        st.borrow_mut().tree.finish_custom_element(NodeId(id), form);
    })?)?;
    let st = state.clone();
    host.set("handlerEnvironment", Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64| {
        let id = NodeId(id);
        let dom = st.borrow();
        let doc = dom.tree.node_document(id);
        let form = dom.tree.form_owner(id).map_err(|e| throw_dom_err(&ctx, e))?;
        event_array(ctx, [doc.0 as i64, form.map_or(0, |id| id.0 as i64)].into_iter())
    })?)?;
    let st = state.clone();
    host.set("labelControl", Function::new(ctx.clone(), move |ctx: Ctx<'js>, label: u64| {
        st.borrow().tree.label_control(NodeId(label)).map(|v| v.map_or(0, |id| id.0))
            .map_err(|e| throw_dom_err(&ctx, e))
    })?)?;
    let st = state.clone();
    host.set("controlLabels", Function::new(ctx.clone(), move |ctx: Ctx<'js>, control: u64| {
        let ids = st.borrow().tree.control_labels(NodeId(control)).map_err(|e| throw_dom_err(&ctx, e))?;
        event_array(ctx, ids.into_iter().map(|id| id.0 as i64))
    })?)?;
    let st = state.clone();
    host.set("listedControls", Function::new(ctx.clone(), move |ctx: Ctx<'js>, owner: u64| {
        let ids = st.borrow().tree.listed_controls(NodeId(owner)).map_err(|e| throw_dom_err(&ctx, e))?;
        event_array(ctx, ids.into_iter().map(|id| id.0 as i64))
    })?)?;
    let st = state.clone();
    host.set("validationCandidates", Function::new(ctx.clone(), move |ctx: Ctx<'js>, form: u64| {
        let ids = st.borrow().tree.validation_candidates(NodeId(form)).map_err(|e| throw_dom_err(&ctx, e))?;
        event_array(ctx, ids.into_iter().map(|id| id.0 as i64))
    })?)?;
    let st = state.clone();
    host.set("inSameTree", Function::new(ctx.clone(), move |ctx: Ctx<'js>, a: u64, b: u64| {
        st.borrow().tree.in_same_tree(NodeId(a), NodeId(b)).map_err(|e| throw_dom_err(&ctx, e))
    })?)?;
    let handler_state = state.clone();
    host.set("compileEventHandler", Function::new(ctx.clone(), move |ctx: Ctx<'js>, win: Option<Object<'js>>, doc_id: u64,
        source: rquickjs::String<'js>, doc: rquickjs::Value<'js>, form: rquickjs::Value<'js>, element: rquickjs::Value<'js>| {
        let id = NodeId(doc_id);
        let realm = if id == handler_state.borrow().tree.root() { ctx } else {
            let window = win.ok_or_else(|| Exception::throw_type(&ctx, "Missing handler window"))?;
            frame_context(&ctx, &window, id)?
        };
        let filename = std::ffi::CString::new(handler_state.borrow().tree.document_url(NodeId(doc_id)).map_err(|e| throw_dom_err(&realm, e))?)?;
        let source = source.to_cstring()?;
        unsafe {
            let func = rquickjs::qjs::JS_CompileEventHandler(realm.as_raw().as_ptr(), source.as_ptr(), source.len() as _, filename.as_ptr(),
                doc.as_raw(), form.as_raw(), element.as_raw());
            if rquickjs::qjs::JS_IsException(func) { return Err(JsError::Exception); }
            Ok(rquickjs::Value::from_raw(realm, func))
        }
    })?)?;
    host.set("frameAbortFactory", Function::new(ctx.clone(), |ctx: Ctx<'js>, win: Object<'js>, id: u64| {
        frame_context(&ctx, &win, NodeId(id))?.eval::<Function<'js>, _>(include_str!("abort_interfaces.js"))
    })?)?;
    host.set("framePortFactory", Function::new(ctx.clone(), |ctx: Ctx<'js>, win: Object<'js>, id: u64| {
        frame_context(&ctx, &win, NodeId(id))?.eval::<Function<'js>, _>(include_str!("message_ports.js"))
    })?)?;
    host.set("bindingCallerWindow", Function::new(ctx.clone(), |ctx: Ctx<'js>| unsafe {
        let global = rquickjs::qjs::JS_GetBindingCallerGlobal(ctx.as_raw().as_ptr());
        rquickjs::Value::from_raw(ctx, global)
    })?)?;
    host.set("callbackDocument", Function::new(ctx.clone(), |obj: Object<'js>| unsafe {
        rquickjs::qjs::JS_GetObjectDocument(obj.as_raw())
    })?)?;
    host.set("callbackWindow", Function::new(ctx.clone(), |ctx: Ctx<'js>, func: Function<'js>| unsafe {
        let global = rquickjs::qjs::JS_GetCallbackGlobal(ctx.as_raw().as_ptr(), func.as_raw());
        if rquickjs::qjs::JS_IsException(global) { return Err(JsError::Exception); }
        Ok(rquickjs::Value::from_raw(ctx, global))
    })?)?;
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
    let error_state = state.clone();
    host.set("errorDetails", Function::new(ctx.clone(), move |ctx: Ctx<'js>, error: rquickjs::Value<'js>, caller: bool| {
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
            match unsafe { qjs::JS_GetOwnProperty(raw, desc.as_mut_ptr(), error.as_raw(), qjs::JS_ATOM_message as _) } {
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
    })?)?;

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
                    encoding_rs::Encoding::for_label(label.as_bytes()).unwrap_or(encoding_rs::UTF_8)
                        .decode(bytes).0.into_owned()
                } else {
                    agent_browser_dom::decode_document(bytes, None, false, None).0.into_owned()
                }
            },
        )?,
    )?;
    host.set("normalizeGrid", Function::new(ctx.clone(), |name: String, value: String| {
        agent_browser_layout::serialize_grid(&agent_browser_layout::grid_components(&name, &value)?)
    })?)?;
    host.set("serializeGrid", Function::new(ctx.clone(), |v: Vec<String>| agent_browser_layout::serialize_grid(&v))?)?;
    host.set(
        "spacingComponents",
        Function::new(ctx.clone(), |name: String, value: String| agent_browser_layout::spacing_components(&name, &value))?,
    )?;
    host.set(
        "registerFontUpdate",
        Function::new(ctx.clone(), {
            let state = state.clone();
            move |ctx: Ctx<'js>, update: Function<'js>| {
                state.borrow_mut().update_fonts = Some(rquickjs::Persistent::save(&ctx, update));
            }
        })?,
    )?;
    host.set(
        "fontFamilies",
        Function::new(ctx.clone(), |css: String| {
            agent_browser_layout::font_face::families(&css)
        })?,
    )?;
    host.set(
        "fontQuery",
        Function::new(ctx.clone(), |css: String| {
            let font = agent_browser_layout::parse_css_font_shorthand(&css)?;
            let names = agent_browser_layout::font_face::families(&font.font_family)?;
            Some(rquickjs::convert::List((font.font_style, names)))
        })?,
    )?;
    host.set(
        "fontStyleRank",
        Function::new(ctx.clone(), |requested: String, face: String| {
            agent_browser_layout::font_face::style_rank(&requested, &face)
        })?,
    )?;
    host.set(
        "usedFontText",
        Function::new(ctx.clone(), {
            let state = state.clone();
            move |id: u64| {
                let mut dom = state.borrow_mut();
                let (tree, layout) = dom.layout_for_node(NodeId(id));
                let mut uses = std::collections::BTreeMap::<(String, String), String>::new();
                for node in layout.boxes.keys().filter_map(|id| tree.get(*id).ok()) {
                    if !node.kind.is_text() || node.data.trim().is_empty() {
                        continue;
                    }
                    let property = |key| {
                        agent_browser_layout::font_face::inherited_font_property(
                            tree,
                            &layout.styles,
                            node.parent,
                            key,
                        )
                    };
                    if let Some(family) = property("font-family") {
                        uses.entry((
                            family.to_owned(),
                            property("font-style").unwrap_or("normal").to_owned(),
                        ))
                        .or_default()
                        .push_str(&node.data);
                    }
                }
                uses.into_iter()
                    .map(|((family, style), text)| rquickjs::convert::List((family, style, text)))
                    .collect::<Vec<_>>()
            }
        })?,
    )?;
    host.set(
        "fontUrls",
        Function::new(ctx.clone(), |value: String| {
            agent_browser_layout::font_face::font_urls(&value)
        })?,
    )?;
    host.set(
        "fontFamily",
        Function::new(ctx.clone(), |value: String| {
            agent_browser_layout::font_face::script_family(&value)
        })?,
    )?;
    host.set(
        "decodeFont",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, view: rquickjs::TypedArray<'js, u8>| {
                let Some(bytes) = (unsafe { view.as_bytes() }).filter(|b| b.len() <= source_limit)
                else {
                    return Ok(None);
                };
                if bytes.starts_with(b"wOF2") {
                    return agent_browser_layout::font_face::decode_woff2(bytes, source_limit)
                        .map(|decoded| rquickjs::TypedArray::new(ctx, decoded))
                        .transpose();
                }
                Ok(agent_browser_layout::font_face::valid_font(bytes).then_some(view))
            },
        )?,
    )?;
    host.set(
        "setLayoutFont",
        Function::new(ctx.clone(), {
            let state = state.clone();
            move |id: u32,
                  family: String,
                  range: String,
                  style: String,
                  view: Option<rquickjs::TypedArray<'_, u8>>| {
                let mut dom = state.borrow_mut();
                if let Some(view) = view {
                    let Some(bytes) = (unsafe { view.as_bytes() }) else {
                        return false;
                    };
                    if bytes.len() > source_limit
                        || dom
                            .web_fonts
                            .iter()
                            .filter(|(k, _)| **k != id)
                            .map(|(_, f)| f.bytes.len())
                            .sum::<usize>()
                            .saturating_add(bytes.len())
                            > 64 << 20
                    {
                        return false;
                    }
                    let Some(ranges) = agent_browser_layout::font_face::codepoint_ranges(&range)
                    else {
                        return false;
                    };
                    dom.web_fonts.insert(
                        id,
                        agent_browser_layout::font_face::LoadedFont {
                            family,
                            style,
                            bytes: bytes.to_vec(),
                            ranges,
                        },
                    );
                } else if dom.web_fonts.remove(&id).is_none() {
                    return true;
                }
                dom.cached_layout = None;
                true
            }
        })?,
    )?;
    host.set(
        "queueFont",
        Function::new(ctx.clone(), {
            let state = state.clone();
            move |ctx: Ctx<'js>, token: u32, url: String, finish: Function<'js>| {
                let mut dom = state.borrow_mut();
                dom.font_delivery
                    .get_or_insert_with(|| rquickjs::Persistent::save(&ctx, finish));
                dom.queue_font(token, url)
            }
        })?,
    )?;
    host.set(
        "fontLoadingFactory",
        Function::new(ctx.clone(), |ctx: Ctx<'js>| {
            ctx.eval::<Function<'js>, _>(include_str!("font_loading.js"))
        })?,
    )?;
    host.set("fontRuleFactory", Function::new(ctx.clone(), |ctx: Ctx<'js>| {
        ctx.eval::<Function<'js>, _>(include_str!("font_rules.js"))
    })?)?;
    host.set(
        "fontDescriptor",
        Function::new(ctx.clone(), |name: String, value: String| {
            agent_browser_layout::font_face::descriptor(&name, &value)
        })?,
    )?;
    host.set("specifiedColor", Function::new(ctx.clone(), |value: String| {
        agent_browser_layout::style::specified_color(&value)
    })?)?;
    host.set(
        "parseDeclarations",
        Function::new(ctx.clone(), |css: String| {
            agent_browser_layout::style::parse_declarations(&css)
                .into_iter()
                .map(rquickjs::convert::List)
                .collect::<Vec<_>>()
        })?,
    )?;
    host.set(
        "serializeDeclarationBlock",
        Function::new(ctx.clone(), |css: String| {
            agent_browser_layout::style::serialize_declaration_block(&css)
        })?,
    )?;
    host.set(
        "validStyleSelector",
        Function::new(ctx.clone(), |s: String| {
            agent_browser_dom::parse_selector_list(&s).is_ok()
        })?,
    )?;
    host.set(
        "cssRuleBlocks",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, css: String| {
            if css.len() > source_limit {
                return Err(throw_dom_err(
                    &ctx,
                    DomError::ResourceLimit("Stylesheet source limit exceeded".into()),
                ));
            }
            Ok(agent_browser_layout::style::cssom_rule_blocks(&css))
        })?,
    )?;
    let st = state.clone();
    host.set(
        "sheetGeneration",
        Function::new(ctx.clone(), move |id: u64| {
            st.borrow_mut().tree.observe_stylesheet(NodeId(id))
        })?,
    )?;
    let st = state.clone();
    host.set(
        "documentSheetOwners",
        Function::new(ctx.clone(), move |id: u64| {
            st.borrow()
                .tree
                .script_stylesheet_owners_in(NodeId(id))
                .into_iter()
                .map(|id| id.0)
                .collect::<Vec<_>>()
        })?,
    )?;
    let st = state.clone();
    host.set(
        "sheetData",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, id: u64, generation: u64| {
                let dom = st.borrow();
                let tree = &dom.tree;
                let id = NodeId(id);
                if tree.get(id).is_ok_and(|node| node.tag_name == "style") {
                    let source = tree
                        .child_text_content(id)
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    return Ok(Some(rquickjs::convert::List((None, Some(source)))));
                }
                Ok::<_, JsError>(tree.linked_sheet_for_script(id, generation).map(
                    |(url, source)| {
                        rquickjs::convert::List((Some(url.to_owned()), source.map(str::to_owned)))
                    },
                ))
            },
        )?,
    )?;
    let st = state.clone();
    host.set(
        "sheetMedia",
        Function::new(ctx.clone(), move |id: u64, generation: u64| {
            let mut dom = st.borrow_mut();
            let tree = &mut dom.tree;
            let id = NodeId(id);
            (tree.observe_stylesheet(id) == Some(generation)).then(|| {
                tree.get(id).ok().and_then(|node| tree.sheet_media(node)).unwrap_or("").to_owned()
            })
        })?,
    )?;
    let st = state.clone();
    host.set(
        "setSheetMedia",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, id: u64, generation: u64, media: String| {
                st.borrow_mut()
                    .tree
                    .set_sheet_media(NodeId(id), Some(generation), Some(media))
                    .map_err(|e| throw_dom_err(&ctx, e))
            },
        )?,
    )?;
    host.set(
        "parseMedia",
        Function::new(ctx.clone(), |text: String| {
            agent_browser_layout::media::parse_list(&text)
        })?,
    )?;
    let st = state.clone();
    host.set(
        "disableSheet",
        Function::new(
            ctx.clone(),
            move |id: u64, generation: u64, disabled: bool| {
                st.borrow_mut()
                    .tree
                    .disable_stylesheet(NodeId(id), generation, disabled);
            },
        )?,
    )?;
    let st = state.clone();
    host.set(
        "editSheet",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, id: u64, generation: u64, text: String| {
                st.borrow_mut()
                    .tree
                    .edit_stylesheet(NodeId(id), generation, text)
                    .map_err(|e| throw_dom_err(&ctx, e))
            },
        )?,
    )?;
    host.set(
        "cssSupports",
        Function::new(
            ctx.clone(),
            |query: String, value: rquickjs::function::Opt<String>| match value.0 {
                Some(value) => agent_browser_layout::supports_css_value(&query, &value),
                None => agent_browser_layout::evaluate_css_supports(&query, true),
            },
        )?,
    )?;
    let st = state.clone();
    host.set(
        "matchMedia",
        Function::new(
            ctx.clone(),
            move |query: String, width: f64, height: f64, coarse: bool| {
                let screen = st.borrow().screen;
                let viewport = agent_browser_layout::MediaViewport {
                    width: width as f32,
                    height: height as f32,
                    device_pixel_ratio: screen.pixel_ratio,
                    ..Default::default()
                };
                let (queries, matched) =
                    agent_browser_layout::media::parse_on_screen(&query, Some((&viewport, coarse)), (screen.width, screen.height));
                rquickjs::convert::List((queries.join(", "), matched))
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
    host.set(
        "copyErrorStack",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, from: Object<'js>, to: Object<'js>| unsafe {
                rquickjs::qjs::JS_CopyErrorStack(ctx.as_raw().as_ptr(), from.as_raw(), to.as_raw())
            },
        )?,
    )?;
    host.set("cloneClass", Function::new(ctx.clone(), clone_class)?)?;
    host.set(
        "cloneViewLength",
        Function::new(ctx.clone(), clone_view_length)?,
    )?;
    host.set("forbiddenXhrHeaders", crate::FORBIDDEN_XHR_HEADERS.to_vec())?;
    host.set("encodeUTF8", Function::new(ctx.clone(), text_encoder)?)?;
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
                        "baseURI" => dom.document_base().map(|base| base.into_owned())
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
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64, fallback: bool| {
                let dom = st.borrow();
                let doc = dom.tree.node_document(NodeId(id));
                let url = if fallback {
                    dom.tree.document_url(doc).map(|url| dom.fallback_base(doc, url).into())
                } else {
                    dom.base_for_document(doc)
                }.map_err(|e| throw_dom_err(&ctx, e))?;
                rquickjs::String::from_str(ctx, &url)
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set("activeEventHandler", Function::new(ctx.clone(), move |id: u64, callback: Object<'js>| {
            let dom = st.borrow();
            let doc = unsafe { rquickjs::qjs::JS_GetObjectDocument(callback.as_raw()) };
            (id == 0 || dom.active_event_target(EventTargetId::Node(NodeId(id))))
                && (doc == 0 || dom.active_event_target(EventTargetId::Node(NodeId(doc))))
        })?)?;
        let st = state.clone();
        host.set("activeEventNode", Function::new(ctx.clone(), move |id: u64| {
            st.borrow().active_event_target(EventTargetId::Node(NodeId(id)))
        })?)?;
        let st = state.clone();
        host.set("setFrameDocument", Function::new(ctx.clone(), move |ctx: Ctx<'js>, container: u64, doc: u64, discard: rquickjs::function::Opt<bool>| -> JsResult<()> {
            let mut dom = st.borrow_mut();
            dom.last_event_activity.set(None);
            let container = NodeId(container);
            dom.parser_blanks.remove(&container);
            if doc == 0 {
                dom.current_documents.remove(&container);
                if discard.0 == Some(true) { dom.tree.set_frame_name(container, None).map_err(|e| throw_dom_err(&ctx, e))?; }
            } else {
                dom.current_documents.insert(container, NodeId(doc));
                let owner = dom.tree.node_document(container);
                dom.frame_containers.insert(NodeId(doc), (owner, container));
            }
            Ok(())
        })?)?;
        let st = state.clone();
        host.set(
            "setNodeDocument",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: u64, doc: u64| {
                let mut dom = st.borrow_mut();
                let id = NodeId(id);
                dom.tree
                    .set_node_document(id, NodeId(doc))
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                let parent = dom.tree.parent_of(id).map_err(|e| throw_dom_err(&ctx, e))?;
                // As in logicalParent, a negative ID denotes the host of a shadow child.
                Ok::<_, rquickjs::Error>(parent.map_or(0, |p| {
                    if dom.tree.is_shadow_child(id) { -p.0.cast_signed() } else { p.0.cast_signed() }
                }))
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
                move |ctx: Ctx<'js>, id: i64, deep: bool, doc: rquickjs::function::Opt<u64>, copies: rquickjs::function::Opt<Option<rquickjs::Array<'js>>>| -> JsResult<i64> {
                    let mut dom = st.borrow_mut();
                    let source = NodeId(id as u64);
                    let doc = doc.0.filter(|id| *id != 0).map(NodeId).unwrap_or_else(|| dom.tree.node_document(source));
                    let cloned = if let Some(copies) = copies.0.flatten() {
                        let mut elements = Vec::new();
                        let clone = dom.tree.clone_node_into(source, deep, doc, &mut |src, dst, owner| {
                            elements.extend([src.0 as f64, dst.0 as f64, owner.0 as f64]);
                        }).map_err(|e| throw_dom_err(&ctx, e))?;
                        copies.set(0, rquickjs::TypedArray::new(ctx.clone(), elements)?)?;
                        clone
                    } else {
                        dom.tree.clone_node_into(source, deep, doc, &mut |_, _, _| {})
                            .map_err(|e| throw_dom_err(&ctx, e))?
                    };
                    if source == doc {
                        if let Some(base) = dom.about_base_urls.get(&source).cloned() {
                            dom.about_base_urls.insert(cloned, base);
                        }
                        if !deep || dom.tree.first_base_href_in(source).is_none() {
                            let base = dom.base_for_document(source).map_err(|e| throw_dom_err(&ctx, e))?;
                            let url = dom.tree.document_url(source).map_err(|e| throw_dom_err(&ctx, e))?;
                            if base != dom.fallback_base(source, url) {
                                let snapshot = base.into_owned();
                                dom.cloned_base_urls.insert(cloned, snapshot);
                            }
                        }
                    }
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
                            if let Some(ref filter) = filter.0 {
                                if !filter.call::<_, bool>((node.0,))? {
                                    continue;
                                }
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
                        "currentScript" => Ok(dom.frame_script_stack.iter().rev()
                            .find(|(doc, _)| *doc == nid).map(|(_, id)| *id)),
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
                        "assignedSlot" => dom.tree.parent_of(nid).map(|parent| {
                            parent
                                .filter(|parent| {
                                    !dom.tree.is_shadow_child(nid)
                                        && dom
                                            .tree
                                            .shadow_options(*parent)
                                            .is_some_and(|s| !s.closed && !s.manual_slots)
                                })
                                .and_then(|_| dom.tree.flat_parent(nid))
                        }),
                        "logicalParent" if dom.tree.is_shadow_child(nid) => {
                            return Ok(-dom
                                .tree
                                .parent_of(nid)
                                .map_err(|e| throw_dom_err(&ctx, e))?
                                .unwrap()
                                .0
                                .cast_signed());
                        }
                        "logicalParent" | "parentNode" => dom.tree.parent_of(nid),
                        "parentElement" if dom.tree.is_shadow_child(nid) => Ok(None),
                        "parentElement" => dom.tree.parent_element_of(nid),
                        "templateContent" => dom.tree.template_content(nid),
                        "firstChild" if dom.tree.shadow_options(nid).is_some() => {
                            dom.tree.children_of(nid).map(|ids| {
                                ids.iter()
                                    .copied()
                                    .find(|id| !dom.tree.is_shadow_child(*id))
                            })
                        }
                        "lastChild" if dom.tree.shadow_options(nid).is_some() => {
                            dom.tree.children_of(nid).map(|ids| {
                                ids.iter()
                                    .rev()
                                    .copied()
                                    .find(|id| !dom.tree.is_shadow_child(*id))
                            })
                        }
                        "firstChild" => dom.tree.first_child(nid),
                        "lastChild" => dom.tree.last_child(nid),
                        "previousSibling"
                        | "nextSibling"
                        | "previousElementSibling"
                        | "nextElementSibling" => {
                            let next = if op.starts_with("next") {
                                DocumentTree::next_sibling
                            } else {
                                DocumentTree::previous_sibling
                            };
                            let element = op.contains("Element");
                            let shadow = dom.tree.is_shadow_child(nid);
                            let mut cursor = nid;
                            loop {
                                match next(&dom.tree, cursor) {
                                    Ok(Some(id))
                                        if dom.tree.is_shadow_child(id) != shadow
                                            || (element
                                                && dom.tree.get(id).is_ok_and(|n| {
                                                    n.kind != agent_browser_dom::NodeKind::Element
                                                })) =>
                                    {
                                        cursor = id
                                    }
                                    other => break other,
                                }
                            }
                        }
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
                            .filter(|n| !dom.tree.is_shadow_child(**n))
                            .map(|n| n.0 as i64)
                            .collect()),
                        "lightElements" => {
                            let mut result = Vec::new();
                            let mut stack = vec![nid];
                            while let Some(id) = stack.pop() {
                                let node = dom.tree.get(id).map_err(|e| throw_dom_err(&ctx, e))?;
                                if id != nid && node.kind == agent_browser_dom::NodeKind::Document {
                                    continue;
                                }
                                if node.kind == agent_browser_dom::NodeKind::Element {
                                    result.push(id.0 as i64);
                                }
                                stack.extend(
                                    node.children
                                        .iter()
                                        .rev()
                                        .filter(|id| !dom.tree.is_shadow_child(**id)),
                                );
                            }
                            Ok(result)
                        }
                        "lightSubtree" => {
                            let mut ids = vec![nid.0 as i64];
                            let mut index = 0;
                            while index < ids.len() {
                                ids.extend(
                                    dom.tree
                                        .children_of(NodeId(ids[index] as u64))
                                        .map_err(|e| throw_dom_err(&ctx, e))?
                                        .iter()
                                        .filter(|id| !dom.tree.is_shadow_child(**id))
                                        .map(|id| id.0 as i64),
                                );
                                index += 1;
                            }
                            Ok(ids)
                        }
                        "shadowChildren" => Ok(dom
                            .tree
                            .children_of(nid)
                            .map_err(|e| throw_dom_err(&ctx, e))?
                            .iter()
                            .filter(|id| dom.tree.is_shadow_child(**id))
                            .map(|id| id.0 as i64)
                            .collect()),
                        "children" => Ok(dom
                            .tree
                            .element_children_of(nid)
                            .map_err(|e| throw_dom_err(&ctx, e))?
                            .into_iter()
                            .filter(|n| !dom.tree.is_shadow_child(*n))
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
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: u64, url: String, current: rquickjs::function::Opt<bool>| {
                let mut dom = st.borrow_mut();
                let element = NodeId(id);
                let doc = dom.tree.node_document(element);
                let mut execute_here = current.0 == Some(true) && doc == dom.tree.root();
                if execute_here && element != doc {
                    let node = dom.tree.get(element).map_err(|e| throw_dom_err(&ctx, e))?;
                    if !node.is_html_element() || !matches!(node.tag_name.as_str(), "a" | "area") ||
                        (node.tag_name == "area" && !dom.tree.is_connected(element)) {
                        return Ok(false);
                    }
                    let target = node.attribute_index_ns(None, "target").map(|i| node.attributes[i].1.as_str())
                        .or_else(|| dom.tree.first_base_attribute_in(doc, "target")).unwrap_or("");
                    execute_here = target.is_empty() || ["_self", "_parent", "_top"].iter().any(|t| target.eq_ignore_ascii_case(t));
                }
                let Some(policy) = dom.script_policy(doc) else {
                    return Ok(true);
                };
                let mut violations = Vec::new();
                let allowed = policy
                    .check_javascript_url(&url, |p, sample| violations.push((p.clone(), sample)));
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
                    let Ok(parsed) = ada_url::Url::parse(&url, None) else { return Ok(false); };
                    if parsed.protocol() != "javascript:" || parsed.href() != url { return Ok(false); }
                    if dom.javascript_navigations.len() >= dom.max_timers ||
                        dom.javascript_navigations.values().map(|n| n.url.len()).sum::<usize>()
                            .saturating_add(url.len()) > source_limit {
                        return Err(throw_dom_err(&ctx, DomError::ResourceLimit("Pending JavaScript navigation limit exceeded".into())));
                    }
                    let location = dom.binding_location(&ctx)?;
                    let key = dom.enqueue_task(0, None, false, None);
                    dom.javascript_navigations.insert(key.1, JavascriptNavigation { url, element, location });
                }
                Ok::<_, JsError>(allowed)
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set("frameSandbox", Function::new(ctx.clone(), move |container: u64| {
            let dom = st.borrow();
            let id = NodeId(container);
            if let Some(blank) = dom.parser_blanks.get(&id).filter(|blank| blank.owner == dom.tree.node_document(id)) {
                blank.sandbox.clone()
            } else {
                dom.tree.get(id).ok().and_then(|node| node.attribute_index_ns(None, "sandbox")
                    .map(|i| node.attributes[i].1.clone()))
            }
        })?)?;
        let st = state.clone();
        host.set("observeFrameLoadHandler", Function::new(ctx.clone(), move || {
            st.borrow_mut().parser_frame_load_listeners = true;
        })?)?;
        let st = state.clone();
        let last_frame_reuse = std::cell::Cell::new(None);
        let frame_reuse = RefCell::new(HashMap::new());
        host.set("canReuseMainFrame", Function::new(ctx.clone(), move |id: u64| {
            let dom = st.borrow();
            if dom.tree.is_closed() { return false; }
            let id = NodeId(id);
            let revision = dom.tree.revision();
            let eligible = || dom.tree.get(id).is_ok_and(|node| !node.has_attribute("sandbox")) && dom.tree.is_connected(id);
            let reusable = match last_frame_reuse.get() {
                Some((previous_id, previous_revision, reusable)) if previous_revision == revision => {
                    if previous_id == id { return reusable; }
                    let mut reuse = frame_reuse.borrow_mut();
                    let entry = reuse.entry(id).or_insert_with(|| (revision, eligible()));
                    if entry.0 != revision { *entry = (revision, eligible()); }
                    entry.1
                }
                // A changing DOM cannot reuse an entry yet. Avoid filling the
                // per-frame map during frame creation and mutation-heavy work.
                _ => eligible(),
            };
            last_frame_reuse.set(Some((id, revision, reusable)));
            reusable
        })?)?;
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
                move |ctx: Ctx<'_>,
                      a: i64,
                      b: i64,
                      scope: rquickjs::function::Opt<bool>|
                      -> JsResult<bool> {
                    let dom = st.borrow();
                    dom.tree
                        .get(NodeId(a as u64))
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    if b <= 0 {
                        return Ok(false);
                    }
                    let root = NodeId(a as u64);
                    let child = NodeId(b as u64);
                    Ok(match scope.0 {
                        Some(shadow) => dom.tree.contains_in_scope(root, child, shadow),
                        None => dom.tree.contains(root, child),
                    })
                },
            )?,
        )?;
    }

    // 5. Tree mutation
    {
        let st = state.clone();
        host.set(
            "moveBefore",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, parent: u64, child: u64, reference: u64, shadow: bool| {
                    let reactions = st
                        .borrow_mut()
                        .tree
                        .move_before(
                            NodeId(parent),
                            NodeId(child),
                            (reference != 0).then_some(NodeId(reference)),
                            shadow,
                        )
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    Ok::<_, JsError>(
                        (!reactions.is_empty())
                            .then(|| reactions.into_iter().map(|id| id.0).collect::<Vec<_>>()),
                    )
                },
            )?,
        )?;
    }
    for op in ["append", "insertShadowChild", "insertBefore", "removeChild", "removeSelf", "replaceChild"] {
        let st = state.clone();
        host.set(
            op,
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>,
                      parent: i64,
                      child: i64,
                      ref_node: i64|
                      -> JsResult<_> {
                    let mut dom = st.borrow_mut();
                    let pid = NodeId(parent as u64);
                    let cid = NodeId(child as u64);
                    // Fragment insertion empties the fragment. Collect the post-insertion
                    // work before moving it; run it only after the mutation succeeds.
                    let [scripts, frames, upgrades] = child_mutation_work(&dom, pid, cid, matches!(op, "removeChild" | "removeSelf"))
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    match op {
                        "append" => dom.tree.append(pid, cid),
                        "insertShadowChild" => dom.tree.insert_shadow_child(pid, cid, (ref_node > 0).then_some(NodeId(ref_node as u64))),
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
                    Ok((!scripts.is_empty() || !frames.is_empty() || !upgrades.is_empty()).then_some(rquickjs::convert::List((scripts, frames, upgrades))))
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
                let [scripts, frames, upgrades] = match child {
                    Some(id) => child_mutation_work(&dom, parent, id, false)
                        .map_err(|e| throw_dom_err(&ctx, e))?,
                    None => Default::default(),
                };
                let mut detached = Vec::new();
                for &old in dom.tree.children_of(parent).map_err(|e| throw_dom_err(&ctx, e))? {
                    let [_, old_frames, _] = child_mutation_work(&dom, parent, old, true)
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    detached.extend(old_frames);
                }
                dom.tree
                    .replace_children(parent, child)
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                Ok::<_, JsError>(
                    (!scripts.is_empty() || !frames.is_empty() || !detached.is_empty() || !upgrades.is_empty())
                        .then_some(rquickjs::convert::List((scripts, frames, upgrades, detached))),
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
                move |ctx: Ctx<'js>, host: rquickjs::function::This<Object<'js>>, scripts: Vec<u64>, delivery: rquickjs::function::Opt<Function<'js>>| -> JsResult<Option<u64>> {
                    for raw in scripts {
                        let id = NodeId(raw);
                        let mut dom = st.borrow_mut();
                        if dom
                            .tree
                            .get(id)
                            .is_ok_and(|node| node.tag_name == "link" && node.is_html_element())
                        {
                            dom.load_linked_style(id, source_limit, None);
                            continue;
                        }
                        if dom.tree.get(id).is_ok_and(|node| node.is_html_element() && node.tag_name == "meta") {
                            drop(dom);
                            apply_meta_policy(&ctx, &st, &host.0, id)?;
                            continue;
                        }
                        if !dom.unstarted_scripts.contains(&id) {
                            continue;
                        }
                        let doc = dom.tree.node_document(id);
                        let frame = if doc == dom.tree.root() {
                            if !dom.tree.is_connected(id) { continue; }
                            None
                        } else {
                            if !dom.tree.contains(doc, id) { continue; }
                            drop(dom);
                            let script_window: Function = host.0.get("scriptWindow")?;
                            let Some(win) = script_window.call::<_, Option<Object>>((doc.0,))? else { continue; };
                            dom = st.borrow_mut();
                            // Checking a container's current state can reenter page code.
                            if !dom.unstarted_scripts.contains(&id)
                                || dom.tree.node_document(id) != doc
                                || !dom.tree.contains(doc, id)
                            {
                                continue;
                            }
                            Some(win)
                        };
                        let node = dom.tree.get(id).map_err(|e| throw_dom_err(&ctx, e))?;
                        let attr = |name| inserted_scripts::script_attribute(node, name);
                        let src = node.script_src();
                        let kind = crate::script_kind(node);
                        let module = kind == Some(crate::ScriptKind::Module);
                        let parser_blocking = delivery.0.is_some() && src.is_some() && !module
                            && attr("async").is_none() && attr("defer").is_none();
                        // Nonblocking and module frame queues still need realm support.
                        if frame.is_some() && (module || src.is_some() && !parser_blocking) { continue; }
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
                            dom.queue_script(id, module, None, source_limit, parser_blocking)
                                .map_err(|e| throw_dom_err(&ctx, e))?;
                            dom.unstarted_scripts.remove(&id);
                            if parser_blocking {
                                dom.parser_script_delivery.get_or_insert_with(||
                                    rquickjs::Persistent::save(&ctx, delivery.0.as_ref().unwrap().clone()));
                                return Ok(Some(id.0));
                            }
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
                        let allowed = code.len() <= source_limit
                            && dom.check_inline_script(doc, id, fetch_options.1.as_deref(), &code).map_err(|e| throw_dom_err(&ctx,e))?;
                        dom.unstarted_scripts.remove(&id);
                        if !allowed {
                            continue;
                        }
                        if module {
                            dom.queue_script(id, true, Some(code), source_limit, false)
                                .map_err(|e| throw_dom_err(&ctx, e))?;
                            continue;
                        }
                        let filename = std::ffi::CString::new(dom.tree.document_url(doc).map_err(|e| throw_dom_err(&ctx, e))?)?;
                        let child;
                        let (realm, outer) = if let Some(win) = &frame {
                            child = frame_context(&ctx, win, doc)?;
                            dom.frame_script_stack.push((doc, id));
                            (&child, None)
                        } else {
                            (&ctx, dom.current_script.replace(id))
                        };
                        drop(dom);
                        let result = compile_with_fetch_options(realm, Some(&fetch_options), || {
                            eval_classic(realm, code.into_bytes(), &filename)
                        }).or_else(|error| {
                            if !matches!(error, JsError::Exception) { return Err(error); }
                            let location = st.borrow().error_location(realm, rquickjs::qjs::JS_EXCEPTION);
                            let thrown = realm.catch();
                            ctx.globals().get::<_, Function>("__agentBrowserReportError")?.call::<_, ()>((
                                thrown, location?, false, frame.clone(),
                            ))
                        });
                        let mut dom = st.borrow_mut();
                        if frame.is_some() { dom.frame_script_stack.pop(); }
                        else { dom.current_script = outer; }
                        result?;
                    }
                    Ok(None)
                },
            )?,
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
                Ok::<_, rquickjs::Error>(rquickjs::convert::List(
                    agent_browser_dom::resolve_canvas_intrinsic_size(
                        node.get_attribute("width"),
                        node.get_attribute("height"),
                    ),
                ))
            })?,
        )?;
    }

    // 6. Attributes
    {
        let st = state.clone();
        host.set(
            "getAttr",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, id: i64, name: String| {
                    let dom = st.borrow();
                    let node = dom.tree.get(NodeId(id as u64)).map_err(|e| throw_dom_err(&ctx, e))?;
                    node.attribute_index(&name).map(|i| js_attribute(&ctx, &dom.tree, node, i)).transpose()
                },
            )?,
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
                    return Ok(true);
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
                    let doc = dom.tree.node_document(id);
                    let policy = if doc == dom.tree.root() { Some(&dom.csp) } else { dom.frame_policies.get(&doc) };
                    if policy.is_some_and(|p| !p.allows_inline_handler()) {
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
                move |ctx: Ctx<'js>, id: i64, name: rquickjs::CString<'js>, value: rquickjs::Value<'js>| {
                    let value = if value.is_string() {
                        rquickjs::String::from_value(value)?
                    } else {
                        use rquickjs::FromJs;
                        rquickjs::Coerced::<rquickjs::String>::from_js(&ctx, value)?.0
                    };
                    let name = std::str::from_utf8(js_string_bytes(&name))?;
                    let mut dom = st.borrow_mut();
                    let previous = dom.tree.revision();
                    set_js_attribute(
                        &ctx,
                        &mut dom.tree,
                        NodeId(id as u64),
                        None,
                        name,
                        value,
                        false,
                    )?;
                    dom.attribute_written(previous, NodeId(id as u64), name);
                    dom.style_attribute_changed(NodeId(id as u64), name, source_limit);
                    // Ordinary attributes finish in the tree. Handlers, sources and
                    // policy metas need JS steps after the write.
                    let reaction = name.as_bytes().get(..2).is_some_and(|p| p.eq_ignore_ascii_case(b"on"))
                        || match name.len() {
                            3 => name.eq_ignore_ascii_case("src"),
                            4 => name == "href",
                            5 => name.eq_ignore_ascii_case("width")
                                && dom.tree.get(NodeId(id as u64)).is_ok_and(|n| n.tag_name == "canvas"),
                            6 => name.eq_ignore_ascii_case("srcdoc") || name.eq_ignore_ascii_case("height")
                                && dom.tree.get(NodeId(id as u64)).is_ok_and(|n| n.tag_name == "canvas"),
                            7 | 10 if name.eq_ignore_ascii_case("content") || name.eq_ignore_ascii_case("http-equiv") => {
                                let node = dom.tree.get(NodeId(id as u64)).map_err(|e| throw_dom_err(&ctx, e))?;
                                node.is_html_element() && node.tag_name == "meta"
                                    && node.attribute_index(name).is_some_and(|i| node.attribute_namespace(i).is_none()
                                        && matches!(node.attribute_local_name(i), "content" | "http-equiv"))
                            }
                            _ => false,
                        };
                    Ok::<_, JsError>(reaction.then(|| !dom.csp.is_empty() || !dom.frame_policies.is_empty()))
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
                    let mut dom = st.borrow_mut();
                    let previous = dom.tree.revision();
                    if dom
                        .tree
                        .remove_attribute(NodeId(id as u64), &name)
                        .map_err(|e| throw_dom_err(&ctx, e))?
                    {
                        dom.attribute_written(previous, NodeId(id as u64), &name);
                        dom.style_attribute_changed(NodeId(id as u64), &name, source_limit);
                    }
                    Ok(())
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
                      host: rquickjs::function::This<Object<'js>>,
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
                    let previous = dom.tree.revision();
                    let result = match op.as_str() {
                        "get" => {
                            let node = dom.tree.get(id).map_err(|e| throw_dom_err(&ctx, e))?;
                            node.attribute_index_ns(ns, &name)
                                .map(|i| js_attribute(&ctx, &dom.tree, node, i))
                                .transpose()
                        }
                        "attach" => dom
                            .tree
                            .set_attribute_node(id, ns, &name, &string_units(&ctx, &value)?)
                            .map(|_| has_policy.then(|| rquickjs::Value::new_bool(ctx.clone(), true)))
                            .map_err(|e| throw_dom_err(&ctx, e)),
                        "set" => set_js_attribute(&ctx, &mut dom.tree, id, ns, &name, value, true)
                            .map(|()| has_policy.then(|| rquickjs::Value::new_bool(ctx.clone(), true))),
                        "remove" => dom
                            .tree
                            .remove_attribute_ns(id, ns, &name)
                            .map(|_| None)
                            .map_err(|e| throw_dom_err(&ctx, e)),
                        _ => Err(Exception::throw_type(
                            &ctx,
                            "Unknown namespace attribute operation",
                        )),
                    }?;
                    if ns.is_none() && op != "get" {
                        dom.attribute_written(previous, id, &name);
                        dom.style_attribute_changed(id, &name, source_limit);
                    }
                    if ns.is_none() && matches!(op.as_str(), "set" | "attach")
                        && matches!(name.as_str(), "content" | "http-equiv")
                    {
                        drop(dom);
                        apply_meta_policy(&ctx, &st, &host.0, id)?;
                    }
                    Ok::<_, JsError>(result)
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
                let node = dom.tree.get(NodeId(id)).map_err(|e| throw_dom_err(&ctx, e))?;
                Ok::<_, JsError>(node.force_async || node.attribute_index_ns(None, "async").is_some())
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
                let mut parse = || -> Result<_, DomError> {
                    let doc = dom.tree.node_document(NodeId(id));
                    let start = dom.tree.get(NodeId(id))?;
                    let element = match start.kind {
                        NodeKind::Element => Some(start),
                        NodeKind::Text | NodeKind::CData | NodeKind::Comment
                            if !dom.tree.is_shadow_child(start.id) =>
                        {
                            start.parent.map(|id| dom.tree.get(id)).transpose()?
                                .filter(|p| p.kind == NodeKind::Element)
                        }
                        _ => None,
                    };
                    let context = element.filter(|el| {
                        !(el.tag_name == "html" && el.namespace_uri.as_deref() == Some(HTML_NAMESPACE))
                    });
                    let registry_context = match context {
                        Some(el) if el.template_content.is_some() => 0,
                        Some(el) => el.id.0,
                        None => doc.0,
                    };
                    let context = context.map_or(doc, |el| el.id);
                    let (fragment, scripts) = parse_range_fragment(&mut dom.tree, &markup, context)?;
                    dom.unstarted_scripts.extend(scripts);
                    Ok(vec![fragment.0, registry_context])
                };
                parse().map_err(|e| throw_dom_err(&ctx, e))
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
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64, include: bool, shadow: rquickjs::function::Opt<bool>,
                      serializable: rquickjs::function::Opt<bool>, selected: rquickjs::function::Opt<Vec<u64>>| {
                let dom = st.borrow();
                let id = NodeId(id);
                let node = dom.tree.get(id).map_err(|e| throw_dom_err(&ctx, e))?;
                let markup = if !node.in_html_document && serializable.0.is_none() {
                    agent_browser_dom::serialize_xml_contents(&dom.tree, id, include, shadow.0.unwrap_or(false))
                } else if let Some(shadow) = shadow.0 {
                    let selected: Vec<_> = selected.0.unwrap_or_default().into_iter().map(NodeId).collect();
                    agent_browser_dom::html::serialize_html_with_shadow(&dom.tree, id, include, None, shadow,
                        serializable.0.unwrap_or(false), &selected)
                } else {
                    serialize_html_dom_string(&dom.tree, id, include, None)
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
                        "documentType" => dom
                            .tree
                            .get(nid)
                            .map(|node| {
                                if node.in_html_document {
                                    "text/html"
                                } else {
                                    "application/xml"
                                }
                                .to_owned()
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
                if dom.tree.has_shadow_edges() {
                    let mut units = Vec::new();
                    let mut stack = vec![id];
                    while let Some(child) = stack.pop() {
                        let node = dom.tree.get(child).map_err(|e| throw_dom_err(&ctx, e))?;
                        if node.kind.is_text() {
                            if let Some(data) = dom.tree.unpaired_data(child) {
                                units.extend_from_slice(data);
                            } else {
                                units.extend(node.data.encode_utf16());
                            }
                        } else {
                            stack.extend(
                                node.children
                                    .iter()
                                    .rev()
                                    .filter(|id| !dom.tree.is_shadow_child(**id)),
                            );
                        }
                    }
                    return js_utf16(ctx, &units);
                }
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
                    let bytes = js_string_bytes(&buffer);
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
                move |ctx: Ctx<'js>,
                      host: rquickjs::function::This<Object<'js>>,
                      id: i64,
                      op: String,
                      arg1: rquickjs::String<'js>,
                      detail: rquickjs::Value<'js>|
                      -> JsResult<u8> {
                    let mut dom = st.borrow_mut();
                    let nid = NodeId(id as u64);
                    // A text-only replacement cannot discard a browsing context.
                    let old_elements = match op.as_str() {
                        "setInnerHTML"
                        | "setHTMLUnsafe"
                        | "setShadowHTML"
                        | "setShadowHTMLUnsafe"
                        | "setText"
                        | "setOuterHTML" => {
                            let node = dom.tree.get(nid).map_err(|e| throw_dom_err(&ctx, e))?;
                            (op == "setOuterHTML" && node.tag_name == "iframe") ||
                                match node.children.as_slice() {
                                    [] => false,
                                    [only] => dom.tree.get(*only).is_ok_and(|n| n.kind == agent_browser_dom::NodeKind::Element),
                                    _ => true,
                                }
                        }
                        _ => false,
                    };
                    let buffer = arg1.clone().to_cstring()?;
                    let markup = match std::str::from_utf8(js_string_bytes(&buffer)) {
                        Ok(text) => text,
                        Err(_) if op == "setText" => {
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
                            return Ok(u8::from(dom.unstarted_scripts.contains(&nid)) | (u8::from(old_elements) << 1));
                        }
                        Err(err) => return Err(err.into()),
                    };
                    // Fragment parsing bypasses the ordinary insertion bridge. Only
                    // inspect metas for markup that can introduce one, and only apply
                    // newly parsed nodes (existing policies must not be duplicated).
                    let old_metas = if op != "setText"
                        && memchr::memchr_iter(b'<', markup.as_bytes()).any(|i|
                            markup.as_bytes()[i..].get(..5).is_some_and(|s| s.eq_ignore_ascii_case(b"<meta")))
                    {
                        let doc = dom.tree.node_document(nid);
                        Some((doc, DocumentQueries::query_selector_all(&dom.tree, doc, "meta")
                            .map_err(|e| throw_dom_err(&ctx, e))?.into_iter().collect::<HashSet<_>>()))
                    } else { None };
                    let before = dom.tree.custom_element_count();
                    match op.as_str() {
                        "setText" => dom.tree.set_text_content(nid, markup),
                        "setHTMLUnsafe" | "setShadowHTML" | "setShadowHTMLUnsafe" => {
                            agent_browser_dom::html::set_html_contents(
                                &mut dom.tree,
                                nid,
                                markup,
                                op != "setShadowHTML",
                                op != "setHTMLUnsafe",
                            )
                        }
                        "setInnerHTML" => set_inner_html(&mut dom.tree, nid, markup),
                        "setOuterHTML" => set_outer_html(&mut dom.tree, nid, markup),
                        "insertAdjacentHTML" => {
                            let position = detail.get::<String>()?;
                            insert_adjacent_html(&mut dom.tree, nid, &position, markup)
                        }
                        _ => return Err(Exception::throw_type(&ctx, "Unknown setContent op")),
                    }
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                    let custom = before != dom.tree.custom_element_count();
                    let effects = u8::from(op == "setText" && dom.unstarted_scripts.contains(&nid))
                        | (u8::from(old_elements) << 1) | (u8::from(custom) << 2);
                    if let Some((doc, old)) = old_metas {
                        let metas = DocumentQueries::query_selector_all(&dom.tree, doc, "meta")
                            .map_err(|e| throw_dom_err(&ctx, e))?;
                        drop(dom);
                        for id in metas.into_iter().filter(|id| !old.contains(id)) {
                            apply_meta_policy(&ctx, &st, &host.0, id)?;
                        }
                    }
                    Ok(effects)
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
            "resetInputValue",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: i64| {
                st.borrow_mut()
                    .tree
                    .reset_input_value(NodeId(id as u64))
                    .map_err(|e| throw_dom_err(&ctx, e))
            })?,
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
                        .change_control_value(NodeId(id as u64), &val, user_edit)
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
            "activateRadio",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: i64| {
                st.borrow_mut()
                    .tree
                    .activate_radio(NodeId(id as u64))
                    .map(|peer| peer.map_or(0, |id| id.0 as i64))
                    .map_err(|e| throw_dom_err(&ctx, e))
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "cancelRadioActivation",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: i64, peer: i64| {
                st.borrow_mut()
                    .tree
                    .cancel_radio_activation(
                        NodeId(id as u64),
                        (peer != 0).then_some(NodeId(peer as u64)),
                    )
                    .map_err(|e| throw_dom_err(&ctx, e))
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
                        "indeterminate" => dom
                            .tree
                            .get(nid)
                            .map(|n| n.control.indeterminate)
                            .map_err(|e| throw_dom_err(&ctx, e)),
                        "selected" => dom
                            .tree
                            .control_selected(nid)
                            .map_err(|e| throw_dom_err(&ctx, e)),
                        "radioMissing" => dom.tree.radio_value_missing(nid).map_err(|e| throw_dom_err(&ctx, e)),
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
                        "indeterminate" => dom
                            .tree
                            .set_indeterminate(nid, flag)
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

    let st = state.clone();
    host.set("elementId", Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64, value: rquickjs::function::Opt<rquickjs::String<'js>>| {
        let id = NodeId(id);
        if let Some(value) = value.0 {
            let mut dom = st.borrow_mut();
            let previous = dom.tree.revision();
            set_js_attribute(&ctx, &mut dom.tree, id, None, "id", value, true)?;
            dom.attribute_written(previous, id, "id");
            Ok(None)
        } else {
            let dom = st.borrow();
            let node = dom.tree.get(id).map_err(|e| throw_dom_err(&ctx, e))?;
            node.attribute_index_ns(None, "id").map(|i| js_attribute(&ctx, &dom.tree, node, i)).transpose()
        }
    })?)?;
    let st = state.clone();
    host.set("elementById", Function::new(ctx.clone(), move |ctx: Ctx<'js>, root: u64, shadow: bool, id: rquickjs::String<'js>| {
        let dom = st.borrow();
        let buffer = id.clone().to_cstring()?;
        let found = match std::str::from_utf8(js_string_bytes(&buffer)) {
            Ok(s) => dom.tree.element_by_id_in(NodeId(root), shadow, s, None),
            Err(_) => {
                let units = string_units(&ctx, &id)?;
                dom.tree.element_by_id_in(NodeId(root), shadow, &String::from_utf16_lossy(&units), Some(&units))
            }
        };
        found.map(|v| v.map_or(0, |n| n.0)).map_err(|e| throw_dom_err(&ctx, e))
    })?)?;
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
                        "querySelector" | "shadowQuery" => {
                            let mut found = None;
                            DocumentQueries::visit_selector_matches(
                                &dom.tree,
                                nid,
                                &arg,
                                Some(op == "shadowQuery"),
                                |id| {
                                    found = Some(id);
                                    false
                                },
                            )
                            .map(|()| found)
                        }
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
                        "querySelectorAll" | "shadowQuery" => {
                            let mut found = Vec::new();
                            DocumentQueries::visit_selector_matches(
                                &dom.tree,
                                nid,
                                &arg,
                                Some(op == "shadowQuery"),
                                |id| {
                                    found.push(id);
                                    true
                                },
                            )
                            .map(|()| found)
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
                    let mut list = list;
                    if dom.tree.has_shadow_edges()
                        && matches!(
                            op.as_str(),
                            "getElementsByTagName" | "getElementsByClassName"
                        )
                    {
                        list.retain(|child| dom.tree.contains_in_scope(nid, *child, false));
                    }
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
                    if type_name == "load" && (capture || matches!(target, EventTargetId::Node(id)
                        if dom.tree.get(id).is_ok_and(|node| node.tag_name == "iframe"))) {
                        dom.parser_frame_load_listeners = true;
                    }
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
        host.set("takeScriptViolation", Function::new(ctx.clone(), move |id: u64| {
            st.borrow_mut().script_violations.remove(&id).map(|v| {
                let (file, directive) = match v.source {
                    ViolationSource::ScriptElement => (None, "script-src-elem"),
                    ViolationSource::Navigation(file) => (Some(file), "script-src-elem"),
                    ViolationSource::Handler(file) => (Some(file), "script-src-attr"),
                    ViolationSource::Eval(file) => (Some(file), "script-src"),
                };
                rquickjs::convert::List((v.doc.0, v.element.0, v.url, v.policy.to_string(),
                    v.sample, v.position.0, v.position.1, file, directive))
            })
        })?)?;
    }

    {
        let st = state.clone();
        host.set(
            "eventPath",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, target_raw: i64, load: bool| {
                    let target = parse_target_id(&ctx, target_raw)?;
                    let dom = st.borrow();
                    // Only load has a distinct path (it stops at the Document).
                    let path = dom
                        .events
                        .compute_path(&dom.tree, target, if load { "load" } else { "" })
                        .map_err(|e| throw_dom_err(&ctx, e))?;
                    event_array(ctx, path.into_iter().map(encode_target_id))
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
                move |ctx: Ctx<'js>, target_raw: i64, event_type: String, phase_code: u8| {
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
                    event_array(ctx, list.flat_map(|l| [
                        l.id as i64,
                        l.callback_key as i64,
                        i64::from(l.options.once) | (i64::from(l.options.passive) << 1),
                    ]))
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
                    Ok(active && dom.active_event_target(target))
                },
            )?,
        )?;
    }

    // 11. Timers & Animation Frames
    {
        let st = state.clone();
        host.set("frameTimerScheduler", Function::new(ctx.clone(), move |ctx: Ctx<'js>, ids: Vec<u64>| {
            let path = FrameTimerScope {
                containers: ids.chunks_exact(2).map(|pair| (NodeId(pair[0]), NodeId(pair[1]))).collect(),
                checked: Default::default(),
            };
            let st = st.clone();
            Function::new(ctx, move |ctx: Ctx<'_>, delay: i32, repeat: bool| -> JsResult<i64> {
                let mut dom = st.borrow_mut();
                if !path.connected(&dom.tree) {
                    return Ok(-(dom.allocate_task_id() as i64));
                }
                let ms = delay.max(0) as u64;
                let id = dom.schedule_timer(ms, repeat.then_some(ms), false)
                    .map_err(|e| throw_dom_err(&ctx, e))?;
                Ok(id as i64)
            })
        })?)?;
    }
    {
        let st = state.clone();
        host.set("inactiveTimerId", Function::new(ctx.clone(), move || {
            st.borrow_mut().allocate_task_id() as i64
        })?)?;
    }
    {
        let st = state.clone();
        host.set(
            "prepareStringTimer",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, source: rquickjs::String<'js>, frame: Option<u64>, window: Option<Object<'js>>| {
                    let dom = st.borrow();
                    let doc = frame.map(NodeId).unwrap_or_else(|| dom.tree.root());
                    let url = dom.tree.document_url(doc).map_err(|e| throw_dom_err(&ctx, e))?;
                    let filename = rquickjs::String::from_str(ctx.clone(), url)?;
                    let child;
                    let realm = if let Some(doc) = frame {
                        let window = window.ok_or_else(|| Exception::throw_type(&ctx, "String timer requires a Window"))?;
                        child = frame_context(&ctx, &window, NodeId(doc))?;
                        &child
                    } else { &ctx };
                    drop(dom); // A blocked timer calls the native CSP reporter.
                    unsafe {
                        let raw = rquickjs::qjs::JS_PrepareStringTimer(
                            realm.as_raw().as_ptr(),
                            source.as_raw(),
                            filename.as_raw(),
                            rquickjs::qjs::JS_UNDEFINED,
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
        host.set("scheduleWindowTask", Function::new(ctx.clone(), move || {
            st.borrow_mut().enqueue_task(0, None, false, None).1 as i64
        })?)?;
    }
    {
        let st = state.clone();
        host.set("scheduleAnimationFrame", Function::new(ctx.clone(), move |ctx: Ctx<'_>, document: u64, handle: u32| -> JsResult<i64> {
            let mut dom = st.borrow_mut();
            dom.check_timer_capacity().map_err(|e| throw_dom_err(&ctx, e))?;
            let handle = (document, handle);
            let key = dom.enqueue_task(0, None, true, Some(handle));
            dom.animation_index.insert(handle, key);
            Ok(key.1 as i64)
        })?)?;
        let st = state.clone();
        host.set("cancelAnimationFrame", Function::new(ctx.clone(), move |document: u64, handle: u32| {
            let mut dom = st.borrow_mut();
            if let Some(key) = dom.animation_index.remove(&(document, handle)) {
                dom.timer_queue.remove(&key);
                key.1 as i64
            } else {
                0
            }
        })?)?;
    }
    for (name, repeat) in [("scheduleTimeout", false), ("scheduleInterval", true)] {
        let st = state.clone();
        host.set(name, Function::new(ctx.clone(), move |ctx: Ctx<'_>, delay: i32| {
            let ms = delay.max(0) as u64;
            st.borrow_mut().schedule_timer(ms, repeat.then_some(ms), false)
                .map(|id| id as i64).map_err(|e| throw_dom_err(&ctx, e))
        })?)?;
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
    let image_state = state.clone();
    host.set(
        "fetchCanvasSource",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64| -> JsResult<_> {
            let response = image_state.borrow_mut().fetch_image(NodeId(id));
            response
                .map(|(bytes, opaque)| {
                    Ok(rquickjs::convert::List((
                        rquickjs::TypedArray::new(ctx, bytes)?,
                        opaque,
                    )))
                })
                .transpose()
        })?,
    )?;
    host.set(
        "encodeCanvasImage",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>,
             w: u32,
             h: u32,
             rgba: rquickjs::TypedArray<'js, u8>,
             q: Option<u8>|
             -> JsResult<_> {
                // Only borrow an unshared, attached byte view; encoding invokes no JS.
                if !unsafe {
                    rquickjs::qjs::JS_IsArrayBuffer(rgba.arraybuffer()?.as_value().as_raw())
                } {
                    return Ok(None);
                }
                let bytes = unsafe { rgba.as_bytes() }.and_then(|p| {
                    agent_browser_layout::image_decoder::encode_canvas_image(w, h, p, q)
                });
                bytes.map(|b| rquickjs::TypedArray::new(ctx, b)).transpose()
            },
        )?,
    )?;
    host.set("decodePngPixels", Function::new(ctx.clone(), decode_png_pixels)?)?;
    host.set("bitmapPixels", Function::new(ctx.clone(), crate::canvas_pixels::bitmap)?)?;
    {
        let st = state.clone();
        host.set(
            "canvasBitmap",
            Function::new(
                ctx.clone(),
                move |id: u64,
                      w: u32,
                      h: u32,
                      pixels: rquickjs::TypedArray<'_, u8>,
                      dirty: rquickjs::function::Opt<rquickjs::convert::List<(u32, u32, u32, u32)>>|
                      -> JsResult<()> {
                    let buffer = pixels.arraybuffer()?;
                    if !unsafe { rquickjs::qjs::JS_IsArrayBuffer(buffer.as_value().as_raw()) } {
                        return Ok(());
                    }
                    // No JS runs while copying this rooted, unshared byte view into the tree.
                    if let Some(bytes) = unsafe { pixels.as_bytes() } {
                        let (rgba, tail) = bytes.as_chunks::<4>();
                        if tail.is_empty() {
                            let mut dom = st.borrow_mut();
                            if let Some(rquickjs::convert::List((l, t, r, b))) = dirty.0 {
                                dom.tree.update_canvas_bitmap(NodeId(id), w, h, rgba, [l, t, r, b]);
                            } else {
                                dom.tree.set_canvas_bitmap(NodeId(id), w, h, rgba);
                            }
                        }
                    }
                    Ok(())
                },
            )?,
        )?;
    }
    host.set("canvasCompositeModes", crate::canvas_composite::mode_names())?;
    host.set("canvasCompositeRect", Function::new(ctx.clone(), crate::canvas_composite::composite_rect)?)?;
    host.set("parseCanvasPath", Function::new(ctx.clone(), |text: String| {
        use agent_browser_layout::SvgPathCommand::*;
        let mut result = Vec::new();
        for command in agent_browser_layout::parse_svg_path(&text) {
            let (name, args) = match command {
                MoveTo(x, y) => ("moveTo", vec![x, y]),
                LineTo(x, y) => ("lineTo", vec![x, y]),
                QuadTo(a, b, x, y) => ("quadraticCurveTo", vec![a, b, x, y]),
                CubicTo(a, b, c, d, x, y) => ("bezierCurveTo", vec![a, b, c, d, x, y]),
                ClosePath => ("closePath", vec![]),
            };
            result.push(rquickjs::convert::List((name, args)));
        }
        result
    })?)?;
    host.set("parseTransformList", Function::new(ctx.clone(), |text: String| {
        agent_browser_layout::parse_absolute_transform(&text)
            .map(|ops| ops.into_iter().map(rquickjs::convert::List).collect::<Vec<_>>())
    })?)?;
    host.set("canvasStyle", Function::new(ctx.clone(), crate::canvas_pixels::style)?)?;
    host.set("canvasFillRounded", Function::new(ctx.clone(), crate::canvas_pixels::fill_rounded)?)?;
    host.set("canvasBlendRect", Function::new(ctx.clone(), crate::canvas_pixels::blend_rect)?)?;
    host.set("canvasCopyRows", Function::new(ctx.clone(), crate::canvas_pixels::copy_rows)?)?;
    host.set("canvasDrawPixels", Function::new(ctx.clone(), crate::canvas_pixels::draw)?)?;
    host.set("frameRgba", Function::new(ctx.clone(), crate::video_color::rgba)?)?;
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
        Function::new(ctx.clone(), |ctx: Ctx<'js>, data_url: String| {
            agent_browser_layout::decode_data_url_image(&data_url)
                .ok()
                .map(|image| decoded_image_object(ctx, image))
                .transpose()
        })?,
    )?;
    host.set(
        "decodeImageBytes",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, bytes: rquickjs::TypedArray<'js, u8>, mime: rquickjs::function::Opt<String>| {
                if !unsafe {
                    rquickjs::qjs::JS_IsArrayBuffer(bytes.arraybuffer()?.as_value().as_raw())
                } {
                    return Ok(None);
                }
                // Decode before creating JS values, while the rooted input is stable.
                let image = unsafe { bytes.as_bytes() }.and_then(|src| {
                    agent_browser_layout::image_decoder::decode_image(src, mime.0.as_deref()).ok()
                });
                image
                    .map(|image| decoded_image_object(ctx, image))
                    .transpose()
            },
        )?,
    )?;

    fetch_upload::install(&ctx, &host, state.clone())?;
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
                      rquickjs::function::Opt(body_opt): rquickjs::function::Opt<rquickjs::Value<'_>>,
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
                                .ok_or_else(|| Exception::throw_type(&ctx, "Revoked or unknown blob URL"))?;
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
                            return blob.fetch(&ctx, raw_url, method_opt.as_deref().unwrap_or(""), range);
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
                        let cookie_hdr =
                            dom.cookies
                                .cookie_header_for_url(&resolved, Some(&doc_url), dom.now_ms);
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

                        let mut transport =
                            LiveSocketTransport::new(std::time::Duration::from_millis(2000));
                        let mut crossed_origin = false;
                        let mut cur_url = resolved.clone();
                        let mut cur_method = method.clone();
                        let mut cur_headers = headers.clone();
                        let mut cur_body = body_bytes;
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
                                    crossed_origin |= cur_url.origin() != next_url.origin();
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
        host.set("setMediaDelivery", Function::new(ctx.clone(), move |ctx: Ctx<'js>, callback: Option<Function<'js>>| {
            let mut dom = st.borrow_mut();
            dom.media_delivery = callback.map(|f| rquickjs::Persistent::save(&ctx, f));
            dom.media_revision = None;
            dom.media_due = None;
        })?)?;
        let st = state.clone();
        host.set("frameViewport", Function::new(ctx.clone(), move |document: u64| {
            let mut dom = st.borrow_mut();
            let dimensions = dom.ensure_frame_layout(NodeId(document))
                .map(|id| &dom.frame_layouts[&id])
                .map_or((0., 0.), |layout| (layout.viewport_width, layout.viewport_height));
            rquickjs::convert::List(dimensions)
        })?)?;
        let st = state.clone();
        host.set(
            "setResizeDelivery",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, callback: Option<Function<'js>>| {
                    let mut dom = st.borrow_mut();
                    dom.resize_delivery = callback.map(|f| rquickjs::Persistent::save(&ctx, f));
                    dom.resize_revision = None;
                },
            )?,
        )?;
        let st = state.clone();
        host.set(
            "resizeBox",
            Function::new(ctx.clone(), move |id: u64| {
                let mut dom = st.borrow_mut();
                let id = NodeId(id);
                let depth = dom.tree.depth_of(id) as f64 + 1.;
                let updated = dom.cached_layout.as_ref().and_then(|(_, w, h, layout)| {
                    if dom.style_edit == Some((dom.tree.revision(), Some(id)))
                        && *w == dom.viewport_width.to_bits() && *h == dom.viewport_height.to_bits()
                    {
                        layout.size_after_inline_edit(&dom.tree, id)
                    } else {
                        None
                    }
                });
                let measured = if let Some((style, size)) = &updated {
                    dom.tree.get(id).ok().map(|node| (style, *size, node))
                } else {
                    let (tree, layout) = dom.layout_for_node(id);
                    layout.styles.get(&id).zip(tree.get(id).ok()).map(|(style, node)| {
                        let r = layout.grid_or_border_rect(id, layout.untranslated_rect_of(id));
                        (style, (r.width, r.height), node)
                    })
                };
                let mut sizes = [0.; 8];
                sizes[7] = depth;
                if let Some((s, (width, height), node)) = measured
                    && s.display != agent_browser_layout::Display::None
                    && !s.is_non_replaced_inline(&node.tag_name)
                {
                    sizes[0] = s.padding.left as f64;
                    sizes[1] = s.padding.top as f64;
                    sizes[2] = (width
                        - s.padding.left
                        - s.padding.right
                        - s.border.left
                        - s.border.right)
                        .max(0.) as f64;
                    sizes[3] = (height
                        - s.padding.top
                        - s.padding.bottom
                        - s.border.top
                        - s.border.bottom)
                        .max(0.) as f64;
                    sizes[4] = width as f64;
                    sizes[5] = height as f64;
                    sizes[6] = f64::from(s.has_vertical_writing_mode());
                }
                sizes.to_vec()
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "clientMetric",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: u64, metric: u8| {
                let mut dom = st.borrow_mut();
                if dom.is_closed() { return Err(throw_dom_err(&ctx, DomError::Closed)); }
                let id = NodeId(id);
                let (tree, layout) = dom.layout_for_node(id);
                if metric >= 4 {
                    let (w, h) = layout.scroll_size(tree, id);
                    return Ok((if metric == 4 { w } else { h }).round() as i32);
                }
                let rect = layout.client_box(tree, id);
                Ok(match metric {
                    0 => rect.width, 1 => rect.height, 2 => rect.x, _ => rect.y,
                }.round() as i32)
            })?,
        )?;
        let st = state.clone();
        host.set("setViewportScroll", Function::new(ctx.clone(), move |x: f32, y: f32| {
            let mut dom = st.borrow_mut();
            if dom.viewport_scroll != (x, y) {
                dom.viewport_scroll = (x, y);
                let root = dom.tree.root();
                dom.update_scroll_visibility(root);
            }
        })?)?;
        let st = state.clone();
        host.set(
            "elementScroll",
            Function::new(ctx.clone(), move |id: u64, horizontal: bool, value: Option<f32>| {
                let mut dom = st.borrow_mut();
                let id = NodeId(id);
                if value.is_none() && !dom.element_scroll.contains_key(&id) { return 0.; }
                let (tree, layout) = dom.layout_for_node(id);
                let (x, y) = layout.scroll_offset(id);
                let Some(value) = value else { return if horizontal { x } else { y }; };
                let offset = layout.set_scroll_offset(tree, id, if horizontal { (value, y) } else { (x, value) });
                if offset == (0., 0.) { dom.element_scroll.remove(&id); }
                else { dom.element_scroll.insert(id, offset); }
                if offset != (x, y) {
                    let doc = dom.tree.node_document(id);
                    dom.update_scroll_visibility(doc);
                }
                if horizontal { offset.0 } else { offset.1 }
            })?,
        )?;
        let st = state.clone();
        host.set(
            "offsetMetric",
            Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: u64, metric: u8| {
                let mut dom = st.borrow_mut();
                if dom.is_closed() { return Err(throw_dom_err(&ctx, DomError::Closed)); }
                let id = NodeId(id);
                let (tree, layout) = dom.layout_for_node(id);
                Ok(match metric {
                    0..=2 => {
                        let (parent, x, y) = layout.offset_origin(tree, id);
                        match metric {
                            0 => parent.map_or(0, |p| p.0 as i64),
                            1 => x.round() as i64,
                            _ => y.round() as i64,
                        }
                    }
                    _ => {
                        let r = layout.offset_border_box(id);
                        (if metric == 3 { r.width } else { r.height }).round() as i64
                    }
                })
            })?,
        )?;
        let st = state.clone();
        host.set(
            "takeParsedShadows",
            Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
                let ids = std::mem::take(&mut st.borrow_mut().tree.pending_shadow_roots);
                let mut roots = Vec::with_capacity(ids.len());
                for id in ids {
                    let opts = st.borrow().tree.shadow_options(id).unwrap();
                    let entry = Object::new_proto(ctx.clone(), None)?;
                    entry.set("id", id.0)?;
                    entry.set("mode", if opts.closed { "closed" } else { "open" })?;
                    entry.set("delegatesFocus", opts.delegates_focus)?;
                    entry.set("serializable", opts.serializable)?;
                    entry.set("clonable", opts.clonable)?;
                    entry.set(
                        "slotAssignment",
                        if opts.manual_slots { "manual" } else { "named" },
                    )?;
                    if opts.scoped_registry {
                        entry.set("customElementRegistry", rquickjs::Null)?;
                    }
                    roots.push(entry);
                }
                Ok::<_, JsError>(roots)
            })?,
        )?;
        let st = state.clone();
        host.set(
            "shadowScopedRegistry",
            Function::new(ctx.clone(), move |id: u64, scoped: bool| {
                st.borrow_mut()
                    .tree
                    .set_shadow_scoped_registry(NodeId(id), scoped);
            })?,
        )?;
        let st = state.clone();
        host.set("attachShadowRoot", Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64, root: u64, init: Object<'js>| {
            let options = agent_browser_dom::tree::ShadowRootOptions {
                closed: init.get("closed")?, delegates_focus: init.get("delegatesFocus")?,
                serializable: init.get("serializable")?, manual_slots: init.get("manualSlots")?,
                clonable: init.get("clonable")?, scoped_registry: init.get("scopedRegistry")?,
            };
            st.borrow_mut().tree.attach_shadow_fragment(NodeId(id), options, NodeId(root)).map_err(|e| throw_dom_err(&ctx, e))
        })?)?;
        let st = state.clone();
        host.set("checkVisibility", Function::new(ctx.clone(),
            move |id: u64, opacity: bool, visibility: bool, auto: bool, x: f32, y: f32| {
                let mut dom = st.borrow_mut();
                let id = NodeId(id);
                let (tree, layout) = dom.layout_for_node(id);
                layout.check_visibility(tree, id, opacity, visibility, auto, (x, y))
            })?)?;
        let st = state.clone();
        host.set(
            "getBoxRect",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, raw_id: i64, sx: f32, sy: f32| -> JsResult<Option<Vec<f32>>> {
                    let mut dom = st.borrow_mut();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    let id = NodeId(raw_id as u64);
                    let (_, layout) = dom.layout_for_node(id);
                    Ok(layout.client_rect(id).map(|mut r| {
                        if (sx != 0. || sy != 0.) && !layout.is_viewport_fixed(id) {
                            r.x -= sx;
                            r.y -= sy;
                        }
                        vec![r.x, r.y, r.width, r.height]
                    }))
                },
            )?,
        )?;
    }
    host.set(
        "cssomPseudo",
        Function::new(ctx.clone(), |s: String| agent_browser_dom::selectors::cssom_pseudo(&s))?,
    )?;
    host.set(
        "stylePropertyNames",
        Function::new(ctx.clone(), || rquickjs::convert::List((
            agent_browser_layout::CSS_LONGHANDS.to_vec(), agent_browser_layout::CSS_SHORTHANDS.to_vec(),
        )))?,
    )?;
    {
        let st = state.clone();
        host.set(
            "computedCustomNames",
            Function::new(ctx.clone(), move |id: u64, pseudo: Option<String>| {
                let id = NodeId(id);
                let mut dom = st.borrow_mut();
                let (tree, layout) = dom.layout_for_node(id);
                let computed = pseudo.as_ref().and_then(|p| layout.pseudo_style(tree, id, p));
                let style = if pseudo.is_some() { computed.as_ref() } else { layout.style_of(id) };
                style.map(|style| style.properties.custom().keys().cloned().collect::<Vec<_>>())
            })?,
        )?;
    }
    {
        let st = state.clone();
        host.set(
            "getComputedProperty",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'_>, raw_id: i64, prop: String, pseudo: Option<String>| -> JsResult<Option<String>> {
                    let mut dom = st.borrow_mut();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    let id = NodeId(raw_id as u64);
                    let (tree, layout) = dom.layout_for_node(id);
                    if let Some(pseudo) = pseudo {
                        return Ok(layout.pseudo_style(tree, id, &pseudo).map(|s| s.get_property_value(&prop)));
                    }
                    if matches!(prop.as_str(), "width" | "height")
                        && let Some(px) = layout.resolved_css_dimension(tree, id, prop == "width") {
                        return Ok(Some(format!("{px}px")));
                    }
                    if matches!(prop.as_str(), "grid-template-columns" | "grid-template-rows")
                        && let Some(tracks) = layout.resolved_grid_tracks(id, prop == "grid-template-rows") {
                        return Ok(Some(tracks));
                    }
                    Ok(layout.style_of(id).map(|s| s.get_property_value(&prop)))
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
                move |ctx: Ctx<'js>, root_id: u64, x: f64, y: f64, sx: f32, sy: f32, all: bool| {
                    use rquickjs::IntoJs;
                    let mut dom = st.borrow_mut();
                    if dom.is_closed() {
                        return Err(throw_dom_err(&ctx, DomError::Closed));
                    }
                    let root_id = NodeId(root_id);
                    let doc = dom.tree.node_document(root_id);
                    let scope = (doc != root_id).then_some(root_id);
                    let main = doc == dom.tree.root();
                    if main {
                        dom.layout();
                    }
                    let layout = if main {
                        dom.cached_layout.as_ref().map(|c| &c.3)
                    } else {
                        dom.ensure_frame_layout(doc)
                            .and_then(|id| dom.frame_layouts.get(&id))
                    };
                    let Some(layout) = layout.filter(|l| {
                        x >= 0.
                            && y >= 0.
                            && x < f64::from(l.viewport_width)
                            && y < f64::from(l.viewport_height)
                    }) else {
                        return if all {
                            Vec::<u64>::new().into_js(&ctx)
                        } else {
                            0.into_js(&ctx)
                        };
                    };
                    let mut hits = layout
                        .elements_from_point(x as f32, y as f32, sx, sy)
                        .map(|id| dom.tree.retarget_hit(id, scope).0);
                    let root = || {
                        dom.tree
                            .document_element_in(doc)
                            .ok()
                            .flatten()
                            .map(|id| id.0)
                    };
                    if !all {
                        return hits.next().or_else(root).unwrap_or(0).into_js(&ctx);
                    }
                    let mut ids: Vec<_> = hits.collect();
                    ids.dedup();
                    if let Some(root) = root()
                        && ids.last() != Some(&root)
                    {
                        ids.push(root);
                    }
                    ids.into_js(&ctx)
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
                move |w: f64, h: f64, sw: f64, sh: f64, dpr: f64| -> JsResult<()> {
                    let mut dom = st.borrow_mut();
                    let screen = agent_browser_layout::ScreenMetrics::new(sw as f32, sh as f32, dpr as f32);
                    if dom.screen != screen {
                        dom.screen = screen;
                        dom.cached_layout = None;
                        dom.frame_layout_key = None;
                    }
                    dom.resize_revision = None;
                    dom.media_revision = None;
                    dom.focus_checked_revision = None;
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
                    let (tree, layout) = dom.layout_for_node(id);
                    Ok(extract_visible_text_from_node(tree, layout, id))
                },
            )?,
        )?;
    }

    host.set(
        "biquadCoefficients",
        Function::new(ctx.clone(), offline_audio::biquad_coefficients)?,
    )?;
    host.set(
        "renderOfflineAudio",
        Function::new(ctx.clone(), offline_audio::render)?,
    )?;

    host.set(
        "estimateBufferTone",
        Function::new(
            ctx.clone(),
            |view: rquickjs::TypedArray<'js, f32>, sample_rate: f64| -> JsResult<f64> {
                let backing = view.arraybuffer()?;
                if !unsafe { rquickjs::qjs::JS_IsArrayBuffer(backing.as_value().as_raw()) } {
                    return Err(Exception::throw_type(
                        view.ctx(),
                        "Expected unshared audio samples",
                    ));
                }
                // The store is unshared and the loop never calls JS or retains the borrowed view.
                let bytes = unsafe { view.as_bytes() }.unwrap_or_default();
                let samples = bytes
                    .chunks_exact(4)
                    .take(4096)
                    .map(|v| f32::from_ne_bytes(v.try_into().unwrap()));
                let seconds = samples.len() as f64 / sample_rate;
                let mut previous = f32::NAN;
                let mut crossings = 0;
                for sample in samples {
                    crossings += usize::from(previous <= 0. && sample > 0.);
                    previous = sample;
                }
                Ok((crossings as f64 / seconds.max(0.001)).round())
            },
        )?,
    )?;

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
        host.set("parsedDocumentInfo", Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u64, mode: bool| {
            let dom = st.borrow();
            let value = if mode {
                if dom.tree.parsed_document_mode(NodeId(id)) == agent_browser_dom::DocumentMode::Quirks {"BackCompat"} else {"CSS1Compat"}
            } else {dom.tree.document_url(NodeId(id)).map_err(|e| throw_dom_err(&ctx, e))?};
            rquickjs::String::from_str(ctx, value)
        })?)?;
        let st = state.clone();
        host.set("parseResponseDocument", Function::new(ctx.clone(), move |ctx: Ctx<'js>, source: rquickjs::Value<'js>, url: String, html: bool, label: Option<String>, parent: Option<String>, frame: Option<Object<'js>>| -> JsResult<_> {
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
            let (text, encoding) = agent_browser_dom::decode_document(bytes, label.as_deref(), html, Some(parent.as_deref().unwrap_or("UTF-8")));
            let (doc, scripts, _) = if let Some(frame) = frame.as_ref().filter(|_| html) {
                let headers: Option<String> = frame.get("headers")?;
                parse_frame(&st, &ctx, text.into_owned(), &url, frame.get("scripting")?, None, headers.as_deref(), source_limit)?
            } else {
                let mut dom = st.borrow_mut();
                let doc = if html {
                    dom.tree.parse_secondary_html_document(&text, &url, false)
                } else if parent.is_some() {
                    dom.tree.parse_xml_document(&text, &url)
                } else {
                    // XHR exposes no document for malformed XML. Navigation exposes a parser error document.
                    match dom.tree.parse_well_formed_xml_document(&text, &url) {
                        Err(DomError::SyntaxError(_) | DomError::InvalidInput(_) | DomError::HierarchyRequest(_) | DomError::Namespace(_)) => return Ok(None),
                        result => result,
                    }
                }.map_err(|e| throw_dom_err(&ctx, e))?;
                if let Some(frame) = frame {
                    drop(dom);
                    let headers: Option<String> = frame.get("headers")?;
                    let mut policy = ContentSecurityPolicy::new();
                    add_response_csp(&mut policy, headers.as_deref());
                    if !policy.is_empty() { st.borrow_mut().frame_policies.insert(doc, policy); }
                }
                (doc, None, false)
            };
            Ok(Some(rquickjs::convert::List((doc.0, encoding, scripts))))
        })?)?;
        let st = state.clone();
        host.set(
            "parseFrameMarkup",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, markup: String, url: String, container: Option<u64>, scripting: bool| {
                    let container = container.map(NodeId);
                    let (doc, scripts, initial_load_fired) = parse_frame(&st, &ctx, markup, &url, scripting, container, None, source_limit)?;
                    Ok::<_, JsError>(rquickjs::convert::List((doc.0, scripts, initial_load_fired)))
                },
            )?,
        )?;
        let st = state.clone();
        host.set("parseHTMLUnsafe", Function::new(ctx.clone(), move |ctx: Ctx<'_>, realm: u64, markup: String| {
            let mut dom = st.borrow_mut();
            if dom.script_policy(NodeId(realm)).is_some_and(ContentSecurityPolicy::requires_trusted_types_for_script) {
                return Err(Exception::throw_type(&ctx, "This document requires TrustedHTML"));
            }
            dom.tree.parse_unsafe_html_document(&markup).map(|id| id.0).map_err(|e| throw_dom_err(&ctx, e))
        })?)?;
        let st = state.clone();
        host.set("parseDocument", Function::new(ctx.clone(), move |ctx: Ctx<'_>, markup: String, url: String, html: bool, scripting: bool| {
            let mut dom = st.borrow_mut();
            if html {dom.tree.parse_secondary_html_document(&markup, &url, scripting)} else {dom.tree.parse_xml_document(&markup, &url)}
                .map(|id| id.0).map_err(|e| throw_dom_err(&ctx,e))
        })?)?;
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
        ctx.eval::<(), _>(concat!(
            include_str!("dom.js"), "(", include_str!("event_interfaces.js"), ",", include_str!("event_target.js"), ",", include_str!("canvas_path.js"), ",", include_str!("style_interfaces.js"), ");"
        ))?;
        ctx.eval::<(), _>(include_str!("file_list.js"))?;
        ctx.eval::<(), _>(include_str!("../../../vendor/web-streams-polyfill/polyfill.js"))?;
        ctx.eval::<(), _>(HOST_EVENT_HELPERS_SCRIPT)?;
    }
    #[cfg(native_bootstrap)]
    {
        // As with page-init, this module contains only this build's trusted QuickJS bytecode.
        let init = unsafe {
            Module::load(ctx.clone(), include_bytes!(concat!(env!("OUT_DIR"), "/web-apis.qjs")))
        }?;
        init.eval()?.1.finish::<()>()?;
    }
    #[cfg(not(native_bootstrap))]
    install_web_apis_from_source(ctx)?;
    // The Window prototype and its unforgeable window/top accessors are now installed.
    if unsafe { rquickjs::qjs::JS_MarkPageWindow(ctx.as_raw().as_ptr()) } < 0 {
        return Err(JsError::Exception);
    }
    Ok(())
}

#[cfg(not(native_bootstrap))]
fn install_web_apis_from_source(ctx: &Ctx<'_>) -> JsResult<()> {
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

pub const HOST_EVENT_HELPERS_SCRIPT: &str = include_str!("host_events.js");

include!("web_apis.rs");

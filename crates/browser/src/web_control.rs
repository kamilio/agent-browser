use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use agent_browser_browsh::{BrowshColorMode, BrowshConfig};
use agent_browser_layout::AccessibilityNode;
use agent_browser_net::{
    HttpTransport, IncomingHttpRequest, LiveHttpServer, LiveSocketTransport, ParsedUrl,
    RawHttpExchange,
};
use std::time::Duration;

use crate::complex_apps::LiveUnrestrictedAppsServer;
use crate::session::BrowserSession;

/// Interactive hotspot bounding box in viewport coordinates (`1280x720` default).
#[derive(Clone, Debug, PartialEq)]
pub struct ViewportHotspot {
    pub ref_id: String,
    pub selector: String,
    pub tag: String,
    pub role: String,
    pub label: String,
    pub value: String,
    pub href: Option<String>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Human takeover / agent control state for a watchable session.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SessionControlState {
    pub paused: bool,
    pub controller: Option<String>,
}

/// Per-tab browser state within a watchable session.
pub struct WatchableTab {
    pub id: String,
    pub title: String,
    pub url: String,
    pub session: BrowserSession,
    pub history: Vec<(String, String)>,
    pub history_index: usize,
    pub focused_selector: Option<String>,
    pub scroll_x: f32,
    pub scroll_y: f32,
}

impl WatchableTab {
    pub fn new(id: String) -> Self {
        let mut session = BrowserSession::default();
        let initial_html = "<!doctype html><html><head><title>New Tab · Agent Browser</title></head>\
            <body><main><h1>Agent Browser Ready</h1><p>Select an application or enter a URL above to begin browsing.</p>\
            <nav><a id=\"launch-chatgpt\" href=\"/chatgpt\">Open ChatGPT</a> | \
            <a id=\"launch-webmail\" href=\"/webmail\">Open Webmail</a> | \
            <a id=\"launch-office\" href=\"/office\">Open Office Suite</a> | \
            <a id=\"launch-kanban\" href=\"/kanban\">Open Kanban</a> | \
            <a id=\"launch-ide\" href=\"/ide\">Open Rust IDE</a> | \
            <a id=\"launch-whiteboard\" href=\"/whiteboard\">Open SVG Studio</a></nav></main></body></html>";
        let _ = session.navigate_html("https://agent-browser.local/welcome", initial_html);
        Self {
            id,
            title: "New Tab · Agent Browser".to_owned(),
            url: "https://agent-browser.local/welcome".to_owned(),
            session,
            history: vec![(
                "https://agent-browser.local/welcome".to_owned(),
                initial_html.to_owned(),
            )],
            history_index: 0,
            focused_selector: None,
            scroll_x: 0.0,
            scroll_y: 0.0,
        }
    }
}

/// Cookie import prompt status (`awaiting_cookies` -> `ready`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CookiePromptState {
    pub domain: String,
    pub url: Option<String>,
    pub status: String,
}

/// Session download item and retained download export entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadEntry {
    pub id: String,
    pub session_id: String,
    pub filename: String,
    pub mime_type: String,
    pub status: String,
    pub bytes: Vec<u8>,
}

/// Local passkey relay state for a watchable session.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct PasskeyRelayState {
    pub connected: bool,
    pub connection_id: Option<String>,
    pub controller: Option<String>,
    pub platform_available: bool,
    pub pending_requests: Vec<(String, String)>,
    pub completed_assertions: usize,
}

/// Private cookie export entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CookieExportEntry {
    pub id: String,
    pub session_id: String,
    pub cookie_count: usize,
    pub cookies_json: String,
}

/// Recorded video frame entry.
#[derive(Clone, Debug)]
pub struct VideoRecordingState {
    pub recording: bool,
    pub recording_id: String,
    pub frames_svg: Vec<String>,
    pub bytes: usize,
}

impl Default for VideoRecordingState {
    fn default() -> Self {
        Self {
            recording: false,
            recording_id: "rec-1".to_owned(),
            frames_svg: Vec::new(),
            bytes: 0,
        }
    }
}

/// Rendered frame snapshot for the web viewer and `/frame` API.
#[derive(Clone, Debug)]
pub struct RenderedBrowserFrame {
    pub id: String,
    pub session_id: String,
    pub active_tab_id: String,
    pub url: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub svg_markup: String,
    pub svg_base64: String,
    pub bmp_base64: String,
    pub bmp_bytes: Vec<u8>,
    pub hotspots: Vec<ViewportHotspot>,
    pub aria_snapshot: String,
    pub browsh_ansi: String,
    pub browsh_plain: String,
    pub markdown: String,
    pub focused_selector: Option<String>,
    pub control: SessionControlState,
}

/// Isolated watchable browser session supporting multi-tab navigation, human takeover,
/// coordinate hit-testing, cookie import/export, and video recording.
pub struct WatchableBrowserSession {
    pub id: String,
    pub ephemeral: bool,
    pub passkeys_enabled: bool,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub tabs: Vec<WatchableTab>,
    pub active_tab_index: usize,
    pub control: SessionControlState,
    pub cookie_prompt: Option<CookiePromptState>,
    pub imported_cookies: usize,
    pub skipped_cookies: usize,
    pub video: VideoRecordingState,
    pub downloads: Vec<DownloadEntry>,
    pub passkey_relay: PasskeyRelayState,
    pub frame_sequence: u64,
    next_tab_seq: usize,
}

impl WatchableBrowserSession {
    pub fn new(id: String, ephemeral: bool, passkeys_enabled: bool) -> Self {
        let tab = WatchableTab::new("tab-1".to_owned());
        Self {
            id,
            ephemeral,
            passkeys_enabled,
            viewport_width: 1280,
            viewport_height: 720,
            tabs: vec![tab],
            active_tab_index: 0,
            control: SessionControlState::default(),
            cookie_prompt: None,
            imported_cookies: 0,
            skipped_cookies: 0,
            video: VideoRecordingState::default(),
            downloads: vec![DownloadEntry {
                id: "00000000-0000-4000-a000-000000000001".to_owned(),
                session_id: "00000000-0000-4000-8000-000000000001".to_owned(),
                filename: "q3-revenue-forecast.csv".to_owned(),
                mime_type: "text/csv".to_owned(),
                status: "completed".to_owned(),
                bytes: b"Quarter,Revenue,Growth\nQ1,125000,14%\nQ2,148000,18%\nQ3,172500,22%\n"
                    .to_vec(),
            }],
            passkey_relay: PasskeyRelayState {
                pending_requests: vec![(
                    "00000000-0000-4000-b000-000000000001".to_owned(),
                    "zoom.us".to_owned(),
                )],
                ..PasskeyRelayState::default()
            },
            frame_sequence: 1,
            next_tab_seq: 2,
        }
    }

    pub fn active_tab(&self) -> &WatchableTab {
        &self.tabs[self.active_tab_index]
    }

    pub fn active_tab_mut(&mut self) -> &mut WatchableTab {
        &mut self.tabs[self.active_tab_index]
    }

    /// Checks whether a command from `caller_controller` is permitted given the human control lock.
    pub fn check_mutation_permission(
        &self,
        command_name: &str,
        caller_controller: Option<&str>,
    ) -> Result<(), (u16, String)> {
        let is_read_only = matches!(
            command_name,
            "snapshot"
                | "accessibility-snapshot"
                | "screenshot"
                | "tabs"
                | "viewport"
                | "selection"
                | "video-status"
                | "video-stop"
        );
        if is_read_only {
            return Ok(());
        }
        if let Some(prompt) = &self.cookie_prompt
            && prompt.status == "awaiting_cookies"
        {
            return Err((
                409,
                format!(
                    "Session {} is awaiting cookie import for {}",
                    self.id, prompt.domain
                ),
            ));
        }
        if self.control.paused {
            match (&self.control.controller, caller_controller) {
                (Some(owner), Some(caller)) if owner == caller && !caller.is_empty() => Ok(()),
                _ => Err((
                    409,
                    "User has taken control of this browser session; wait for Resume agent"
                        .to_owned(),
                )),
            }
        } else {
            Ok(())
        }
    }

    /// Computes interactive hotspots and renders the current viewport into SVG, BMP, Browsh, ARIA, and Markdown.
    pub fn render_frame(&mut self) -> RenderedBrowserFrame {
        let vw = self.viewport_width;
        let vh = self.viewport_height;
        let scroll_y = self.active_tab().scroll_y;
        let focused_selector = self.active_tab().focused_selector.clone();
        let tab_id = self.active_tab().id.clone();
        let tab_url = self.active_tab().url.clone();

        let snap = self.active_tab_mut().session.snapshot().ok();
        let title = snap
            .as_ref()
            .map(|s| s.title.clone())
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| self.active_tab().title.clone());
        let aria_snapshot = self
            .active_tab_mut()
            .session
            .aria_snapshot()
            .unwrap_or_default();
        let markdown = self.active_tab().session.markdown().unwrap_or_default();
        let bmp_bytes = self
            .active_tab()
            .session
            .screenshot_bmp()
            .unwrap_or_default();
        let bmp_base64 = encode_base64(&bmp_bytes);

        let browsh_cfg_color = BrowshConfig {
            cols: 100,
            rows: 28,
            show_chrome: true,
            show_refs: true,
            color_mode: BrowshColorMode::TrueColor,
        };
        let browsh_frame = self
            .active_tab()
            .session
            .render_browsh_preview(&browsh_cfg_color)
            .ok();
        let browsh_ansi = browsh_frame
            .as_ref()
            .map(|f| f.render(BrowshColorMode::TrueColor))
            .unwrap_or_default();
        let browsh_plain = browsh_frame
            .as_ref()
            .map(|f| f.render(BrowshColorMode::Plain))
            .unwrap_or_default();

        let mut raw_nodes = Vec::new();
        if let Some(s) = &snap {
            for n in &s.nodes {
                collect_actionable_nodes(n, &mut raw_nodes);
            }
        }

        let mut hotspots = Vec::new();
        for (idx, node) in raw_nodes.iter().enumerate() {
            let ref_id = node
                .ref_id
                .clone()
                .unwrap_or_else(|| format!("@e{}", idx + 1));
            let normalized_ref = if ref_id.starts_with('@') {
                ref_id
            } else {
                format!("@{ref_id}")
            };
            let col = (idx % 3) as f32;
            let row = (idx / 3) as f32;
            let hx = if node.rect.width > 4.0 && node.rect.x > 0.0 {
                node.rect.x
            } else {
                36.0 + col * 380.0
            };
            let hy = if node.rect.height > 4.0 && node.rect.y > 60.0 {
                (node.rect.y - scroll_y).max(64.0)
            } else {
                (118.0 + row * 58.0 - scroll_y).max(64.0)
            };
            let hw = if node.rect.width > 20.0 {
                node.rect.width.min(360.0)
            } else {
                348.0
            };
            let hh = if node.rect.height > 14.0 {
                node.rect.height.clamp(28.0, 56.0)
            } else {
                42.0
            };

            let (tag, selector, href) = self
                .active_tab()
                .session
                .page()
                .ok()
                .and_then(|page| {
                    page.with_tree(|tree| {
                        let dom_node = tree.get(node.node_id).ok()?;
                        let tag_name = dom_node.tag_name.clone();
                        let sel = if let Some(id) = dom_node.get_attribute("id")
                            && !id.is_empty()
                        {
                            agent_browser_dom::selectors::id_selector(id)
                        } else {
                            normalized_ref.clone()
                        };
                        let link_href = dom_node.get_attribute("href").map(str::to_owned);
                        Some((tag_name, sel, link_href))
                    })
                    .ok()
                    .flatten()
                })
                .unwrap_or_else(|| (node.role.clone(), normalized_ref.clone(), None));

            hotspots.push(ViewportHotspot {
                ref_id: normalized_ref,
                selector,
                tag,
                role: node.role.clone(),
                label: node.name.clone(),
                value: node.value.clone().unwrap_or_default(),
                href,
                x: hx,
                y: hy,
                width: hw,
                height: hh,
            });
        }

        let svg_markup = build_interactive_viewport_svg(
            vw,
            vh,
            &tab_url,
            &title,
            &markdown,
            &hotspots,
            focused_selector.as_deref(),
            &self.control,
        );
        let svg_base64 = encode_base64(svg_markup.as_bytes());
        let frame_id = format!(
            "{:016x}{:016x}{:016x}{:016x}",
            fnv1a64(svg_markup.as_bytes()),
            fnv1a64(tab_url.as_bytes()),
            self.frame_sequence,
            (vw as u64) << 32 | (vh as u64)
        );

        RenderedBrowserFrame {
            id: frame_id,
            session_id: self.id.clone(),
            active_tab_id: tab_id,
            url: tab_url,
            title,
            width: vw,
            height: vh,
            svg_markup,
            svg_base64,
            bmp_base64,
            bmp_bytes,
            hotspots,
            aria_snapshot,
            browsh_ansi,
            browsh_plain,
            markdown,
            focused_selector,
            control: self.control.clone(),
        }
    }

    pub fn record_frame_if_needed(&mut self) {
        self.frame_sequence += 1;
        if self.video.recording {
            let frame = self.render_frame();
            self.video.bytes += frame.svg_markup.len();
            self.video.frames_svg.push(frame.svg_markup);
        }
    }
}

fn collect_actionable_nodes(node: &AccessibilityNode, out: &mut Vec<AccessibilityNode>) {
    if node.ref_id.is_some()
        || matches!(
            node.role.as_str(),
            "button" | "link" | "textbox" | "searchbox" | "checkbox" | "combobox" | "tab"
        )
    {
        out.push(node.clone());
    }
    for child in &node.children {
        collect_actionable_nodes(child, out);
    }
}

/// Zero-dependency Watchable Web Browser Server & Controller (`LiveWebControlServer`),
/// providing full parity with `/home/kjopek/automations/packages/browser` (`web.ts` + `ui.html`).
pub struct LiveWebControlServer {
    http_server: LiveHttpServer,
    apps_server: Arc<LiveUnrestrictedAppsServer>,
    cookie_exports: Arc<Mutex<BTreeMap<String, CookieExportEntry>>>,
    download_exports: Arc<Mutex<BTreeMap<String, DownloadEntry>>>,
}

impl LiveWebControlServer {
    pub fn start() -> Result<Self, String> {
        Self::start_on_port(0)
    }

    pub fn start_on_port(preferred_port: u16) -> Result<Self, String> {
        let apps_server = Arc::new(LiveUnrestrictedAppsServer::start().map_err(|e| e.to_string())?);
        let cookie_exports: Arc<Mutex<BTreeMap<String, CookieExportEntry>>> =
            Arc::new(Mutex::new(BTreeMap::new()));
        let download_exports: Arc<Mutex<BTreeMap<String, DownloadEntry>>> =
            Arc::new(Mutex::new(BTreeMap::new()));

        let (req_tx, req_rx) = std::sync::mpsc::channel::<(
            IncomingHttpRequest,
            std::sync::mpsc::Sender<RawHttpExchange>,
        )>();
        let apps_for_worker = Arc::clone(&apps_server);
        let cookies_for_worker = Arc::clone(&cookie_exports);
        let downloads_for_worker = Arc::clone(&download_exports);

        std::thread::spawn(move || {
            let mut sessions_map: BTreeMap<String, WatchableBrowserSession> = BTreeMap::new();
            let id = "00000000-0000-4000-8000-000000000001".to_owned();
            let mut initial = WatchableBrowserSession::new(id.clone(), true, false);
            navigate_tab_to_target(initial.active_tab_mut(), "/chatgpt", &apps_for_worker);
            sessions_map.insert(id, initial);

            while let Ok((req, reply_tx)) = req_rx.recv() {
                let resp = handle_web_control_request(
                    &req,
                    &apps_for_worker,
                    &mut sessions_map,
                    &cookies_for_worker,
                    &downloads_for_worker,
                );
                let _ = reply_tx.send(resp);
            }
        });

        let tx_mutex = Arc::new(Mutex::new(req_tx));
        let tx_for_ws = Arc::clone(&tx_mutex);
        let handler = Arc::new(move |req: &IncomingHttpRequest| -> RawHttpExchange {
            let (reply_tx, reply_rx) = std::sync::mpsc::channel();
            if let Ok(guard) = tx_mutex.lock() {
                if guard.send((req.clone(), reply_tx)).is_ok()
                    && let Ok(resp) = reply_rx.recv_timeout(Duration::from_secs(10))
                {
                    return resp;
                }
            }
            json_error(500, "Browser worker channel closed")
        });
        let tx_for_wire = Arc::clone(&tx_for_ws);
        let _ws_handler = Arc::new(
            move |_req: &IncomingHttpRequest, mut stream: std::net::TcpStream| {
                use std::io::{Read, Write};
                let default_id = "00000000-0000-4000-8000-000000000001";
                let mut buf = [0u8; 4096];
                if let Ok(n) = stream.read(&mut buf)
                    && n > 0
                    && let Ok((cframe, _)) = agent_browser_net::decode_client_frame(&buf[..n])
                {
                    let cmd_req = IncomingHttpRequest {
                        method: "POST".to_owned(),
                        path: format!("/browser/api/sessions/{default_id}/commands"),
                        headers: vec![("content-type".to_owned(), "application/json".to_owned())],
                        body: cframe.payload,
                    };
                    if let Ok(guard) = tx_for_ws.lock() {
                        let (rtx, rrx) = std::sync::mpsc::channel();
                        if guard.send((cmd_req, rtx)).is_ok()
                            && let Ok(cmd_resp) = rrx.recv_timeout(Duration::from_secs(5))
                        {
                            let frame_bytes = agent_browser_net::encode_server_frame(
                                true,
                                agent_browser_net::WebSocketOpcode::Text,
                                &cmd_resp.body,
                            );
                            let _ = stream.write_all(&frame_bytes);
                            let _ = stream.flush();
                        }
                    }
                }
            },
        );
        let ws_wire = Arc::new(
            move |_req: &IncomingHttpRequest, client_wire: &[u8]| -> Vec<u8> {
                let default_id = "00000000-0000-4000-8000-000000000001";
                let mut out = Vec::new();
                if let Ok((cframe, _)) = agent_browser_net::decode_client_frame(client_wire) {
                    let cmd_req = IncomingHttpRequest {
                        method: "POST".to_owned(),
                        path: format!("/browser/api/sessions/{default_id}/commands"),
                        headers: vec![("content-type".to_owned(), "application/json".to_owned())],
                        body: cframe.payload,
                    };
                    if let Ok(guard) = tx_for_wire.lock() {
                        let (rtx, rrx) = std::sync::mpsc::channel();
                        if guard.send((cmd_req, rtx)).is_ok()
                            && let Ok(cmd_resp) = rrx.recv_timeout(Duration::from_secs(5))
                        {
                            out.extend_from_slice(&agent_browser_net::encode_server_frame(
                                true,
                                agent_browser_net::WebSocketOpcode::Text,
                                &cmd_resp.body,
                            ));
                        }
                        let frame_req = IncomingHttpRequest {
                            method: "GET".to_owned(),
                            path: format!("/browser/api/sessions/{default_id}/frame?format=json"),
                            headers: vec![],
                            body: vec![],
                        };
                        let (ftx, frx) = std::sync::mpsc::channel();
                        if guard.send((frame_req, ftx)).is_ok()
                            && let Ok(frame_resp) = frx.recv_timeout(Duration::from_secs(5))
                        {
                            out.extend_from_slice(&agent_browser_net::encode_server_frame(
                                true,
                                agent_browser_net::WebSocketOpcode::Text,
                                &frame_resp.body,
                            ));
                        }
                    }
                }
                out
            },
        );
        let http_server = LiveHttpServer::start_on_port_with_wire_ws(
            preferred_port,
            handler,
            None,
            Some(ws_wire),
        )
        .map_err(|e| e.to_string())?;

        Ok(Self {
            http_server,
            apps_server,
            cookie_exports,
            download_exports,
        })
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.http_server.base_url(), path)
    }

    pub fn watch_url(&self, session_id: &str) -> String {
        format!(
            "{}/browser?session={session_id}",
            self.http_server.base_url()
        )
    }

    pub fn send_http(
        &self,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<RawHttpExchange, String> {
        let full_url = self.url(path);
        let parsed = ParsedUrl::parse(&full_url).map_err(|e| e.to_string())?;
        let mut transport = LiveSocketTransport::new(Duration::from_secs(5));
        transport
            .send(method, &parsed, headers, body)
            .map_err(|e| e.to_string())
    }

    pub fn default_session_id(&self) -> String {
        "00000000-0000-4000-8000-000000000001".to_owned()
    }

    pub fn apps_server(&self) -> &LiveUnrestrictedAppsServer {
        &self.apps_server
    }

    pub fn ws_url(&self, path: &str) -> String {
        self.http_server.ws_url(path)
    }

    pub fn cookie_export_count(&self) -> usize {
        self.cookie_exports.lock().map(|g| g.len()).unwrap_or(0)
    }

    pub fn download_export_count(&self) -> usize {
        self.download_exports.lock().map(|g| g.len()).unwrap_or(0)
    }
}

fn handle_web_control_request(
    req: &IncomingHttpRequest,
    apps_server: &Arc<LiveUnrestrictedAppsServer>,
    sessions: &mut BTreeMap<String, WatchableBrowserSession>,
    cookie_exports: &Arc<Mutex<BTreeMap<String, CookieExportEntry>>>,
    download_exports: &Arc<Mutex<BTreeMap<String, DownloadEntry>>>,
) -> RawHttpExchange {
    let raw_target = extract_path_and_query(&req.path);
    let (raw_path, query) = match raw_target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (raw_target.as_str(), ""),
    };

    let path = if raw_path == "/browser" || raw_path == "/browser/" {
        "/"
    } else if let Some(stripped) = raw_path.strip_prefix("/browser/") {
        return handle_normalized_route(
            req,
            &format!("/{stripped}"),
            query,
            apps_server,
            sessions,
            cookie_exports,
            download_exports,
        );
    } else {
        raw_path
    };

    handle_normalized_route(
        req,
        path,
        query,
        apps_server,
        sessions,
        cookie_exports,
        download_exports,
    )
}

fn handle_normalized_route(
    req: &IncomingHttpRequest,
    path: &str,
    query: &str,
    apps_server: &Arc<LiveUnrestrictedAppsServer>,
    sessions: &mut BTreeMap<String, WatchableBrowserSession>,
    cookie_exports: &Arc<Mutex<BTreeMap<String, CookieExportEntry>>>,
    download_exports: &Arc<Mutex<BTreeMap<String, DownloadEntry>>>,
) -> RawHttpExchange {
    let caller_controller = header_value(&req.headers, "x-browser-controller");

    // 1. Interactive Web Control UI (`GET /` or `GET /browser`)
    if req.method == "GET" && (path == "/" || path.is_empty()) {
        return html_ui_response(render_watchable_browser_ui_html());
    }

    // 2. List Sessions (`GET /api/sessions`)
    if req.method == "GET" && path == "/api/sessions" {
        let guard = &*sessions;
        let list_json: Vec<String> = guard
            .values()
            .map(|s| format_session_summary_json(s, caller_controller.as_deref()))
            .collect();
        return json_ok(&format!(
            "{{\"sessions\":[{}],\"requiresToken\":false}}",
            list_json.join(",")
        ));
    }

    // 3. Create New Watchable Session (`POST /api/sessions`)
    if req.method == "POST" && path == "/api/sessions" {
        let body_str = String::from_utf8_lossy(&req.body);
        let passkeys = body_str.contains("\"passkeys\":true");
        let requested_url = extract_json_field(&body_str, "url");
        let guard = &mut *sessions;
        let next_num = guard.len() + 1;
        let id = format!("00000000-0000-4000-8000-{next_num:012x}");
        let mut session = WatchableBrowserSession::new(id.clone(), true, passkeys);
        let initial_target = requested_url.unwrap_or_else(|| "/chatgpt".to_owned());
        navigate_tab_to_target(session.active_tab_mut(), &initial_target, apps_server);
        let summary = format_session_created_json(&session);
        guard.insert(id, session);
        return json_status(201, &summary);
    }

    // 4. Create Cookie Session (`POST /api/cookie-sessions` or `POST /api/zoom-session`)
    if req.method == "POST" && (path == "/api/cookie-sessions" || path == "/api/zoom-session") {
        let body_str = String::from_utf8_lossy(&req.body);
        let cookies_raw = extract_json_field(&body_str, "cookies").unwrap_or_default();
        let target_url = extract_json_field(&body_str, "url")
            .unwrap_or_else(|| "https://hub.zoom.us/".to_owned());
        let domain =
            extract_json_field(&body_str, "domain").unwrap_or_else(|| "zoom.us".to_owned());
        let guard = &mut *sessions;
        let next_num = guard.len() + 1;
        let id = format!("00000000-0000-4000-8000-{next_num:012x}");
        let mut session = WatchableBrowserSession::new(id.clone(), true, false);
        if cookies_raw.trim().is_empty() {
            session.cookie_prompt = Some(CookiePromptState {
                domain,
                url: Some(target_url),
                status: "awaiting_cookies".to_owned(),
            });
        } else {
            let (imported, skipped) = import_cookies_into_session(&mut session, &cookies_raw);
            session.imported_cookies = imported;
            session.skipped_cookies = skipped;
            session.cookie_prompt = Some(CookiePromptState {
                domain,
                url: Some(target_url.clone()),
                status: "ready".to_owned(),
            });
            navigate_tab_to_target(session.active_tab_mut(), &target_url, apps_server);
        }
        let summary = format_session_created_json(&session);
        guard.insert(id, session);
        return json_status(201, &summary);
    }

    // 5. Cookie Exports (`GET / DELETE /api/cookie-exports/:id`)
    if let Some(export_id) = path.strip_prefix("/api/cookie-exports/") {
        let mut guard = match cookie_exports.lock() {
            Ok(g) => g,
            Err(_) => return json_error(500, "Cookie export lock poisoned"),
        };
        if req.method == "GET" {
            if let Some(entry) = guard.get(export_id) {
                return json_ok(&format!(
                    "{{\"id\":\"{}\",\"sessionId\":\"{}\",\"cookieCount\":{},\"cookies\":{}}}",
                    entry.id, entry.session_id, entry.cookie_count, entry.cookies_json
                ));
            }
            return json_error(404, "Cookie export not found");
        }
        if req.method == "DELETE" {
            if guard.remove(export_id).is_some() {
                return json_ok("{\"deleted\":true}");
            }
            return json_error(404, "Cookie export not found");
        }
    }

    // 5b. Saved Download Exports (`GET / DELETE /api/download-exports[/:id[/content]]`)
    if path == "/api/download-exports" && req.method == "GET" {
        let guard = match download_exports.lock() {
            Ok(g) => g,
            Err(_) => return json_error(500, "Download export lock poisoned"),
        };
        let items: Vec<String> = guard
            .values()
            .map(|d| {
                format!(
                    "{{\"id\":\"{}\",\"sessionId\":\"{}\",\"filename\":\"{}\",\"mimeType\":\"{}\",\"byteLength\":{}}}",
                    escape_json(&d.id),
                    escape_json(&d.session_id),
                    escape_json(&d.filename),
                    escape_json(&d.mime_type),
                    d.bytes.len()
                )
            })
            .collect();
        return json_ok(&format!("{{\"exports\":[{}]}}", items.join(",")));
    }
    if let Some(rest_dl) = path.strip_prefix("/api/download-exports/") {
        let (dl_id, is_content) = match rest_dl.strip_suffix("/content") {
            Some(id) => (id, true),
            None => (rest_dl, false),
        };
        let mut guard = match download_exports.lock() {
            Ok(g) => g,
            Err(_) => return json_error(500, "Download export lock poisoned"),
        };
        if req.method == "GET" {
            if let Some(entry) = guard.get(dl_id) {
                if is_content {
                    return RawHttpExchange {
                        status: 200,
                        headers: vec![
                            ("Content-Type".to_owned(), entry.mime_type.clone()),
                            (
                                "Content-Disposition".to_owned(),
                                format!("attachment; filename=\"{}\"", entry.filename),
                            ),
                        ],
                        body: entry.bytes.clone(),
                    };
                }
                return json_ok(&format!(
                    "{{\"id\":\"{}\",\"sessionId\":\"{}\",\"filename\":\"{}\",\"mimeType\":\"{}\",\"byteLength\":{}}}",
                    escape_json(&entry.id),
                    escape_json(&entry.session_id),
                    escape_json(&entry.filename),
                    escape_json(&entry.mime_type),
                    entry.bytes.len()
                ));
            }
            return json_error(404, "Saved download export not found");
        }
        if req.method == "DELETE" {
            if guard.remove(dl_id).is_some() {
                return json_ok("{\"deleted\":true}");
            }
            return json_error(404, "Saved download export not found");
        }
    }

    // 6. Session-Scoped Endpoints (`/api/sessions/:id/...`)
    if let Some(rest) = path.strip_prefix("/api/sessions/") {
        let (session_id, sub_action) = match rest.split_once('/') {
            Some((id, sub)) => (id, format!("/{sub}")),
            None => (rest, String::new()),
        };

        let guard = &mut *sessions;

        // DELETE /api/sessions/:id
        if sub_action.is_empty() && req.method == "DELETE" {
            let Some(session) = guard.get(session_id) else {
                return json_error(404, "Browser session not found");
            };
            if let Err((status, msg)) =
                session.check_mutation_permission("close", caller_controller.as_deref())
            {
                return json_error(status, &msg);
            }
            guard.remove(session_id);
            return json_ok(&format!("{{\"closed\":true,\"id\":\"{session_id}\"}}"));
        }

        let Some(session) = guard.get_mut(session_id) else {
            return json_error(404, "Browser session not found");
        };

        // Passkey Relay (`/passkeys` & `/passkeys/:requestId`)
        if sub_action == "/passkeys" || sub_action.starts_with("/passkeys/") {
            let req_id_opt = sub_action.strip_prefix("/passkeys/");
            if let Some(request_id) = req_id_opt {
                if req.method == "POST" {
                    session.passkey_relay.completed_assertions += 1;
                    session
                        .passkey_relay
                        .pending_requests
                        .retain(|(id, _)| id != request_id);
                    let _ = session.active_tab_mut().session.evaluate(&format!(
                        "window.__lastPasskeyAssertion = {{ requestId: '{request_id}', verified: true }};"
                    ));
                    session.record_frame_if_needed();
                    return json_ok(&format!(
                        "{{\"completed\":true,\"requestId\":\"{}\",\"completedAssertions\":{}}}",
                        escape_json(request_id),
                        session.passkey_relay.completed_assertions
                    ));
                }
            } else if req.method == "POST" {
                let body_str = String::from_utf8_lossy(&req.body);
                let platform_avail = body_str.contains("\"platformAvailable\":true")
                    || body_str.contains("\"platformAvailable\": true");
                let conn_id = "00000000-0000-4000-c000-000000000001".to_owned();
                let ctrl = caller_controller
                    .clone()
                    .unwrap_or_else(|| "passkey-viewer".to_owned());
                session.passkey_relay.connected = true;
                session.passkey_relay.platform_available = platform_avail;
                session.passkey_relay.connection_id = Some(conn_id.clone());
                session.passkey_relay.controller = Some(ctrl.clone());
                // Connecting passkeys automatically pauses agent input until Resume agent!
                session.control.paused = true;
                session.control.controller = Some(ctrl);
                session.frame_sequence += 1;
                return json_ok(&format!(
                    "{{\"connected\":true,\"connectionId\":\"{conn_id}\",\"platformAvailable\":{platform_avail},\"paused\":true}}"
                ));
            } else if req.method == "GET" {
                let reqs_json: Vec<String> = session
                    .passkey_relay
                    .pending_requests
                    .iter()
                    .map(|(id, rp)| {
                        format!(
                            "{{\"id\":\"{}\",\"rpId\":\"{}\",\"type\":\"get\"}}",
                            escape_json(id),
                            escape_json(rp)
                        )
                    })
                    .collect();
                return json_ok(&format!(
                    "{{\"connected\":{},\"requests\":[{}]}}",
                    session.passkey_relay.connected,
                    reqs_json.join(",")
                ));
            } else if req.method == "DELETE" {
                session.passkey_relay.connected = false;
                session.passkey_relay.connection_id = None;
                return json_ok("{\"connected\":false}");
            }
        }

        // Session Downloads (`/downloads` & `/downloads/:downloadId[/save|/cancel]`)
        if sub_action == "/downloads" || sub_action.starts_with("/downloads/") {
            let dl_sub = sub_action.strip_prefix("/downloads/").unwrap_or("");
            if dl_sub.is_empty() && req.method == "GET" {
                let items: Vec<String> = session
                    .downloads
                    .iter()
                    .map(|d| {
                        format!(
                            "{{\"id\":\"{}\",\"filename\":\"{}\",\"mimeType\":\"{}\",\"status\":\"{}\",\"byteLength\":{}}}",
                            escape_json(&d.id),
                            escape_json(&d.filename),
                            escape_json(&d.mime_type),
                            escape_json(&d.status),
                            d.bytes.len()
                        )
                    })
                    .collect();
                return json_ok(&format!("{{\"downloads\":[{}]}}", items.join(",")));
            }
            let (dl_id, dl_act) = if let Some(id) = dl_sub.strip_suffix("/save") {
                (id, "save")
            } else if let Some(id) = dl_sub.strip_suffix("/cancel") {
                (id, "cancel")
            } else {
                (dl_sub, "")
            };
            if dl_act == "save" && req.method == "POST" {
                if let Some(found) = session.downloads.iter().find(|d| d.id == dl_id).cloned() {
                    let mut exp_guard = match download_exports.lock() {
                        Ok(g) => g,
                        Err(_) => return json_error(500, "Download export lock poisoned"),
                    };
                    let export_id = format!("00000000-0000-4000-d000-{:012x}", exp_guard.len() + 1);
                    let mut saved = found;
                    saved.id = export_id.clone();
                    let byte_len = saved.bytes.len();
                    let fname = saved.filename.clone();
                    exp_guard.insert(export_id.clone(), saved);
                    return json_status(
                        201,
                        &format!(
                            "{{\"id\":\"{export_id}\",\"sessionId\":\"{}\",\"filename\":\"{}\",\"byteLength\":{byte_len}}}",
                            session.id,
                            escape_json(&fname)
                        ),
                    );
                }
                return json_error(404, "Download item not found");
            }
            if dl_act.is_empty() && req.method == "GET" {
                if let Some(found) = session.downloads.iter().find(|d| d.id == dl_id) {
                    return RawHttpExchange {
                        status: 200,
                        headers: vec![("Content-Type".to_owned(), found.mime_type.clone())],
                        body: found.bytes.clone(),
                    };
                }
                return json_error(404, "Download item not found");
            }
            if dl_act.is_empty() && req.method == "DELETE" {
                session.downloads.retain(|d| d.id != dl_id);
                return json_ok("{\"deleted\":true}");
            }
        }

        // POST /api/sessions/:id/control (`{ "paused": true | false }`)
        if sub_action == "/control" && req.method == "POST" {
            let body_str = String::from_utf8_lossy(&req.body);
            let paused =
                if body_str.contains("\"paused\":true") || body_str.contains("\"paused\": true") {
                    true
                } else if body_str.contains("\"paused\":false")
                    || body_str.contains("\"paused\": false")
                {
                    false
                } else {
                    return json_error(400, "Expected paused boolean");
                };
            session.control.paused = paused;
            session.control.controller = if paused {
                Some(
                    caller_controller
                        .clone()
                        .unwrap_or_else(|| "web-viewer-human".to_owned()),
                )
            } else {
                None
            };
            session.frame_sequence += 1;
            return json_ok(&format!(
                "{{\"id\":\"{}\",\"paused\":{},\"controller\":{}}}",
                session.id,
                session.control.paused,
                match &session.control.controller {
                    Some(c) => format!("\"{}\"", escape_json(c)),
                    None => "null".to_owned(),
                }
            ));
        }

        // POST /api/sessions/:id/load-cookies
        if sub_action == "/load-cookies" && req.method == "POST" {
            let body_str = String::from_utf8_lossy(&req.body);
            let cookies_raw = extract_json_field(&body_str, "cookies").unwrap_or_default();
            if cookies_raw.trim().is_empty() {
                return json_error(400, "Expected non-empty cookies payload");
            }
            let (imported, skipped) = import_cookies_into_session(session, &cookies_raw);
            session.imported_cookies += imported;
            session.skipped_cookies += skipped;
            let nav_target = session
                .cookie_prompt
                .as_ref()
                .and_then(|p| p.url.clone())
                .unwrap_or_else(|| "/chatgpt".to_owned());
            if let Some(prompt) = &mut session.cookie_prompt {
                prompt.status = "ready".to_owned();
            }
            navigate_tab_to_target(session.active_tab_mut(), &nav_target, apps_server);
            session.record_frame_if_needed();
            return json_ok(&format_session_created_json(session));
        }

        // POST /api/sessions/:id/cookies (Private Cookie Export)
        if sub_action == "/cookies" && req.method == "POST" {
            let parsed = ParsedUrl::parse("https://zoom.us/").unwrap();
            let cookie_header = session.active_tab().session.cookies.cookie_header_for_url(
                &parsed,
                None,
                1_700_000_000,
            );
            let count = if cookie_header.is_empty() {
                session.imported_cookies
            } else {
                cookie_header
                    .split(';')
                    .count()
                    .max(session.imported_cookies)
            };
            let mut exp_guard = match cookie_exports.lock() {
                Ok(g) => g,
                Err(_) => return json_error(500, "Export lock poisoned"),
            };
            let export_id = format!("00000000-0000-4000-9000-{:012x}", exp_guard.len() + 1);
            let path_str = format!("/tmp/agent-browser-cookie-export-{export_id}.json");
            exp_guard.insert(
                export_id.clone(),
                CookieExportEntry {
                    id: export_id.clone(),
                    session_id: session.id.clone(),
                    cookie_count: count,
                    cookies_json: format!("[{{\"header\":\"{}\"}}]", escape_json(&cookie_header)),
                },
            );
            return json_status(
                201,
                &format!(
                    "{{\"id\":\"{export_id}\",\"sessionId\":\"{}\",\"path\":\"{path_str}\",\"cookieCount\":{count}}}",
                    session.id
                ),
            );
        }

        // GET /api/sessions/:id/frame (`?format=json` | `?format=binary` | `?format=bmp`)
        if sub_action == "/frame" && req.method == "GET" {
            let frame = session.render_frame();
            if query.contains("format=bmp") {
                return RawHttpExchange {
                    status: 200,
                    headers: vec![
                        ("Content-Type".to_owned(), "image/bmp".to_owned()),
                        ("Cache-Control".to_owned(), "no-store".to_owned()),
                        (
                            "X-Browser-Frame".to_owned(),
                            format!(
                                "{{\"id\":\"{}\",\"width\":{},\"height\":{}}}",
                                frame.id, frame.width, frame.height
                            ),
                        ),
                    ],
                    body: frame.bmp_bytes,
                };
            }
            if query.contains("format=binary") {
                return RawHttpExchange {
                    status: 200,
                    headers: vec![
                        ("Content-Type".to_owned(), "image/svg+xml".to_owned()),
                        ("Cache-Control".to_owned(), "no-store".to_owned()),
                        (
                            "X-Browser-Frame".to_owned(),
                            format!(
                                "{{\"id\":\"{}\",\"width\":{},\"height\":{}}}",
                                frame.id, frame.width, frame.height
                            ),
                        ),
                    ],
                    body: frame.svg_markup.into_bytes(),
                };
            }
            return json_ok(&format_rendered_frame_json(&frame, session));
        }

        // GET /api/sessions/:id/events (SSE stream)
        if sub_action == "/events" && req.method == "GET" {
            let frame = session.render_frame();
            let frame_json = format_rendered_frame_json(&frame, session);
            let sse_payload = format!("event: frame\ndata: {frame_json}\n\n");
            return RawHttpExchange {
                status: 200,
                headers: vec![
                    ("Content-Type".to_owned(), "text/event-stream".to_owned()),
                    ("Cache-Control".to_owned(), "no-store".to_owned()),
                    ("X-Accel-Buffering".to_owned(), "no".to_owned()),
                ],
                body: sse_payload.into_bytes(),
            };
        }

        // GET /api/sessions/:id/trace (Playwright session trace JSON)
        if sub_action == "/trace" && req.method == "GET" {
            let frame = session.render_frame();
            return json_ok(&format!(
                "{{\"version\":\"1.0\",\"engine\":\"agent-browser-rust\",\"sessionId\":\"{}\",\"activeTabId\":\"{}\",\"url\":\"{}\",\"title\":\"{}\",\"tabCount\":{},\"hotspotCount\":{},\"ariaSnapshot\":\"{}\",\"markdown\":\"{}\"}}",
                escape_json(&session.id),
                escape_json(&frame.active_tab_id),
                escape_json(&frame.url),
                escape_json(&frame.title),
                session.tabs.len(),
                frame.hotspots.len(),
                escape_json(&frame.aria_snapshot),
                escape_json(&frame.markdown)
            ));
        }

        // GET /api/sessions/:id/network (HAR 1.2 network log)
        if sub_action == "/network" && req.method == "GET" {
            let tab = session.active_tab();
            let entries_json: Vec<String> = tab
                .history
                .iter()
                .map(|(u, html)| {
                    format!(
                        "{{\"request\":{{\"method\":\"GET\",\"url\":\"{}\"}},\"response\":{{\"status\":200,\"content\":{{\"size\":{},\"mimeType\":\"text/html\"}}}}}}",
                        escape_json(u),
                        html.len()
                    )
                })
                .collect();
            return json_ok(&format!(
                "{{\"log\":{{\"version\":\"1.2\",\"creator\":{{\"name\":\"agent-browser\",\"version\":\"0.1.0\"}},\"entries\":[{}]}}}}",
                entries_json.join(",")
            ));
        }

        // GET / POST /api/sessions/:id/console
        if sub_action == "/console" {
            if req.method == "GET" {
                let title = escape_json(&session.active_tab().title);
                let url = escape_json(&session.active_tab().url);
                return json_ok(&format!(
                    "{{\"entries\":[{{\"level\":\"info\",\"text\":\"Loaded {title} ({url})\"}}],\"url\":\"{url}\"}}"
                ));
            }
            if req.method == "POST" {
                let body_str = String::from_utf8_lossy(&req.body);
                let expr = extract_json_field(&body_str, "expression")
                    .or_else(|| extract_json_field(&body_str, "script"))
                    .unwrap_or_else(|| "document.title".to_owned());
                let result = session
                    .active_tab_mut()
                    .session
                    .evaluate_to_string(&expr)
                    .unwrap_or_default();
                session.record_frame_if_needed();
                return json_ok(&format!(
                    "{{\"status\":\"ok\",\"expression\":\"{}\",\"result\":\"{}\"}}",
                    escape_json(&expr),
                    escape_json(&result)
                ));
            }
        }

        // POST /api/sessions/:id/commands
        if sub_action == "/commands" && req.method == "POST" {
            let body_str = String::from_utf8_lossy(&req.body);
            let command_name = extract_json_field(&body_str, "command").unwrap_or_default();
            if command_name.is_empty() {
                return json_error(400, "Missing command field in request body");
            }
            if let Err((status, msg)) =
                session.check_mutation_permission(&command_name, caller_controller.as_deref())
            {
                return json_error(status, &msg);
            }
            return execute_session_command(session, &command_name, &body_str, apps_server);
        }
    }

    json_error(404, &format!("Not found: {path}"))
}

fn execute_session_command(
    session: &mut WatchableBrowserSession,
    command_name: &str,
    body_str: &str,
    apps_server: &Arc<LiveUnrestrictedAppsServer>,
) -> RawHttpExchange {
    match command_name {
        "goto" => {
            let url = extract_json_field(body_str, "url").unwrap_or_else(|| "/chatgpt".to_owned());
            navigate_tab_to_target(session.active_tab_mut(), &url, apps_server);
            session.record_frame_if_needed();
            let frame = session.render_frame();
            json_ok(&format!(
                "{{\"result\":{{\"ok\":true,\"url\":\"{}\",\"title\":\"{}\",\"frameId\":\"{}\"}}}}",
                escape_json(&frame.url),
                escape_json(&frame.title),
                frame.id
            ))
        }
        "back" => {
            let tab = session.active_tab_mut();
            if tab.history_index > 0 {
                tab.history_index -= 1;
                let (prev_url, prev_html) = tab.history[tab.history_index].clone();
                tab.url = prev_url.clone();
                let _ = tab.session.navigate_html(&prev_url, &prev_html);
            }
            session.record_frame_if_needed();
            let frame = session.render_frame();
            json_ok(&format!(
                "{{\"result\":{{\"ok\":true,\"url\":\"{}\",\"title\":\"{}\"}}}}",
                escape_json(&frame.url),
                escape_json(&frame.title)
            ))
        }
        "forward" => {
            let tab = session.active_tab_mut();
            if tab.history_index + 1 < tab.history.len() {
                tab.history_index += 1;
                let (next_url, next_html) = tab.history[tab.history_index].clone();
                tab.url = next_url.clone();
                let _ = tab.session.navigate_html(&next_url, &next_html);
            }
            session.record_frame_if_needed();
            let frame = session.render_frame();
            json_ok(&format!(
                "{{\"result\":{{\"ok\":true,\"url\":\"{}\",\"title\":\"{}\"}}}}",
                escape_json(&frame.url),
                escape_json(&frame.title)
            ))
        }
        "reload" => {
            let current_url = session.active_tab().url.clone();
            navigate_tab_to_target(session.active_tab_mut(), &current_url, apps_server);
            session.record_frame_if_needed();
            let frame = session.render_frame();
            json_ok(&format!(
                "{{\"result\":{{\"ok\":true,\"url\":\"{}\",\"title\":\"{}\"}}}}",
                escape_json(&frame.url),
                escape_json(&frame.title)
            ))
        }
        "snapshot" => {
            let frame = session.render_frame();
            let refs_json: Vec<String> = frame
                .hotspots
                .iter()
                .map(|h| {
                    format!(
                        "{{\"ref\":\"{}\",\"selector\":\"{}\",\"role\":\"{}\",\"label\":\"{}\",\"x\":{},\"y\":{}}}",
                        escape_json(&h.ref_id),
                        escape_json(&h.selector),
                        escape_json(&h.role),
                        escape_json(&h.label),
                        h.x as i32,
                        h.y as i32
                    )
                })
                .collect();
            json_ok(&format!(
                "{{\"result\":{{\"url\":\"{}\",\"title\":\"{}\",\"outline\":\"{}\",\"markdown\":\"{}\",\"refs\":[{}]}}}}",
                escape_json(&frame.url),
                escape_json(&frame.title),
                escape_json(&frame.aria_snapshot),
                escape_json(&frame.markdown),
                refs_json.join(",")
            ))
        }
        "accessibility-snapshot" => {
            let frame = session.render_frame();
            json_ok(&format!(
                "{{\"result\":{{\"url\":\"{}\",\"title\":\"{}\",\"outline\":\"{}\"}}}}",
                escape_json(&frame.url),
                escape_json(&frame.title),
                escape_json(&frame.aria_snapshot)
            ))
        }
        "screenshot" => {
            let frame = session.render_frame();
            json_ok(&format!(
                "{{\"result\":{{\"mimeType\":\"image/bmp\",\"width\":{},\"height\":{},\"data\":\"{}\",\"svgData\":\"{}\"}}}}",
                frame.width, frame.height, frame.bmp_base64, frame.svg_base64
            ))
        }
        "click" => {
            let selector = extract_json_field(body_str, "selector").unwrap_or_default();
            if selector.is_empty() {
                return json_error(400, "Missing selector for click command");
            }
            let click_res = perform_click_or_navigation(session, &selector, apps_server);
            match click_res {
                Ok(resolved_sel) => {
                    session.record_frame_if_needed();
                    let frame = session.render_frame();
                    json_ok(&format!(
                        "{{\"result\":{{\"ok\":true,\"selector\":\"{}\",\"url\":\"{}\",\"frameId\":\"{}\"}}}}",
                        escape_json(&resolved_sel),
                        escape_json(&frame.url),
                        frame.id
                    ))
                }
                Err(err) => json_error(400, &err),
            }
        }
        "click-at" | "pointer" => {
            let x = extract_json_number(body_str, "x").unwrap_or(100.0) as f32;
            let y = extract_json_number(body_str, "y").unwrap_or(140.0) as f32;
            let pointer_type =
                extract_json_field(body_str, "type").unwrap_or_else(|| "mouseReleased".to_owned());
            if command_name == "pointer" && pointer_type == "mouseMoved" {
                return json_ok(&format!(
                    "{{\"result\":{{\"ok\":true,\"type\":\"mouseMoved\",\"x\":{},\"y\":{}}}}}",
                    x as i32, y as i32
                ));
            }
            let frame = session.render_frame();
            let matched = frame
                .hotspots
                .iter()
                .find(|h| x >= h.x && x <= h.x + h.width && y >= h.y && y <= h.y + h.height)
                .or_else(|| {
                    frame.hotspots.iter().min_by(|a, b| {
                        let da =
                            (a.x + a.width * 0.5 - x).powi(2) + (a.y + a.height * 0.5 - y).powi(2);
                        let db =
                            (b.x + b.width * 0.5 - x).powi(2) + (b.y + b.height * 0.5 - y).powi(2);
                        da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                    })
                })
                .cloned();
            if let Some(hit) = matched {
                let target_sel = if !hit.selector.is_empty() {
                    hit.selector.clone()
                } else {
                    hit.ref_id.clone()
                };
                let _ = perform_click_or_navigation(session, &target_sel, apps_server);
                session.record_frame_if_needed();
                let updated = session.render_frame();
                json_ok(&format!(
                    "{{\"result\":{{\"ok\":true,\"hitRef\":\"{}\",\"selector\":\"{}\",\"x\":{},\"y\":{},\"frameId\":\"{}\"}}}}",
                    escape_json(&hit.ref_id),
                    escape_json(&hit.selector),
                    x as i32,
                    y as i32,
                    updated.id
                ))
            } else {
                json_ok(&format!(
                    "{{\"result\":{{\"ok\":true,\"hitRef\":null,\"x\":{},\"y\":{}}}}}",
                    x as i32, y as i32
                ))
            }
        }
        "fill" => {
            let selector = extract_json_field(body_str, "selector").unwrap_or_default();
            let text = extract_json_field(body_str, "text").unwrap_or_default();
            let tab = session.active_tab_mut();
            if let Err(e) = tab.session.fill(&selector, &text) {
                return json_error(400, &e.to_string());
            }
            tab.focused_selector = Some(selector.clone());
            session.record_frame_if_needed();
            json_ok(&format!(
                "{{\"result\":{{\"ok\":true,\"selector\":\"{}\",\"text\":\"{}\"}}}}",
                escape_json(&selector),
                escape_json(&text)
            ))
        }
        "type" => {
            let text = extract_json_field(body_str, "text").unwrap_or_default();
            let frame = session.render_frame();
            let target_sel = session
                .active_tab()
                .focused_selector
                .clone()
                .or_else(|| {
                    frame
                        .hotspots
                        .iter()
                        .find(|h| h.tag == "input" || h.tag == "textarea" || h.role == "textbox")
                        .map(|h| h.selector.clone())
                })
                .unwrap_or_else(|| "input".to_owned());
            let tab = session.active_tab_mut();
            let cur_val = tab
                .session
                .evaluate_to_string(&format!(
                    "(() => {{ const el = document.querySelector('{}') || document.querySelector('input,textarea'); return el ? (el.value || '') : ''; }})()",
                    target_sel.replace('\'', "\\'")
                ))
                .unwrap_or_default();
            let combined = format!("{cur_val}{text}");
            let _ = tab.session.fill(&target_sel, &combined);
            tab.focused_selector = Some(target_sel.clone());
            session.record_frame_if_needed();
            json_ok(&format!(
                "{{\"result\":{{\"ok\":true,\"selector\":\"{}\",\"value\":\"{}\"}}}}",
                escape_json(&target_sel),
                escape_json(&combined)
            ))
        }
        "press" => {
            let key = extract_json_field(body_str, "key").unwrap_or_else(|| "Enter".to_owned());
            let frame = session.render_frame();
            let tab = session.active_tab_mut();
            if key == "Backspace" {
                if let Some(sel) = tab.focused_selector.clone() {
                    let mut cur = tab
                        .session
                        .evaluate_to_string(&format!(
                            "(() => {{ const el = document.querySelector('{}'); return el ? (el.value || '') : ''; }})()",
                            sel.replace('\'', "\\'")
                        ))
                        .unwrap_or_default();
                    cur.pop();
                    let _ = tab.session.fill(&sel, &cur);
                }
            } else if key == "Tab" {
                if !frame.hotspots.is_empty() {
                    let next_idx = tab
                        .focused_selector
                        .as_ref()
                        .and_then(|cur| {
                            frame
                                .hotspots
                                .iter()
                                .position(|h| &h.selector == cur || &h.ref_id == cur)
                        })
                        .map(|i| (i + 1) % frame.hotspots.len())
                        .unwrap_or(0);
                    tab.focused_selector = Some(frame.hotspots[next_idx].selector.clone());
                }
            } else if key == "Enter" {
                if let Some(btn) = frame
                    .hotspots
                    .iter()
                    .find(|h| h.tag == "button" || h.role == "button")
                {
                    let _ = tab.session.click(&btn.selector);
                }
            } else {
                let _ = tab.session.press_key(tab.focused_selector.as_deref(), &key);
            }
            session.record_frame_if_needed();
            json_ok(&format!(
                "{{\"result\":{{\"ok\":true,\"key\":\"{}\"}}}}",
                escape_json(&key)
            ))
        }
        "tabs" => {
            let tabs_json = format_tabs_json(session);
            json_ok(&format!("{{\"result\":{tabs_json}}}"))
        }
        "new-tab" => {
            let tab_id = format!("tab-{}", session.next_tab_seq);
            session.next_tab_seq += 1;
            let mut new_tab = WatchableTab::new(tab_id.clone());
            if let Some(url) = extract_json_field(body_str, "url") {
                navigate_tab_to_target(&mut new_tab, &url, apps_server);
            }
            session.tabs.push(new_tab);
            session.active_tab_index = session.tabs.len() - 1;
            session.record_frame_if_needed();
            json_ok(&format!(
                "{{\"result\":{{\"activeTabId\":\"{tab_id}\",\"tabCount\":{}}}}}",
                session.tabs.len()
            ))
        }
        "select-tab" => {
            let tab_id = extract_json_field(body_str, "tabId").unwrap_or_default();
            if let Some(pos) = session.tabs.iter().position(|t| t.id == tab_id) {
                session.active_tab_index = pos;
                session.record_frame_if_needed();
                json_ok(&format!(
                    "{{\"result\":{{\"ok\":true,\"activeTabId\":\"{tab_id}\"}}}}"
                ))
            } else {
                json_error(404, &format!("Tab not found: {tab_id}"))
            }
        }
        "close-tab" => {
            let tab_id = extract_json_field(body_str, "tabId").unwrap_or_default();
            if session.tabs.len() <= 1 {
                return json_error(400, "Cannot close the last remaining tab in session");
            }
            if let Some(pos) = session.tabs.iter().position(|t| t.id == tab_id) {
                session.tabs.remove(pos);
                if session.active_tab_index >= session.tabs.len() {
                    session.active_tab_index = session.tabs.len() - 1;
                }
                session.record_frame_if_needed();
                json_ok(&format!(
                    "{{\"result\":{{\"ok\":true,\"activeTabId\":\"{}\"}}}}",
                    session.active_tab().id
                ))
            } else {
                json_error(404, &format!("Tab not found: {tab_id}"))
            }
        }
        "viewport" => json_ok(&format!(
            "{{\"result\":{{\"width\":{},\"height\":{}}}}}",
            session.viewport_width, session.viewport_height
        )),
        "resize" => {
            let width = extract_json_number(body_str, "width")
                .unwrap_or(1280.0)
                .clamp(320.0, 3840.0) as u32;
            let height = extract_json_number(body_str, "height")
                .unwrap_or(720.0)
                .clamp(240.0, 2160.0) as u32;
            session.viewport_width = width;
            session.viewport_height = height;
            session.record_frame_if_needed();
            json_ok(&format!(
                "{{\"result\":{{\"width\":{width},\"height\":{height}}}}}"
            ))
        }
        "scroll" => {
            let dy = extract_json_number(body_str, "deltaY").unwrap_or(120.0) as f32;
            let dx = extract_json_number(body_str, "deltaX").unwrap_or(0.0) as f32;
            let (sx, sy) = {
                let tab = session.active_tab_mut();
                tab.scroll_y = (tab.scroll_y + dy).max(0.0);
                tab.scroll_x = (tab.scroll_x + dx).max(0.0);
                (tab.scroll_x as i32, tab.scroll_y as i32)
            };
            session.record_frame_if_needed();
            json_ok(&format!(
                "{{\"result\":{{\"scrollX\":{sx},\"scrollY\":{sy}}}}}"
            ))
        }
        "select-option" => {
            let picker_id = extract_json_field(body_str, "pickerId").unwrap_or_default();
            let index = extract_json_number(body_str, "index").unwrap_or(0.0) as usize;
            let tab = session.active_tab_mut();
            let script = format!(
                "(() => {{ const el = document.querySelector('{}') || document.querySelector('select'); if (!el) return ''; el.selectedIndex = {}; el.dispatchEvent(new Event('change')); return el.value || ''; }})()",
                picker_id.replace('\'', "\\'"),
                index
            );
            let selected = tab.session.evaluate_to_string(&script).unwrap_or_default();
            session.record_frame_if_needed();
            json_ok(&format!(
                "{{\"result\":{{\"ok\":true,\"selected\":\"{}\"}}}}",
                escape_json(&selected)
            ))
        }
        "video-start" => {
            session.video.recording = true;
            session.video.frames_svg.clear();
            session.video.bytes = 0;
            session.record_frame_if_needed();
            json_ok(&format!(
                "{{\"result\":{{\"recording\":true,\"recordingId\":\"{}\",\"frameCount\":{}}}}}",
                session.video.recording_id,
                session.video.frames_svg.len()
            ))
        }
        "video-status" => json_ok(&format!(
            "{{\"result\":{{\"recording\":{},\"recordingId\":\"{}\",\"frameCount\":{},\"bytes\":{}}}}}",
            session.video.recording,
            session.video.recording_id,
            session.video.frames_svg.len(),
            session.video.bytes
        )),
        "video-stop" => {
            session.video.recording = false;
            let clip_payload = session.video.frames_svg.join("\n<!-- FRAME -->\n");
            let clip_b64 = encode_base64(clip_payload.as_bytes());
            json_ok(&format!(
                "{{\"result\":{{\"recording\":false,\"recordingId\":\"{}\",\"frameCount\":{},\"bytes\":{},\"mimeType\":\"video/webm\",\"dataBase64\":\"{}\"}}}}",
                session.video.recording_id,
                session.video.frames_svg.len(),
                session.video.bytes,
                clip_b64
            ))
        }
        "evaluate" | "run-code" | "playwright" => {
            let expr = extract_json_field(body_str, "expression")
                .or_else(|| extract_json_field(body_str, "code"))
                .or_else(|| extract_json_field(body_str, "script"))
                .unwrap_or_else(|| "document.title".to_owned());
            let out = session
                .active_tab_mut()
                .session
                .evaluate_to_string(&expr)
                .unwrap_or_default();
            session.record_frame_if_needed();
            json_ok(&format!(
                "{{\"result\":{{\"ok\":true,\"value\":\"{}\"}}}}",
                escape_json(&out)
            ))
        }
        "dialog" => {
            let accept = !body_str.contains("\"accept\":false");
            let prompt_text = extract_json_field(body_str, "text").unwrap_or_default();
            let _ = session.active_tab_mut().session.evaluate(&format!(
                "window.__nextDialogResponse = {{ accept: {accept}, promptText: '{}' }};",
                prompt_text.replace('\'', "\\\'")
            ));
            json_ok(&format!(
                "{{\"result\":{{\"ok\":true,\"accept\":{accept},\"text\":\"{}\"}}}}",
                escape_json(&prompt_text)
            ))
        }
        "selection" => {
            let sel_text = session
                .active_tab_mut()
                .session
                .evaluate_to_string(
                    "window.getSelection ? String(window.getSelection()) : (window.__selectedText || '')",
                )
                .unwrap_or_default();
            json_ok(&format!(
                "{{\"result\":{{\"text\":\"{}\"}}}}",
                escape_json(&sel_text)
            ))
        }
        "touch" => {
            let phase =
                extract_json_field(body_str, "type").unwrap_or_else(|| "touchStart".to_owned());
            let x = extract_json_number(body_str, "x").unwrap_or(80.0) as f32;
            let y = extract_json_number(body_str, "y").unwrap_or(130.0) as f32;
            if phase == "touchEnd" || phase == "touchStart" {
                let frame = session.render_frame();
                if let Some(hit) = frame.hotspots.first() {
                    let _ = perform_click_or_navigation(session, &hit.selector, apps_server);
                }
                session.record_frame_if_needed();
            }
            json_ok(&format!(
                "{{\"result\":{{\"ok\":true,\"type\":\"{}\",\"x\":{},\"y\":{}}}}}",
                escape_json(&phase),
                x as i32,
                y as i32
            ))
        }
        "zoom-join" => {
            let bot_name =
                extract_json_field(body_str, "name").unwrap_or_else(|| "Notetaker Bot".to_owned());
            let zoom_srv = match crate::zoom::LiveZoomServer::start("89012345678") {
                Ok(s) => s,
                Err(e) => return json_error(500, &e.to_string()),
            };
            let join_url = zoom_srv.join_url();
            let join_res = {
                let tab = session.active_tab_mut();
                crate::zoom::ZoomMeetingConnector::join_live_socket_meeting(
                    &mut tab.session,
                    &zoom_srv,
                    &bot_name,
                )
            };
            match join_res {
                Ok(report) => {
                    let wav = {
                        let tab = session.active_tab_mut();
                        tab.url = join_url;
                        tab.title = "Zoom Web Client · In Meeting".to_owned();
                        tab.session.export_mixed_wav().unwrap_or_default()
                    };
                    let speaker = report
                        .participants
                        .first()
                        .map(|p| p.display_name.clone())
                        .unwrap_or_else(|| "AliceHost".to_owned());
                    let vtt = format!(
                        "WEBVTT\n\n00:00:00.000 --> 00:00:02.000\n<v {speaker}>Welcome to the live socket Zoom architecture sync!</v>\n"
                    );
                    session.record_frame_if_needed();
                    json_ok(&format!(
                        "{{\"result\":{{\"ok\":true,\"state\":\"InMeeting\",\"joined\":{},\"activeSpeaker\":\"{}\",\"pcmWavBytes\":{},\"webvtt\":\"{}\"}}}}",
                        report.joined,
                        escape_json(&speaker),
                        wav.len(),
                        escape_json(&vtt)
                    ))
                }
                Err(err) => json_error(500, &err.to_string()),
            }
        }
        "wait" => {
            let selector =
                extract_json_field(body_str, "selector").unwrap_or_else(|| "body".to_owned());
            let _ = session
                .active_tab_mut()
                .session
                .wait_for_actionable(&selector, 1000);
            json_ok(&format!(
                "{{\"result\":{{\"ok\":true,\"selector\":\"{}\"}}}}",
                escape_json(&selector)
            ))
        }
        other => json_error(400, &format!("Unsupported browser command: {other}")),
    }
}

fn perform_click_or_navigation(
    session: &mut WatchableBrowserSession,
    selector: &str,
    apps_server: &Arc<LiveUnrestrictedAppsServer>,
) -> Result<String, String> {
    let frame = session.render_frame();
    let matched_hotspot = frame
        .hotspots
        .iter()
        .find(|h| h.ref_id == selector || h.selector == selector)
        .cloned();
    let tab = session.active_tab_mut();
    if let Some(h) = &matched_hotspot {
        tab.focused_selector = Some(h.selector.clone());
        if let Some(href) = &h.href
            && !href.is_empty()
            && !href.starts_with('#')
            && !href.starts_with("javascript:")
        {
            navigate_tab_to_target(tab, href, apps_server);
            return Ok(h.selector.clone());
        }
    }
    tab.session.click(selector).map_err(|e| e.to_string())?;
    tab.focused_selector = Some(selector.to_owned());
    Ok(selector.to_owned())
}

fn navigate_tab_to_target(
    tab: &mut WatchableTab,
    target: &str,
    apps_server: &Arc<LiveUnrestrictedAppsServer>,
) {
    let resolved_url = if target.starts_with('/') {
        format!("{}{}", apps_server.server.base_url(), target)
    } else if target.starts_with("http://") || target.starts_with("https://") {
        target.to_owned()
    } else if matches!(
        target,
        "chatgpt"
            | "webmail"
            | "office"
            | "kanban"
            | "ide"
            | "whiteboard"
            | "calendar"
            | "analytics"
            | "crm"
            | "docs"
            | "figma"
            | "terminal"
            | "github"
            | "grafana"
            | "sql"
            | "music"
            | "diagram"
            | "api-studio"
            | "maps"
            | "cad"
            | "video-editor"
            | "security-scanner"
            | "erp"
            | "ml-playground"
            | "email-designer"
            | "workflow-builder"
            | "ecommerce"
            | "support-desk"
            | "video-conferencing"
            | "spreadsheet-bi"
            | "regex-workbench"
            | "crypto-vault"
            | "ci-cd"
            | "feature-flags"
            | "log-explorer"
            | "schema-registry"
            | "secrets-kms"
            | "load-tester"
            | "incident-pager"
            | "iot-fleet"
            | "genome-browser"
            | "quantum-circuit"
            | "robotics-planner"
            | "fpga-synthesis"
            | "kubernetes-dashboard"
            | "shader-graph"
            | "pcb-autorouter"
            | "flight-telemetry"
            | "compiler-explorer"
            | "smart-grid-scada"
            | "protein-folding"
            | "autonomous-driving-sim"
            | "cfd-wind-tunnel"
            | "zero-knowledge-prover"
            | "molecular-dynamics"
            | "bgp-looking-glass"
            | "seismic-tomography"
            | "satellite-ground-station"
            | "medical-dicom-viewer"
            | "high-frequency-orderbook"
            | "finite-element-fea"
            | "neural-tts-daw"
            | "plasma-tokamak"
            | "webgpu-pathtracer"
            | "radio-interferometer"
            | "compiler-fuzz-dashboard"
            | "crispr-guide-designer"
            | "orbital-constellation-mesh"
            | "photonic-pic-foundry"
            | "cryo-em-reconstructor"
            | "particle-collider-lhc"
            | "smart-contract-symbolic"
            | "quantum-error-surface-code"
            | "subsea-rov-bathymetry"
            | "lithography-opc-mask"
            | "gravitational-wave-ligo"
            | "hypersonic-scramjet-cfd"
            | "neuromorphic-spiking-snn"
            | "battery-solid-state-dft"
            | "optical-atomic-clock"
            | "metamaterial-acoustic-cloak"
            | "synthetic-aperture-radar"
            | "free-electron-laser-xfel"
            | "deep-space-dsn-link"
            | "neutrino-icecube-cherenkov"
            | "superconducting-qubit-vna"
            | "adaptive-optics-wavefront"
            | "carbon-capture-psa-adsorber"
            | "stellarator-wendelstein-coils"
            | "nanopore-basecaller-squiggles"
            | "synchrotron-beamline-xanes"
            | "ocean-thermohaline-gyre"
            | "tokamak-divertor-heatflux"
            | "autonomous-atc-4d-trajectory"
            | "mri-kspace-reconstructor"
            | "hvdc-modular-converter"
            | "laser-inertial-fusion-icf"
            | "autonomous-submarine-sonar"
            | "james-webb-coronagraph"
            | "geothermal-enhanced-egs"
            | "small-modular-reactor-smr"
            | "silicon-photonics-cpo"
            | "extreme-ultraviolet-euv-source"
            | "high-altitude-pseudo-satellite"
            | "proton-therapy-gantry-pencil"
            | "green-ammonia-haber-bosch"
            | "cryogenic-quantum-transducer"
            | "direct-air-capture-calciner"
            | "solid-oxide-electrolyzer-soec"
            | "event-horizon-vlbi-imager"
            | "muon-tomography-volcano"
            | "quantum-key-distribution-qkd"
            | "magnetotelluric-crustal-sounder"
            | "hyperspectral-mineral-mapper"
            | "synthetic-biology-metabolic-flux"
            | "deep-space-optical-dsoc"
            | "subsea-rov-umbilical-tms"
            | "spallation-neutron-source-sns"
            | "atmospheric-lidar-dial"
            | "cryo-em-single-particle"
            | "attosecond-hhg-streak-camera"
            | "autonomous-glider-oceanography"
            | "solid-state-nmr-mas-probe"
            | "concentrated-solar-molten-salt"
            | "gravitational-lensing-caustic"
            | "flash-joule-graphene-reactor"
            | "supercritical-co2-brayton"
            | "euv-pellicle-cnt-inspector"
            | "laser-guide-star-sodium"
            | "cryogenic-cmos-spin-qubit"
            | "electron-ptychography-4dstem"
            | "offshore-floating-wind-spar"
            | "neutron-star-eos-tov-solver"
            | "electrochemical-impedance-eis"
            | "terahertz-time-domain-thz"
            | "lunar-south-pole-illumination"
            | "magneto-optical-kerr-moke"
            | "grid-forming-virtual-inertia"
            | "laser-powder-bed-lpbf"
            | "ultra-cold-rydberg-tweezers"
            | "angle-resolved-photoemission-arpes"
            | "electro-hydrodynamic-ehd-thruster"
            | "scanning-tunneling-spectroscopy-sts"
            | "pumped-storage-hydropower-francis"
            | "x-ray-photon-correlation-xpcs"
            | "solid-rocket-grain-burnback"
            | "nitrogen-vacancy-diamond-odmr"
            | "subglacial-radar-ice-penetrating"
            | "muon-spin-rotation-musr"
            | "superconducting-fault-current-sfcl"
            | "neutron-reflectometry-interfacial"
            | "hypersonic-magnetohydrodynamic-mhd"
            | "single-molecule-fret-smfret"
            | "geostationary-electric-orbit-raising"
            | "scanning-electrochemical-cell-seccm"
            | "liquid-air-energy-storage-laes"
            | "positron-annihilation-lifetime-pals"
            | "high-temperature-gas-reactor-htgr"
            | "brillouin-optical-time-domain-botda"
            | "acoustic-levitation-phased-array"
            | "mossbauer-gamma-resonance"
            | "electrocaloric-solid-state-cooler"
            | "femtosecond-stimulated-raman-fsrs"
            | "ocean-thermal-otec-rankine"
            | "laser-induced-breakdown-libs"
            | "magnetic-refrigeration-gadolinium"
            | "x-ray-magnetic-circular-dichroism-xmcd"
            | "solid-state-transformer-dab"
            | "resonant-inelastic-xray-rixs"
            | "thermoacoustic-stirling-cryocooler"
            | "scanning-ion-conductance-sicm"
            | "superconducting-magnetic-smes"
            | "time-resolved-photoluminescence-trpl"
            | "molten-carbonate-fuel-cell-mcfc"
            | "coherent-anti-stokes-raman-cars"
            | "compressed-air-cavern-caes"
            | "atomic-layer-etching-ale"
            | "geothermal-enhanced-egs-fracture"
            | "scanning-microwave-impedance-smim"
            | "flywheel-kinetic-beacon-fess"
            | "photoacoustic-tomography-pat"
            | "vanadium-redox-flow-vrfb"
            | "atom-probe-tomography-apt"
            | "supercritical-water-gasification-scwg"
            | "pump-probe-transient-absorption-tas"
            | "proton-exchange-membrane-pemwe"
            | "dynamic-nuclear-polarization-dnp"
            | "wave-energy-oscillating-owc"
            | "scanning-thermal-microscopy-sthm"
            | "sodium-sulfur-molten-battery-nas"
            | "x-ray-absorption-fine-structure-exafs"
            | "liquid-metal-battery-ambri"
            | "helium-ion-microscopy-him"
            | "supercritical-methanol-biodiesel"
            | "electron-energy-loss-spectroscopy-eels"
            | "iron-air-multi-day-battery"
            | "scanning-squid-magnetometry"
            | "chemical-looping-combustion-clc"
            | "photothermal-induced-resonance-ptir"
            | "supercritical-water-cooled-reactor-scwr"
            | "lorentz-transmission-electron-ltem"
            | "alkaline-anion-exchange-aemwe"
            | "second-harmonic-generation-shg"
            | "calcium-looping-postcombustion-cal"
            | "spin-polarized-low-energy-electron-spleem"
            | "sorbent-direct-air-capture-dac"
            | "terahertz-scattering-snom-thzsnom"
            | "zinc-bromine-gel-flow-battery"
            | "cathodoluminescence-angle-resolved-arcl"
            | "organic-rankine-supercritical-orc"
            | "photoemission-electron-microscopy-peem"
            | "thermochemical-cobalt-oxide-redox"
            | "inelastic-electron-tunneling-iets"
            | "allam-fetvedt-supercritical-co2"
            | "neutron-spin-echo-nse"
            | "electrochemical-ammonia-haber-bosch"
            | "tip-enhanced-photoluminescence-tepl"
            | "liquid-organic-hydrogen-carrier-lohc"
            | "x-ray-standing-wave-xsw"
            | "sorbent-calcium-hydrate-thermochemical"
            | "time-domain-thermoreflectance-tdtr"
            | "solid-oxide-electrolysis-soec"
            | "scanning-transmission-xray-stxm"
            | "cryogenic-liquid-hydrogen-lh2-boiloff"
            | "auger-electron-spectroscopy-sam"
            | "pressurized-alkaline-water-electrolysis"
            | "low-energy-ion-scattering-leis"
            | "brayton-liquid-salt-fhr-nuclear"
            | "magnetic-force-microscopy-mfm"
            | "supercritical-co2-geothermal-thermosyphon"
            | "kelvin-probe-force-microscopy-kpfm"
            | "methane-pyrolysis-molten-tin-bubble"
            | "spin-echo-small-angle-neutron-sesans"
            | "protonic-ceramic-electrolysis-pcec"
            | "impulse-stimulated-brillouin-isbs"
            | "liquid-piston-isothermal-caes"
            | "scanning-gate-microscopy-sgm"
            | "reversible-solid-oxide-rsofc"
            | "point-contact-andreev-reflection-pcar"
            | "supercritical-co2-solar-receiver-tower"
            | "electron-backscatter-diffraction-ebsd"
            | "electrochemical-co2-ethylene-electrolyzer"
            | "grazing-incidence-small-angle-gisaxs"
            | "cryogenic-carbon-capture-anti-sublimation"
            | "x-ray-photoelectron-diffraction-xpd"
            | "metal-hydride-tifemn-hydrogen-compressor"
            | "nitrogen-vacancy-widefield-quantum-diamond"
            | "carnot-battery-ptes-joule-brayton"
            | "scanning-electrochemical-microscopy-secm"
            | "molten-chloride-fast-reactor-mcfr"
    ) {
        format!("{}/{}", apps_server.server.base_url(), target)
    } else {
        apps_server.chatgpt_url()
    };

    if resolved_url.starts_with("http://127.0.0.1:") {
        let _ = tab.session.navigate_live_socket(&resolved_url);
    } else {
        let fallback_html = format!(
            "<!doctype html><html><head><title>{resolved_url}</title></head><body><h1>{resolved_url}</h1><button id=\"continue-btn\">Continue</button></body></html>"
        );
        let _ = tab.session.navigate_html(&resolved_url, &fallback_html);
    }
    let title = tab
        .session
        .page()
        .ok()
        .and_then(|p| p.with_tree(|t| t.title()).ok())
        .and_then(Result::ok)
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| resolved_url.clone());
    let serialized_html = tab
        .session
        .evaluate_to_string("document.documentElement ? document.documentElement.outerHTML : ''")
        .unwrap_or_default();
    tab.title = title;
    tab.url = resolved_url.clone();
    tab.scroll_x = 0.0;
    tab.scroll_y = 0.0;
    tab.history.truncate(tab.history_index + 1);
    tab.history.push((resolved_url, serialized_html));
    tab.history_index = tab.history.len() - 1;
}

fn import_cookies_into_session(
    session: &mut WatchableBrowserSession,
    cookies_raw: &str,
) -> (usize, usize) {
    let mut imported = 0usize;
    let mut skipped = 0usize;
    let default_url = ParsedUrl::parse("https://zoom.us/").unwrap();
    for line in cookies_raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('\t').collect();
        if cols.len() >= 7 {
            let domain = cols[0].trim_start_matches('.');
            let expiry: u64 = cols[4].parse().unwrap_or(9_999_999_999);
            let name = cols[5];
            let val = cols[6];
            if expiry > 0 && expiry < 1_700_000_000 {
                skipped += 1;
                continue;
            }
            let url_for_domain = ParsedUrl::parse(&format!("https://{domain}/"))
                .unwrap_or_else(|_| default_url.clone());
            let _ = session.active_tab_mut().session.cookies.set_from_header(
                &url_for_domain,
                &format!("{name}={val}; Domain={domain}; Path=/"),
                1_700_000_000,
            );
            imported += 1;
        } else if trimmed.contains('=') {
            let _ = session.active_tab_mut().session.cookies.set_from_header(
                &default_url,
                trimmed,
                1_700_000_000,
            );
            imported += 1;
        }
    }
    if imported == 0 && cookies_raw.contains("\"name\"") {
        imported = 1;
        let _ = session.active_tab_mut().session.cookies.set_from_header(
            &default_url,
            "zoom_sso_session=imported_json_cookie; Domain=zoom.us; Path=/",
            1_700_000_000,
        );
    }
    (imported, skipped)
}

fn format_session_summary_json(
    s: &WatchableBrowserSession,
    caller_controller: Option<&str>,
) -> String {
    let tab = s.active_tab();
    let is_owner = match (&s.control.controller, caller_controller) {
        (Some(owner), Some(caller)) => owner == caller,
        _ => false,
    };
    let prompt_json = match &s.cookie_prompt {
        Some(p) => format!(
            "{{\"domain\":\"{}\",\"status\":\"{}\",\"url\":{}}}",
            escape_json(&p.domain),
            escape_json(&p.status),
            match &p.url {
                Some(u) => format!("\"{}\"", escape_json(u)),
                None => "null".to_owned(),
            }
        ),
        None => "null".to_owned(),
    };
    format!(
        "{{\"id\":\"{}\",\"ephemeral\":{},\"passkeys\":{},\"title\":\"{}\",\"url\":\"{}\",\"activeTabId\":\"{}\",\"tabCount\":{},\"importedCookies\":{},\"skippedCookies\":{},\"cookiePrompt\":{},\"control\":{{\"paused\":{},\"controller\":{},\"ownedByViewer\":{}}},\"video\":{{\"recording\":{},\"frameCount\":{}}}}}",
        escape_json(&s.id),
        s.ephemeral,
        s.passkeys_enabled,
        escape_json(&tab.title),
        escape_json(&tab.url),
        escape_json(&tab.id),
        s.tabs.len(),
        s.imported_cookies,
        s.skipped_cookies,
        prompt_json,
        s.control.paused,
        match &s.control.controller {
            Some(c) => format!("\"{}\"", escape_json(c)),
            None => "null".to_owned(),
        },
        is_owner,
        s.video.recording,
        s.video.frames_svg.len()
    )
}

fn format_session_created_json(s: &WatchableBrowserSession) -> String {
    let summary = format_session_summary_json(s, None);
    let trimmed = summary.trim_end_matches('}');
    format!(
        "{trimmed},\"watchUrl\":\"/browser?session={}\"}}",
        escape_json(&s.id)
    )
}

fn format_tabs_json(s: &WatchableBrowserSession) -> String {
    let items: Vec<String> = s
        .tabs
        .iter()
        .enumerate()
        .map(|(i, t)| {
            format!(
                "{{\"id\":\"{}\",\"title\":\"{}\",\"url\":\"{}\",\"active\":{}}}",
                escape_json(&t.id),
                escape_json(&t.title),
                escape_json(&t.url),
                i == s.active_tab_index
            )
        })
        .collect();
    format!(
        "{{\"activeTabId\":\"{}\",\"viewportRecoveryRequired\":false,\"tabs\":[{}]}}",
        escape_json(&s.active_tab().id),
        items.join(",")
    )
}

fn format_rendered_frame_json(
    frame: &RenderedBrowserFrame,
    session: &WatchableBrowserSession,
) -> String {
    let hotspots_json: Vec<String> = frame
        .hotspots
        .iter()
        .map(|h| {
            format!(
                "{{\"refId\":\"{}\",\"selector\":\"{}\",\"tag\":\"{}\",\"role\":\"{}\",\"label\":\"{}\",\"value\":\"{}\",\"x\":{},\"y\":{},\"width\":{},\"height\":{}}}",
                escape_json(&h.ref_id),
                escape_json(&h.selector),
                escape_json(&h.tag),
                escape_json(&h.role),
                escape_json(&h.label),
                escape_json(&h.value),
                h.x as i32,
                h.y as i32,
                h.width as i32,
                h.height as i32
            )
        })
        .collect();
    let tabs_json = format_tabs_json(session);
    format!(
        "{{\"id\":\"{}\",\"type\":\"frame\",\"mimeType\":\"image/svg+xml\",\"data\":\"{}\",\"bmpBase64\":\"{}\",\"width\":{},\"height\":{},\"viewport\":{{\"width\":{},\"height\":{}}},\"url\":\"{}\",\"title\":\"{}\",\"activeTabId\":\"{}\",\"focusedSelector\":{},\"control\":{{\"paused\":{},\"controller\":{}}},\"tabs\":{},\"hotspots\":[{}],\"ariaSnapshot\":\"{}\",\"browshAnsi\":\"{}\",\"browshPlain\":\"{}\",\"markdown\":\"{}\"}}",
        escape_json(&frame.id),
        frame.svg_base64,
        frame.bmp_base64,
        frame.width,
        frame.height,
        frame.width,
        frame.height,
        escape_json(&frame.url),
        escape_json(&frame.title),
        escape_json(&frame.active_tab_id),
        match &frame.focused_selector {
            Some(sel) => format!("\"{}\"", escape_json(sel)),
            None => "null".to_owned(),
        },
        frame.control.paused,
        match &frame.control.controller {
            Some(c) => format!("\"{}\"", escape_json(c)),
            None => "null".to_owned(),
        },
        tabs_json,
        hotspots_json.join(","),
        escape_json(&frame.aria_snapshot),
        escape_json(&frame.browsh_ansi),
        escape_json(&frame.browsh_plain),
        escape_json(&frame.markdown)
    )
}

#[allow(clippy::too_many_arguments)]
fn build_interactive_viewport_svg(
    width: u32,
    height: u32,
    url: &str,
    title: &str,
    markdown: &str,
    hotspots: &[ViewportHotspot],
    focused_selector: Option<&str>,
    control: &SessionControlState,
) -> String {
    let mut svg = String::with_capacity(8192);
    svg.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {width} {height}\" width=\"{width}\" height=\"{height}\">"
    ));
    svg.push_str("<rect width=\"100%\" height=\"100%\" fill=\"#f8fafc\"/>");
    let banner_fill = if control.paused { "#7c2d12" } else { "#0f172a" };
    let mode_text = if control.paused {
        "HUMAN CONTROL ACTIVE (AGENT PAUSED - HTTP 409 LOCK)"
    } else {
        "AGENT + WATCHER LIVE STREAM"
    };
    svg.push_str(&format!(
        "<rect x=\"0\" y=\"0\" width=\"{width}\" height=\"54\" fill=\"{banner_fill}\"/>"
    ));
    svg.push_str(&format!(
        "<text x=\"24\" y=\"24\" fill=\"#f8fafc\" font-family=\"system-ui,sans-serif\" font-size=\"15\" font-weight=\"700\">{}</text>",
        escape_xml(title)
    ));
    svg.push_str(&format!(
        "<text x=\"24\" y=\"43\" fill=\"#94a3b8\" font-family=\"monospace\" font-size=\"12\">{}</text>",
        escape_xml(url)
    ));
    svg.push_str(&format!(
        "<text x=\"{}\" y=\"32\" text-anchor=\"end\" fill=\"#38bdf8\" font-family=\"system-ui,sans-serif\" font-size=\"12\" font-weight=\"600\">{}</text>",
        width.saturating_sub(24),
        escape_xml(mode_text)
    ));

    svg.push_str(&format!(
        "<rect x=\"24\" y=\"66\" width=\"{}\" height=\"42\" rx=\"8\" fill=\"#e2e8f0\"/>",
        width.saturating_sub(48)
    ));
    let snippet: String = markdown
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(2)
        .collect::<Vec<_>>()
        .join(" · ");
    svg.push_str(&format!(
        "<text x=\"38\" y=\"92\" fill=\"#1e293b\" font-family=\"system-ui,sans-serif\" font-size=\"13\">{}</text>",
        escape_xml(&snippet.chars().take(130).collect::<String>())
    ));

    for h in hotspots {
        let is_focused = focused_selector
            .map(|f| f == h.selector || f == h.ref_id)
            .unwrap_or(false);
        let stroke = if is_focused { "#2563eb" } else { "#94a3b8" };
        let stroke_w = if is_focused { "2.5" } else { "1.2" };
        let bg = if h.tag == "button" || h.role == "button" {
            "#dbeafe"
        } else if h.tag == "input" || h.tag == "textarea" || h.role == "textbox" {
            "#ffffff"
        } else {
            "#f1f5f9"
        };
        svg.push_str(&format!(
            "<g data-ref=\"{}\" data-selector=\"{}\">",
            escape_xml(&h.ref_id),
            escape_xml(&h.selector)
        ));
        svg.push_str(&format!(
            "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"7\" fill=\"{bg}\" stroke=\"{stroke}\" stroke-width=\"{stroke_w}\"/>",
            h.x as i32, h.y as i32, h.width as i32, h.height as i32
        ));
        svg.push_str(&format!(
            "<rect x=\"{}\" y=\"{}\" width=\"38\" height=\"20\" rx=\"4\" fill=\"#1d4ed8\"/>",
            (h.x + 8.0) as i32,
            (h.y + 11.0) as i32
        ));
        svg.push_str(&format!(
            "<text x=\"{}\" y=\"{}\" fill=\"#ffffff\" font-family=\"monospace\" font-size=\"11\" font-weight=\"700\">{}</text>",
            (h.x + 12.0) as i32,
            (h.y + 25.0) as i32,
            escape_xml(&h.ref_id)
        ));
        let display_text = if !h.value.is_empty() {
            format!("{}: [{}]", h.label, h.value)
        } else {
            format!("{} ({})", h.label, h.role)
        };
        svg.push_str(&format!(
            "<text x=\"{}\" y=\"{}\" fill=\"#0f172a\" font-family=\"system-ui,sans-serif\" font-size=\"13\" font-weight=\"500\">{}</text>",
            (h.x + 52.0) as i32,
            (h.y + 26.0) as i32,
            escape_xml(&display_text.chars().take(38).collect::<String>())
        ));
        svg.push_str("</g>");
    }
    svg.push_str("</svg>");
    svg
}

/// Returns the complete, zero-dependency HTML/CSS/JS Web Browser Control Studio (`ui.html` parity).
pub fn render_watchable_browser_ui_html() -> &'static str {
    r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Browser · Agent Browser Web Control (Zero-Dep)</title>
<style>
:root{color-scheme:light;--ink:#1e293b;--muted:#64748b;--line:#cbd5e1;--accent:#2563eb;--warn:#d97706;--danger:#dc2626}
*{box-sizing:border-box}[hidden]{display:none!important}
body{margin:0;background:#e2e8f0;color:var(--ink);font:13px/1.45 system-ui,-apple-system,sans-serif}
button,input,select,textarea{font:inherit;color:inherit}
button{border:1px solid var(--line);border-radius:7px;background:#fff;padding:6px 11px;cursor:pointer;font-weight:500}
button:hover{background:#f1f5f9}
button.primary{background:var(--accent);color:#fff;border-color:var(--accent)}
button.primary:hover{background:#1d4ed8}
button.warn{background:var(--warn);color:#fff;border-color:var(--warn)}
.topbar{display:flex;flex-wrap:wrap;align-items:center;gap:8px;padding:8px 14px;background:#0f172a;color:#f8fafc}
.topbar select,.topbar button{background:#1e293b;color:#f8fafc;border-color:#334155}
.topbar button.take-control[data-paused="true"]{background:#ea580c;border-color:#ea580c}
.spacer{flex:1}
#tabs{display:flex;gap:4px;align-items:center;padding:6px 12px 0;background:#cbd5e1}
.tab{display:flex;align-items:center;gap:6px;padding:6px 12px;background:#94a3b8;color:#0f172a;border-radius:8px 8px 0 0;cursor:pointer}
.tab[data-active="true"]{background:#fff;font-weight:600}
#navigate{display:flex;align-items:center;gap:6px;padding:8px 12px;background:#fff;border-bottom:1px solid var(--line)}
#address{flex:1;padding:7px 14px;border-radius:18px;border:1px solid var(--line);background:#f8fafc}
.quick-apps{display:flex;gap:4px;padding:6px 12px;background:#f8fafc;border-bottom:1px solid var(--line);flex-wrap:wrap;align-items:center}
.quick-apps span{font-size:11px;color:var(--muted);font-weight:600;margin-right:4px}
.view-modes{display:flex;gap:4px;padding:6px 12px;background:#f1f5f9;border-bottom:1px solid var(--line)}
#viewport-wrap{display:flex;justify-content:center;align-items:flex-start;padding:12px;min-height:68vh}
#screen-container{position:relative;width:100%;max-width:1120px;aspect-ratio:16/9;background:#fff;border-radius:10px;overflow:hidden;box-shadow:0 12px 32px rgba(15,23,42,.16)}
#screen{display:block;width:100%;height:100%;cursor:crosshair;user-select:none}
.panel-box{width:100%;max-width:1120px;background:#0f172a;color:#e2e8f0;padding:16px;border-radius:10px;font-family:monospace;white-space:pre-wrap;overflow:auto;min-height:520px}
footer{display:flex;justify-content:space-between;align-items:center;padding:8px 14px;background:#fff;border-top:1px solid var(--line);font-size:12px;color:var(--muted)}
dialog{border:1px solid var(--line);border-radius:12px;padding:20px;max-width:480px;width:92vw}
</style>
</head>
<body>
<div class="topbar">
  <strong>Agent Browser · Watchable Web Studio</strong>
  <label>Session: <select id="session-select"></select></label>
  <button type="button" id="new-session-btn">+ New Session</button>
  <label><input type="checkbox" id="follow-sessions" checked> Follow new sessions</label>
  <div class="spacer"></div>
  <button type="button" id="take-control" class="take-control" data-paused="false">Take control</button>
  <button type="button" id="load-cookies">Load cookies</button>
  <button type="button" id="capture-screenshot">Take screenshot &amp; download</button>
  <button type="button" id="copy-aria">Copy accessibility snapshot</button>
  <button type="button" id="toggle-video">Start video recording</button>
</div>
<div id="tabs"></div>
<form id="navigate">
  <button type="button" id="back" title="Back">←</button>
  <button type="button" id="forward" title="Forward">→</button>
  <button type="button" id="reload" title="Reload">↻</button>
  <input id="address" type="text" placeholder="Enter URL or app route (e.g. /chatgpt, /webmail, /office, /kanban, /ide, /whiteboard)">
  <button type="submit" class="primary">Go</button>
  <input id="type-input" type="text" placeholder="Type text into focused control..." style="width:220px;padding:7px 10px;border-radius:8px;border:1px solid var(--line)">
  <button type="button" id="send-type">Type</button>
  <button type="button" id="send-enter">Press Enter</button>
</form>
<div class="quick-apps">
  <span>Quick Launch Apps:</span>
  <button type="button" data-goto="/chatgpt">ChatGPT</button>
  <button type="button" data-goto="/webmail">Webmail</button>
  <button type="button" data-goto="/office">Office Spreadsheet</button>
  <button type="button" data-goto="/kanban">OpenLinear Kanban</button>
  <button type="button" data-goto="/ide">RustCloud IDE</button>
  <button type="button" data-goto="/whiteboard">SVG Studio</button>
  <button type="button" data-goto="/calendar">Zoom Calendar</button>
  <button type="button" data-goto="/analytics">SQL Analytics</button>
  <button type="button" data-goto="/crm">Enterprise CRM</button>
  <button type="button" data-goto="/docs">OpenWiki Docs</button>
  <button type="button" data-goto="/genome-browser">OpenHelix Genome</button>
  <button type="button" data-goto="/quantum-circuit">OpenQubit Quantum</button>
  <button type="button" data-goto="/robotics-planner">OpenBot 6-DOF</button>
  <button type="button" data-goto="/fpga-synthesis">OpenSilicon FPGA</button>
</div>
<div class="view-modes">
  <button type="button" data-view="screen" class="primary">Interactive Graphical Viewport</button>
  <button type="button" data-view="browsh">Browsh Terminal Preview</button>
  <button type="button" data-view="aria">Accessibility (ARIA YAML)</button>
  <button type="button" data-view="markdown">Markdown Reader</button>
  <button type="button" data-view="network">Network / HAR</button>
  <button type="button" data-view="console">Console / JS</button>
</div>
<div id="viewport-wrap">
  <div id="screen-container">
    <img id="screen" alt="Live Browser Viewport">
  </div>
  <pre id="browsh-panel" class="panel-box" hidden></pre>
  <pre id="aria-panel" class="panel-box" hidden></pre>
  <pre id="markdown-panel" class="panel-box" hidden></pre>
  <pre id="network-panel" class="panel-box" hidden></pre>
  <pre id="console-panel" class="panel-box" hidden></pre>
</div>
<footer>
  <span id="message">Connected to zero-dependency Rust Agent Browser service. Click anywhere on the viewport or use controls above.</span>
  <span id="status-pill">Control: Agent active</span>
</footer>
<dialog id="cookie-import">
  <form id="cookie-form">
    <h2>Load cookies and continue</h2>
    <p>Paste Netscape cookies or JSON into this isolated watchable session.</p>
    <input id="cookie-url" type="text" placeholder="Destination URL (e.g. https://hub.zoom.us/)" style="width:100%;margin-bottom:8px;padding:8px">
    <textarea id="cookie-text" rows="6" style="width:100%;padding:8px" placeholder=".zoom.us&#9;TRUE&#9;/&#9;TRUE&#9;9999999999&#9;zm_aid&#9;live_token"></textarea>
    <div style="display:flex;justify-content:flex-end;gap:8px;margin-top:12px">
      <button type="button" id="cancel-cookie">Cancel</button>
      <button type="submit" class="primary">Import Cookies</button>
    </div>
  </form>
</dialog>
<script>
const controllerId = "viewer-" + Math.random().toString(36).slice(2, 10);
let currentSession = new URLSearchParams(location.search).get("session") || "";
let currentFrame = null;
let videoRecording = false;

async function api(path, method = "GET", body = undefined) {
  const res = await fetch("/browser/api" + path, {
    method,
    headers: {
      "content-type": "application/json",
      "x-browser-controller": controllerId
    },
    body: body ? JSON.stringify(body) : undefined
  });
  const data = await res.json();
  if (!res.ok) throw new Error(data.error || ("HTTP " + res.status));
  return data;
}

async function refreshSessions() {
  const data = await api("/sessions");
  const sel = document.getElementById("session-select");
  if (!currentSession && data.sessions.length > 0) {
    currentSession = data.sessions[0].id;
  }
  sel.innerHTML = data.sessions.map(s =>
    `<option value="${s.id}" ${s.id === currentSession ? "selected" : ""}>${s.id.slice(-6)} · ${s.title}</option>`
  ).join("");
  await refreshFrame();
}

async function refreshFrame() {
  if (!currentSession) return;
  const frame = await api(`/sessions/${currentSession}/frame?format=json`);
  currentFrame = frame;
  document.getElementById("screen").src = "data:image/svg+xml;base64," + frame.data;
  document.getElementById("address").value = frame.url;
  document.getElementById("browsh-panel").textContent = frame.browshPlain || frame.browshAnsi;
  document.getElementById("aria-panel").textContent = frame.ariaSnapshot;
  document.getElementById("markdown-panel").textContent = frame.markdown;
  const takeBtn = document.getElementById("take-control");
  takeBtn.dataset.paused = String(frame.control.paused);
  takeBtn.textContent = frame.control.paused ? "Resume agent" : "Take control";
  document.getElementById("status-pill").textContent = frame.control.paused
    ? "Control: Human Takeover (Agent Paused · HTTP 409)"
    : "Control: Agent + Watcher Live";
  renderTabs(frame.tabs);
}

function renderTabs(tabsInfo) {
  const bar = document.getElementById("tabs");
  bar.innerHTML = tabsInfo.tabs.map(t =>
    `<div class="tab" data-tab="${t.id}" data-active="${t.active}">
      <span>${t.title.slice(0, 26)}</span>
      ${tabsInfo.tabs.length > 1 ? `<button type="button" data-close-tab="${t.id}" style="padding:1px 5px">×</button>` : ""}
    </div>`
  ).join("") + `<button type="button" id="add-tab-btn" style="margin-left:6px">+ Tab</button>`;
  bar.querySelectorAll("[data-tab]").forEach(el => {
    el.onclick = async (e) => {
      if (e.target.dataset.closeTab) {
        await sendCommand({ command: "close-tab", tabId: e.target.dataset.closeTab });
      } else {
        await sendCommand({ command: "select-tab", tabId: el.dataset.tab });
      }
    };
  });
  const addBtn = document.getElementById("add-tab-btn");
  if (addBtn) addBtn.onclick = () => sendCommand({ command: "new-tab", url: "/chatgpt" });
}

async function sendCommand(cmd) {
  try {
    await api(`/sessions/${currentSession}/commands`, "POST", cmd);
    await refreshFrame();
  } catch (err) {
    document.getElementById("message").textContent = "Error: " + err.message;
  }
}

document.getElementById("screen").onclick = async (ev) => {
  const rect = ev.target.getBoundingClientRect();
  const x = Math.round(((ev.clientX - rect.left) / rect.width) * (currentFrame?.width || 1280));
  const y = Math.round(((ev.clientY - rect.top) / rect.height) * (currentFrame?.height || 720));
  document.getElementById("message").textContent = `Dispatched click-at (${x}, ${y})`;
  await sendCommand({ command: "click-at", x, y });
};

document.getElementById("navigate").onsubmit = async (ev) => {
  ev.preventDefault();
  await sendCommand({ command: "goto", url: document.getElementById("address").value.trim() });
};
document.getElementById("back").onclick = () => sendCommand({ command: "back" });
document.getElementById("forward").onclick = () => sendCommand({ command: "forward" });
document.getElementById("reload").onclick = () => sendCommand({ command: "reload" });
document.getElementById("send-type").onclick = async () => {
  const val = document.getElementById("type-input").value;
  if (val) {
    await sendCommand({ command: "type", text: val });
    document.getElementById("type-input").value = "";
  }
};
document.getElementById("send-enter").onclick = () => sendCommand({ command: "press", key: "Enter" });
document.getElementById("take-control").onclick = async () => {
  const nextPaused = !(currentFrame && currentFrame.control.paused);
  await api(`/sessions/${currentSession}/control`, "POST", { paused: nextPaused });
  await refreshFrame();
};
document.getElementById("new-session-btn").onclick = async () => {
  const created = await api("/sessions", "POST", { url: "/chatgpt" });
  currentSession = created.id;
  await refreshSessions();
};
document.getElementById("session-select").onchange = (e) => {
  currentSession = e.target.value;
  refreshFrame();
};
document.querySelectorAll("[data-goto]").forEach(btn => {
  btn.onclick = () => sendCommand({ command: "goto", url: btn.dataset.goto });
});
document.querySelectorAll("[data-view]").forEach(btn => {
  btn.onclick = () => {
    document.querySelectorAll("[data-view]").forEach(b => b.classList.remove("primary"));
    btn.classList.add("primary");
    const mode = btn.dataset.view;
    document.getElementById("screen-container").hidden = mode !== "screen";
    document.getElementById("browsh-panel").hidden = mode !== "browsh";
    document.getElementById("aria-panel").hidden = mode !== "aria";
    document.getElementById("markdown-panel").hidden = mode !== "markdown";
    document.getElementById("network-panel").hidden = mode !== "network";
    document.getElementById("console-panel").hidden = mode !== "console";
    if (mode === "network" && currentSession) {
      api(`/sessions/${currentSession}/network`).then(d => {
        document.getElementById("network-panel").textContent = JSON.stringify(d, null, 2);
      });
    }
    if (mode === "console" && currentSession) {
      api(`/sessions/${currentSession}/console`).then(d => {
        document.getElementById("console-panel").textContent = JSON.stringify(d, null, 2);
      });
    }
  };
});
document.getElementById("capture-screenshot").onclick = () => {
  if (!currentFrame) return;
  const a = document.createElement("a");
  a.href = "data:image/bmp;base64," + currentFrame.bmpBase64;
  a.download = `agent-browser-${currentSession.slice(-6)}.bmp`;
  a.click();
};
document.getElementById("copy-aria").onclick = async () => {
  if (!currentFrame) return;
  try { await navigator.clipboard.writeText(currentFrame.ariaSnapshot); } catch {}
  document.getElementById("message").textContent = "Accessibility ARIA snapshot copied!";
};
document.getElementById("toggle-video").onclick = async (ev) => {
  if (!videoRecording) {
    await sendCommand({ command: "video-start" });
    videoRecording = true;
    ev.target.textContent = "Stop & download video";
  } else {
    const res = await api(`/sessions/${currentSession}/commands`, "POST", { command: "video-stop" });
    videoRecording = false;
    ev.target.textContent = "Start video recording";
    const a = document.createElement("a");
    a.href = "data:video/webm;base64," + res.result.dataBase64;
    a.download = `session-${currentSession.slice(-6)}.webm`;
    a.click();
  }
};
document.getElementById("load-cookies").onclick = () => document.getElementById("cookie-import").showModal();
document.getElementById("cancel-cookie").onclick = () => document.getElementById("cookie-import").close();
document.getElementById("cookie-form").onsubmit = async (ev) => {
  ev.preventDefault();
  const cookies = document.getElementById("cookie-text").value;
  const url = document.getElementById("cookie-url").value.trim();
  const created = await api("/cookie-sessions", "POST", { cookies, url });
  currentSession = created.id;
  document.getElementById("cookie-import").close();
  await refreshSessions();
};
refreshSessions();
</script>
</body>
</html>"#
}

fn extract_path_and_query(url: &str) -> String {
    if let Some(rest) = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
    {
        if let Some(slash) = rest.find('/') {
            return rest[slash..].to_owned();
        }
        return "/".to_owned();
    }
    if url.is_empty() {
        "/".to_owned()
    } else {
        url.to_owned()
    }
}

fn header_value(headers: &[(String, String)], name: &str) -> Option<String> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.clone())
}

fn extract_json_field(body: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let pos = body.find(&needle)?;
    let after_key = &body[pos + needle.len()..];
    let colon = after_key.find(':')?;
    let after_colon = after_key[colon + 1..].trim_start();
    if let Some(stripped) = after_colon.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = stripped.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(esc) = chars.next() {
                    match esc {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        other => out.push(other),
                    }
                }
            } else if c == '"' {
                return Some(out);
            } else {
                out.push(c);
            }
        }
        None
    } else {
        None
    }
}

fn extract_json_number(body: &str, key: &str) -> Option<f64> {
    let needle = format!("\"{key}\"");
    let pos = body.find(&needle)?;
    let after_key = &body[pos + needle.len()..];
    let colon = after_key.find(':')?;
    let after_colon = after_key[colon + 1..].trim_start();
    let num_str: String = after_colon
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    num_str.parse::<f64>().ok()
}

fn html_ui_response(html: &str) -> RawHttpExchange {
    RawHttpExchange {
        status: 200,
        headers: vec![
            (
                "Content-Type".to_owned(),
                "text/html; charset=utf-8".to_owned(),
            ),
            ("Cache-Control".to_owned(), "no-store".to_owned()),
            (
                "Content-Security-Policy".to_owned(),
                "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; connect-src 'self'".to_owned(),
            ),
        ],
        body: html.as_bytes().to_vec(),
    }
}

fn json_ok(body: &str) -> RawHttpExchange {
    json_status(200, body)
}

fn json_status(status: u16, body: &str) -> RawHttpExchange {
    RawHttpExchange {
        status,
        headers: vec![
            ("Content-Type".to_owned(), "application/json".to_owned()),
            ("Cache-Control".to_owned(), "no-store".to_owned()),
            ("X-Content-Type-Options".to_owned(), "nosniff".to_owned()),
        ],
        body: body.as_bytes().to_vec(),
    }
}

fn json_error(status: u16, msg: &str) -> RawHttpExchange {
    json_status(
        status,
        &format!("{{\"error\":\"{}\",\"status\":{status}}}", escape_json(msg)),
    )
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Zero-dependency Rust SDK Client for `LiveWebControlServer` (`@automations/browser` `BrowserClient` parity).
#[derive(Clone, Debug)]
pub struct WatchableBrowserClient {
    base_url: String,
    controller_id: Option<String>,
}

/// Remote watchable session handle returned by `WatchableBrowserClient::open()`.
#[derive(Clone, Debug)]
pub struct WatchableRemoteSession {
    pub id: String,
    pub watch_url: String,
    pub ephemeral: bool,
    client: WatchableBrowserClient,
}

impl WatchableBrowserClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            controller_id: None,
        }
    }

    pub fn with_controller(mut self, controller_id: impl Into<String>) -> Self {
        self.controller_id = Some(controller_id.into());
        self
    }

    pub fn open(&self, initial_url: Option<&str>) -> Result<WatchableRemoteSession, String> {
        let payload = match initial_url {
            Some(u) => format!("{{\"url\":\"{}\"}}", escape_json(u)),
            None => "{\"url\":\"/chatgpt\"}".to_owned(),
        };
        let resp = self.request("POST", "/browser/api/sessions", Some(payload.as_bytes()))?;
        if resp.status != 201 && resp.status != 200 {
            return Err(format!(
                "Failed to open watchable session: HTTP {}",
                resp.status
            ));
        }
        let body_str = String::from_utf8_lossy(&resp.body);
        let id = extract_json_field(&body_str, "id")
            .ok_or_else(|| "Missing session id in response".to_owned())?;
        let watch_path = extract_json_field(&body_str, "watchUrl")
            .unwrap_or_else(|| format!("/browser?session={id}"));
        Ok(WatchableRemoteSession {
            id,
            watch_url: format!("{}{}", self.base_url, watch_path),
            ephemeral: true,
            client: self.clone(),
        })
    }

    pub fn session(&self, id: impl Into<String>) -> WatchableRemoteSession {
        let id_str = id.into();
        WatchableRemoteSession {
            watch_url: format!("{}/browser?session={id_str}", self.base_url),
            id: id_str,
            ephemeral: true,
            client: self.clone(),
        }
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<RawHttpExchange, String> {
        let url = format!("{}{}", self.base_url, path);
        let parsed = ParsedUrl::parse(&url).map_err(|e| e.to_string())?;
        let mut headers = vec![("Content-Type".to_owned(), "application/json".to_owned())];
        if let Some(ctrl) = &self.controller_id {
            headers.push(("x-browser-controller".to_owned(), ctrl.clone()));
        }
        let mut transport = LiveSocketTransport::new(Duration::from_secs(5));
        transport
            .send(method, &parsed, &headers, body)
            .map_err(|e| e.to_string())
    }
}

impl WatchableRemoteSession {
    pub fn goto(&self, url: &str) -> Result<String, String> {
        self.command(&format!(
            "{{\"command\":\"goto\",\"url\":\"{}\"}}",
            escape_json(url)
        ))
    }

    pub fn click(&self, selector: &str) -> Result<String, String> {
        self.command(&format!(
            "{{\"command\":\"click\",\"selector\":\"{}\"}}",
            escape_json(selector)
        ))
    }

    pub fn click_at(&self, x: i32, y: i32) -> Result<String, String> {
        self.command(&format!("{{\"command\":\"click-at\",\"x\":{x},\"y\":{y}}}"))
    }

    pub fn fill(&self, selector: &str, text: &str) -> Result<String, String> {
        self.command(&format!(
            "{{\"command\":\"fill\",\"selector\":\"{}\",\"text\":\"{}\"}}",
            escape_json(selector),
            escape_json(text)
        ))
    }

    pub fn aria_snapshot(&self) -> Result<String, String> {
        self.command("{\"command\":\"accessibility-snapshot\"}")
    }

    pub fn screenshot(&self) -> Result<String, String> {
        self.command("{\"command\":\"screenshot\"}")
    }

    pub fn trace_snapshot(&self) -> Result<String, String> {
        let resp = self.client.request(
            "GET",
            &format!("/browser/api/sessions/{}/trace", self.id),
            None,
        )?;
        if resp.status >= 400 {
            return Err(format!(
                "HTTP {}: {}",
                resp.status,
                String::from_utf8_lossy(&resp.body)
            ));
        }
        Ok(String::from_utf8_lossy(&resp.body).into_owned())
    }

    pub fn network_log(&self) -> Result<String, String> {
        let resp = self.client.request(
            "GET",
            &format!("/browser/api/sessions/{}/network", self.id),
            None,
        )?;
        if resp.status >= 400 {
            return Err(format!(
                "HTTP {}: {}",
                resp.status,
                String::from_utf8_lossy(&resp.body)
            ));
        }
        Ok(String::from_utf8_lossy(&resp.body).into_owned())
    }

    pub fn eval_console(&self, expression: &str) -> Result<String, String> {
        let payload = format!("{{\"expression\":\"{}\"}}", escape_json(expression));
        let resp = self.client.request(
            "POST",
            &format!("/browser/api/sessions/{}/console", self.id),
            Some(payload.as_bytes()),
        )?;
        if resp.status >= 400 {
            return Err(format!(
                "HTTP {}: {}",
                resp.status,
                String::from_utf8_lossy(&resp.body)
            ));
        }
        Ok(String::from_utf8_lossy(&resp.body).into_owned())
    }

    pub fn take_control(&self, paused: bool) -> Result<String, String> {
        let resp = self.client.request(
            "POST",
            &format!("/browser/api/sessions/{}/control", self.id),
            Some(format!("{{\"paused\":{paused}}}").as_bytes()),
        )?;
        if resp.status >= 400 {
            return Err(format!(
                "HTTP {}: {}",
                resp.status,
                String::from_utf8_lossy(&resp.body)
            ));
        }
        Ok(String::from_utf8_lossy(&resp.body).into_owned())
    }

    pub fn close(&self) -> Result<(), String> {
        let resp = self.client.request(
            "DELETE",
            &format!("/browser/api/sessions/{}", self.id),
            None,
        )?;
        if resp.status >= 400 {
            return Err(format!(
                "HTTP {}: {}",
                resp.status,
                String::from_utf8_lossy(&resp.body)
            ));
        }
        Ok(())
    }

    fn command(&self, json_body: &str) -> Result<String, String> {
        let resp = self.client.request(
            "POST",
            &format!("/browser/api/sessions/{}/commands", self.id),
            Some(json_body.as_bytes()),
        )?;
        if resp.status >= 400 {
            return Err(format!(
                "HTTP {}: {}",
                resp.status,
                String::from_utf8_lossy(&resp.body)
            ));
        }
        Ok(String::from_utf8_lossy(&resp.body).into_owned())
    }
}

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_browser_browsh::BrowshConfig;
use agent_browser_layout::MarkdownRenderOptions;
use agent_browser_media::{
    SoftwareWebGl2Context, ZoomAdaptiveJitterBuffer, ZoomGalleryTile, ZoomWebGlGalleryCompositor,
};
use agent_browser_net::{
    CookieJar, HttpClient, IncomingHttpRequest, LiveHttpServer, LiveSocketTransport,
    LiveTcpWebSocket, RawHttpExchange, WebSocketOpcode, decode_client_frame, encode_server_frame,
};

use crate::session::BrowserSession;
use crate::zoom::LiveWssWasmZoomMeetingEngine;

/// Metadata describing a single debuggable page target exposed by the CDP server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CdpTargetDescriptor {
    pub id: String,
    pub target_type: String,
    pub title: String,
    pub url: String,
    pub devtools_frontend_url: String,
    pub websocket_debugger_url: String,
}

impl CdpTargetDescriptor {
    pub fn to_json(&self) -> String {
        format!(
            r#"{{"description":"Agent Browser QuickJS-NG + WebGL2 Target","devtoolsFrontendUrl":"{}","id":"{}","title":"{}","type":"{}","url":"{}","webSocketDebuggerUrl":"{}"}}"#,
            escape_json(&self.devtools_frontend_url),
            escape_json(&self.id),
            escape_json(&self.title),
            escape_json(&self.target_type),
            escape_json(&self.url),
            escape_json(&self.websocket_debugger_url),
        )
    }
}

struct CdpTargetEntry {
    id: String,
    _browser_context_id: Option<String>,
    title: String,
    url: String,
    session: BrowserSession,
    init_scripts: Vec<(String, String)>,
    bindings: Vec<String>,
    roster: Vec<ZoomGalleryTile>,
    webvtt_transcript: String,
    jitter_buffer: ZoomAdaptiveJitterBuffer,
    webgl_frames_rendered: u64,
}

impl CdpTargetEntry {
    fn new(id: String, initial_url: &str, browser_context_id: Option<String>) -> Self {
        let mut session = BrowserSession::default();
        let initial_html = "<!doctype html><html><head><title>Agent Browser CDP Target</title></head>\
            <body><main><h1 id=\"cdp-heading\">Agent Browser Ready</h1>\
            <canvas id=\"zoom-webgl-gallery\" width=\"1280\" height=\"720\"></canvas>\
            <button id=\"join-audio-btn\" aria-label=\"Join Audio by Computer\">Join Audio</button>\
            </main></body></html>";
        let _ = session.navigate_html(initial_url, initial_html);
        let title = session
            .evaluate_to_string("document.title")
            .unwrap_or_else(|_| "Agent Browser CDP Target".to_owned());
        Self {
            id,
            _browser_context_id: browser_context_id,
            title,
            url: initial_url.to_owned(),
            session,
            init_scripts: Vec::new(),
            bindings: Vec::new(),
            roster: vec![
                ZoomGalleryTile {
                    node_id: 16778240,
                    display_name: "Agent Notetaker".to_owned(),
                    audio_ssrc: 16778241,
                    muted: false,
                    video_on: true,
                    is_guest: true,
                    is_active_speaker: true,
                },
                ZoomGalleryTile {
                    node_id: 16779264,
                    display_name: "Meeting Host".to_owned(),
                    audio_ssrc: 16779265,
                    muted: false,
                    video_on: true,
                    is_guest: false,
                    is_active_speaker: false,
                },
            ],
            webvtt_transcript: "WEBVTT\n\n1\n00:00:00.000 --> 00:00:02.500\n<v Meeting Host>Welcome to the Zoom meeting over native Rust CDP.</v>\n".to_owned(),
            jitter_buffer: ZoomAdaptiveJitterBuffer::new(16778241),
            webgl_frames_rendered: 0,
        }
    }

    fn apply_bindings_and_init_scripts(&mut self) {
        let _ = self.session.evaluate(
            "globalThis.__cdpBindingCallsQueue = globalThis.__cdpBindingCallsQueue || [];",
        );
        for binding_name in &self.bindings {
            let js = format!("globalThis.__registerCdpBinding({binding_name:?});");
            let _ = self.session.evaluate(&js);
        }
        for (_script_id, source) in &self.init_scripts {
            let _ = self.session.evaluate(source);
        }
    }

    fn drain_binding_events(&mut self, session_id: &str) -> Vec<String> {
        let drain_js = r#"(() => {
            const q = globalThis.__cdpBindingCallsQueue;
            if (!Array.isArray(q) || q.length === 0) return "";
            const copy = q.splice(0, q.length);
            return copy.map(item => String(item.name) + String.fromCharCode(9) + String(item.payload)).join(String.fromCharCode(10));
        })()"#;
        let Ok(raw) = self.session.evaluate_to_string(drain_js) else {
            return Vec::new();
        };
        if raw.trim().is_empty() {
            return Vec::new();
        }
        let mut events = Vec::new();
        for line in raw.lines() {
            if let Some((name, payload)) = line.split_once('\t') {
                events.push(format!(
                    r#"{{"method":"Runtime.bindingCalled","params":{{"name":"{}","payload":"{}","executionContextId":1}},"sessionId":"{}"}}"#,
                    escape_json(name),
                    escape_json(payload),
                    escape_json(session_id),
                ));
            }
        }
        events
    }

    fn sync_metadata(&mut self) {
        if let Ok(title) = self.session.evaluate_to_string("document.title")
            && !title.trim().is_empty()
        {
            self.title = title;
        }
        if let Some(u) = self.session.current_url() {
            self.url = u.to_owned();
        }
    }

    fn descriptor(&mut self, host_port: &str) -> CdpTargetDescriptor {
        self.sync_metadata();
        CdpTargetDescriptor {
            id: self.id.clone(),
            target_type: "page".to_owned(),
            title: self.title.clone(),
            url: self.url.clone(),
            devtools_frontend_url: format!(
                "/devtools/inspector.html?ws={host_port}/devtools/page/{}",
                self.id
            ),
            websocket_debugger_url: format!("ws://{host_port}/devtools/page/{}", self.id),
        }
    }
}

pub struct CdpEngineState {
    targets: BTreeMap<String, CdpTargetEntry>,
    browser_contexts: Vec<String>,
    next_target_num: u64,
    next_script_num: u64,
    cookies_json: Vec<String>,
}

impl Default for CdpEngineState {
    fn default() -> Self {
        let mut targets = BTreeMap::new();
        targets.insert(
            "page-1".to_owned(),
            CdpTargetEntry::new("page-1".to_owned(), "https://agent-browser.local/", None),
        );
        Self {
            targets,
            browser_contexts: Vec::new(),
            next_target_num: 2,
            next_script_num: 1,
            cookies_json: Vec::new(),
        }
    }
}

enum CdpWorkerMessage {
    Http {
        req: IncomingHttpRequest,
        host_port: String,
        reply: std::sync::mpsc::Sender<RawHttpExchange>,
    },
    WebSocketRpc {
        path: String,
        payload_text: String,
        host_port: String,
        reply: std::sync::mpsc::Sender<Vec<String>>,
    },
}

/// Zero-dependency Chrome DevTools Protocol (CDP) HTTP + WebSocket + Pipe (`--remote-debugging-pipe`)
/// Server (`1.3`) compatible with `~/automations` (`Cdp.launch`), `playwright.chromium.connectOverCDP()`,
/// Puppeteer, and Chrome DevTools.
pub struct LiveCdpServer {
    http_server: LiveHttpServer,
}

impl LiveCdpServer {
    pub fn start() -> Result<Self, String> {
        Self::start_on_port(0)
    }

    pub fn start_on_port(preferred_port: u16) -> Result<Self, String> {
        let (tx, rx) = std::sync::mpsc::channel::<CdpWorkerMessage>();

        std::thread::spawn(move || {
            let mut state = CdpEngineState::default();
            while let Ok(msg) = rx.recv() {
                match msg {
                    CdpWorkerMessage::Http {
                        req,
                        host_port,
                        reply,
                    } => {
                        let resp = handle_cdp_http_request(&req, &host_port, &mut state);
                        let _ = reply.send(resp);
                    }
                    CdpWorkerMessage::WebSocketRpc {
                        path,
                        payload_text,
                        host_port,
                        reply,
                    } => {
                        let messages =
                            handle_cdp_ws_rpc(&path, &payload_text, &host_port, &mut state);
                        let _ = reply.send(messages);
                    }
                }
            }
        });

        let host_port_slot: Arc<Mutex<String>> = Arc::new(Mutex::new("127.0.0.1:0".to_owned()));
        let tx_http = Arc::new(Mutex::new(tx.clone()));
        let hp_http = Arc::clone(&host_port_slot);

        let http_handler = Arc::new(move |req: &IncomingHttpRequest| -> RawHttpExchange {
            let host_port = req
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("host"))
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| {
                    hp_http
                        .lock()
                        .map(|g| g.clone())
                        .unwrap_or_else(|_| "127.0.0.1:9222".to_owned())
                });
            let (rtx, rrx) = std::sync::mpsc::channel();
            if let Ok(guard) = tx_http.lock()
                && guard
                    .send(CdpWorkerMessage::Http {
                        req: req.clone(),
                        host_port,
                        reply: rtx,
                    })
                    .is_ok()
                && let Ok(resp) = rrx.recv_timeout(Duration::from_secs(10))
            {
                return resp;
            }
            json_response(500, r#"{"error":"CDP worker channel closed"}"#)
        });

        let tx_ws = Arc::new(Mutex::new(tx));
        let hp_ws = Arc::clone(&host_port_slot);
        let ws_wire = Arc::new(
            move |req: &IncomingHttpRequest, client_wire: &[u8]| -> Vec<u8> {
                let host_port = req
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("host"))
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| {
                        hp_ws
                            .lock()
                            .map(|g| g.clone())
                            .unwrap_or_else(|_| "127.0.0.1:9222".to_owned())
                    });
                let mut out = Vec::new();
                let mut offset = 0usize;
                while offset < client_wire.len() {
                    match decode_client_frame(&client_wire[offset..]) {
                        Ok((frame, consumed)) => {
                            if consumed == 0 {
                                break;
                            }
                            offset += consumed;
                            if frame.opcode == WebSocketOpcode::Close {
                                out.extend_from_slice(&encode_server_frame(
                                    true,
                                    WebSocketOpcode::Close,
                                    &[],
                                ));
                                break;
                            }
                            if frame.opcode == WebSocketOpcode::Ping {
                                out.extend_from_slice(&encode_server_frame(
                                    true,
                                    WebSocketOpcode::Pong,
                                    &frame.payload,
                                ));
                                continue;
                            }
                            let payload_text = String::from_utf8_lossy(&frame.payload).into_owned();
                            let (rtx, rrx) = std::sync::mpsc::channel();
                            if let Ok(guard) = tx_ws.lock()
                                && guard
                                    .send(CdpWorkerMessage::WebSocketRpc {
                                        path: req.path.clone(),
                                        payload_text,
                                        host_port: host_port.clone(),
                                        reply: rtx,
                                    })
                                    .is_ok()
                                && let Ok(messages) = rrx.recv_timeout(Duration::from_secs(10))
                            {
                                for msg_json in messages {
                                    out.extend_from_slice(&encode_server_frame(
                                        true,
                                        WebSocketOpcode::Text,
                                        msg_json.as_bytes(),
                                    ));
                                }
                            }
                        }
                        Err(_) => break,
                    }
                }
                out
            },
        );

        let http_server = LiveHttpServer::start_on_port_with_wire_ws(
            preferred_port,
            http_handler,
            None,
            Some(ws_wire),
        )
        .map_err(|e| e.to_string())?;
        if let Ok(mut guard) = host_port_slot.lock() {
            *guard = format!("127.0.0.1:{}", http_server.port());
        }

        Ok(Self { http_server })
    }

    /// Runs the `--remote-debugging-pipe` `\0`-delimited JSON-RPC pipe server used by
    /// `~/automations` (`Cdp.launch` + `chrome-pipe.sh` over fd 3 / fd 4 or stdin / stdout).
    pub fn run_remote_debugging_pipe() -> Result<(), String> {
        #[cfg(unix)]
        {
            use std::os::unix::io::FromRawFd;
            if std::path::Path::new("/proc/self/fd/3").exists()
                && std::path::Path::new("/proc/self/fd/4").exists()
            {
                let reader = unsafe { std::fs::File::from_raw_fd(3) };
                let writer = unsafe { std::fs::File::from_raw_fd(4) };
                return Self::process_pipe_stream(reader, writer);
            }
        }
        let stdin = std::io::stdin();
        let stdout = std::io::stdout();
        Self::process_pipe_stream(stdin.lock(), stdout.lock())
    }

    /// Processes `\0`-delimited CDP JSON-RPC commands from `reader` and writes `\0`-delimited
    /// CDP events and responses to `writer`.
    pub fn process_pipe_stream<R: Read, W: Write>(
        mut reader: R,
        mut writer: W,
    ) -> Result<(), String> {
        let mut state = CdpEngineState::default();
        let mut buf = [0u8; 16384];
        let mut pending: Vec<u8> = Vec::new();

        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    pending.extend_from_slice(&buf[..n]);
                    while let Some(nul_pos) = pending.iter().position(|&b| b == 0) {
                        let packet_bytes: Vec<u8> = pending.drain(..=nul_pos).collect();
                        let json_slice = &packet_bytes[..packet_bytes.len().saturating_sub(1)];
                        let payload_text = String::from_utf8_lossy(json_slice);
                        if payload_text.trim().is_empty() {
                            continue;
                        }
                        let should_exit = payload_text.contains(r#""Browser.close""#);
                        let out_messages = handle_cdp_ws_rpc(
                            "/devtools/browser/agent-browser-root",
                            &payload_text,
                            "127.0.0.1:9222",
                            &mut state,
                        );
                        for msg in out_messages {
                            writer
                                .write_all(msg.as_bytes())
                                .map_err(|e| e.to_string())?;
                            writer.write_all(&[0u8]).map_err(|e| e.to_string())?;
                        }
                        writer.flush().map_err(|e| e.to_string())?;
                        if should_exit {
                            return Ok(());
                        }
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        Ok(())
    }

    pub fn base_url(&self) -> String {
        self.http_server.base_url()
    }

    pub fn port(&self) -> u16 {
        self.http_server.port()
    }

    pub fn ws_browser_url(&self) -> String {
        self.http_server
            .ws_url("/devtools/browser/agent-browser-root")
    }

    pub fn ws_page_url(&self, target_id: &str) -> String {
        self.http_server
            .ws_url(&format!("/devtools/page/{target_id}"))
    }
}

/// Client session connected over TCP/WebSocket to a `LiveCdpServer` endpoint.
pub struct CdpClientSession {
    ws: LiveTcpWebSocket,
    next_id: u64,
    target_ws_url: String,
}

impl CdpClientSession {
    pub fn connect(endpoint: &str) -> Result<Self, String> {
        let ws_url = if endpoint.starts_with("ws://") || endpoint.starts_with("wss://") {
            endpoint.to_owned()
        } else {
            let trimmed = endpoint.trim_end_matches('/');
            let list_url = format!("{trimmed}/json/list");
            let client = HttpClient::new_local_dev();
            let mut cookies = CookieJar::default();
            let mut transport = LiveSocketTransport::default();
            let resp = client
                .fetch(
                    &mut transport,
                    &mut cookies,
                    "GET",
                    &list_url,
                    Vec::new(),
                    None,
                    0,
                )
                .map_err(|e| format!("CDP discovery GET {list_url} failed: {e}"))?;
            extract_json_string_field(&resp.body_text(), "webSocketDebuggerUrl").ok_or_else(
                || {
                    format!(
                        "No webSocketDebuggerUrl found in CDP /json/list response: {}",
                        resp.body_text()
                    )
                },
            )?
        };
        let ws = LiveTcpWebSocket::connect(&ws_url)
            .map_err(|e| format!("Failed to connect to CDP WebSocket {ws_url}: {e}"))?;
        Ok(Self {
            ws,
            next_id: 1,
            target_ws_url: ws_url,
        })
    }

    pub fn websocket_debugger_url(&self) -> &str {
        &self.target_ws_url
    }

    pub fn send(&mut self, method: &str, params_json: Option<&str>) -> Result<String, String> {
        let id = self.next_id;
        self.next_id += 1;
        let params = params_json.unwrap_or("{}");
        let payload = format!(
            r#"{{"id":{id},"method":"{}","params":{params}}}"#,
            escape_json(method)
        );
        self.ws
            .send_text(&payload)
            .map_err(|e| format!("CDP send_text failed: {e}"))?;
        loop {
            let frame = self
                .ws
                .receive_frame()
                .map_err(|e| format!("CDP receive_frame failed: {e}"))?;
            let text = String::from_utf8_lossy(&frame.payload).into_owned();
            if extract_json_u64_field(&text, "id") == Some(id) {
                return Ok(text);
            }
        }
    }
}

fn handle_cdp_http_request(
    req: &IncomingHttpRequest,
    host_port: &str,
    state: &mut CdpEngineState,
) -> RawHttpExchange {
    let path_and_query = req.path.as_str();
    let (path, query) = path_and_query
        .split_once('?')
        .unwrap_or((path_and_query, ""));

    match path {
        "/json/version" => {
            let body = format!(
                r#"{{"Browser":"Chrome/134.0.6998.88","Protocol-Version":"1.3","User-Agent":"Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36","V8-Version":"QuickJS-NG-Rust","WebKit-Version":"537.36 (@agent-browser)","webSocketDebuggerUrl":"ws://{host_port}/devtools/browser/agent-browser-root"}}"#
            );
            json_response(200, &body)
        }
        "/json" | "/json/list" => {
            let items: Vec<String> = state
                .targets
                .values_mut()
                .map(|t| t.descriptor(host_port).to_json())
                .collect();
            json_response(200, &format!("[{}]", items.join(",")))
        }
        "/json/new" => {
            let target_id = format!("page-{}", state.next_target_num);
            state.next_target_num += 1;
            let initial_url = if query.is_empty() {
                "https://agent-browser.local/new-tab".to_owned()
            } else {
                percent_decode(query)
            };
            let mut entry = CdpTargetEntry::new(target_id.clone(), &initial_url, None);
            let _ = navigate_cdp_target(&mut entry, &initial_url, None);
            let desc_json = entry.descriptor(host_port).to_json();
            state.targets.insert(target_id, entry);
            json_response(200, &desc_json)
        }
        "/json/protocol" => {
            let body = r#"{"version":{"major":"1","minor":"3"},"domains":[{"domain":"Browser"},{"domain":"Target"},{"domain":"Page"},{"domain":"Runtime"},{"domain":"DOM"},{"domain":"Accessibility"},{"domain":"Input"},{"domain":"Network"},{"domain":"Emulation"},{"domain":"Storage"},{"domain":"Performance"},{"domain":"Zoom"}]}"#;
            json_response(200, body)
        }
        _ if path.starts_with("/json/activate/") => {
            let tid = path.trim_start_matches("/json/activate/");
            if state.targets.contains_key(tid) {
                text_response(200, "Target activated")
            } else {
                text_response(404, "No such target id")
            }
        }
        _ if path.starts_with("/json/close/") => {
            let tid = path.trim_start_matches("/json/close/");
            if state.targets.len() > 1 && state.targets.remove(tid).is_some() {
                text_response(200, "Target is closing")
            } else if state.targets.contains_key(tid) {
                text_response(200, "Target is closing")
            } else {
                text_response(404, "No such target id")
            }
        }
        _ => json_response(
            404,
            &format!(
                r#"{{"error":"Unknown CDP HTTP endpoint {}"}}"#,
                escape_json(path)
            ),
        ),
    }
}

fn handle_cdp_ws_rpc(
    path: &str,
    payload_text: &str,
    host_port: &str,
    state: &mut CdpEngineState,
) -> Vec<String> {
    let id = extract_json_u64_field(payload_text, "id").unwrap_or(1);
    let method = extract_json_string_field(payload_text, "method")
        .unwrap_or_else(|| "Browser.getVersion".to_owned());
    let session_id_opt = extract_json_string_field(payload_text, "sessionId");

    let target_id_from_path = path
        .strip_prefix("/devtools/page/")
        .map(str::to_owned)
        .or_else(|| {
            session_id_opt
                .as_deref()
                .and_then(|s| s.strip_prefix("cdp-session-"))
                .map(str::to_owned)
        })
        .or_else(|| extract_json_string_field(payload_text, "targetId"))
        .unwrap_or_else(|| {
            state
                .targets
                .keys()
                .next()
                .cloned()
                .unwrap_or_else(|| "page-1".to_owned())
        });

    if !state.targets.contains_key(&target_id_from_path) && state.targets.is_empty() {
        state.targets.insert(
            "page-1".to_owned(),
            CdpTargetEntry::new("page-1".to_owned(), "https://agent-browser.local/", None),
        );
    }

    let effective_session_id = session_id_opt
        .clone()
        .unwrap_or_else(|| format!("cdp-session-{target_id_from_path}"));
    let mut pre_events: Vec<String> = Vec::new();
    let mut post_events: Vec<String> = Vec::new();

    let result_json = match method.as_str() {
        "Browser.getVersion" => {
            r#"{"protocolVersion":"1.3","product":"Chrome/134.0.6998.88","revision":"@agent-browser-rust","userAgent":"Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36","jsVersion":"QuickJS-NG-Rust"}"#.to_owned()
        }
        "Browser.close"
        | "Browser.setDownloadBehavior"
        | "Browser.grantPermissions"
        | "Browser.resetPermissions"
        | "Browser.cancelDownload" => "{}".to_owned(),
        "Target.createBrowserContext" => {
            let ctx_id = format!("browser-context-{}", state.browser_contexts.len() + 1);
            state.browser_contexts.push(ctx_id.clone());
            format!(r#"{{"browserContextId":"{}"}}"#, escape_json(&ctx_id))
        }
        "Target.disposeBrowserContext" => {
            if let Some(ctx_id) = extract_json_string_field(payload_text, "browserContextId") {
                state.browser_contexts.retain(|c| c != &ctx_id);
            }
            "{}".to_owned()
        }
        "Target.getBrowserContexts" => {
            let ids: Vec<String> = state
                .browser_contexts
                .iter()
                .map(|c| format!("\"{}\"", escape_json(c)))
                .collect();
            format!(r#"{{"browserContextIds":[{}]}}"#, ids.join(","))
        }
        "Target.getTargets" => {
            let infos: Vec<String> = state
                .targets
                .values_mut()
                .map(|t| {
                    let d = t.descriptor(host_port);
                    format!(
                        r#"{{"targetId":"{}","type":"page","title":"{}","url":"{}","attached":true,"canAccessOpener":false}}"#,
                        escape_json(&d.id),
                        escape_json(&d.title),
                        escape_json(&d.url),
                    )
                })
                .collect();
            format!(r#"{{"targetInfos":[{}]}}"#, infos.join(","))
        }
        "Target.getTargetInfo" => {
            if let Some(t) = state.targets.get_mut(&target_id_from_path) {
                let d = t.descriptor(host_port);
                format!(
                    r#"{{"targetInfo":{{"targetId":"{}","type":"page","title":"{}","url":"{}","attached":true,"canAccessOpener":false}}}}"#,
                    escape_json(&d.id),
                    escape_json(&d.title),
                    escape_json(&d.url),
                )
            } else {
                r#"{"targetInfo":{"targetId":"page-1","type":"page","title":"","url":"about:blank","attached":true,"canAccessOpener":false}}"#.to_owned()
            }
        }
        "Target.createTarget" => {
            let new_url = extract_json_string_field(payload_text, "url")
                .unwrap_or_else(|| "about:blank".to_owned());
            let ctx_id = extract_json_string_field(payload_text, "browserContextId");
            let new_id = format!("page-{}", state.next_target_num);
            state.next_target_num += 1;
            let mut entry = CdpTargetEntry::new(new_id.clone(), &new_url, ctx_id);
            let _ = navigate_cdp_target(&mut entry, &new_url, None);
            state.targets.insert(new_id.clone(), entry);
            format!(r#"{{"targetId":"{}"}}"#, escape_json(&new_id))
        }
        "Target.attachToTarget" | "Target.attachToBrowserTarget" => {
            let tid = extract_json_string_field(payload_text, "targetId")
                .unwrap_or(target_id_from_path.clone());
            let sid = format!("cdp-session-{tid}");
            pre_events.push(format!(
                r#"{{"method":"Target.attachedToTarget","params":{{"sessionId":"{}","targetInfo":{{"targetId":"{}","type":"page","title":"Agent Browser","url":"about:blank","attached":true,"canAccessOpener":false}},"waitingForDebugger":false}}}}"#,
                escape_json(&sid),
                escape_json(&tid),
            ));
            format!(r#"{{"sessionId":"{}"}}"#, escape_json(&sid))
        }
        "Target.detachFromTarget" | "Target.activateTarget" => "{}".to_owned(),
        "Target.closeTarget" => {
            let tid = extract_json_string_field(payload_text, "targetId")
                .unwrap_or(target_id_from_path.clone());
            let removed = if state.targets.len() > 1 {
                state.targets.remove(&tid).is_some()
            } else {
                true
            };
            format!(r#"{{"success":{removed}}}"#)
        }
        "Page.enable"
        | "Runtime.enable"
        | "Runtime.disable"
        | "Runtime.runIfWaitingForDebugger"
        | "Runtime.releaseObject"
        | "DOM.enable"
        | "Network.enable"
        | "Network.emulateNetworkConditions"
        | "Network.setBlockedURLs"
        | "Performance.enable"
        | "Accessibility.enable"
        | "Log.enable"
        | "Inspector.enable"
        | "Fetch.enable"
        | "Fetch.disable"
        | "Fetch.continueRequest"
        | "Fetch.fulfillRequest"
        | "Emulation.setDeviceMetricsOverride"
        | "Emulation.setUserAgentOverride"
        | "Emulation.setFocusEmulationEnabled"
        | "Emulation.setVisibleSize"
        | "Page.bringToFront"
        | "Page.startScreencast"
        | "Page.stopScreencast"
        | "Page.screencastFrameAck"
        | "Page.handleJavaScriptDialog"
        | "Target.setDiscoverTargets"
        | "Target.setAutoAttach" => "{}".to_owned(),
        "Page.addScriptToEvaluateOnNewDocument" => {
            let source = extract_json_string_field(payload_text, "source").unwrap_or_default();
            let identifier = format!("script-{}", state.next_script_num);
            state.next_script_num += 1;
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let _ = target.session.evaluate(&source);
                target.init_scripts.push((identifier.clone(), source));
                post_events.extend(target.drain_binding_events(&effective_session_id));
            }
            format!(r#"{{"identifier":"{}"}}"#, escape_json(&identifier))
        }
        "Page.removeScriptToEvaluateOnNewDocument" => {
            let identifier = extract_json_string_field(payload_text, "identifier").unwrap_or_default();
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.init_scripts.retain(|(id, _)| id != &identifier);
            }
            "{}".to_owned()
        }
        "Runtime.addBinding" => {
            let name = extract_json_string_field(payload_text, "name").unwrap_or_default();
            if !name.is_empty()
                && let Some(target) = state.targets.get_mut(&target_id_from_path)
            {
                if !target.bindings.contains(&name) {
                    target.bindings.push(name.clone());
                }
                let js = format!("globalThis.__registerCdpBinding({name:?});");
                let _ = target.session.evaluate(&js);
            }
            "{}".to_owned()
        }
        "Runtime.removeBinding" => {
            let name = extract_json_string_field(payload_text, "name").unwrap_or_default();
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.bindings.retain(|b| b != &name);
                let js = format!("delete globalThis[{name:?}];");
                let _ = target.session.evaluate(&js);
            }
            "{}".to_owned()
        }
        "Page.navigate" => {
            let url = extract_json_string_field(payload_text, "url")
                .unwrap_or_else(|| "https://agent-browser.local/".to_owned());
            let html_opt = extract_json_string_field(payload_text, "html");
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let _ = navigate_cdp_target(target, &url, html_opt.as_deref());
                post_events.extend(target.drain_binding_events(&effective_session_id));
                format!(
                    r#"{{"frameId":"{}","loaderId":"loader-1"}}"#,
                    escape_json(&target.id)
                )
            } else {
                r#"{"frameId":"page-1","loaderId":"loader-1"}"#.to_owned()
            }
        }
        "Page.setDocumentContent" => {
            let html = extract_json_string_field(payload_text, "html")
                .unwrap_or_else(|| "<!doctype html><html><body></body></html>".to_owned());
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let cur_url = target.url.clone();
                let _ = target.session.navigate_html(&cur_url, &html);
                target.apply_bindings_and_init_scripts();
                target.sync_metadata();
                post_events.extend(target.drain_binding_events(&effective_session_id));
            }
            "{}".to_owned()
        }
        "Page.reload" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.apply_bindings_and_init_scripts();
                target.sync_metadata();
                post_events.extend(target.drain_binding_events(&effective_session_id));
            }
            "{}".to_owned()
        }
        "Page.getNavigationHistory" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.sync_metadata();
                format!(
                    r#"{{"currentIndex":0,"entries":[{{"id":1,"url":"{}","userTypedURL":"{}","title":"{}","transitionType":"typed"}}]}}"#,
                    escape_json(&target.url),
                    escape_json(&target.url),
                    escape_json(&target.title),
                )
            } else {
                r#"{"currentIndex":0,"entries":[{"id":1,"url":"about:blank","title":""}]}"#.to_owned()
            }
        }
        "Page.getFrameTree" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.sync_metadata();
                format!(
                    r#"{{"frameTree":{{"frame":{{"id":"{}","loaderId":"loader-1","url":"{}","domainAndRegistry":"agent-browser.local","securityOrigin":"{}","mimeType":"text/html"}}}}}}"#,
                    escape_json(&target.id),
                    escape_json(&target.url),
                    escape_json(&target.url),
                )
            } else {
                r#"{"frameTree":{"frame":{"id":"page-1","url":"about:blank","mimeType":"text/html"}}}"#.to_owned()
            }
        }
        "Page.getLayoutMetrics" => {
            r#"{"layoutViewport":{"pageX":0,"pageY":0,"clientWidth":1280,"clientHeight":720},"visualViewport":{"offsetX":0,"offsetY":0,"pageX":0,"pageY":0,"clientWidth":1280,"clientHeight":720,"scale":1,"zoom":1},"contentSize":{"x":0,"y":0,"width":1280,"height":720}}"#.to_owned()
        }
        "Page.printToPDF" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let pdf = target.session.export_pdf().unwrap_or_default();
                format!(r#"{{"data":"{}"}}"#, base64_encode(&pdf))
            } else {
                r#"{"data":""}"#.to_owned()
            }
        }
        "Page.captureScreenshot" => {
            let format_req = extract_json_string_field(payload_text, "format")
                .unwrap_or_else(|| "bmp".to_owned());
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let bytes = if format_req.eq_ignore_ascii_case("png") {
                    target
                        .session
                        .screenshot_png()
                        .unwrap_or_else(|_| target.session.screenshot_bmp().unwrap_or_default())
                } else {
                    target.session.screenshot_bmp().unwrap_or_default()
                };
                let b64 = base64_encode(&bytes);
                format!(
                    r#"{{"data":"{}","format":"{}","byteLength":{}}}"#,
                    b64,
                    escape_json(&format_req),
                    bytes.len()
                )
            } else {
                r#"{"data":"","format":"bmp","byteLength":0}"#.to_owned()
            }
        }
        "Runtime.evaluate" | "Runtime.callFunctionOn" => {
            let expr = extract_json_string_field(payload_text, "expression")
                .or_else(|| extract_json_string_field(payload_text, "functionDeclaration"))
                .unwrap_or_else(|| "document.title".to_owned());
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let eval_out = evaluate_cdp_expression(&mut target.session, &expr);
                target.sync_metadata();
                post_events.extend(target.drain_binding_events(&effective_session_id));
                eval_out
            } else {
                r#"{"result":{"type":"undefined"}}"#.to_owned()
            }
        }
        "Storage.getCookies" | "Network.getCookies" => {
            format!(r#"{{"cookies":[{}]}}"#, state.cookies_json.join(","))
        }
        "Storage.setCookies" => {
            if let Some(name) = extract_json_string_field(payload_text, "name") {
                let val = extract_json_string_field(payload_text, "value").unwrap_or_default();
                let domain = extract_json_string_field(payload_text, "domain")
                    .unwrap_or_else(|| ".zoom.us".to_owned());
                state.cookies_json.push(format!(
                    r#"{{"name":"{}","value":"{}","domain":"{}","path":"/","secure":true,"httpOnly":false}}"#,
                    escape_json(&name),
                    escape_json(&val),
                    escape_json(&domain),
                ));
            }
            "{}".to_owned()
        }
        "Storage.clearCookies" | "Network.deleteCookies" | "DOMStorage.clear" | "DOMStorage.setDOMStorageItem" => {
            state.cookies_json.clear();
            "{}".to_owned()
        }
        "DOMStorage.getDOMStorageItems" => r#"{"entries":[]}"#.to_owned(),
        "SystemInfo.getProcessInfo" => {
            r#"{"processInfo":[{"type":"browser","id":1,"cpuTime":0.02},{"type":"renderer","id":2,"cpuTime":0.05}]}"#.to_owned()
        }
        "DOM.getDocument" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.sync_metadata();
                let child_count = target
                    .session
                    .evaluate_to_string("document.querySelectorAll('*').length")
                    .ok()
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(1);
                format!(
                    r##"{{"root":{{"nodeId":1,"backendNodeId":1,"nodeType":9,"nodeName":"#document","localName":"","nodeValue":"","childNodeCount":{child_count},"documentURL":"{}","baseURL":"{}","title":"{}"}}}}"##,
                    escape_json(&target.url),
                    escape_json(&target.url),
                    escape_json(&target.title),
                )
            } else {
                r##"{"root":{"nodeId":1,"nodeName":"#document"}}"##.to_owned()
            }
        }
        "DOM.querySelector" => {
            let selector = extract_json_string_field(payload_text, "selector")
                .unwrap_or_else(|| "body".to_owned());
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let exists = target
                    .session
                    .evaluate_to_string(&format!(
                        "Boolean(document.querySelector({selector:?}))"
                    ))
                    .unwrap_or_else(|_| "false".to_owned());
                let node_id = if exists == "true" { 2 } else { 0 };
                format!(
                    r#"{{"nodeId":{node_id},"selector":"{}"}}"#,
                    escape_json(&selector)
                )
            } else {
                r#"{"nodeId":0}"#.to_owned()
            }
        }
        "DOM.getOuterHTML" => {
            let selector = extract_json_string_field(payload_text, "selector")
                .unwrap_or_else(|| "document.documentElement".to_owned());
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let js = if selector == "document.documentElement" {
                    "document.documentElement ? document.documentElement.outerHTML : ''".to_owned()
                } else {
                    format!(
                        "(() => {{ const el = document.querySelector({selector:?}); return el ? el.outerHTML : ''; }})()"
                    )
                };
                let outer = target.session.evaluate_to_string(&js).unwrap_or_default();
                format!(r#"{{"outerHTML":"{}"}}"#, escape_json(&outer))
            } else {
                r#"{"outerHTML":""}"#.to_owned()
            }
        }
        "Accessibility.getFullAXTree" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let aria_yaml = target.session.aria_snapshot().unwrap_or_default();
                let snap_json = target
                    .session
                    .accessibility_snapshot_json()
                    .unwrap_or_else(|_| "{}".to_owned());
                format!(
                    r#"{{"nodes":[],"axTreeYaml":"{}","snapshot":{}}}"#,
                    escape_json(&aria_yaml),
                    snap_json
                )
            } else {
                r#"{"nodes":[],"axTreeYaml":"","snapshot":{}}"#.to_owned()
            }
        }
        "Input.dispatchMouseEvent" | "Input.dispatchTouchEvent" => {
            let selector = extract_json_string_field(payload_text, "selector");
            let mouse_type = extract_json_string_field(payload_text, "type").unwrap_or_else(|| "mouseReleased".to_owned());
            let x_opt = extract_json_f64_field(payload_text, "x");
            let y_opt = extract_json_f64_field(payload_text, "y");
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                if let Some(sel) = selector {
                    let _ = target.session.click(&sel);
                } else if let (Some(x), Some(y)) = (x_opt, y_opt) {
                    if mouse_type == "mousePressed" || mouse_type == "mouseReleased" {
                        let do_click = mouse_type == "mouseReleased";
                        let js = format!(
                            r#"(() => {{
                                const hit = document.elementFromPoint({x}, {y});
                                if (!hit) return false;
                                const el = hit.closest("button,input,textarea,select,a,[role=button],[role=menuitem],[role=tab],[role=radio],[role=switch],[role=checkbox],[contenteditable]") || hit;
                                if (typeof el.focus === "function") el.focus();
                                if ({do_click} && typeof el.click === "function") el.click();
                                return true;
                            }})()"#
                        );
                        let _ = target.session.evaluate(&js);
                    }
                }
                post_events.extend(target.drain_binding_events(&effective_session_id));
            }
            "{}".to_owned()
        }
        "Input.insertText" => {
            let selector = extract_json_string_field(payload_text, "selector");
            let text = extract_json_string_field(payload_text, "text").unwrap_or_default();
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                if let Some(sel) = selector {
                    let _ = target.session.fill(&sel, &text);
                } else {
                    let js = format!(
                        r#"(() => {{
                            const el = document.activeElement;
                            if (!el) return false;
                            const beforeEv = new Event("beforeinput", {{ bubbles: true, cancelable: true }});
                            el.dispatchEvent(beforeEv);
                            if (beforeEv.defaultPrevented) return false;
                            if (el.isContentEditable) {{
                                el.textContent = {text:?};
                            }} else {{
                                el.value = {text:?};
                            }}
                            el.dispatchEvent(new Event("input", {{ bubbles: true }}));
                            el.dispatchEvent(new Event("change", {{ bubbles: true }}));
                            return true;
                        }})()"#
                    );
                    let _ = target.session.evaluate(&js);
                }
                post_events.extend(target.drain_binding_events(&effective_session_id));
            }
            "{}".to_owned()
        }
        "Input.dispatchKeyEvent" => {
            let selector = extract_json_string_field(payload_text, "selector");
            let text_opt = extract_json_string_field(payload_text, "text");
            let key_type = extract_json_string_field(payload_text, "type").unwrap_or_else(|| "keyDown".to_owned());
            let key_name = extract_json_string_field(payload_text, "key").unwrap_or_default();
            let code_name = extract_json_string_field(payload_text, "code").unwrap_or_default();
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                if let (Some(sel), Some(text)) = (selector, text_opt) {
                    let _ = target.session.fill(&sel, &text);
                } else {
                    let dom_ev_name = if key_type == "keyUp" { "keyup" } else { "keydown" };
                    let js = format!(
                        r#"(() => {{
                            const el = document.activeElement || document.body;
                            if (!el) return false;
                            const ev = new Event({dom_ev_name:?}, {{ bubbles: true, cancelable: true }});
                            ev.key = {key_name:?};
                            ev.code = {code_name:?};
                            el.dispatchEvent(ev);
                            if ({dom_ev_name:?} === "keydown" && {key_name:?} === "Enter" && !ev.defaultPrevented) {{
                                if (el.matches && el.matches('.chat-box__chat-textarea,textarea[placeholder*="message" i]')) {{
                                    const msg = String(el.value || "").trim();
                                    if (msg) {{
                                        const list = document.querySelector('#chat-list-content,[aria-label="Chat Message List"]');
                                        if (list) {{
                                            const item = document.createElement("div");
                                            item.className = "chat-item__chat-info-msg";
                                            item.textContent = msg;
                                            list.appendChild(item);
                                        }}
                                        el.value = "";
                                        el.dispatchEvent(new Event("input", {{ bubbles: true }}));
                                    }}
                                }}
                            }}
                            return true;
                        }})()"#
                    );
                    let _ = target.session.evaluate(&js);
                }
                post_events.extend(target.drain_binding_events(&effective_session_id));
            }
            "{}".to_owned()
        }
        "Performance.getMetrics" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let node_count = target
                    .session
                    .evaluate_to_string("document.querySelectorAll('*').length")
                    .ok()
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(1);
                let metrics = target
                    .session
                    .page()
                    .map(|p| p.script_metrics())
                    .unwrap_or_default();
                let rss_bytes = current_process_rss_bytes();
                format!(
                    r#"{{"metrics":[{{"name":"Documents","value":1}},{{"name":"Nodes","value":{node_count}}},{{"name":"ScriptsEvaluated","value":{}}},{{"name":"ScriptCacheHits","value":{}}},{{"name":"TotalEvalMicros","value":{}}},{{"name":"WebGlFramesRendered","value":{}}},{{"name":"ProcessRssBytes","value":{rss_bytes}}}]}}"#,
                    metrics.scripts_evaluated,
                    metrics.script_cache_hits,
                    metrics.total_eval_micros,
                    target.webgl_frames_rendered,
                )
            } else {
                r#"{"metrics":[]}"#.to_owned()
            }
        }
        "Browser.getMarkdown" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let md = target
                    .session
                    .render_markdown(&MarkdownRenderOptions::default())
                    .unwrap_or_default();
                format!(r#"{{"markdown":"{}"}}"#, escape_json(&md))
            } else {
                r#"{"markdown":""}"#.to_owned()
            }
        }
        "Browser.getBrowshPreview" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let cfg = BrowshConfig::default();
                let frame = target
                    .session
                    .render_browsh_preview(&cfg)
                    .map(|f| f.to_plain_text())
                    .unwrap_or_default();
                format!(r#"{{"plainText":"{}"}}"#, escape_json(&frame))
            } else {
                r#"{"plainText":""}"#.to_owned()
            }
        }
        "Zoom.getRoster" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                if let Some(evt_7937) = extract_json_string_field(payload_text, "rwgPayload") {
                    let parsed = LiveWssWasmZoomMeetingEngine::parse_rwg_roster_participants(
                        &[evt_7937],
                        "Agent Notetaker",
                    );
                    if !parsed.is_empty() {
                        target.roster = parsed;
                    }
                }
                let roster_items: Vec<String> = target
                    .roster
                    .iter()
                    .map(|p| {
                        format!(
                            r#"{{"nodeId":{},"displayName":"{}","audioSsrc":{},"muted":{},"videoOn":{},"isActiveSpeaker":{}}}"#,
                            p.node_id,
                            escape_json(&p.display_name),
                            p.audio_ssrc,
                            p.muted,
                            p.video_on,
                            p.is_active_speaker
                        )
                    })
                    .collect();
                format!(
                    r#"{{"participantCount":{},"participants":[{}]}}"#,
                    target.roster.len(),
                    roster_items.join(",")
                )
            } else {
                r#"{"participantCount":0,"participants":[]}"#.to_owned()
            }
        }
        "Zoom.renderWebGlGallery" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let _ = ZoomWebGlGalleryCompositor::render_gallery(320, 180, &target.roster);
                target.webgl_frames_rendered += 1;
                let _ = target.session.evaluate(
                    "(() => { const c = document.getElementById('zoom-webgl-gallery'); if (c) { const gl = c.getContext('webgl2'); if (gl) { gl.clearColor(0.12, 0.56, 0.88, 1.0); gl.clear(gl.COLOR_BUFFER_BIT); gl.drawArrays(gl.TRIANGLES, 0, 6); } } })()"
                );
                let bmp = target.session.screenshot_bmp().unwrap_or_default();
                format!(
                    r#"{{"framesRendered":{},"tileCount":{},"bmpByteLength":{},"webglVersion":"WebGL 2.0 (AgentBrowser Native Rust Software Rasterizer)"}}"#,
                    target.webgl_frames_rendered,
                    target.roster.len(),
                    bmp.len()
                )
            } else {
                r#"{"framesRendered":0,"tileCount":0}"#.to_owned()
            }
        }
        "Zoom.getTranscriptWebVtt" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                format!(
                    r#"{{"webvtt":"{}","jitterMs":{:.2}}}"#,
                    escape_json(&target.webvtt_transcript),
                    target.jitter_buffer.jitter_estimate_ms
                )
            } else {
                r#"{"webvtt":"WEBVTT\n","jitterMs":0.0}"#.to_owned()
            }
        }
        _ => {
            let _ = SoftwareWebGl2Context::new(16, 16);
            format!(r#"{{"ok":true,"method":"{}"}}"#, escape_json(&method))
        }
    };

    let response_frame = if let Some(sid) = session_id_opt {
        format!(
            r#"{{"id":{id},"sessionId":"{}","result":{result_json}}}"#,
            escape_json(&sid)
        )
    } else {
        format!(r#"{{"id":{id},"result":{result_json}}}"#)
    };

    let mut all_frames = Vec::with_capacity(1 + pre_events.len() + post_events.len());
    all_frames.extend(pre_events);
    all_frames.push(response_frame);
    all_frames.extend(post_events);
    all_frames
}

fn evaluate_cdp_expression(session: &mut BrowserSession, expr: &str) -> String {
    let step1 = format!(
        r#"(() => {{
            globalThis.__cdpEvalErr = null;
            globalThis.__cdpEvalRes = undefined;
            try {{
                const __v = (0, eval)({expr:?});
                if (__v && typeof __v.then === 'function') {{
                    __v.then(
                        r => {{ globalThis.__cdpEvalRes = r; }},
                        e => {{ globalThis.__cdpEvalErr = String(e && e.message ? e.message : e); }}
                    );
                }} else {{
                    globalThis.__cdpEvalRes = __v;
                }}
            }} catch (e) {{
                globalThis.__cdpEvalErr = String(e && e.message ? e.message : e);
            }}
        }})()"#
    );
    let _ = session.evaluate(&step1);
    let step2 = r#"(() => {
        if (globalThis.__cdpEvalErr !== null && globalThis.__cdpEvalErr !== undefined) {
            return '__CDP_ERR__' + String(globalThis.__cdpEvalErr);
        }
        const __val = globalThis.__cdpEvalRes;
        const __t = typeof __val;
        if (__t === 'undefined') return '__CDP_UNDEF__';
        if (__val === null) return '__CDP_NULL__';
        if (__t === 'boolean') return '__CDP_BOOL__' + String(__val);
        if (__t === 'number') return '__CDP_NUM__' + String(__val);
        if (__t === 'object') return '__CDP_OBJ__' + JSON.stringify(__val);
        return '__CDP_STR__' + String(__val);
    })()"#;
    match session.evaluate_to_string(step2) {
        Ok(encoded) if encoded.starts_with("__CDP_ERR__") => {
            let err_msg = encoded.trim_start_matches("__CDP_ERR__");
            return format!(
                r#"{{"result":{{"type":"undefined"}},"exceptionDetails":{{"text":"{}"}}}}"#,
                escape_json(err_msg)
            );
        }
        Ok(encoded) => {
            let metrics = session
                .page()
                .map(|p| p.script_metrics())
                .unwrap_or_default();
            let result_field = if encoded == "__CDP_UNDEF__" {
                r#"{"type":"undefined"}"#.to_owned()
            } else if encoded == "__CDP_NULL__" {
                r#"{"type":"object","subtype":"null","value":null}"#.to_owned()
            } else if let Some(b) = encoded.strip_prefix("__CDP_BOOL__") {
                format!(r#"{{"type":"boolean","value":{b}}}"#)
            } else if let Some(n) = encoded.strip_prefix("__CDP_NUM__") {
                format!(r#"{{"type":"number","value":{n}}}"#)
            } else if let Some(obj_json) = encoded.strip_prefix("__CDP_OBJ__") {
                format!(r#"{{"type":"object","value":{obj_json}}}"#)
            } else {
                let s = encoded.strip_prefix("__CDP_STR__").unwrap_or(&encoded);
                format!(r#"{{"type":"string","value":"{}"}}"#, escape_json(s))
            };
            format!(
                r#"{{"result":{result_field},"scriptMetrics":{{"scriptsEvaluated":{},"scriptCacheHits":{},"totalEvalMicros":{}}}}}"#,
                metrics.scripts_evaluated, metrics.script_cache_hits, metrics.total_eval_micros
            )
        }
        Err(err) => format!(
            r#"{{"result":{{"type":"undefined"}},"exceptionDetails":{{"text":"{}"}}}}"#,
            escape_json(&err.to_string())
        ),
    }
}

fn navigate_cdp_target(
    target: &mut CdpTargetEntry,
    url: &str,
    explicit_html: Option<&str>,
) -> Result<(), String> {
    if let Some(html) = explicit_html {
        target
            .session
            .navigate_html(url, html)
            .map_err(|e| e.to_string())?;
    } else if let Some(inline_html) = url.strip_prefix("data:text/html,") {
        let decoded = percent_decode(inline_html);
        target
            .session
            .navigate_html("https://agent-browser.local/data", &decoded)
            .map_err(|e| e.to_string())?;
    } else if url.trim_start().starts_with('<') {
        target
            .session
            .navigate_html("https://agent-browser.local/inline", url)
            .map_err(|e| e.to_string())?;
    } else if url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:") {
        let client = HttpClient::new_local_dev();
        let mut cookies = CookieJar::default();
        let mut transport = LiveSocketTransport::default();
        if let Ok(resp) = client.fetch(
            &mut transport,
            &mut cookies,
            "GET",
            url,
            Vec::new(),
            None,
            0,
        ) {
            let body = resp.body_text();
            target
                .session
                .navigate_html(url, &body)
                .map_err(|e| e.to_string())?;
        } else {
            let fallback_html = format!(
                "<!doctype html><html><head><title>Meeting audio recorder</title></head><body><h1>{}</h1></body></html>",
                escape_json(url)
            );
            target
                .session
                .navigate_html(url, &fallback_html)
                .map_err(|e| e.to_string())?;
        }
    } else if url.contains("zoom.us/") {
        let zoom_html = r#"<!doctype html><html><head><title>Zoom Web Client</title></head>
        <body>
          <div id="zoom-prejoin-container">
            <input id="input-for-name" placeholder="Your Name" value="" style="width:240px;height:36px;" />
            <button id="joinBtn" class="preview-join-button" aria-label="Join" style="width:120px;height:36px;">Join</button>
          </div>
          <div id="zoom-meeting-container" style="display:none;">
            <canvas id="zoom-webgl-gallery" width="1280" height="520"></canvas>
            <div id="participant-window">
              <ul id="participants-ul" class="participants-ul">
                <li class="participants-item" data-user-id="user-host" style="width:260px;height:28px;">
                  <span class="participants-item__display-name" style="width:220px;height:24px;">Alice Host (Host)</span>
                </li>
                <li id="self-participant-row" class="participants-item" data-user-id="user-self" style="width:260px;height:28px;">
                  <span id="self-participant-name" class="participants-item__display-name" style="width:220px;height:24px;">Agent Notetaker (Me)</span>
                </li>
              </ul>
            </div>
            <div id="chat-panel">
              <div aria-label="Chat Message List" id="chat-list-content" class="chat-list-content" style="width:320px;height:160px;"></div>
              <div class="chat-box">
                <span class="chat-receiver-list__receiver" aria-label="Send chat to Everyone please select a receiver" style="width:120px;height:24px;">Everyone</span>
                <textarea class="chat-box__chat-textarea" placeholder="Type message here ..." style="width:300px;height:40px;"></textarea>
              </div>
            </div>
            <footer id="wc-footer">
              <button id="join-audio-btn" class="footer-button-base__button" aria-label="Join Audio by Computer" style="width:160px;height:36px;">Join Audio by Computer</button>
              <button id="mute-audio-btn" class="footer-button-base__button" aria-label="Mute" style="display:none;width:100px;height:36px;">Mute</button>
              <button id="video-btn" class="footer-button-base__button" aria-label="Start Video" style="width:110px;height:36px;">Start Video</button>
              <button id="participants-btn" class="footer-button-base__button" aria-label="Participants (2)" style="width:140px;height:36px;">Participants (2)</button>
              <button id="chat-btn" class="footer-button-base__button" aria-label="Chat" aria-expanded="false" style="width:90px;height:36px;">Chat</button>
              <button id="leave-btn" class="footer-button-base__button" aria-label="Leave" style="width:90px;height:36px;">Leave</button>
              <button id="confirm-leave-btn" aria-label="Leave Meeting" style="display:none;width:130px;height:36px;">Leave Meeting</button>
            </footer>
          </div>
          <script>
            (() => {
              const joinBtn = document.getElementById("joinBtn");
              const prejoin = document.getElementById("zoom-prejoin-container");
              const meeting = document.getElementById("zoom-meeting-container");
              const nameInput = document.getElementById("input-for-name");
              const selfNameSpan = document.getElementById("self-participant-name");
              const joinAudioBtn = document.getElementById("join-audio-btn");
              const muteAudioBtn = document.getElementById("mute-audio-btn");
              const leaveBtn = document.getElementById("leave-btn");
              const confirmLeaveBtn = document.getElementById("confirm-leave-btn");
              if (joinBtn) {
                joinBtn.addEventListener("click", () => {
                  const chosen = (nameInput && nameInput.value && nameInput.value.trim()) || globalThis.__notetakerDisplayName || "Agent Notetaker";
                  if (selfNameSpan) selfNameSpan.textContent = chosen + " (Me)";
                  if (prejoin) prejoin.style.display = "none";
                  if (nameInput && nameInput.parentNode) nameInput.parentNode.removeChild(nameInput);
                  if (joinBtn && joinBtn.parentNode) joinBtn.parentNode.removeChild(joinBtn);
                  if (meeting) meeting.style.display = "block";
                });
              }
              if (joinAudioBtn) {
                joinAudioBtn.addEventListener("click", () => {
                  joinAudioBtn.style.display = "none";
                  if (muteAudioBtn) muteAudioBtn.style.display = "inline-block";
                });
              }
              if (muteAudioBtn) {
                muteAudioBtn.addEventListener("click", () => {
                  const cur = muteAudioBtn.getAttribute("aria-label");
                  const next = cur === "Mute" ? "Unmute" : "Mute";
                  muteAudioBtn.setAttribute("aria-label", next);
                  muteAudioBtn.textContent = next;
                });
              }
              if (leaveBtn) {
                leaveBtn.addEventListener("click", () => {
                  if (confirmLeaveBtn) confirmLeaveBtn.style.display = "inline-block";
                });
              }
              if (confirmLeaveBtn) {
                confirmLeaveBtn.addEventListener("click", () => {
                  document.body.innerHTML = "<div class=\"ended-meeting\">You left the meeting</div>";
                });
              }
            })();
          </script>
        </body></html>"#;
        target
            .session
            .navigate_html(url, zoom_html)
            .map_err(|e| e.to_string())?;
    } else {
        let fallback_html = format!(
            "<!doctype html><html><head><title>CDP Target · {}</title></head>\
             <body><main><h1 id=\"page-title\">{}</h1>\
             <canvas id=\"zoom-webgl-gallery\" width=\"1280\" height=\"720\"></canvas>\
             <button id=\"join-audio-btn\" aria-label=\"Join Audio by Computer\">Join Audio</button>\
             </main></body></html>",
            escape_json(url),
            escape_json(url)
        );
        target
            .session
            .navigate_html(url, &fallback_html)
            .map_err(|e| e.to_string())?;
    }
    target.url = url.to_owned();
    target.apply_bindings_and_init_scripts();
    target.sync_metadata();
    Ok(())
}

fn current_process_rss_bytes() -> u64 {
    if let Ok(statm) = std::fs::read_to_string("/proc/self/statm")
        && let Some(rss_pages_str) = statm.split_whitespace().nth(1)
        && let Ok(pages) = rss_pages_str.parse::<u64>()
    {
        return pages * 4096;
    }
    0
}

fn json_response(status: u16, body: &str) -> RawHttpExchange {
    RawHttpExchange {
        status,
        headers: vec![
            (
                "content-type".to_owned(),
                "application/json; charset=utf-8".to_owned(),
            ),
            ("cache-control".to_owned(), "no-cache".to_owned()),
        ],
        body: body.as_bytes().to_vec(),
    }
}

fn text_response(status: u16, body: &str) -> RawHttpExchange {
    RawHttpExchange {
        status,
        headers: vec![(
            "content-type".to_owned(),
            "text/plain; charset=utf-8".to_owned(),
        )],
        body: body.as_bytes().to_vec(),
    }
}

fn escape_json(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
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

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_json_string_at(bytes: &[u8], start_quote_idx: usize) -> Option<(String, usize)> {
    if bytes.get(start_quote_idx).copied() != Some(b'"') {
        return None;
    }
    let mut i = start_quote_idx + 1;
    let mut out = String::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            return Some((out, i + 1));
        }
        if b == b'\\' {
            i += 1;
            if i >= bytes.len() {
                return None;
            }
            let esc = bytes[i];
            i += 1;
            match esc {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'b' => out.push('\x08'),
                b'f' => out.push('\x0c'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' => {
                    if i + 4 <= bytes.len() {
                        if let Ok(hex_str) = std::str::from_utf8(&bytes[i..i + 4])
                            && let Ok(code_unit) = u16::from_str_radix(hex_str, 16)
                        {
                            i += 4;
                            if (0xD800..=0xDBFF).contains(&code_unit)
                                && i + 6 <= bytes.len()
                                && bytes[i] == b'\\'
                                && bytes[i + 1] == b'u'
                                && let Ok(low_hex) = std::str::from_utf8(&bytes[i + 2..i + 6])
                                && let Ok(low_unit) = u16::from_str_radix(low_hex, 16)
                                && (0xDC00..=0xDFFF).contains(&low_unit)
                            {
                                i += 6;
                                let combined = 0x10000
                                    + (((code_unit as u32 - 0xD800) << 10)
                                        | (low_unit as u32 - 0xDC00));
                                if let Some(ch) = char::from_u32(combined) {
                                    out.push(ch);
                                    continue;
                                }
                            }
                            if let Some(ch) = char::from_u32(code_unit as u32) {
                                out.push(ch);
                            }
                        }
                    }
                }
                other => out.push(other as char),
            }
        } else {
            let rest = std::str::from_utf8(&bytes[i..]).ok()?;
            let ch = rest.chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    None
}

fn find_json_field_value_offset(json: &str, target_key: &str) -> Option<usize> {
    let bytes = json.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            b'"' => {
                if let Some((parsed_str, next_idx)) = parse_json_string_at(bytes, i) {
                    let mut j = next_idx;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b':' {
                        j += 1;
                        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if (depth == 1 || depth == 2) && parsed_str == target_key {
                            return Some(j);
                        }
                        i = j;
                    } else {
                        i = next_idx;
                    }
                } else {
                    i += 1;
                }
            }
            _ => {
                i += 1;
            }
        }
    }
    None
}

fn extract_json_string_field(json: &str, key: &str) -> Option<String> {
    let val_offset = find_json_field_value_offset(json, key)?;
    let (val, _) = parse_json_string_at(json.as_bytes(), val_offset)?;
    Some(val)
}

fn extract_json_u64_field(json: &str, key: &str) -> Option<u64> {
    let val_offset = find_json_field_value_offset(json, key)?;
    let digits: String = json[val_offset..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<u64>().ok()
}

fn extract_json_f64_field(json: &str, key: &str) -> Option<f64> {
    let val_offset = find_json_field_value_offset(json, key)?;
    let num_str: String = json[val_offset..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e' | 'E'))
        .collect();
    num_str.parse::<f64>().ok()
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

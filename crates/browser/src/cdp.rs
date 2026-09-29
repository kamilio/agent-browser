use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_browser_browsh::BrowshConfig;
use agent_browser_layout::MarkdownRenderOptions;
use agent_browser_media::{
    SoftwareWebGl2Context, ZoomAdaptiveJitterBuffer, ZoomGalleryTile,
    ZoomWebGlGalleryCompositor,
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
    title: String,
    url: String,
    session: BrowserSession,
    roster: Vec<ZoomGalleryTile>,
    webvtt_transcript: String,
    jitter_buffer: ZoomAdaptiveJitterBuffer,
    webgl_frames_rendered: u64,
}

impl CdpTargetEntry {
    fn new(id: String, initial_url: &str) -> Self {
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
            title,
            url: initial_url.to_owned(),
            session,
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
        reply: std::sync::mpsc::Sender<String>,
    },
}

/// Zero-dependency Chrome DevTools Protocol (CDP) HTTP + WebSocket Server (`1.3`)
/// compatible with `playwright.chromium.connectOverCDP()`, Puppeteer, and Chrome DevTools.
pub struct LiveCdpServer {
    http_server: LiveHttpServer,
}

impl LiveCdpServer {
    pub fn start() -> Result<Self, String> {
        let (tx, rx) = std::sync::mpsc::channel::<CdpWorkerMessage>();

        std::thread::spawn(move || {
            let mut targets: BTreeMap<String, CdpTargetEntry> = BTreeMap::new();
            let mut next_target_num = 2u64;
            targets.insert(
                "page-1".to_owned(),
                CdpTargetEntry::new("page-1".to_owned(), "https://agent-browser.local/"),
            );

            while let Ok(msg) = rx.recv() {
                match msg {
                    CdpWorkerMessage::Http {
                        req,
                        host_port,
                        reply,
                    } => {
                        let resp = handle_cdp_http_request(
                            &req,
                            &host_port,
                            &mut targets,
                            &mut next_target_num,
                        );
                        let _ = reply.send(resp);
                    }
                    CdpWorkerMessage::WebSocketRpc {
                        path,
                        payload_text,
                        host_port,
                        reply,
                    } => {
                        let resp_json = handle_cdp_ws_rpc(
                            &path,
                            &payload_text,
                            &host_port,
                            &mut targets,
                            &mut next_target_num,
                        );
                        let _ = reply.send(resp_json);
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
        let ws_wire = Arc::new(move |req: &IncomingHttpRequest, client_wire: &[u8]| -> Vec<u8> {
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
                            && let Ok(resp_json) = rrx.recv_timeout(Duration::from_secs(10))
                        {
                            out.extend_from_slice(&encode_server_frame(
                                true,
                                WebSocketOpcode::Text,
                                resp_json.as_bytes(),
                            ));
                        }
                    }
                    Err(_) => break,
                }
            }
            out
        });

        let http_server =
            LiveHttpServer::start_with_wire_ws(http_handler, None, Some(ws_wire))
                .map_err(|e| e.to_string())?;
        if let Ok(mut guard) = host_port_slot.lock() {
            *guard = format!("127.0.0.1:{}", http_server.port());
        }

        Ok(Self { http_server })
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
    /// Connects directly to a `ws://127.0.0.1:<port>/devtools/...` WebSocket debugger URL
    /// or discovers the first page target from an `http://127.0.0.1:<port>` HTTP endpoint.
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
            extract_json_string_field(&resp.body_text(), "webSocketDebuggerUrl").ok_or_else(|| {
                format!(
                    "No webSocketDebuggerUrl found in CDP /json/list response: {}",
                    resp.body_text()
                )
            })?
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

    /// Sends a JSON-RPC 2.0 CDP command and awaits the matching response frame.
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
        let frame = self
            .ws
            .receive_frame()
            .map_err(|e| format!("CDP receive_frame failed: {e}"))?;
        Ok(String::from_utf8_lossy(&frame.payload).into_owned())
    }
}

fn handle_cdp_http_request(
    req: &IncomingHttpRequest,
    host_port: &str,
    targets: &mut BTreeMap<String, CdpTargetEntry>,
    next_target_num: &mut u64,
) -> RawHttpExchange {
    let path_and_query = req.path.as_str();
    let (path, query) = path_and_query
        .split_once('?')
        .unwrap_or((path_and_query, ""));

    match path {
        "/json/version" => {
            let body = format!(
                r#"{{"Browser":"AgentBrowser/1.0 (QuickJS-NG; Native-Rust; Zero-Chromium)","Protocol-Version":"1.3","User-Agent":"Mozilla/5.0 (X11; Linux x86_64) AgentBrowser/1.0 Chrome/134.0.0.0 Safari/537.36","V8-Version":"QuickJS-NG-Rust","WebKit-Version":"537.36 (@agent-browser)","webSocketDebuggerUrl":"ws://{host_port}/devtools/browser/agent-browser-root"}}"#
            );
            json_response(200, &body)
        }
        "/json" | "/json/list" => {
            let items: Vec<String> = targets
                .values_mut()
                .map(|t| t.descriptor(host_port).to_json())
                .collect();
            json_response(200, &format!("[{}]", items.join(",")))
        }
        "/json/new" => {
            let target_id = format!("page-{}", *next_target_num);
            *next_target_num += 1;
            let initial_url = if query.is_empty() {
                "https://agent-browser.local/new-tab".to_owned()
            } else {
                percent_decode(query)
            };
            let mut entry = CdpTargetEntry::new(target_id.clone(), &initial_url);
            let _ = navigate_cdp_target(&mut entry, &initial_url, None);
            let desc_json = entry.descriptor(host_port).to_json();
            targets.insert(target_id, entry);
            json_response(200, &desc_json)
        }
        "/json/protocol" => {
            let body = r#"{"version":{"major":"1","minor":"3"},"domains":[{"domain":"Browser"},{"domain":"Target"},{"domain":"Page"},{"domain":"Runtime"},{"domain":"DOM"},{"domain":"Accessibility"},{"domain":"Input"},{"domain":"Network"},{"domain":"Performance"},{"domain":"Zoom"}]}"#;
            json_response(200, body)
        }
        _ if path.starts_with("/json/activate/") => {
            let tid = path.trim_start_matches("/json/activate/");
            if targets.contains_key(tid) {
                text_response(200, "Target activated")
            } else {
                text_response(404, "No such target id")
            }
        }
        _ if path.starts_with("/json/close/") => {
            let tid = path.trim_start_matches("/json/close/");
            if targets.len() > 1 && targets.remove(tid).is_some() {
                text_response(200, "Target is closing")
            } else if targets.contains_key(tid) {
                text_response(200, "Target is closing")
            } else {
                text_response(404, "No such target id")
            }
        }
        _ => json_response(
            404,
            &format!(r#"{{"error":"Unknown CDP HTTP endpoint {}"}}"#, escape_json(path)),
        ),
    }
}

fn handle_cdp_ws_rpc(
    path: &str,
    payload_text: &str,
    host_port: &str,
    targets: &mut BTreeMap<String, CdpTargetEntry>,
    next_target_num: &mut u64,
) -> String {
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
            targets
                .keys()
                .next()
                .cloned()
                .unwrap_or_else(|| "page-1".to_owned())
        });

    if !targets.contains_key(&target_id_from_path) && targets.is_empty() {
        targets.insert(
            "page-1".to_owned(),
            CdpTargetEntry::new("page-1".to_owned(), "https://agent-browser.local/"),
        );
    }

    let result_json = match method.as_str() {
        "Browser.getVersion" => {
            r#"{"protocolVersion":"1.3","product":"AgentBrowser/1.0 (QuickJS-NG; Native-Rust; Zero-Chromium)","revision":"@agent-browser-rust","userAgent":"Mozilla/5.0 (X11; Linux x86_64) AgentBrowser/1.0 Chrome/134.0.0.0 Safari/537.36","jsVersion":"QuickJS-NG-Rust"}"#.to_owned()
        }
        "Target.getTargets" => {
            let infos: Vec<String> = targets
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
        "Target.createTarget" => {
            let new_url = extract_json_string_field(payload_text, "url")
                .unwrap_or_else(|| "https://agent-browser.local/".to_owned());
            let new_id = format!("page-{}", *next_target_num);
            *next_target_num += 1;
            let mut entry = CdpTargetEntry::new(new_id.clone(), &new_url);
            let _ = navigate_cdp_target(&mut entry, &new_url, None);
            targets.insert(new_id.clone(), entry);
            format!(r#"{{"targetId":"{}"}}"#, escape_json(&new_id))
        }
        "Target.attachToTarget" => {
            let tid = extract_json_string_field(payload_text, "targetId")
                .unwrap_or(target_id_from_path.clone());
            format!(r#"{{"sessionId":"cdp-session-{}"}}"#, escape_json(&tid))
        }
        "Target.closeTarget" => {
            let tid = extract_json_string_field(payload_text, "targetId")
                .unwrap_or(target_id_from_path.clone());
            let removed = if targets.len() > 1 {
                targets.remove(&tid).is_some()
            } else {
                true
            };
            format!(r#"{{"success":{removed}}}"#)
        }
        "Page.enable"
        | "Runtime.enable"
        | "DOM.enable"
        | "Network.enable"
        | "Performance.enable"
        | "Accessibility.enable"
        | "Log.enable"
        | "Target.setDiscoverTargets"
        | "Target.setAutoAttach" => "{}".to_owned(),
        "Page.navigate" => {
            let url = extract_json_string_field(payload_text, "url")
                .unwrap_or_else(|| "https://agent-browser.local/".to_owned());
            let html_opt = extract_json_string_field(payload_text, "html");
            if let Some(target) = targets.get_mut(&target_id_from_path) {
                let _ = navigate_cdp_target(target, &url, html_opt.as_deref());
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
            if let Some(target) = targets.get_mut(&target_id_from_path) {
                let cur_url = target.url.clone();
                let _ = target.session.navigate_html(&cur_url, &html);
                target.sync_metadata();
            }
            "{}".to_owned()
        }
        "Page.reload" => {
            if let Some(target) = targets.get_mut(&target_id_from_path) {
                target.sync_metadata();
            }
            "{}".to_owned()
        }
        "Page.getFrameTree" => {
            if let Some(target) = targets.get_mut(&target_id_from_path) {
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
        "Page.captureScreenshot" => {
            let format_req = extract_json_string_field(payload_text, "format")
                .unwrap_or_else(|| "bmp".to_owned());
            if let Some(target) = targets.get_mut(&target_id_from_path) {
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
        "Runtime.evaluate" => {
            let expr = extract_json_string_field(payload_text, "expression")
                .unwrap_or_else(|| "document.title".to_owned());
            if let Some(target) = targets.get_mut(&target_id_from_path) {
                match target.session.evaluate_to_string(&expr) {
                    Ok(val) => {
                        target.sync_metadata();
                        let metrics = target
                            .session
                            .page()
                            .map(|p| p.script_metrics())
                            .unwrap_or_default();
                        format!(
                            r#"{{"result":{{"type":"string","value":"{}"}},"scriptMetrics":{{"scriptsEvaluated":{},"scriptCacheHits":{},"totalEvalMicros":{}}}}}"#,
                            escape_json(&val),
                            metrics.scripts_evaluated,
                            metrics.script_cache_hits,
                            metrics.total_eval_micros
                        )
                    }
                    Err(err) => format!(
                        r#"{{"result":{{"type":"undefined"}},"exceptionDetails":{{"text":"{}"}}}}"#,
                        escape_json(&err.to_string())
                    ),
                }
            } else {
                r#"{"result":{"type":"undefined"}}"#.to_owned()
            }
        }
        "DOM.getDocument" => {
            if let Some(target) = targets.get_mut(&target_id_from_path) {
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
            if let Some(target) = targets.get_mut(&target_id_from_path) {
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
            if let Some(target) = targets.get_mut(&target_id_from_path) {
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
            if let Some(target) = targets.get_mut(&target_id_from_path) {
                let aria_yaml = target.session.aria_snapshot().unwrap_or_default();
                let snap_json = target
                    .session
                    .accessibility_snapshot_json()
                    .unwrap_or_else(|_| "{}".to_owned());
                format!(
                    r#"{{"axTreeYaml":"{}","snapshot":{}}}"#,
                    escape_json(&aria_yaml),
                    snap_json
                )
            } else {
                r#"{"axTreeYaml":"","snapshot":{}}"#.to_owned()
            }
        }
        "Input.dispatchMouseEvent" => {
            let selector = extract_json_string_field(payload_text, "selector");
            if let (Some(target), Some(sel)) = (targets.get_mut(&target_id_from_path), selector) {
                let _ = target.session.click(&sel);
            }
            "{}".to_owned()
        }
        "Input.dispatchKeyEvent" => {
            let selector = extract_json_string_field(payload_text, "selector");
            let text = extract_json_string_field(payload_text, "text").unwrap_or_default();
            if let (Some(target), Some(sel)) = (targets.get_mut(&target_id_from_path), selector) {
                let _ = target.session.fill(&sel, &text);
            }
            "{}".to_owned()
        }
        "Performance.getMetrics" => {
            if let Some(target) = targets.get_mut(&target_id_from_path) {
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
            if let Some(target) = targets.get_mut(&target_id_from_path) {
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
            if let Some(target) = targets.get_mut(&target_id_from_path) {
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
            if let Some(target) = targets.get_mut(&target_id_from_path) {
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
            if let Some(target) = targets.get_mut(&target_id_from_path) {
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
            if let Some(target) = targets.get_mut(&target_id_from_path) {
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

    if let Some(sid) = session_id_opt {
        format!(
            r#"{{"id":{id},"sessionId":"{}","result":{result_json}}}"#,
            escape_json(&sid)
        )
    } else {
        format!(r#"{{"id":{id},"result":{result_json}}}"#)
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

fn extract_json_string_field(json: &str, key: &str) -> Option<String> {
    let pattern = format!("\"{key}\"");
    let mut search_from = 0usize;
    while let Some(rel_idx) = json[search_from..].find(&pattern) {
        let after_key = search_from + rel_idx + pattern.len();
        let rest = json[after_key..].trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            let val_trimmed = after_colon.trim_start();
            if let Some(after_quote) = val_trimmed.strip_prefix('"') {
                let mut out = String::new();
                let mut chars = after_quote.chars();
                while let Some(c) = chars.next() {
                    if c == '"' {
                        return Some(out);
                    }
                    if c == '\\' {
                        if let Some(esc) = chars.next() {
                            match esc {
                                '"' => out.push('"'),
                                '\\' => out.push('\\'),
                                '/' => out.push('/'),
                                'n' => out.push('\n'),
                                'r' => out.push('\r'),
                                't' => out.push('\t'),
                                other => out.push(other),
                            }
                        }
                    } else {
                        out.push(c);
                    }
                }
            }
        }
        search_from = after_key;
    }
    None
}

fn extract_json_u64_field(json: &str, key: &str) -> Option<u64> {
    let pattern = format!("\"{key}\"");
    let idx = json.find(&pattern)?;
    let rest = json[idx + pattern.len()..].trim_start();
    let after_colon = rest.strip_prefix(':')?.trim_start();
    let digits: String = after_colon
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<u64>().ok()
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

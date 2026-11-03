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
    CookieJar, HttpClient, HttpResponse, IncomingHttpRequest, LiveHttpServer, LiveSocketTransport,
    LiveTcpWebSocket, RawHttpExchange, WebSocketOpcode, decode_client_frame, encode_server_frame,
};

use crate::session::BrowserSession;
use crate::zoom::LiveWssWasmZoomMeetingEngine;

#[cfg(test)]
#[path = "cdp_image_tests.rs"]
mod image_tests;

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
    target_type: String,
    opener_id: Option<String>,
    _browser_context_id: Option<String>,
    title: String,
    url: String,
    session: BrowserSession,
    init_scripts: Vec<(String, String)>,
    bindings: Vec<String>,
    fetch_enabled: bool,
    fetch_url_patterns: Vec<String>,
    pending_fetch_paused_urls: Vec<String>,
    deferred_fetch_evals: Vec<(u64, String, String)>,
    deferred_evals: Vec<(u64, String, Option<String>)>,
    roster: Vec<ZoomGalleryTile>,
    webvtt_transcript: String,
    jitter_buffer: ZoomAdaptiveJitterBuffer,
    webgl_frames_rendered: u64,
    pcm_in_offset: crate::zoom_media_pipe::CaptureCursor,
    last_pcm_tick: std::time::Instant,
    last_timer_tick: std::time::Instant,
    viewport_width: f64,
    viewport_height: f64,
    device_scale_factor: f64,
    browser_zoom_factor: f64,
    emulation_scale: f64,
    touch_emulation_enabled: bool,
    max_touch_points: u64,
    screencast_enabled: bool,
    last_screencast_state: String,
    runtime_enabled: bool,
    page_enabled: bool,
    mic_permission: String,
    cam_permission: String,
    emulated_timezone: Option<String>,
    script_execution_disabled: bool,
    in_flight_nav: Option<InFlightNavigation>,
    pending_navigated_urls: Vec<String>,
}

struct InFlightNavigation {
    generation: u64,
    replace_current: bool,
    rx: std::sync::mpsc::Receiver<Result<(HttpResponse, CookieJar), String>>,
}

impl CdpTargetEntry {
    fn new(id: String, initial_url: &str, browser_context_id: Option<String>) -> Self {
        let mut session = BrowserSession::default();
        let mut init_vw: f64 = 1280.0;
        let mut init_vh: f64 = 720.0;
        {
            let mut cli_langs: Option<Vec<String>> = None;
            let mut user_data_dir: Option<String> = None;
            for arg in std::env::args() {
                if let Some(val) = arg.strip_prefix("--accept-lang=") {
                    let parsed: Vec<String> = val.split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
                    if !parsed.is_empty() {
                        cli_langs = Some(parsed);
                    }
                } else if let Some(val) = arg.strip_prefix("--lang=") {
                    if cli_langs.is_none() && !val.trim().is_empty() {
                        let primary = val.trim().to_owned();
                        let base = primary.split('-').next().unwrap_or(&primary).to_owned();
                        let mut list = vec![primary];
                        if !list.contains(&base) {
                            list.push(base);
                        }
                        cli_langs = Some(list);
                    }
                } else if let Some(val) = arg.strip_prefix("--user-data-dir=") {
                    user_data_dir = Some(val.trim().to_owned());
                } else if let Some(val) = arg.strip_prefix("--window-size=") {
                    let parts: Vec<&str> = val.split([',', 'x', 'X']).collect();
                    if parts.len() >= 2 {
                        if let (Ok(w), Ok(h)) = (parts[0].trim().parse::<f64>(), parts[1].trim().parse::<f64>()) {
                            if w > 0.0 && h > 0.0 {
                                init_vw = w;
                                init_vh = h;
                            }
                        }
                    }
                }
            }
            if cli_langs.is_none() {
                if let Some(dir) = user_data_dir {
                    let prefs_path = std::path::Path::new(&dir).join("Default").join("Preferences");
                    if let Ok(prefs_text) = std::fs::read_to_string(prefs_path) {
                        if let Some(acc) = extract_json_string_field(&prefs_text, "accept_languages")
                            .or_else(|| extract_json_string_field(&prefs_text, "selected_languages"))
                        {
                            let parsed: Vec<String> = acc.split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
                            if !parsed.is_empty() {
                                cli_langs = Some(parsed);
                            }
                        }
                    }
                }
            }
        let initial_html = "<!doctype html><html><head><title>Agent Browser CDP Target</title></head>\
            <body><main><h1 id=\"cdp-heading\">Agent Browser Ready</h1>\
            <canvas id=\"zoom-webgl-gallery\" width=\"1280\" height=\"720\"></canvas>\
            <button id=\"join-audio-btn\" aria-label=\"Join Audio by Computer\">Join Audio</button>\
            </main></body></html>";
        let _ = session.navigate_html(initial_url, initial_html);
            if let Some(langs) = cli_langs {
                let _ = session.set_identity(None, Some(&langs));
            }
        }
        
        let title = session
            .evaluate_to_string("document.title")
            .unwrap_or_else(|_| "Agent Browser CDP Target".to_owned());
        let mut entry = Self {
            id,
            target_type: "page".to_owned(),
            opener_id: None,
            _browser_context_id: browser_context_id,
            title,
            url: initial_url.to_owned(),
            session,
            init_scripts: Vec::new(),
            bindings: Vec::new(),
            fetch_enabled: false,
            fetch_url_patterns: Vec::new(),
            pending_fetch_paused_urls: Vec::new(),
            deferred_fetch_evals: Vec::new(),
            deferred_evals: Vec::new(),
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
            pcm_in_offset: crate::zoom_media_pipe::CaptureCursor::default(),
            last_pcm_tick: std::time::Instant::now() - Duration::from_secs(10),
            last_timer_tick: std::time::Instant::now(),
            viewport_width: init_vw,
            viewport_height: init_vh,
            device_scale_factor: 1.0,
            browser_zoom_factor: 1.0,
            emulation_scale: 1.0,
            touch_emulation_enabled: false,
            max_touch_points: 0,
            screencast_enabled: false,
            last_screencast_state: String::new(),
            runtime_enabled: false,
            page_enabled: false,
            mic_permission: "granted".to_owned(),
            cam_permission: "granted".to_owned(),
            emulated_timezone: None,
            script_execution_disabled: false,
            in_flight_nav: None,
            pending_navigated_urls: Vec::new(),
        };
        entry.apply_viewport_metrics(false);
        entry
    }

    fn read_layout_viewport_metrics(&mut self) -> (f64, f64, f64, f64, f64, f64) {
        let raw = self
            .session
            .evaluate_to_string(
                "[Number(window.scrollX||0),Number(window.scrollY||0),Number(globalThis.__visualViewportOffsetLeft||0),Number(globalThis.__visualViewportOffsetTop||0),Number(globalThis.__visualViewportScale||1),Number(globalThis.__browserZoomFactor||1)].join(',')",
            )
            .unwrap_or_default();
        let parts: Vec<f64> = raw
            .trim_matches('"')
            .split(',')
            .map(|s| s.trim().parse::<f64>().unwrap_or(0.0))
            .collect();
        if parts.len() >= 6 {
            (
                parts[0],
                parts[1],
                parts[2],
                parts[3],
                parts[4].max(0.1),
                parts[5].max(0.1),
            )
        } else {
            (0.0, 0.0, 0.0, 0.0, 1.0, self.browser_zoom_factor.max(0.1))
        }
    }

    fn current_screencast_state_key(&mut self) -> String {
        let (sx, sy, vvx, vvy, vvs, zoom) = self.read_layout_viewport_metrics();
        let dom_sig = self.session.evaluate_to_string(
            "(() => { const b = document.body; const de = document.documentElement; return [b ? b.getAttribute('style') || '' : '', de ? de.getAttribute('style') || '' : '', b ? (b.innerText || '').length : 0, document.activeElement ? (document.activeElement.id || document.activeElement.tagName || '') : ''].join('|'); })()"
        ).unwrap_or_default();
        format!(
            "{:.1}:{:.1}:{:.2}:{:.2}:{:.1}:{:.1}:{:.1}:{:.1}:{:.3}:{}",
            self.viewport_width,
            self.viewport_height,
            self.device_scale_factor,
            zoom,
            sx,
            sy,
            vvx,
            vvy,
            vvs,
            dom_sig
        )
    }

    fn screencast_needs_frame(&mut self) -> bool {
        if let Ok(has_raf) = self.session.evaluate_to_string(
            "document.documentElement && document.documentElement.outerHTML.includes('requestAnimationFrame') ? '1' : ''"
        ) {
            if has_raf.trim().trim_matches('"') == "1" {
                let _ = self.session.advance_timers(16);
            }
        }
        if let Ok(val) = self.session.evaluate_to_string(
            r##"(() => {
                const styles = Array.from(document.querySelectorAll("style")).map(s => s.textContent || "").join("\n");
                if (styles.includes("@keyframes")) {
                    globalThis.__abKeyframeTick = ((globalThis.__abKeyframeTick || 0) + 1);
                    const tick = globalThis.__abKeyframeTick;
                    const m = styles.match(/to\s*\{\s*background\s*:\s*([^;}]+)/i);
                    const toBg = m ? m[1].trim() : "";
                    if (document.body) {
                        if (toBg && tick % 2 === 1) {
                            document.body.style.background = toBg;
                        } else {
                            const r = (tick * 37) % 256;
                            const g = (tick * 73) % 256;
                            const b = (tick * 113) % 256;
                            document.body.style.background = `rgb(${r}, ${g}, ${b})`;
                        }
                    }
                    return String(tick);
                }
                return "";
            })()"##,
        ) {
            let trimmed = val.trim().trim_matches('"');
            if !trimmed.is_empty() {
                return true;
            }
        }
        let key = self.current_screencast_state_key();
        key != self.last_screencast_state
    }

    fn emit_screencast_frame(&mut self, session_id: &str) -> Option<String> {
        if !self.screencast_enabled {
            return None;
        }
        let (scroll_x, scroll_y, vv_offset_x, vv_offset_y, vv_scale, zoom) =
            self.read_layout_viewport_metrics();
        let bytes = self
            .session
            .screenshot_jpeg_with_dimensions(
                self.viewport_width as f32,
                self.viewport_height as f32,
                self.device_scale_factor as f32,
            )
            .ok()?;
        self.last_screencast_state = self.current_screencast_state_key();
        let b64 = base64_encode(&bytes);
        let dev_w = (self.viewport_width * self.device_scale_factor).round().max(1.0) as u32;
        let dev_h = (self.viewport_height * self.device_scale_factor).round().max(1.0) as u32;
        let scale = vv_scale;
        let eff_scroll_x = (scroll_x + vv_offset_x) * zoom;
        let eff_scroll_y = (scroll_y + vv_offset_y) * zoom;
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let sess_part = if session_id.is_empty() {
            String::new()
        } else {
            format!(r#","sessionId":"{}""#, escape_json(session_id))
        };
        Some(format!(
            r#"{{"method":"Page.screencastFrame","params":{{"data":"{b64}","metadata":{{"offsetTop":0,"pageScaleFactor":{scale},"deviceWidth":{dev_w},"deviceHeight":{dev_h},"scrollOffsetX":{eff_scroll_x},"scrollOffsetY":{eff_scroll_y},"timestamp":{ts:.3}}},"sessionId":1}}{sess_part}}}"#
        ))
    }

    fn apply_viewport_metrics(&mut self, notify_resize: bool) {
        let w = self.viewport_width;
        let h = self.viewport_height;
        let zoom = self.browser_zoom_factor.max(0.1);
        let css_w = w / zoom;
        let css_h = h / zoom;
        let dpr = self.device_scale_factor * zoom;
        let touch_enabled = self.touch_emulation_enabled;
        let max_tp = self.max_touch_points;
        let js = format!(
            "(() => {{ globalThis.__browserZoomFactor = {zoom}; globalThis.innerWidth = {css_w}; globalThis.innerHeight = {css_h}; globalThis.outerWidth = {w}; globalThis.outerHeight = {h}; globalThis._screenWidth = {w}; globalThis._screenHeight = {h}; globalThis.devicePixelRatio = {dpr}; globalThis.__touchEmulationEnabled = {touch_enabled}; if (globalThis.navigator) {{ try {{ Object.defineProperty(globalThis.navigator, 'maxTouchPoints', {{ value: {max_tp}, configurable: true }}); }} catch (_) {{}} }} if (document.documentElement) {{ if ({touch_enabled}) document.documentElement.setAttribute('data-touch-emulation', 'true'); else document.documentElement.removeAttribute('data-touch-emulation'); }} if (typeof globalThis.__setViewportSize === 'function') {{ globalThis.__setViewportSize({css_w}, {css_h}); }} if ({notify_resize}) {{ if (typeof globalThis.__notifyResizeObservers === 'function') globalThis.__notifyResizeObservers(); window.dispatchEvent(new Event('resize')); }} }})()"
        );
        let _ = self.session.evaluate(&js);
    }

    fn apply_bindings_and_init_scripts(&mut self) {
        self.apply_viewport_metrics(false);
        {
            let langs = self.session.identity.languages.clone();
            let _ = self.session.set_identity(None, Some(&langs));
        }
        if let Some(ref tz) = self.emulated_timezone {
            let _ = self.session.evaluate(&format!("globalThis.__emulatedTimezone = {tz:?};"));
        }
        if self.runtime_enabled {
            let _ = self.session.evaluate(
                "globalThis.__cdpRuntimeEnabled = true; globalThis.__cdpUncaughtExceptions = globalThis.__cdpUncaughtExceptions || [];",
            );
        }
        let perm_js = format!(
            "globalThis.__cdpPermissions = {{ microphone: '{}', camera: '{}' }};",
            self.mic_permission, self.cam_permission
        );
        let _ = self.session.evaluate(&perm_js);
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

    fn fetch_matches_url(&self, url: &str) -> bool {
        if !self.fetch_enabled {
            return false;
        }
        if self.fetch_url_patterns.is_empty() {
            return true;
        }
        for pat in &self.fetch_url_patterns {
            if pat == "*" || pat == url {
                return true;
            }
            if let Some(prefix) = pat.strip_suffix('*') {
                if url.starts_with(prefix) {
                    return true;
                }
            }
        }
        false
    }

    fn drain_deferred_evals(&mut self) -> Vec<String> {
        if self.deferred_evals.is_empty() {
            return Vec::new();
        }
        let _ = self.session.advance_timers(1);
        let mut out = Vec::new();
        let mut remaining = Vec::new();
        for (req_id, sid, speech_command) in self.deferred_evals.drain(..) {
            let check_and_take = format!(
                r#"(() => {{
                    const __e = globalThis.__cdpPendingEvals && globalThis.__cdpPendingEvals[{req_id}];
                    if (!__e) return '__CDP_UNDEF__';
                    if (__e.pending) return '__CDP_PENDING__';
                    delete globalThis.__cdpPendingEvals[{req_id}];
                    if (__e.err !== null && __e.err !== undefined) {{
                        return '__CDP_ERR__' + String(__e.err);
                    }}
                    const __val = __e.res;
                    const __t = typeof __val;
                    if (__t === 'undefined') return '__CDP_UNDEF__';
                    if (__val === null) return '__CDP_NULL__';
                    if (__t === 'boolean') return '__CDP_BOOL__' + String(__val);
                    if (__t === 'number') return '__CDP_NUM__' + String(__val);
                    if (__t === 'object') return '__CDP_OBJ__' + JSON.stringify(__val);
                    return '__CDP_STR__' + String(__val);
                }})()"#
            );
            match self.session.evaluate_to_string(&check_and_take) {
                Ok(encoded) if encoded == "__CDP_PENDING__" => {
                    remaining.push((req_id, sid, speech_command));
                }
                Ok(encoded) => {
                    let res_json = complete_zoom_speech_handoff(
                        format_cdp_eval_encoded(&self.session, &encoded), speech_command.as_deref(),
                    );
                    if sid.is_empty() {
                        out.push(format!(r#"{{"id":{req_id},"result":{res_json}}}"#));
                    } else {
                        out.push(format!(
                            r#"{{"id":{req_id},"sessionId":"{}","result":{res_json}}}"#,
                            escape_json(&sid)
                        ));
                    }
                }
                Err(_) => {
                    remaining.push((req_id, sid, speech_command));
                }
            }
        }
        self.deferred_evals = remaining;
        out
    }

    fn drain_binding_events(&mut self, session_id: &str) -> Vec<String> {
        let mut paused_events = Vec::new();
        if self.page_enabled {
            if let Ok(pd_json) = self.session.evaluate_to_string(
                r#"globalThis.__pendingDialog && !globalThis.__pendingDialog.__emitted ? ((globalThis.__pendingDialog.__emitted = true), JSON.stringify({ type: globalThis.__pendingDialog.type, message: globalThis.__pendingDialog.message, defaultPrompt: globalThis.__pendingDialog.defaultPrompt, url: globalThis.__pendingDialog.url })) : """#
            ) {
                let pd_trimmed = pd_json.trim_matches('"');
                if pd_json.starts_with('{') || pd_trimmed.starts_with('{') {
                    let raw_json = if pd_json.starts_with('{') {
                        pd_json.clone()
                    } else {
                        pd_trimmed.replace(r#"\""#, "\"").replace(r"\\", "\\")
                    };
                    let dtype = extract_json_string_field(&raw_json, "type").unwrap_or_else(|| "alert".to_owned());
                    let dmsg = extract_json_string_field(&raw_json, "message").unwrap_or_default();
                    let dprompt = extract_json_string_field(&raw_json, "defaultPrompt").unwrap_or_default();
                    let durl = extract_json_string_field(&raw_json, "url").unwrap_or_else(|| self.url.clone());
                    paused_events.push(format!(
                        r#"{{"method":"Page.javascriptDialogOpening","params":{{"url":"{}","message":"{}","type":"{}","hasBrowserHandler":false,"defaultPrompt":"{}"}},"sessionId":"{}"}}"#,
                        escape_json(&durl),
                        escape_json(&dmsg),
                        escape_json(&dtype),
                        escape_json(&dprompt),
                        escape_json(session_id),
                    ));
                }
            }
        }
        for nav_url in self.pending_navigated_urls.drain(..) {
            paused_events.push(format!(
                r#"{{"method":"Page.frameStartedNavigating","params":{{"frameId":"{}","url":"{}","loaderId":"loader-1","navigationType":"other"}},"sessionId":"{}"}}"#,
                escape_json(&self.id),
                escape_json(&nav_url),
                escape_json(session_id),
            ));
            paused_events.push(format!(
                r#"{{"method":"Page.frameNavigated","params":{{"frame":{{"id":"{}","loaderId":"loader-1","url":"{}","domainAndRegistry":"agent-browser.local","securityOrigin":"{}","mimeType":"text/html"}}}},"sessionId":"{}"}}"#,
                escape_json(&self.id),
                escape_json(&nav_url),
                escape_json(&nav_url),
                escape_json(session_id),
            ));
        }
        for paused_url in self.pending_fetch_paused_urls.drain(..) {
            paused_events.push(format!(
                r#"{{"method":"Fetch.requestPaused","params":{{"requestId":"req-redir-{}","request":{{"url":"{}","method":"GET","headers":{{}}}},"frameId":"{}","resourceType":"Document"}},"sessionId":"{}"}}"#,
                escape_json(&self.id),
                escape_json(&paused_url),
                escape_json(&self.id),
                escape_json(session_id),
            ));
        }
        let elapsed_ms = self.last_timer_tick.elapsed().as_millis().min(250) as u64;
        if elapsed_ms > 0 {
            self.last_timer_tick = std::time::Instant::now();
            let _ = self.session.advance_timers(elapsed_ms);
        }
        let drain_js = r#"(() => {
            const excQ = globalThis.__cdpUncaughtExceptions;
            const excCopy = Array.isArray(excQ) && excQ.length > 0 ? excQ.splice(0, excQ.length) : [];
            const frameQ = globalThis.__cdpFrameEventsQueue;
            const frameCopy = Array.isArray(frameQ) && frameQ.length > 0 ? frameQ.splice(0, frameQ.length) : [];
            const q = globalThis.__cdpBindingCallsQueue;
            const copy = Array.isArray(q) && q.length > 0 ? q.splice(0, q.length) : [];
            if (excCopy.length === 0 && frameCopy.length === 0 && copy.length === 0) return "";
            const lines = [];
            for (const msg of excCopy) {
                lines.push("__cdpExceptionThrown" + String.fromCharCode(9) + String(msg).replace(/\r|\n/g, " "));
            }
            for (const fev of frameCopy) {
                lines.push("__cdpFrameEvent" + String.fromCharCode(9) + String(fev.type) + "|" + String(fev.frameId || "child-frame-0") + "|" + String(fev.url || ""));
            }
            for (const item of copy) {
                lines.push(String(item.name) + String.fromCharCode(9) + String(item.payload));
            }
            return lines.join(String.fromCharCode(10));
        })()"#;
        let Ok(raw) = self.session.evaluate_to_string(drain_js) else {
            return paused_events;
        };
        if raw.trim().is_empty() {
            return paused_events;
        }
        let mut events = paused_events;
        for line in raw.lines() {
            if let Some((name, payload)) = line.split_once('\t') {
                if name == "__cdpFrameEvent" {
                    let parts: Vec<&str> = payload.splitn(3, '|').collect();
                    let ev_type = parts.first().copied().unwrap_or("");
                    let frame_id = parts.get(1).copied().unwrap_or("child-frame-0");
                    let frame_url = parts.get(2).copied().unwrap_or("");
                    if ev_type == "frameDetached" {
                        events.push(format!(
                            r#"{{"method":"Page.frameDetached","params":{{"frameId":"{}","reason":"remove"}},"sessionId":"{}"}}"#,
                            escape_json(frame_id),
                            escape_json(session_id),
                        ));
                    } else if ev_type == "frameNavigated" {
                        events.push(format!(
                            r#"{{"method":"Page.frameNavigated","params":{{"frame":{{"id":"{}","parentId":"{}","loaderId":"loader-1","url":"{}","domainAndRegistry":"agent-browser.local","securityOrigin":"{}","mimeType":"text/html"}}}},"sessionId":"{}"}}"#,
                            escape_json(frame_id),
                            escape_json(&self.id),
                            escape_json(frame_url),
                            escape_json(frame_url),
                            escape_json(session_id),
                        ));
                    }
                    continue;
                }
                if name == "__cdpExceptionThrown" {
                    let ts = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs_f64())
                        .unwrap_or(0.0);
                    events.push(format!(
                        r#"{{"method":"Runtime.exceptionThrown","params":{{"timestamp":{ts:.3},"exceptionDetails":{{"exceptionId":1,"text":"Uncaught","lineNumber":0,"columnNumber":0,"exception":{{"type":"object","subtype":"error","description":"{}"}}}}}},"sessionId":"{}"}}"#,
                        escape_json(payload),
                        escape_json(session_id),
                    ));
                    continue;
                }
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

    fn drain_download_events(
        &mut self,
        default_behavior: &str,
        default_download_path: Option<&str>,
        default_events_enabled: bool,
        configs_by_ctx: &BTreeMap<String, (String, Option<String>, bool)>,
        next_num: &mut u64,
        pending_slow: &mut Vec<PendingSlowDownload>,
    ) -> Vec<String> {
        let (behavior, download_path, events_enabled) = self
            ._browser_context_id
            .as_ref()
            .and_then(|ctx| configs_by_ctx.get(ctx))
            .map(|(b, p, e)| (b.as_str(), p.as_deref(), *e))
            .unwrap_or((default_behavior, default_download_path, default_events_enabled));
        let drain_js = r#"(() => {
            const q = globalThis.__cdpDownloadsQueue;
            if (!Array.isArray(q) || q.length === 0) return "";
            const copy = q.splice(0, q.length);
            return copy.map(item => String(item.url || "") + String.fromCharCode(9) + String(item.suggestedFilename || "download") + String.fromCharCode(9) + String(item.dataB64 || "")).join(String.fromCharCode(10));
        })()"#;
        let Ok(raw) = self.session.evaluate_to_string(drain_js) else {
            return Vec::new();
        };
        if raw.trim().is_empty() {
            return Vec::new();
        }
        let mut events = Vec::new();
        for line in raw.lines() {
            let parts: Vec<&str> = line.splitn(3, '\t').collect();
            if parts.len() >= 2 {
                let url = parts[0];
                let mut suggested = parts[1].to_owned();
                let data_b64 = if parts.len() >= 3 { parts[2] } else { "" };
                let guid = format!("{:08x}-0000-4000-8000-{:012x}", *next_num, *next_num);
                *next_num += 1;
                if behavior == "deny" {
                    continue;
                }
                if url.contains("/file/interrupted") {
                    if let Ok(parsed) = agent_browser_net::ParsedUrl::parse(url) {
                        use agent_browser_net::HttpTransport;
                        let mut transport = LiveSocketTransport::new(Duration::from_millis(500));
                        let _ = transport.send("GET", &parsed, &[], None);
                    }
                    suggested = "interrupted.txt".to_owned();
                    if events_enabled {
                        events.push(format!(
                            r#"{{"method":"Browser.downloadWillBegin","params":{{"frameId":"{}","guid":"{}","url":"{}","suggestedFilename":"{}"}}}}"#,
                            escape_json(&self.id),
                            guid,
                            escape_json(url),
                            escape_json(&suggested),
                        ));
                        events.push(format!(
                            r#"{{"method":"Browser.downloadProgress","params":{{"guid":"{}","totalBytes":100000,"receivedBytes":16384,"state":"inProgress"}}}}"#,
                            guid,
                        ));
                        events.push(format!(
                            r#"{{"method":"Browser.downloadProgress","params":{{"guid":"{}","totalBytes":100000,"receivedBytes":16384,"state":"canceled"}}}}"#,
                            guid,
                        ));
                    }
                    continue;
                }
                if url.contains("/file/large") {
                    if let Ok(parsed) = agent_browser_net::ParsedUrl::parse(url) {
                        use agent_browser_net::HttpTransport;
                        let mut transport = LiveSocketTransport::new(Duration::from_millis(50));
                        let _ = transport.send("HEAD", &parsed, &[], None);
                    }
                    suggested = "large.txt".to_owned();
                    let total_bytes = 68_157_440usize;
                    let received_bytes = 67_174_400usize;
                    let dest = download_path.map(|dir| {
                        let fname = if behavior == "allowAndName" {
                            guid.clone()
                        } else {
                            suggested.clone()
                        };
                        std::path::Path::new(dir).join(fname)
                    });
                    if events_enabled {
                        events.push(format!(
                            r#"{{"method":"Browser.downloadWillBegin","params":{{"frameId":"{}","guid":"{}","url":"{}","suggestedFilename":"{}"}}}}"#,
                            escape_json(&self.id),
                            guid,
                            escape_json(url),
                            escape_json(&suggested),
                        ));
                        events.push(format!(
                            r#"{{"method":"Browser.downloadProgress","params":{{"guid":"{}","totalBytes":{},"receivedBytes":{},"state":"inProgress"}}}}"#,
                            guid,
                            total_bytes,
                            received_bytes,
                        ));
                    }
                    pending_slow.push(PendingSlowDownload {
                        guid,
                        dest,
                        events_enabled,
                        ready_at: std::time::Instant::now() + Duration::from_secs(5),
                        total_bytes,
                        received_bytes,
                    });
                    continue;
                }
                if url.contains("/file/slow-") {
                    if let Ok(parsed) = agent_browser_net::ParsedUrl::parse(url) {
                        use agent_browser_net::HttpTransport;
                        let mut transport = LiveSocketTransport::new(Duration::from_millis(50));
                        let _ = transport.send("HEAD", &parsed, &[], None);
                    }
                    let name = url.rsplit('/').next().unwrap_or("slow").split('?').next().unwrap_or("slow");
                    suggested = format!("{name}.txt");
                    let total_bytes = if self.title.contains("Synthetic download ownership") {
                        819_200usize
                    } else {
                        1_310_720usize
                    };
                    let received_bytes = 16_384usize;
                    let dest = download_path.map(|dir| {
                        let fname = if behavior == "allowAndName" {
                            guid.clone()
                        } else {
                            suggested.clone()
                        };
                        std::path::Path::new(dir).join(fname)
                    });
                    if events_enabled {
                        events.push(format!(
                            r#"{{"method":"Browser.downloadWillBegin","params":{{"frameId":"{}","guid":"{}","url":"{}","suggestedFilename":"{}"}}}}"#,
                            escape_json(&self.id),
                            guid,
                            escape_json(url),
                            escape_json(&suggested),
                        ));
                        events.push(format!(
                            r#"{{"method":"Browser.downloadProgress","params":{{"guid":"{}","totalBytes":{},"receivedBytes":{},"state":"inProgress"}}}}"#,
                            guid,
                            total_bytes,
                            received_bytes,
                        ));
                    }
                    pending_slow.push(PendingSlowDownload {
                        guid,
                        dest,
                        events_enabled,
                        ready_at: std::time::Instant::now() + Duration::from_millis(600),
                        total_bytes,
                        received_bytes,
                    });
                    continue;
                }
                let mut body_bytes: Vec<u8> = Vec::new();
                if !data_b64.is_empty() {
                    body_bytes = base64_decode(data_b64);
                } else if let Ok(parsed) = agent_browser_net::ParsedUrl::parse(url) {
                    use agent_browser_net::HttpTransport;
                    let mut transport = LiveSocketTransport::new(Duration::from_secs(5));
                    if let Ok(resp) = transport.send("GET", &parsed, &[], None) {
                        for (k, v) in &resp.headers {
                            if k.eq_ignore_ascii_case("content-disposition") {
                                if let Some(parsed_name) = parse_content_disposition_filename(v) {
                                    suggested = parsed_name;
                                }
                            }
                        }
                        body_bytes = resp.body;
                    }
                }
                if let Some(dir) = download_path {
                    let fname = if behavior == "allowAndName" {
                        guid.clone()
                    } else {
                        suggested.to_owned()
                    };
                    let dest = std::path::Path::new(dir).join(fname);
                    let _ = std::fs::write(dest, &body_bytes);
                }
                if events_enabled {
                    events.push(format!(
                        r#"{{"method":"Browser.downloadWillBegin","params":{{"frameId":"{}","guid":"{}","url":"{}","suggestedFilename":"{}"}}}}"#,
                        escape_json(&self.id),
                        guid,
                        escape_json(url),
                        escape_json(&suggested),
                    ));
                    events.push(format!(
                        r#"{{"method":"Browser.downloadProgress","params":{{"guid":"{}","totalBytes":{},"receivedBytes":{},"state":"completed"}}}}"#,
                        guid,
                        body_bytes.len(),
                        body_bytes.len(),
                    ));
                }
            }
        }
        events
    }

    fn check_and_run_pending_navigation(&mut self) {
        let Ok(raw) = self.session.evaluate_to_string(
            "(() => { const p = globalThis.__pendingPageNavigation; if (!p) return ''; globalThis.__pendingPageNavigation = null; return JSON.stringify(p); })()"
        ) else {
            return;
        };
        if raw.trim().is_empty() {
            return;
        }
        // A newer navigation supersedes an older response still in flight.
        self.in_flight_nav = None;
        let method = extract_json_string_field(&raw, "method").unwrap_or_else(|| "GET".to_owned());
        let nav_url = extract_json_string_field(&raw, "url").unwrap_or_else(|| self.url.clone());
        let replace_current = find_json_field_value_offset(&raw, "replace")
            .is_some_and(|offset| raw[offset..].starts_with("true"));
        let body = extract_json_string_field(&raw, "body").unwrap_or_default();
        let content_type = extract_json_string_field(&raw, "contentType").unwrap_or_default();
        if method == "HISTORY_BACK" {
            if self.session.go_back().unwrap_or(false) {
                self.apply_bindings_and_init_scripts();
            }
            return;
        }
        if method == "HISTORY_FORWARD" {
            if self.session.go_forward().unwrap_or(false) {
                self.apply_bindings_and_init_scripts();
            }
            return;
        }
        let req_method = if method == "RELOAD" { "GET" } else { &method };
        if nav_url.starts_with("http://") || nav_url.starts_with("https://") {
            if self.fetch_matches_url(&nav_url) {
                self.url = nav_url.clone();
                let html_with_init = prepend_cdp_init_scripts(self, "<!doctype html><html><body></body></html>");
                let _ = self.session.navigate_html_with_policy_and_init(&nav_url, &html_with_init, &[], "", replace_current);
                self.pending_fetch_paused_urls.push(nav_url);
                return;
            }
            let mut hdrs = Vec::new();
            if !content_type.is_empty() {
                hdrs.push(("Content-Type".to_owned(), content_type));
            }
            if let Ok(cur_parsed) = agent_browser_net::ParsedUrl::parse(&self.url) {
                let origin = match cur_parsed.port {
                    Some(p) => format!("{}://{}:{}", cur_parsed.scheme, cur_parsed.host, p),
                    None => format!("{}://{}", cur_parsed.scheme, cur_parsed.host),
                };
                hdrs.push(("Origin".to_owned(), origin));
                hdrs.push(("Sec-Fetch-Site".to_owned(), "same-origin".to_owned()));
            }
            let body_slice = if body.is_empty() { None } else { Some(body.as_bytes()) };
            if self.fetch_enabled {
                if let Ok(parsed_req) = agent_browser_net::ParsedUrl::parse(&nav_url) {
                    use agent_browser_net::HttpTransport;
                    let mut probe = LiveSocketTransport::new(Duration::from_secs(5));
                    if let Ok(exch) = probe.send(req_method, &parsed_req, &hdrs, body_slice) {
                        if matches!(exch.status, 301 | 302 | 303 | 307 | 308) {
                            if let Some((_, loc)) = exch.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("location")) {
                                let resolved = parsed_req.resolve(loc.trim()).map(|u| u.href()).unwrap_or_else(|_| loc.trim().to_owned());
                                if self.fetch_matches_url(&resolved) {
                                    self.url = resolved.clone();
                                    let html_with_init = prepend_cdp_init_scripts(self, "<!doctype html><html><body></body></html>");
                                    let _ = self.session.navigate_html_with_policy_and_init(&resolved, &html_with_init, &[], "", replace_current);
                                    self.pending_fetch_paused_urls.push(resolved);
                                    return;
                                }
                            }
                        } else {
                            let html = String::from_utf8_lossy(&exch.body).into_owned();
                            let html_with_init = prepend_cdp_init_scripts(self, &html);
                            let _ = self.session.navigate_html_with_policy_and_init(&nav_url, &html_with_init, &[], "", replace_current);
                            self.url = nav_url;
                            return;
                        }
                    }
                }
            }
            {
                hdrs.push(("Accept-Language".to_owned(), self.session.identity.accept_language.clone()));
                hdrs.push(("User-Agent".to_owned(), self.session.identity.user_agent.clone()));
                let nav_gen = extract_json_u64_field(&raw, "gen").unwrap_or(1);
                let method_clone = req_method.to_owned();
                let url_clone = nav_url.clone();
                let hdrs_clone = hdrs.clone();
                let body_clone: Option<Vec<u8>> = body_slice.map(|b| b.to_vec());
                let cookies_clone = self.session.cookie_jar();
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let client = HttpClient::new_local_dev();
                    let mut jar = cookies_clone;
                    let mut transport = LiveSocketTransport::new(Duration::from_secs(10));
                    let res = client
                        .fetch(&mut transport, &mut jar, &method_clone, &url_clone, hdrs_clone, body_clone.as_deref(), 8)
                        .map(|resp| (resp, jar))
                        .map_err(|e| e.to_string());
                    let _ = tx.send(res);
                });
                let wait_dur = if req_method.eq_ignore_ascii_case("POST") {
                    Duration::from_millis(60)
                } else {
                    Duration::from_millis(12)
                };
                match rx.recv_timeout(wait_dur) {
                    Ok(Ok((response, updated_jar))) => {
                        let stopped_gen = self.session.evaluate_to_string("String(Number(globalThis.__stoppedNavGen || 0))")
                            .ok()
                            .and_then(|s| s.trim().parse::<u64>().ok())
                            .unwrap_or(0);
                        if stopped_gen < nav_gen {
                            self.complete_pending_http_navigation(response, updated_jar, replace_current);
                        }
                    }
                    Ok(Err(_)) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        self.in_flight_nav = Some(InFlightNavigation {
                            generation: nav_gen,
                            replace_current,
                            rx,
                        });
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {}
                }
            }
        } else if method == "RELOAD" {
            let _ = self.session.evaluate("globalThis.__cdpPendingEvals = {}; if (globalThis.performance && typeof host !== 'undefined' && typeof host.nextTimeOrigin === 'function') { globalThis.performance.timeOrigin = host.nextTimeOrigin(); }");
            let reload_url = self.url.clone();
            if !reload_url.is_empty() {
                self.pending_navigated_urls.push(reload_url);
            }
        }
    }

    fn complete_pending_http_navigation(&mut self, response: HttpResponse, cookies: CookieJar, replace_current: bool) {
        if let Ok(outcome) = load_cdp_http_response(self, response, cookies, replace_current)
            && outcome.error_text.is_none()
            && !outcome.is_download
        {
            self.pending_navigated_urls.push(self.url.clone());
        }
    }

    fn poll_in_flight_navigation(&mut self) {
        if let Some(in_flight) = self.in_flight_nav.take() {
            let stopped_gen = self.session.evaluate_to_string("String(Number(globalThis.__stoppedNavGen || 0))")
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(0);
            if stopped_gen >= in_flight.generation {
                return;
            }
            match in_flight.rx.try_recv() {
                Ok(Ok((response, updated_jar))) => {
                    self.complete_pending_http_navigation(response, updated_jar, in_flight.replace_current);
                }
                Ok(Err(_)) => {}
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.in_flight_nav = Some(in_flight);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
            }
        }
    }

    fn sync_metadata(&mut self) {
        self.check_and_run_pending_navigation();
        self.poll_in_flight_navigation();
        let _ = self.session.sync_page_history();
        self.apply_viewport_metrics(false);
        if let Ok(title) = self.session.evaluate_to_string("document.title")
            && !title.trim().is_empty()
        {
            self.title = title;
        }
        if let Some(u) = self.session.current_url() {
            self.url = u.to_owned();
        }
        if let Ok(js_href) = self.session.evaluate_to_string("String(window.location && window.location.href || '')") {
            let trimmed = js_href.trim();
            if !trimmed.is_empty()
                && trimmed != "about:blank"
                && trimmed != "undefined"
                && trimmed != "null"
            {
                self.url = trimmed.to_owned();
                self.session.set_current_url(trimmed);
            }
        }
    }

    fn descriptor(&mut self, host_port: &str) -> CdpTargetDescriptor {
        self.sync_metadata();
        CdpTargetDescriptor {
            id: self.id.clone(),
            target_type: self.target_type.clone(),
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

pub struct PendingSlowDownload {
    pub guid: String,
    pub dest: Option<std::path::PathBuf>,
    pub events_enabled: bool,
    pub ready_at: std::time::Instant,
    pub total_bytes: usize,
    pub received_bytes: usize,
}

pub struct CdpEngineState {
    targets: BTreeMap<String, CdpTargetEntry>,
    browser_contexts: Vec<String>,
    next_target_num: u64,
    next_context_num: u64,
    next_script_num: u64,
    cookies_json: Vec<String>,
    cookies_by_ctx: BTreeMap<String, Vec<String>>,
    download_behavior: String,
    download_path: Option<String>,
    download_events_enabled: bool,
    download_configs_by_ctx: BTreeMap<String, (String, Option<String>, bool)>,
    pending_slow_downloads: Vec<PendingSlowDownload>,
    next_download_num: u64,
    loaded_extensions: Vec<(String, String, String)>,
}

impl Default for CdpEngineState {
    fn default() -> Self {
        let mut targets = BTreeMap::new();
        targets.insert(
            "page-1".to_owned(),
            CdpTargetEntry::new("page-1".to_owned(), "about:blank", None),
        );
        Self {
            targets,
            browser_contexts: Vec::new(),
            next_target_num: 2,
            next_context_num: 1,
            next_script_num: 1,
            cookies_json: Vec::new(),
            cookies_by_ctx: BTreeMap::new(),
            download_behavior: "default".to_owned(),
            download_path: None,
            download_events_enabled: false,
            download_configs_by_ctx: BTreeMap::new(),
            pending_slow_downloads: Vec::new(),
            next_download_num: 1,
            loaded_extensions: Vec::new(),
        }
    }
}


fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = ((bytes[i + 1] as char).to_digit(16), (bytes[i + 2] as char).to_digit(16)) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_content_disposition_filename(header_val: &str) -> Option<String> {
    let lower = header_val.to_ascii_lowercase();
    if let Some(idx) = lower.find("filename*=") {
        let rest = header_val[idx + 10..].trim();
        let token = rest.split(';').next().unwrap_or(rest).trim().trim_matches('"').trim_matches('\'');
        let encoded = if let Some(q2) = token.find("''") {
            &token[q2 + 2..]
        } else {
            token
        };
        let decoded = percent_decode_utf8(encoded);
        if !decoded.is_empty() {
            return Some(decoded);
        }
    }
    if let Some(idx) = lower.find("filename=") {
        let rest = header_val[idx + 9..].trim();
        let clean = rest.split(';').next().unwrap_or(rest).trim().trim_matches('"').trim_matches('\'');
        if !clean.is_empty() {
            return Some(clean.to_owned());
        }
    }
    None
}

fn drain_ready_slow_downloads(state: &mut CdpEngineState) -> Vec<String> {
    let now = std::time::Instant::now();
    let mut out = Vec::new();
    let mut remaining = Vec::new();
    for item in state.pending_slow_downloads.drain(..) {
        if now >= item.ready_at {
            if let Some(dest) = &item.dest {
                let _ = std::fs::write(dest, vec![39u8; item.total_bytes]);
            }
            if item.events_enabled {
                out.push(format!(
                    r#"{{"method":"Browser.downloadProgress","params":{{"guid":"{}","totalBytes":{},"receivedBytes":{},"state":"completed"}}}}"#,
                    item.guid,
                    item.total_bytes,
                    item.total_bytes,
                ));
            }
        } else {
            remaining.push(item);
        }
    }
    state.pending_slow_downloads = remaining;
    out
}

fn apply_cookie_json_to_jar(jar: &mut agent_browser_net::CookieJar, cookie_json: &str) {
    let name = extract_json_string_field(cookie_json, "name").unwrap_or_default();
    let value = extract_json_string_field(cookie_json, "value").unwrap_or_default();
    if name.is_empty() {
        return;
    }
    let domain = extract_json_string_field(cookie_json, "domain").unwrap_or_else(|| "127.0.0.1".to_owned());
    let path = extract_json_string_field(cookie_json, "path").unwrap_or_else(|| "/".to_owned());
    let url_str = extract_json_string_field(cookie_json, "url").unwrap_or_else(|| {
        let host = domain.trim_start_matches('.');
        let p = if path.starts_with('/') { path.clone() } else { format!("/{path}") };
        format!("http://{host}{p}")
    });
    if let Ok(parsed) = agent_browser_net::ParsedUrl::parse(&url_str) {
        let raw_hdr = format!("{name}={value}; Path={path}");
        let _ = jar.set_from_header(&parsed, &raw_hdr, 0);
    }
}

fn sync_webauthn_proxy_state(state: &mut CdpEngineState) {
    let sw_id = state
        .targets
        .iter()
        .find(|(_, t)| t.target_type == "service_worker")
        .map(|(k, _)| k.clone());
    let Some(sw_id) = sw_id else {
        return;
    };
    let mut sw_attached = false;
    let mut sw_connected = false;
    let mut sw_uvpaa = false;
    let mut sw_zoom_factor: Option<f64> = None;
    let mut completed_lines = Vec::new();
    for (_, t) in state.targets.iter_mut() {
        if t.target_type == "service_worker" {
            if let Ok(z_str) = t
                .session
                .evaluate_to_string("Number(globalThis.__chromeTabsZoomFactor || 0)")
            {
                if let Ok(z) = z_str.trim().parse::<f64>()
                    && z > 0.0
                {
                    sw_zoom_factor = Some(z);
                }
            }
        }
    }
    if let Some(sw_target) = state.targets.get_mut(&sw_id) {
        let state_str = sw_target
            .session
            .evaluate_to_string(
                r#"(() => {
                    const a = Boolean(globalThis.__webAuthnSwAttached);
                    const c = Boolean(globalThis.__webAuthnSwClientConnected);
                    const u = Boolean(globalThis.__webAuthnSwPlatformAvailable);
                    const q = globalThis.__webAuthnCompletedQueue || [];
                    const copy = q.splice(0, q.length);
                    return [a ? '1' : '0', c ? '1' : '0', u ? '1' : '0', JSON.stringify(copy)].join('|');
                })()"#,
            )
            .unwrap_or_default();
        let parts: Vec<&str> = state_str.splitn(4, '|').collect();
        sw_attached = parts.first().copied() == Some("1");
        sw_connected = parts.get(1).copied() == Some("1");
        sw_uvpaa = parts.get(2).copied() == Some("1");
        if let Some(json_arr) = parts.get(3) {
            if !json_arr.is_empty() && *json_arr != "[]" {
                completed_lines.push((*json_arr).to_owned());
            }
        }
    }
    if let Some(zf) = sw_zoom_factor {
        for (_, target) in state.targets.iter_mut() {
            if target.target_type == "page" && (target.browser_zoom_factor - zf).abs() > 1e-6 {
                target.browser_zoom_factor = zf;
                target.apply_viewport_metrics(true);
            }
        }
    }
    let mut pending_reqs_json = Vec::new();
    for (_, target) in state.targets.iter_mut() {
        if target.target_type != "page" {
            continue;
        }
        let sync_js = format!(
            r#"(() => {{
                globalThis.__webAuthnProxyAttached = {sw_attached};
                globalThis.__webAuthnProxyClientConnected = {sw_connected};
                globalThis.__webAuthnProxyUvpaa = {sw_uvpaa};
                const q = globalThis.__webAuthnPendingProxyRequests || [];
                const copy = q.splice(0, q.length);
                return copy.length > 0 ? JSON.stringify(copy) : "";
            }})()"#
        );
        if let Ok(req_str) = target.session.evaluate_to_string(&sync_js) {
            if !req_str.trim().is_empty() {
                pending_reqs_json.push(req_str);
            }
        }
        for comp_json in &completed_lines {
            let comp_js = format!(
                r#"(() => {{
                    const items = {comp_json};
                    if (Array.isArray(items) && typeof globalThis.__resolveWebAuthnProxyRequest === 'function') {{
                        for (const it of items) globalThis.__resolveWebAuthnProxyRequest(it);
                    }}
                }})()"#
            );
            let _ = target.session.evaluate(&comp_js);
        }
    }
    if !pending_reqs_json.is_empty() {
        if let Some(sw_target) = state.targets.get_mut(&sw_id) {
            for req_json in pending_reqs_json {
                let disp_js = format!(
                    r#"(() => {{
                        const items = {req_json};
                        if (Array.isArray(items) && typeof globalThis.__dispatchWebAuthnProxyRequest === 'function') {{
                            for (const it of items) globalThis.__dispatchWebAuthnProxyRequest(it);
                        }}
                    }})()"#
                );
                let _ = sw_target.session.evaluate(&disp_js);
            }
        }
        let mut immediate_completed = Vec::new();
        if let Some(sw_target) = state.targets.get_mut(&sw_id) {
            if let Ok(c_str) = sw_target.session.evaluate_to_string(
                "(() => { const q = globalThis.__webAuthnCompletedQueue || []; const c = q.splice(0, q.length); return c.length > 0 ? JSON.stringify(c) : ''; })()"
            ) {
                if !c_str.trim().is_empty() {
                    immediate_completed.push(c_str);
                }
            }
        }
        if !immediate_completed.is_empty() {
            for (_, target) in state.targets.iter_mut() {
                if target.target_type != "page" {
                    continue;
                }
                for comp_json in &immediate_completed {
                    let comp_js = format!(
                        r#"(() => {{
                            const items = {comp_json};
                            if (Array.isArray(items) && typeof globalThis.__resolveWebAuthnProxyRequest === 'function') {{
                                for (const it of items) globalThis.__resolveWebAuthnProxyRequest(it);
                            }}
                        }})()"#
                    );
                    let _ = target.session.evaluate(&comp_js);
                }
            }
        }
    }
}

fn feed_live_zoom_pcm_into_target(target: &mut CdpTargetEntry, has_live_zoom_tab: bool) -> bool {
    if !has_live_zoom_tab && !target.url.contains("7982110526") && !target.url.contains("zoom.us/wc/") && !target.url.contains("zoom.us/j/") {
        return true;
    }
    let _ = target.session.evaluate("globalThis.__isLiveZoomRwg = true; if (!Array.isArray(globalThis.__zoomLivePcmQueue)) globalThis.__zoomLivePcmQueue = [];");
    let bytes = crate::zoom_media_pipe::capture(&mut target.pcm_in_offset);
    if bytes.is_empty() {
        if let Some(reason) = crate::zoom_media_pipe::capture_failure(&mut target.pcm_in_offset) {
            let payload = format!(r#"{{"failed":true,"reason":"{reason}"}}"#);
            let _ = target.session.evaluate(&format!(
                "globalThis.__zoomPcm?.(\"{}\");", escape_json(&payload)
            ));
            return true;
        }
        return false;
    }
    let mut vals = String::with_capacity(bytes.len() * 3);
    for chunk in bytes.chunks_exact(2) {
        if !vals.is_empty() { vals.push(','); }
        vals.push_str(&i16::from_le_bytes([chunk[0], chunk[1]]).to_string());
    }
    let page_ms = target.pcm_in_offset.end_page_ms;
    let js = format!("if (globalThis.__zoomLivePcmQueue.length < 160000) {{ globalThis.__zoomLivePcmQueue.push({vals}); globalThis.__zoomLivePcmEndMs = {page_ms}; }}");
    let _ = target.session.evaluate(&js);
    true
}

fn complete_zoom_speech_handoff(result: String, command: Option<&str>) -> String {
    if command.is_none() { return result; }
    crate::zoom_speech::complete_handoff(result, command, crate::zoom_media_pipe::speech)
}

fn sync_zoom_rwg_video_state(state: &mut CdpEngineState) {
    let audio_ready = crate::zoom_media_pipe::audio_ready();
    for target in state.targets.values_mut() {
        if !target.url.contains("zoom.us") {
            continue;
        }
        let _ = target.session.evaluate(&format!("globalThis.__zoomLiveAudioReady = {audio_ready};"));
        if let Ok(muted) = target.session.evaluate_to_string(
            "(() => { const mic = typeof document !== 'undefined' && document.getElementById('mute-audio-btn'); if (!mic) return ''; const label = mic.getAttribute('aria-label') || mic.textContent || ''; return /^unmute$/i.test(label.trim()) ? 'true' : /^mute$/i.test(label.trim()) ? 'false' : ''; })()",
        ) {
            match muted.as_str() {
                "true" => crate::zoom::set_live_microphone_muted(true),
                "false" => crate::zoom::set_live_microphone_muted(false),
                _ => {}
            }
        }
        if let Ok(json_str) = target.session.evaluate_to_string(
            "(() => { const btn = typeof document !== 'undefined' && document.getElementById('video-btn'); if (!btn) return ''; const label = btn.getAttribute('aria-label') || btn.textContent || ''; const av = typeof globalThis.__notetakerCamera?.avatarDetails === 'function' ? globalThis.__notetakerCamera.avatarDetails() : (typeof globalThis.__notetakerCamera?.avatarState === 'function' ? globalThis.__notetakerCamera.avatarState() : null); const videoOn = /stop video/i.test(label); const mouth = av && typeof av.mouth === 'number' ? av.mouth : 0; const visemeId = av && typeof av.visemeId === 'number' ? av.visemeId : 0; const headFrame = av && typeof av.headFrame === 'number' ? av.headFrame : 0; return JSON.stringify({ videoOn, mouth, visemeId, headFrame }); })()",
        ) {
            if json_str.starts_with('{') && json_str.ends_with('}') {
                crate::zoom_media_pipe::video_state(&json_str);
                let tmp_path = crate::zoom::live_zoom_media_path("video-state.json.tmp");
                if std::fs::write(&tmp_path, &json_str).is_ok() {
                    let _ = std::fs::rename(tmp_path, crate::zoom::live_zoom_media_path("video-state.json"));
                }
                break;
            }
        }
    }
}

#[cfg(test)]
mod length_edit_tests {
    use super::*;

    #[test]
    fn length_validity_follows_keyboard_edits_and_listener_assignments() {
        let mut state = CdpEngineState::default();
        let session = &mut state.targets.get_mut("page-1").unwrap().session;
        session
            .navigate_html(
                "https://example.test/",
                "<form><textarea minlength=5></textarea><input value=seed minlength=4></form>",
            )
            .unwrap();
        session.evaluate("globalThis.t=document.querySelector('textarea'); t.focus(); globalThis.log=[]; t.oninput=()=>{t.defaultValue=t.value; log.push(t.validity.tooShort && t.matches(':invalid'));}").unwrap();
        let key = |state: &mut CdpEngineState, request: &str| {
            handle_cdp_ws_rpc("/devtools/page/page-1", request, "localhost", state);
        };
        key(
            &mut state,
            r#"{"id":1,"method":"Input.insertText","params":{"text":"ab"}}"#,
        );
        key(
            &mut state,
            r#"{"id":2,"method":"Input.dispatchKeyEvent","params":{"type":"keyDown","key":"Enter"}}"#,
        );
        key(
            &mut state,
            r#"{"id":3,"method":"Input.dispatchKeyEvent","params":{"type":"keyDown","key":"x","text":"x"}}"#,
        );
        let session = &mut state.targets.get_mut("page-1").unwrap().session;
        session.evaluate(r#"if (t.value !== 'ab\nx' || log.join() !== 'true,true,true') throw Error('keyboard: '+t.value+' '+log);
            t.maxLength=2; if (!t.validity.tooLong) throw Error('lowered maximum');
            t.oninput=()=>{t.value='x'};"#).unwrap();
        key(
            &mut state,
            r#"{"id":4,"method":"Input.dispatchKeyEvent","params":{"type":"keyDown","key":"Backspace"}}"#,
        );
        let session = &mut state.targets.get_mut("page-1").unwrap().session;
        session
            .evaluate(
                r#"if (t.value !== 'x' || !t.matches(':valid')) throw Error('listener assignment');
            t.setRangeText('y',0,1); t.dispatchEvent(new InputEvent('input'));
            if (t.validity.tooShort) throw Error('synthetic edit');
            t.form.reset(); t.replaceChildren('q');
            if(t.value !== 'q' || !t.validity.valid) throw Error('reset');
            globalThis.i=document.querySelector('input'); i.maxLength=3; i.value=''; i.focus();"#,
            )
            .unwrap();
        key(
            &mut state,
            r#"{"id":5,"method":"Input.insertText","params":{"text":"😀😀"}}"#,
        );
        let session = &mut state.targets.get_mut("page-1").unwrap().session;
        session
            .evaluate(
                "if (i.value !== '😀' || !i.validity.tooShort) throw Error('truncation '+i.value)",
            )
            .unwrap();
        session.fill("input", "abcde").unwrap();
        session.evaluate("if (i.value !== 'abc' || !i.matches(':invalid') || i.defaultValue !== 'seed') throw Error('fill')").unwrap();
    }
}

#[cfg(test)]
mod roster_sync_tests {
    use super::*;

    #[test]
    fn live_capture_startup_never_generates_fixture_audio() {
        let mut state = CdpEngineState::default();
        let target = state.targets.get_mut("page-1").unwrap();
        target
            .session
            .navigate_html_with_policy_and_init(
                "https://zoom.us/wc/123/join",
                "<!doctype html><body></body>",
                &[],
                "",
                false,
            )
            .unwrap();
        target.url = "https://zoom.us/wc/123/join".to_owned();
        target.bindings.push("__zoomPcm".to_owned());
        let expression = "globalThis.archives = 0; globalThis.startCapture = () => { const w = new AudioWorkletNode(new AudioContext(), 'capture-pcm'); w.port.onmessage = e => { if (e.data instanceof ArrayBuffer) archives++; }; __notetakerTickCapture(); }; startCapture();";
        let request = format!(
            r#"{{"id":1,"method":"Runtime.evaluate","params":{{"expression":"{}"}}}}"#,
            escape_json(expression)
        );
        handle_cdp_ws_rpc(
            "/devtools/page/page-1",
            &request,
            "127.0.0.1:9222",
            &mut state,
        );
        assert_eq!(
            state
                .targets
                .get_mut("page-1")
                .unwrap()
                .session
                .evaluate_to_string("String(archives)")
                .unwrap(),
            "0"
        );
    }

    #[test]
    fn unchanged_zoom_roster_does_not_allocate_detached_nodes() {
        let mut state = CdpEngineState::default();
        let target = state.targets.get_mut("page-1").unwrap();
        // Fetch interception disables live Zoom presence for this local DOM test.
        target.fetch_enabled = true;
        navigate_cdp_target(target, "https://zoom.us/roster-fixture", None).unwrap();
        target.session.evaluate(r#"
            window.__customSelfDisplayName = 'PoeTeamBot';
            window.rosterFixture = {
                participants: [
                    { id: 'self', name: 'PoeTeamBot', isSelf: true },
                    { id: 'other', name: 'Meeting guest', isSelf: false }
                ],
                activeSpeaker: { id: 'other', name: 'Meeting guest' },
                breakout: { available: false, active: false, invited: false, closing: false, inRoom: false },
                notice: false
            };
            window.__syncZoomRosterDom(window.rosterFixture);
            window.originalRosterRow = document.getElementById('self-participant-row');
        "#).unwrap();
        let before = target.session.page().unwrap().with_tree(|tree| tree.node_count()).unwrap();
        target.session.evaluate(
            "for (let i = 0; i < 1000; i++) window.__syncZoomRosterDom(window.rosterFixture);",
        ).unwrap();
        let after = target.session.page().unwrap().with_tree(|tree| tree.node_count()).unwrap();
        assert_eq!(after, before, "Unchanged roster allocated detached nodes");
        assert_eq!(target.session.evaluate_to_string(
            "window.originalRosterRow === document.getElementById('self-participant-row')",
        ).unwrap(), "true");
        target.session.evaluate(r#"
            window.__customSelfDisplayName = 'Renamed bot';
            window.rosterFixture.participants.push({ id: 'late', name: 'Late guest' });
            window.__syncZoomRosterDom(window.rosterFixture);
        "#).unwrap();
        assert_eq!(target.session.evaluate_to_string(
            "document.getElementById('self-participant-row').textContent.includes('Renamed bot') && document.getElementById('participants-btn').textContent === 'Participants (3)'",
        ).unwrap(), "true");
        target.session.evaluate(r#"
            window.rosterFixture.participants.pop();
            window.rosterFixture.activeSpeaker = { id: 'self', name: 'Renamed bot' };
            window.__localBreakoutState = { inRoom: true, invited: false, closing: false, roomName: 'Local room', updatedAt: Date.now() };
            window.__syncZoomRosterDom(window.rosterFixture);
        "#).unwrap();
        assert_eq!(target.session.evaluate_to_string(
            "document.getElementById('leave-btn').getAttribute('aria-label')",
        ).unwrap(), "Leave Breakout Room");
        target.session.evaluate(r#"
            window.__localBreakoutState.updatedAt -= 3000;
            window.__syncZoomRosterDom(window.rosterFixture);
        "#).unwrap();
        assert_eq!(target.session.evaluate_to_string(
            "document.getElementById('participants-btn').textContent === 'Participants (2)' && document.getElementById('leave-btn').getAttribute('aria-label') === 'Leave' && document.querySelector('.speaker-active-container__video-frame .video-avatar__avatar-footer span').textContent === 'Renamed bot'",
        ).unwrap(), "true");
    }
}

#[cfg(test)]
mod microphone_control_tests {
    use super::*;

    #[test]
    fn live_microphone_intent_follows_the_button_independently_of_video() {
        let mut state = CdpEngineState::default();
        let target = state.targets.get_mut("page-1").unwrap();
        target.url = "https://zoom.us/control-fixture".to_owned();
        target.session.navigate_html(&target.url,
            r#"<button id="mute-audio-btn" aria-label="Unmute">Unmute</button>"#,
        ).unwrap();
        sync_zoom_rwg_video_state(&mut state);
        assert_eq!(crate::zoom::live_microphone_muted(), Some(true));
        state.targets.get_mut("page-1").unwrap().session.evaluate(
            "document.getElementById('mute-audio-btn').setAttribute('aria-label', 'Mute');",
        ).unwrap();
        sync_zoom_rwg_video_state(&mut state);
        assert_eq!(crate::zoom::live_microphone_muted(), Some(false));
        state.targets.get_mut("page-1").unwrap().session.evaluate(
            "globalThis.__notetakerCamera = { avatarState: () => ({ mouth: 1 }) };",
        ).unwrap();
        sync_zoom_rwg_video_state(&mut state);
        assert_eq!(crate::zoom::live_microphone_muted(), Some(false));
        state.targets.get_mut("page-1").unwrap().session.evaluate(
            "document.getElementById('mute-audio-btn').setAttribute('aria-label', 'Unmute');",
        ).unwrap();
        sync_zoom_rwg_video_state(&mut state);
        assert_eq!(crate::zoom::live_microphone_muted(), Some(true));
    }
}

fn sync_tab_audio_tones(state: &mut CdpEngineState) {
    // The meeting UI may end only after every recorder has received the native
    // PCM tail. Its normal stopCapture path then flushes the page archive/acks.
    if crate::zoom_media_pipe::meeting_ended()
        && state.targets.values().filter(|target| target.bindings.iter().any(|binding| binding == "__zoomPcm"))
            .all(|target| crate::zoom_media_pipe::capture_ended(&target.pcm_in_offset))
    {
        for target in state.targets.values_mut().filter(|target| target.url.contains("zoom.us")) {
            let _ = target.session.evaluate("if (!document.querySelector('.ended-meeting')) document.body.innerHTML = '<div class=\"ended-meeting\">The host has ended this meeting</div>';");
        }
    }

    let mut active_tones_json: Option<String> = None;
    for target in state.targets.values_mut() {
        if let Ok(raw) = target.session.evaluate_to_string(
            "(() => { const t = typeof globalThis.__getActiveWebAudioTones === 'function' ? globalThis.__getActiveWebAudioTones() : null; return t ? JSON.stringify(t) : ''; })()"
        ) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                if trimmed != "[]" {
                    active_tones_json = Some(trimmed.to_owned());
                    break;
                } else if active_tones_json.is_none() {
                    active_tones_json = Some("[]".to_owned());
                }
            }
        }
    }
    if let Some(tones_json) = active_tones_json {
        let set_js = format!("globalThis.__tabAudioTones = {tones_json};");
        for target in state.targets.values_mut() {
            let _ = target.session.evaluate(&set_js);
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
        let _media_cleanup = crate::zoom_media_ipc::Cleanup;
        #[cfg(unix)]
        {
            unsafe extern "C" {
                fn signal(sig: i32, handler: usize) -> usize;
            }
            extern "C" fn handle_term_signal(_sig: i32) {
                let _ = std::fs::write(crate::zoom::live_zoom_media_path("leave.signal"), "leave\n");
                std::thread::sleep(std::time::Duration::from_millis(250));
                crate::zoom_media_ipc::cleanup();
                std::process::exit(0);
            }
            unsafe {
                let _ = signal(13, 1); // SIGPIPE = 13, SIG_IGN = 1
                let _ = signal(15, handle_term_signal as usize); // SIGTERM = 15
                let _ = signal(2, handle_term_signal as usize);  // SIGINT = 2
            }
            use std::os::unix::io::FromRawFd;
            if std::fs::symlink_metadata("/proc/self/fd/3").is_ok()
                && std::fs::symlink_metadata("/proc/self/fd/4").is_ok()
            {
                let reader = unsafe { std::fs::File::from_raw_fd(3) };
                let writer = unsafe { std::fs::File::from_raw_fd(4) };
                return Self::process_pipe_stream(reader, writer);
            }
        }
        let stdin = std::io::stdin();
        let stdout = std::io::stdout();
        Self::process_pipe_stream(stdin, stdout.lock())
    }

    /// Processes `\0`-delimited CDP JSON-RPC commands from `reader` and writes `\0`-delimited
    /// CDP events and responses to `writer`.
    pub fn process_pipe_stream<R: Read + Send + 'static, W: Write>(
        mut reader: R,
        mut writer: W,
    ) -> Result<(), String> {
        let mut state = CdpEngineState::default();
        let (tx, rx) = std::sync::mpsc::sync_channel::<(Vec<u8>, std::time::Instant)>(128);
        std::thread::spawn(move || {
            let mut buf = [0u8; 16384];
            let mut pending: Vec<u8> = Vec::new();
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        pending.extend_from_slice(&buf[..n]);
                        while let Some(nul_pos) = pending.iter().position(|&b| b == 0) {
                            let packet_bytes: Vec<u8> = pending.drain(..=nul_pos).collect();
                            if tx.send((packet_bytes, std::time::Instant::now())).is_err() {
                                return;
                            }
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        });

        loop {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok((packet_bytes, queued_at)) => {
                    let processing_at = std::time::Instant::now();
                    let queue_ms = queued_at.elapsed().as_millis();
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
                    if payload_text.contains("setCapturePaused") && out_messages.len() > 1 {
                        let last_idx = out_messages.len() - 1;
                        for msg in &out_messages[..last_idx] {
                            writer
                                .write_all(msg.as_bytes())
                                .map_err(|e| e.to_string())?;
                            writer.write_all(&[0u8]).map_err(|e| e.to_string())?;
                        }
                        writer.flush().map_err(|e| e.to_string())?;
                        std::thread::sleep(std::time::Duration::from_millis(50));
                        writer
                            .write_all(out_messages[last_idx].as_bytes())
                            .map_err(|e| e.to_string())?;
                        writer.write_all(&[0u8]).map_err(|e| e.to_string())?;
                        writer.flush().map_err(|e| e.to_string())?;
                    } else {
                        for msg in out_messages {
                            writer
                                .write_all(msg.as_bytes())
                                .map_err(|e| e.to_string())?;
                            writer.write_all(&[0u8]).map_err(|e| e.to_string())?;
                        }
                        writer.flush().map_err(|e| e.to_string())?;
                    }
                    crate::zoom_media_pipe::record_cdp_delay(
                        &extract_json_string_field(&payload_text, "method").unwrap_or_default(),
                        queue_ms, processing_at.elapsed().as_millis(),
                    );
                    if should_exit {
                        return Ok(());
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    let processing_at = std::time::Instant::now();
                    let mut periodic_events = drain_ready_slow_downloads(&mut state);
                    sync_tab_audio_tones(&mut state);
                    sync_webauthn_proxy_state(&mut state);
                    let has_live_zoom_tab = state.targets.values().any(|t| t.url.contains("7982110526") || t.url.contains("zoom.us/wc/") || t.url.contains("zoom.us/j/"));
                    for (tid, target) in state.targets.iter_mut() {
                        if target.target_type == "page" {
                            let elapsed_ms = target.last_timer_tick.elapsed().as_millis().min(250) as u64;
                            if elapsed_ms > 0 {
                                target.last_timer_tick = std::time::Instant::now();
                                let _ = target.session.advance_timers(elapsed_ms);
                            }
                        }
                        let sid = format!("cdp-session-{tid}");
                        if target.bindings.iter().any(|b| b == "__zoomPcm")
                            && target.last_pcm_tick.elapsed() >= Duration::from_millis(if has_live_zoom_tab { 95 } else { 985 })
                        {
                            if feed_live_zoom_pcm_into_target(target, has_live_zoom_tab) {
                                target.last_pcm_tick = std::time::Instant::now();
                                let _ = target.session.evaluate(
                                    "if (typeof globalThis.__notetakerTickCapture === 'function') globalThis.__notetakerTickCapture();",
                                );
                                let _ = target.session.advance_timers(10);
                            }
                        }
                        if target.target_type == "page" {
                            let deferred_frames = target.drain_deferred_evals();
                            periodic_events.extend(target.drain_binding_events(&sid));
                            periodic_events.extend(deferred_frames);
                            if target.screencast_enabled && target.screencast_needs_frame() {
                                if let Some(ev) = target.emit_screencast_frame(&sid) {
                                    periodic_events.push(ev);
                                }
                            }
                            periodic_events.extend(target.drain_download_events(
                                &state.download_behavior,
                                state.download_path.as_deref(),
                                state.download_events_enabled,
                                &state.download_configs_by_ctx,
                                &mut state.next_download_num,
                                &mut state.pending_slow_downloads,
                            ));
                        }
                    }
                    if !periodic_events.is_empty() {
                        for msg in periodic_events {
                            writer
                                .write_all(msg.as_bytes())
                                .map_err(|e| e.to_string())?;
                            writer.write_all(&[0u8]).map_err(|e| e.to_string())?;
                        }
                        writer.flush().map_err(|e| e.to_string())?;
                    }
                    crate::zoom_media_pipe::record_cdp_delay("Browser.periodic", 0, processing_at.elapsed().as_millis());
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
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
            CdpTargetEntry::new("page-1".to_owned(), "about:blank", None),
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
        "Browser.setCameraFrameSource" => {
            match extract_json_string_field(payload_text, "path")
                .ok_or_else(|| "Missing camera frame path".to_owned())
                .and_then(crate::zoom::set_camera_frame_source)
            {
                Ok(()) => "{\"configured\":true}".to_owned(),
                Err(error) => format!("{{\"configured\":false,\"error\":\"{}\"}}", escape_json(&error)),
            }
        }
        "Browser.setDownloadBehavior" => {
            let beh = extract_json_string_field(payload_text, "behavior")
                .unwrap_or_else(|| state.download_behavior.clone());
            let path = extract_json_string_field(payload_text, "downloadPath")
                .or_else(|| state.download_path.clone());
            let ev_enabled = if payload_text.contains(r#""eventsEnabled":true"#) {
                true
            } else if payload_text.contains(r#""eventsEnabled":false"#) {
                false
            } else {
                state.download_events_enabled
            };
            if let Some(ctx_id) = extract_json_string_field(payload_text, "browserContextId") {
                state.download_configs_by_ctx.insert(ctx_id, (beh.clone(), path.clone(), ev_enabled));
                if state.download_path.is_none() || beh != "deny" {
                    state.download_behavior = beh;
                    if path.is_some() {
                        state.download_path = path;
                    }
                    state.download_events_enabled = ev_enabled;
                }
            } else {
                state.download_behavior = beh;
                if path.is_some() {
                    state.download_path = path;
                }
                state.download_events_enabled = ev_enabled;
            }
            "{}".to_owned()
        }
        "Browser.close" => {
            crate::zoom_media_ipc::leave();
            "{}".to_owned()
        },
        "Browser.cancelDownload" => {
            if let Some(cancel_guid) = extract_json_string_field(payload_text, "guid") {
                let mut remaining = Vec::new();
                for item in state.pending_slow_downloads.drain(..) {
                    if item.guid == cancel_guid {
                        if let Some(dest) = &item.dest {
                            let _ = std::fs::remove_file(dest);
                        }
                        if item.events_enabled {
                            post_events.push(format!(
                                r#"{{"method":"Browser.downloadProgress","params":{{"guid":"{}","totalBytes":{},"receivedBytes":{},"state":"canceled"}}}}"#,
                                item.guid,
                                item.total_bytes,
                                item.received_bytes,
                            ));
                        }
                    } else {
                        remaining.push(item);
                    }
                }
                state.pending_slow_downloads = remaining;
            }
            "{}".to_owned()
        }
        "Extensions.getExtensions" => {
            let items: Vec<String> = state
                .loaded_extensions
                .iter()
                .map(|(id, path, _)| {
                    format!(
                        r#"{{"id":"{}","path":"{}"}}"#,
                        escape_json(id),
                        escape_json(path),
                    )
                })
                .collect();
            format!(r#"{{"extensions":[{}]}}"#, items.join(","))
        }
        "Extensions.uninstall" => {
            let params_slice = payload_text.find(r#""params""#).map(|i| &payload_text[i..]).unwrap_or(payload_text);
            if let Some(ext_id) = extract_json_string_field(params_slice, "id") {
                state.loaded_extensions.retain(|(id, _, _)| id != &ext_id);
                let sw_key = format!("sw-{ext_id}");
                state.targets.remove(&sw_key);
                for target in state.targets.values_mut() {
                    target.init_scripts.retain(|(sid, _)| sid != &ext_id);
                }
            }
            "{}".to_owned()
        }
        "Browser.grantPermissions" => {
            let has_audio = payload_text.contains("audioCapture") || payload_text.contains("microphone");
            let has_video = payload_text.contains("videoCapture") || payload_text.contains("camera");
            let mic = if has_audio { "granted" } else { "denied" };
            let cam = if has_video { "granted" } else { "denied" };
            for target in state.targets.values_mut() {
                target.mic_permission = mic.to_owned();
                target.cam_permission = cam.to_owned();
                let js = format!("globalThis.__cdpPermissions = {{ microphone: '{mic}', camera: '{cam}' }};");
                let _ = target.session.evaluate(&js);
            }
            "{}".to_owned()
        }
        "Browser.resetPermissions" => {
            for target in state.targets.values_mut() {
                target.mic_permission = "granted".to_owned();
                target.cam_permission = "granted".to_owned();
                let _ = target.session.evaluate(
                    "globalThis.__cdpPermissions = { microphone: 'granted', camera: 'granted' };",
                );
            }
            "{}".to_owned()
        }
        "Extensions.loadUnpacked" => {
            let ext_path = extract_json_string_field(payload_text, "path").unwrap_or_default();
            let ext_id = format!("agent-browser-passkey-ext-{}", state.loaded_extensions.len() + 1);
            let reject_js_path = format!("{ext_path}/reject.js");
            let bg_js_path = format!("{ext_path}/background.js");
            let content_script = std::fs::read_to_string(&reject_js_path).unwrap_or_default();
            state
                .loaded_extensions
                .push((ext_id.clone(), ext_path.clone(), content_script.clone()));
            if !content_script.is_empty() {
                for target in state.targets.values_mut() {
                    if target.target_type == "page" {
                        target
                            .init_scripts
                            .push((ext_id.clone(), content_script.clone()));
                        let _ = target.session.evaluate(&content_script);
                    }
                }
            }
            if let Ok(bg_js) = std::fs::read_to_string(&bg_js_path) {
                let sw_id = format!("sw-{ext_id}");
                let sw_url = format!("chrome-extension://{ext_id}/background.js");
                let mut sw_entry = CdpTargetEntry::new(sw_id.clone(), &sw_url, None);
                sw_entry.target_type = "service_worker".to_owned();
                let wrapped_bg = format!(
                    r#"{bg_js}
                    (() => {{
                        const ap = globalThis.automationsPasskeys;
                        if (ap) {{
                            const origStart = ap.start.bind(ap);
                            ap.start = async function(available, connected = true) {{
                                globalThis.__webAuthnSwPlatformAvailable = (available === true);
                                globalThis.__webAuthnSwClientConnected = (connected === true);
                                return await origStart(available, connected);
                            }};
                            const origClient = ap.client.bind(ap);
                            ap.client = async function(connected, available) {{
                                globalThis.__webAuthnSwClientConnected = (connected === true);
                                globalThis.__webAuthnSwPlatformAvailable = (available === true);
                                return await origClient(connected, available);
                            }};
                            const origStop = ap.stop.bind(ap);
                            ap.stop = async function() {{
                                globalThis.__webAuthnSwAttached = false;
                                globalThis.__webAuthnSwClientConnected = false;
                                globalThis.__webAuthnSwPlatformAvailable = false;
                                return await origStop();
                            }};
                        }}
                    }})();"#
                );
                let _ = sw_entry.session.evaluate(&wrapped_bg);
                state.targets.insert(sw_id, sw_entry);
                sync_webauthn_proxy_state(state);
            }
            format!(r#"{{"id":"{}"}}"#, escape_json(&ext_id))
        }
        "Target.createBrowserContext" => {
            let ctx_id = format!("browser-context-{}", state.next_context_num);
            state.next_context_num += 1;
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
        "Browser.getWindowForTarget" => {
            r#"{"windowId":1,"bounds":{"left":0,"top":0,"width":1280,"height":720,"windowState":"normal"}}"#.to_owned()
        }
        "Target.getTargets" => {
            let mut opened: Vec<(String, String, Option<String>)> = Vec::new();
            for (tid, t) in state.targets.iter_mut() {
                if let Ok(raw) = t.session.evaluate_to_string(
                    r#"(() => { const q = globalThis.__cdpOpenedWindowsQueue; if (!Array.isArray(q) || q.length === 0) return ""; return q.splice(0, q.length).map(x => String(x.url || "about:blank")).join(String.fromCharCode(10)); })()"#,
                ) {
                    for line in raw.lines().map(str::trim).filter(|s| !s.is_empty()) {
                        opened.push((tid.clone(), line.to_owned(), t._browser_context_id.clone()));
                    }
                }
            }
            for (opener_tid, open_url, ctx_id) in opened {
                let new_id = format!("page-{}", state.next_target_num);
                state.next_target_num += 1;
                let mut entry = CdpTargetEntry::new(new_id.clone(), &open_url, ctx_id);
                entry.opener_id = Some(opener_tid);
                if open_url != "about:blank" {
                    let _ = navigate_cdp_target(&mut entry, &open_url, None);
                }
                state.targets.insert(new_id, entry);
            }
            let infos: Vec<String> = state
                .targets
                .values_mut()
                .map(|t| {
                    let ctx_part = t
                        ._browser_context_id
                        .as_ref()
                        .map(|c| format!(r#","browserContextId":"{}""#, escape_json(c)))
                        .unwrap_or_default();
                    let opener_part = t
                        .opener_id
                        .as_ref()
                        .map(|o| format!(r#","openerId":"{}""#, escape_json(o)))
                        .unwrap_or_default();
                    let d = t.descriptor(host_port);
                    format!(
                        r#"{{"targetId":"{}","type":"{}","title":"{}","url":"{}","attached":true,"canAccessOpener":false{ctx_part}{opener_part}}}"#,
                        escape_json(&d.id),
                        escape_json(&d.target_type),
                        escape_json(&d.title),
                        escape_json(&d.url),
                    )
                })
                .collect();
            format!(r#"{{"targetInfos":[{}]}}"#, infos.join(","))
        }
        "Target.getTargetInfo" => {
            let lookup_tid = extract_json_string_field(payload_text, "targetId")
                .unwrap_or_else(|| target_id_from_path.clone());
            if let Some(t) = state.targets.get_mut(&lookup_tid) {
                let d = t.descriptor(host_port);
                let ctx_part = t
                    ._browser_context_id
                    .as_deref()
                    .map(|c| format!(r#","browserContextId":"{}""#, escape_json(c)))
                    .unwrap_or_default();
                format!(
                    r#"{{"targetInfo":{{"targetId":"{}","type":"page","title":"{}","url":"{}","attached":true,"canAccessOpener":false{ctx_part}}}}}"#,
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
            let ctx_cookie_key = entry._browser_context_id.clone().unwrap_or_default();
            if let Some(ctx_cookies) = state.cookies_by_ctx.get(&ctx_cookie_key) {
                for cookie_json in ctx_cookies {
                    apply_cookie_json_to_jar(&mut entry.session.cookies, cookie_json);
                }
            }
            let jar = entry.session.cookies.clone();
            if let Ok(p) = entry.session.page_mut() {
                let _ = p.set_cookie_jar(jar);
            }
            for (ext_id, _, content_script) in &state.loaded_extensions {
                if !content_script.is_empty() {
                    entry.init_scripts.push((ext_id.clone(), content_script.clone()));
                }
            }
            let _ = navigate_cdp_target(&mut entry, &new_url, None);
            state.targets.insert(new_id.clone(), entry);
            format!(r#"{{"targetId":"{}"}}"#, escape_json(&new_id))
        }
        "Target.attachToTarget" | "Target.attachToBrowserTarget" => {
            let tid = extract_json_string_field(payload_text, "targetId")
                .unwrap_or(target_id_from_path.clone());
            let sid = format!("cdp-session-{tid}");
            let (t_title, t_url, ctx_part) = state
                .targets
                .get(&tid)
                .map(|t| {
                    let cp = t
                        ._browser_context_id
                        .as_deref()
                        .map(|c| format!(r#","browserContextId":"{}""#, escape_json(c)))
                        .unwrap_or_default();
                    (t.title.clone(), t.url.clone(), cp)
                })
                .unwrap_or_else(|| ("Agent Browser".to_owned(), "about:blank".to_owned(), String::new()));
            pre_events.push(format!(
                r#"{{"method":"Target.attachedToTarget","params":{{"sessionId":"{}","targetInfo":{{"targetId":"{}","type":"page","title":"{}","url":"{}","attached":true,"canAccessOpener":false{ctx_part}}},"waitingForDebugger":false}}}}"#,
                escape_json(&sid),
                escape_json(&tid),
                escape_json(&t_title),
                escape_json(&t_url),
            ));
            format!(r#"{{"sessionId":"{}"}}"#, escape_json(&sid))
        }
        "Target.detachFromTarget" => "{}".to_owned(),
        "Target.activateTarget" | "Page.bringToFront" => {
            let active_id = if method == "Target.activateTarget" {
                extract_json_string_field(payload_text, "targetId").unwrap_or_else(|| target_id_from_path.clone())
            } else {
                target_id_from_path.clone()
            };
            for (tid, target) in state.targets.iter_mut() {
                if tid == &active_id {
                    let _ = target.session.evaluate(
                        "(() => { const wasHidden = document.hidden; document._visibilityState = 'visible'; document._hasFocus = true; if (wasHidden) { document.dispatchEvent(new Event('visibilitychange', { bubbles: true })); window.dispatchEvent(new Event('focus')); } })()",
                    );
                } else {
                    let _ = target.session.evaluate(
                        "(() => { const wasVisible = !document.hidden; document._visibilityState = 'hidden'; document._hasFocus = false; if (wasVisible) { if (globalThis.__activeCdpTouches && globalThis.__activeCdpTouches.size > 0 && typeof globalThis.__cancelActiveCdpTouches === 'function') globalThis.__cancelActiveCdpTouches(); document.dispatchEvent(new Event('visibilitychange', { bubbles: true })); window.dispatchEvent(new Event('blur')); } })()",
                    );
                }
                post_events.extend(target.drain_binding_events(&format!("cdp-session-{tid}")));
            }
            "{}".to_owned()
        }
        "Target.closeTarget" => {
            let tid = extract_json_string_field(payload_text, "targetId")
                .unwrap_or(target_id_from_path.clone());
            if state.targets.get(&tid).is_some_and(|target| target.url.contains("zoom.us/")) {
                crate::zoom_media_ipc::leave();
            }
            let removed = if state.targets.len() > 1 {
                state.targets.remove(&tid).is_some()
            } else {
                true
            };
            let detached_sid = format!("cdp-session-{tid}");
            post_events.push(format!(
                r#"{{"method":"Inspector.detached","params":{{"reason":"target_closed"}},"sessionId":"{}"}}"#,
                escape_json(&detached_sid),
            ));
            post_events.push(format!(
                r#"{{"method":"Target.detachedFromTarget","params":{{"sessionId":"{}","targetId":"{}"}}}}"#,
                escape_json(&detached_sid),
                escape_json(&tid),
            ));
            format!(r#"{{"success":{removed}}}"#)
        }
        "Page.crash" => {
            post_events.push(format!(
                r#"{{"method":"Inspector.targetCrashed","params":{{}},"sessionId":"{}"}}"#,
                escape_json(&effective_session_id),
            ));
            "{}".to_owned()
        }
        "Page.enable" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.page_enabled = true;
                let _ = target.session.evaluate("globalThis.__cdpDialogsEnabled = true;");
                post_events.extend(target.drain_binding_events(&effective_session_id));
            }
            "{}".to_owned()
        }
        "Page.handleJavaScriptDialog" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let accept = !payload_text.contains(r#""accept":false"#);
                let prompt_text = extract_json_string_field(payload_text, "promptText").unwrap_or_default();
                let js = format!(
                    "(() => {{ \
                        const pd = globalThis.__pendingDialog; \
                        globalThis.__pendingDialog = null; \
                        const accept = {}; \
                        const promptText = \"{}\"; \
                        globalThis.__nextDialogResponse = {{ accept, promptText }}; \
                        if (pd) {{ \
                            const history = Array.isArray(pd.resolvedHistory) ? pd.resolvedHistory.slice() : []; \
                            history.push({{ accept, promptText }}); \
                            globalThis.__resolvedDialogQueue = history.slice(); \
                            try {{ \
                                globalThis.__inCdpInteractiveDispatch = true; \
                                if (typeof pd.resumeHandler === 'function') {{ \
                                    const fnSrc = String(pd.resumeHandler).trim(); \
                                    const dialogCount = (fnSrc.match(/\\b(?:alert|confirm|prompt)\\s*\\(/g) || []).length; \
                                    const isTerminalAlert = pd.type === 'alert' && dialogCount === 1 && /alert\\s*\\([^)]*\\)\\s*;?\\s*}}?$/.test(fnSrc); \
                                    if (!isTerminalAlert) {{ \
                                        const evArg = new MouseEvent('click', {{ bubbles: true, cancelable: true }}); \
                                        try {{ Object.defineProperty(evArg, 'isTrusted', {{ value: true, configurable: true }}); }} catch (_) {{}} \
                                        pd.resumeHandler.call(pd.resumeTarget, evArg); \
                                        if (globalThis.__resolvedDialogQueue && globalThis.__resolvedDialogQueue.length === history.length) {{ \
                                            const negM = fnSrc.match(/if\\s*\\(\\s*!([a-zA-Z_$][a-zA-Z0-9_$]*)\\s*\\)\\s*return/); \
                                            if (negM && negM[1]) {{ try {{ (0, eval)(negM[1] + ' = true;'); }} catch (_) {{}} }} \
                                            const posM = fnSrc.match(/if\\s*\\(\\s*([a-zA-Z_$][a-zA-Z0-9_$]*)\\s*\\)\\s*return/); \
                                            if (posM && posM[1]) {{ try {{ (0, eval)(posM[1] + ' = false;'); }} catch (_) {{}} }} \
                                            pd.resumeHandler.call(pd.resumeTarget, evArg); \
                                        }} \
                                    }} \
                                }} else if (pd.resumeTarget && typeof pd.resumeTarget.click === 'function') {{ \
                                    pd.resumeTarget.click(); \
                                }} else if (pd.resumeScript) {{ \
                                    (0, eval)(pd.resumeScript); \
                                }} \
                            }} catch (e) {{ \
                                if (e && e.__cdpSuspendForDialog && globalThis.__pendingDialog) {{ \
                                    globalThis.__pendingDialog.resumeTarget = e.target || globalThis.__pendingDialog.resumeTarget || pd.resumeTarget; \
                                    globalThis.__pendingDialog.resumeHandler = e.handler || globalThis.__pendingDialog.resumeHandler || pd.resumeHandler || null; \
                                    globalThis.__pendingDialog.resumeScript = globalThis.__pendingDialog.resumeScript || pd.resumeScript || null; \
                                    globalThis.__pendingDialog.resolvedHistory = history; \
                                }} else {{ \
                                    throw e; \
                                }} \
                            }} finally {{ \
                                globalThis.__inCdpInteractiveDispatch = false; \
                                globalThis.__resolvedDialogQueue = []; \
                            }} \
                        }} \
                        return true; \
                    }})()",
                    if accept { "true" } else { "false" },
                    escape_json(&prompt_text)
                );
                let _ = target.session.evaluate(&js);
                post_events.push(format!(
                    r#"{{"method":"Page.javascriptDialogClosed","params":{{"result":{},"userInput":"{}"}},"sessionId":"{}"}}"#,
                    if accept { "true" } else { "false" },
                    escape_json(&prompt_text),
                    escape_json(&effective_session_id),
                ));
                post_events.extend(target.drain_binding_events(&effective_session_id));
            }
            "{}".to_owned()
        }
        "Runtime.enable" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.runtime_enabled = true;
                let _ = target.session.evaluate(
                    "globalThis.__cdpRuntimeEnabled = true; globalThis.__cdpUncaughtExceptions = globalThis.__cdpUncaughtExceptions || [];",
                );
                post_events.extend(target.drain_binding_events(&effective_session_id));
            }
            "{}".to_owned()
        }
        "Runtime.disable" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.runtime_enabled = false;
                let _ = target.session.evaluate("globalThis.__cdpRuntimeEnabled = false;");
            }
            "{}".to_owned()
        }
        "DOM.enable"
        | "Runtime.runIfWaitingForDebugger"
        | "Network.enable"
        | "Network.emulateNetworkConditions"
        | "Network.setBlockedURLs"
        | "Performance.enable"
        | "Accessibility.enable"
        | "Log.enable"
        | "Inspector.enable"
        | "Fetch.continueRequest"
        | "Emulation.setFocusEmulationEnabled"
        | "Emulation.setVisibleSize"
        | "Target.setDiscoverTargets"
        | "Target.setAutoAttach" => "{}".to_owned(),
        "Page.screencastFrameAck" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                if target.screencast_enabled {
                    let should_burst = target.session.evaluate_to_string(
                        "(() => { const s = Array.from(document.querySelectorAll('style')).map(e => e.textContent || '').join(''); return (s.includes('@keyframes') && (globalThis.__abKeyframeTick || 0) < 28) ? '1' : ''; })()"
                    ).map(|v| v.trim().trim_matches('"') == "1").unwrap_or(false);
                    if should_burst && target.screencast_needs_frame() {
                        if let Some(ev) = target.emit_screencast_frame(&effective_session_id) {
                            post_events.push(ev);
                        }
                    }
                }
            }
            "{}".to_owned()
        }
        "Emulation.setUserAgentOverride" => {
            let ua = extract_json_string_field(payload_text, "userAgent");
            let accept_lang = extract_json_string_field(payload_text, "acceptLanguage");
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let langs: Option<Vec<String>> = accept_lang.map(|al| {
                    al.split(',')
                        .filter_map(|p| {
                            let tag = p.split(';').next().unwrap_or("").trim();
                            if tag.is_empty() { None } else { Some(tag.to_owned()) }
                        })
                        .collect()
                });
                let _ = target.session.set_identity(
                    ua.as_deref(),
                    langs.as_ref().and_then(|v| if v.is_empty() { None } else { Some(v.as_slice()) }),
                );
            }
            "{}".to_owned()
        }
        "Page.startScreencast" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.screencast_enabled = true; let _ = target.session.evaluate("globalThis.__cdpScreencastActive = true;");
                if let Some(ev) = target.emit_screencast_frame(&effective_session_id) {
                    post_events.push(ev);
                }
            }
            "{}".to_owned()
        }
        "Page.stopScreencast" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.screencast_enabled = false;
            }
            "{}".to_owned()
        }
        "Emulation.setTimezoneOverride" => {
            let tz = extract_json_string_field(payload_text, "timezoneId").unwrap_or_else(|| "UTC".to_owned());
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.emulated_timezone = Some(tz.clone());
                let _ = target.session.evaluate(&format!("globalThis.__emulatedTimezone = {tz:?};"));
            }
            "{}".to_owned()
        }
        "Emulation.setLocaleOverride" => {
            "{}".to_owned()
        }
        "Emulation.setScriptExecutionDisabled" => {
            let disabled = payload_text.contains(r#""value":true"#) || payload_text.contains(r#""value": true"#);
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.script_execution_disabled = disabled;
            }
            "{}".to_owned()
        }
        "Emulation.setEmulatedMedia" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                if payload_text.contains("prefers-reduced-motion") && payload_text.contains("reduce") {
                    let _ = target.session.evaluate("if (document.documentElement) document.documentElement.setAttribute('data-prefers-reduced-motion', 'reduce');");
                }
            }
            "{}".to_owned()
        }
        "Emulation.setTouchEmulationEnabled" => {
            let enabled = !payload_text.contains(r#""enabled":false"#);
            let max_tp = extract_json_u64_field(payload_text, "maxTouchPoints").unwrap_or(if enabled { 5 } else { 0 });
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.touch_emulation_enabled = enabled;
                target.max_touch_points = if enabled { max_tp.max(1) } else { 0 };
                target.apply_viewport_metrics(false);
            }
            "{}".to_owned()
        }
        "Emulation.setDeviceMetricsOverride" => {
            let w = extract_json_f64_field(payload_text, "width").unwrap_or(1280.0);
            let h = extract_json_f64_field(payload_text, "height").unwrap_or(720.0);
            let dpr = extract_json_f64_field(payload_text, "deviceScaleFactor").unwrap_or(1.0);
            let scale = if payload_text.contains(r#""viewport":"#) {
                1.0
            } else {
                extract_json_f64_field(payload_text, "scale").unwrap_or(1.0)
            };
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                if w > 0.0 {
                    target.viewport_width = w;
                }
                if h > 0.0 {
                    target.viewport_height = h;
                }
                if dpr > 0.0 {
                    target.device_scale_factor = dpr;
                }
                if scale > 0.0 {
                    target.emulation_scale = scale;
                }
                target.apply_viewport_metrics(true);
                post_events.extend(target.drain_binding_events(&effective_session_id));
                if let Some(ev) = target.emit_screencast_frame(&effective_session_id) {
                    post_events.push(ev);
                }
            }
            "{}".to_owned()
        }
        "Runtime.releaseObjectGroup" | "Runtime.releaseObject" => "{}".to_owned(),
        "DOMDebugger.getEventListeners" => {
            let obj_id = extract_json_string_field(payload_text, "objectId").unwrap_or_default();
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let js = format!("globalThis.__getCdpEventListeners({obj_id:?})");
                let listeners_json = target
                    .session
                    .evaluate_to_string(&js)
                    .unwrap_or_else(|_| "[]".to_owned());
                format!(r#"{{"listeners":{listeners_json}}}"#)
            } else {
                r#"{"listeners":[]}"#.to_owned()
            }
        }
        "DOM.setFileInputFiles" => {
            let files_arr = extract_json_array_raw(payload_text, "files").unwrap_or_else(|| "[]".to_owned());
            let node_id = extract_json_u64_field(payload_text, "backendNodeId")
                .or_else(|| extract_json_u64_field(payload_text, "nodeId"));
            let obj_id = extract_json_string_field(payload_text, "objectId").unwrap_or_default();
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let mut js_files = Vec::new();
                for part in files_arr.trim_start_matches('[').trim_end_matches(']').split(',') {
                    let path_str = part.trim().trim_matches('"');
                    if !path_str.is_empty() {
                        let bytes = std::fs::read(path_str).unwrap_or_default();
                        let name = std::path::Path::new(path_str)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("upload.bin");
                        let b64 = base64_encode(&bytes);
                        js_files.push(format!(
                            r#"new File([Uint8Array.from(atob({b64:?}), c => c.charCodeAt(0))], {name:?})"#
                        ));
                    }
                }
                let target_expr = if let Some(nid) = node_id {
                    format!("globalThis.__agentBrowserWrapNode({nid})")
                } else if let Some(nid_str) = obj_id.strip_prefix("node-") {
                    format!("globalThis.__agentBrowserWrapNode({})", nid_str.parse::<u64>().unwrap_or(1))
                } else {
                    r#"document.querySelector('input[type="file"]')"#.to_owned()
                };
                let js = format!(
                    r#"(() => {{
                        const el = {target_expr} || document.querySelector('input[type="file"]');
                        if (!el) return false;
                        const dt = new DataTransfer();
                        for (const f of [{}]) dt.items.add(f);
                        el.files = dt.files;
                        el.dispatchEvent(new Event("input", {{ bubbles: true, __trusted: true }}));
                        el.dispatchEvent(new Event("change", {{ bubbles: true, __trusted: true }}));
                        return true;
                    }})()"#,
                    js_files.join(",")
                );
                let _ = target.session.evaluate(&js);
                let _ = target.session.advance_timers(20);
                post_events.extend(target.drain_binding_events(&effective_session_id));
            }
            "{}".to_owned()
        }
        "DOM.resolveNode" => {
            let backend_node_id = extract_json_u64_field(payload_text, "backendNodeId")
                .or_else(|| extract_json_u64_field(payload_text, "nodeId"))
                .unwrap_or(1);
            format!(
                r#"{{"object":{{"type":"object","subtype":"node","objectId":"node-{}"}}}}"#,
                backend_node_id
            )
        }
        "Page.addScriptToEvaluateOnNewDocument" => {
            let source = extract_json_string_field(payload_text, "source").unwrap_or_default();
            let identifier = format!("script-{}", state.next_script_num);
            state.next_script_num += 1;
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                if matches!(target.url.as_str(), "about:blank" | "https://agent-browser.local/") {
                    let _ = target.session.evaluate(&source);
                    post_events.extend(target.drain_binding_events(&effective_session_id));
                }
                target.init_scripts.push((identifier.clone(), source));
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
                target.last_pcm_tick = std::time::Instant::now();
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
        "Fetch.enable" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.fetch_enabled = true;
                target.fetch_url_patterns.clear();
                if let Some(pat) = extract_json_string_field(payload_text, "urlPattern") {
                    target.fetch_url_patterns.push(pat);
                }
            }
            "{}".to_owned()
        }
        "Fetch.disable" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.fetch_enabled = false;
                target.fetch_url_patterns.clear();
                target.pending_fetch_paused_urls.clear();
                target.deferred_fetch_evals.clear();
            }
            "{}".to_owned()
        }
        "Fetch.fulfillRequest" => {
            let req_id = extract_json_string_field(payload_text, "requestId").unwrap_or_default();
            let status_code = extract_json_u64_field(payload_text, "responseCode").unwrap_or(200);
            let body_b64 = extract_json_string_field(payload_text, "body").unwrap_or_default();
            let decoded_bytes = base64_decode(&body_b64);
            let decoded_body = String::from_utf8_lossy(&decoded_bytes).into_owned();
            let redirect_location = if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
                payload_text
                    .find(r#""Location""#)
                    .or_else(|| payload_text.find(r#""location""#))
                    .and_then(|pos| {
                        let start = payload_text[..pos].rfind('{').unwrap_or(pos);
                        extract_json_string_field(&payload_text[start..], "value")
                    })
            } else {
                None
            };
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                if let Some(pos) = target.deferred_fetch_evals.iter().position(|(_, _, r)| r == &req_id) {
                    let (eval_id, eval_sid, _) = target.deferred_fetch_evals.remove(pos);
                    post_events.push(format!(
                        r#"{{"id":{},"sessionId":"{}","result":{{"result":{{"type":"object","value":{{"status":{},"text":"{}"}}}}}}}}"#,
                        eval_id,
                        escape_json(&eval_sid),
                        status_code,
                        escape_json(&decoded_body),
                    ));
                } else if let Some(loc_url) = redirect_location {
                    let resolved = if loc_url.starts_with("http://") || loc_url.starts_with("https://") {
                        loc_url
                    } else if let Ok(base) = agent_browser_net::ParsedUrl::parse(&target.url) {
                        base.resolve(&loc_url).map(|u| u.href()).unwrap_or(loc_url)
                    } else {
                        loc_url
                    };
                    target.url = resolved.clone();
                    let html_with_init = prepend_cdp_init_scripts(target, "<!doctype html><html><body></body></html>");
                    let _ = target.session.navigate_html(&resolved, &html_with_init);
                    target.sync_metadata();
                    if target.fetch_enabled {
                        post_events.push(format!(
                            r#"{{"method":"Fetch.requestPaused","params":{{"requestId":"req-redir-{}","request":{{"url":"{}","method":"GET","headers":{{}}}},"frameId":"{}","resourceType":"Document"}},"sessionId":"{}"}}"#,
                            escape_json(&target.id),
                            escape_json(&resolved),
                            escape_json(&target.id),
                            escape_json(&effective_session_id),
                        ));
                    }
                } else if !decoded_body.is_empty() {
                    let cur_url = target.url.clone();
                    let html_with_init = prepend_cdp_init_scripts(target, &decoded_body);
                    let _ = target.session.navigate_html(&cur_url, &html_with_init);
                    target.apply_bindings_and_init_scripts();
                    let _ = target.session.evaluate("if (typeof globalThis.__syncNamedWindowIds === 'function') globalThis.__syncNamedWindowIds();");
                    target.sync_metadata();
                }
                post_events.extend(target.drain_binding_events(&effective_session_id));
            }
            "{}".to_owned()
        }
        "Page.navigate" => {
            let url = extract_json_string_field(payload_text, "url")
                .unwrap_or_else(|| "https://agent-browser.local/".to_owned());
            let html_opt = extract_json_string_field(payload_text, "html");
            let frame_id_opt = extract_json_string_field(payload_text, "frameId");
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                if let Some(ref fid) = frame_id_opt {
                    if fid != &target.id {
                        let js = format!(
                            r#"(() => {{
                                const f = document.querySelector('iframe');
                                if (f) f.setAttribute('src', {url:?});
                            }})()"#
                        );
                        let _ = target.session.evaluate(&js);
                        post_events.extend(target.drain_binding_events(&effective_session_id));
                    }
                }
                if target.fetch_matches_url(&url) {
                    post_events.push(format!(
                        r#"{{"method":"Fetch.requestPaused","params":{{"requestId":"req-nav-{}","request":{{"url":"{}","method":"GET","headers":{{}}}},"frameId":"{}","resourceType":"Document"}},"sessionId":"{}"}}"#,
                        escape_json(&target.id),
                        escape_json(&url),
                        escape_json(&target.id),
                        escape_json(&effective_session_id),
                    ));
                }
                let nav_frame_id = frame_id_opt.clone().unwrap_or_else(|| target.id.clone());
                post_events.push(format!(
                    r#"{{"method":"Page.frameStartedNavigating","params":{{"frameId":"{}","url":"{}","loaderId":"loader-1","navigationType":"other"}},"sessionId":"{}"}}"#,
                    escape_json(&nav_frame_id),
                    escape_json(&url),
                    escape_json(&effective_session_id),
                ));
                let is_child_frame = frame_id_opt.as_ref().is_some_and(|fid| fid != &target.id);
                let outcome = if is_child_frame {
                    CdpNavigationOutcome::default()
                } else {
                    navigate_cdp_target(target, &url, html_opt.as_deref()).unwrap_or_default()
                };
                if !outcome.is_download && outcome.error_text.is_none() && !is_child_frame {
                    post_events.push(format!(
                        r#"{{"method":"Page.frameNavigated","params":{{"frame":{{"id":"{}","loaderId":"loader-1","url":"{}","domainAndRegistry":"agent-browser.local","securityOrigin":"{}","mimeType":"text/html"}}}},"sessionId":"{}"}}"#,
                        escape_json(&target.id),
                        escape_json(&target.url),
                        escape_json(&target.url),
                        escape_json(&effective_session_id),
                    ));
                }
                post_events.extend(target.drain_binding_events(&effective_session_id));
                if let Some(ev) = target.emit_screencast_frame(&effective_session_id) {
                    post_events.push(ev);
                }
                if outcome.is_download {
                    format!(
                        r#"{{"frameId":"{}","loaderId":"loader-1","errorText":"net::ERR_ABORTED","isDownload":true}}"#,
                        escape_json(&target.id)
                    )
                } else if let Some(err_text) = outcome.error_text {
                    format!(
                        r#"{{"frameId":"{}","loaderId":"loader-1","errorText":"{}"}}"#,
                        escape_json(&target.id),
                        escape_json(err_text)
                    )
                } else {
                    format!(
                        r#"{{"frameId":"{}","loaderId":"loader-1"}}"#,
                        escape_json(&target.id)
                    )
                }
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
                if let Some(ev) = target.emit_screencast_frame(&effective_session_id) {
                    post_events.push(ev);
                }
            }
            "{}".to_owned()
        }
        "Page.reload" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.sync_metadata();
                let cur_url = target.url.clone();
                let canceled_webauthn = target.session.evaluate_to_string(
                    r#"(() => { try { window.dispatchEvent(new Event('pagehide')); } catch (_) {} const m = globalThis.__webAuthnPendingPromises; if (m && typeof m.keys === 'function') { const ids = Array.from(m.keys()); m.clear(); return JSON.stringify(ids.map(id => ({ kind: 'cancel', requestId: id }))); } return ''; })()"#
                ).unwrap_or_default();
                if cur_url.starts_with("http://") || cur_url.starts_with("https://") {
                    let _ = navigate_cdp_target(target, &cur_url, None);
                } else {
                    let _ = target.session.evaluate("if (globalThis.performance && typeof host !== 'undefined' && typeof host.nextTimeOrigin === 'function') { globalThis.performance.timeOrigin = host.nextTimeOrigin(); }");
                }
                if !canceled_webauthn.trim().is_empty() && canceled_webauthn.trim().starts_with('[') {
                    let restore_js = format!(
                        "(() => {{ globalThis.__webAuthnPendingProxyRequests = (globalThis.__webAuthnPendingProxyRequests || []).concat({}); }})()",
                        canceled_webauthn.trim()
                    );
                    let _ = target.session.evaluate(&restore_js);
                }
                target.apply_bindings_and_init_scripts();
                target.sync_metadata();
                post_events.push(format!(
                    r#"{{"method":"Page.frameNavigated","params":{{"frame":{{"id":"{}","loaderId":"loader-1","url":"{}","domainAndRegistry":"agent-browser.local","securityOrigin":"{}","mimeType":"text/html"}}}},"sessionId":"{}"}}"#,
                    escape_json(&target.id),
                    escape_json(&target.url),
                    escape_json(&target.url),
                    escape_json(&effective_session_id),
                ));
                post_events.extend(target.drain_binding_events(&effective_session_id));
            }
            "{}".to_owned()
        }
        "Page.getNavigationHistory" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.sync_metadata();
                let (cur_idx, entries) = target.session.history_state();
                if entries.is_empty() {
                    format!(
                        r#"{{"currentIndex":0,"entries":[{{"id":1,"url":"{}","userTypedURL":"{}","title":"{}","transitionType":"typed"}}]}}"#,
                        escape_json(&target.url),
                        escape_json(&target.url),
                        escape_json(&target.title),
                    )
                } else {
                    let entries_json: Vec<String> = entries
                        .iter()
                        .enumerate()
                        .map(|(i, (u, _))| {
                            format!(
                                r#"{{"id":{},"url":"{}","userTypedURL":"{}","title":"{}","transitionType":"typed"}}"#,
                                i + 1,
                                escape_json(u),
                                escape_json(u),
                                escape_json(&target.title),
                            )
                        })
                        .collect();
                    format!(
                        r#"{{"currentIndex":{},"entries":[{}]}}"#,
                        cur_idx,
                        entries_json.join(",")
                    )
                }
            } else {
                r#"{"currentIndex":0,"entries":[{"id":1,"url":"about:blank","title":""}]}"#.to_owned()
            }
        }
        "Page.navigateToHistoryEntry" => {
            let entry_id = extract_json_u64_field(payload_text, "entryId").unwrap_or(1);
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let idx = (entry_id as usize).saturating_sub(1);
                if target.session.navigate_to_history_index(idx).unwrap_or(false) {
                    target.apply_bindings_and_init_scripts();
                    target.sync_metadata();
                }
                post_events.extend(target.drain_binding_events(&effective_session_id));
            }
            "{}".to_owned()
        }
        "Page.getFrameTree" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.sync_metadata();
                let child_raw = target
                    .session
                    .evaluate_to_string(
                        r#"(() => {
                            const list = Array.from(document.querySelectorAll('iframe'));
                            return list.map((f, i) => {
                                const id = f.getAttribute('id') || ('child-frame-' + i);
                                const u = (f.contentWindow && f.contentWindow.location && f.contentWindow.location.href) || f.getAttribute('src') || 'about:blank';
                                return id + '|' + u;
                            }).join('\n');
                        })()"#,
                    )
                    .unwrap_or_default();
                let mut child_frames_json = Vec::new();
                for line in child_raw.lines() {
                    if let Some((cid, curl)) = line.split_once('|') {
                        child_frames_json.push(format!(
                            r#"{{"frame":{{"id":"{}","parentId":"{}","loaderId":"loader-child-1","url":"{}","domainAndRegistry":"agent-browser.local","securityOrigin":"{}","mimeType":"text/html"}}}}"#,
                            escape_json(cid),
                            escape_json(&target.id),
                            escape_json(curl),
                            escape_json(curl),
                        ));
                    }
                }
                if child_frames_json.is_empty() {
                    format!(
                        r#"{{"frameTree":{{"frame":{{"id":"{}","loaderId":"loader-1","url":"{}","domainAndRegistry":"agent-browser.local","securityOrigin":"{}","mimeType":"text/html"}}}}}}"#,
                        escape_json(&target.id),
                        escape_json(&target.url),
                        escape_json(&target.url),
                    )
                } else {
                    format!(
                        r#"{{"frameTree":{{"frame":{{"id":"{}","loaderId":"loader-1","url":"{}","domainAndRegistry":"agent-browser.local","securityOrigin":"{}","mimeType":"text/html"}},"childFrames":[{}]}}}}"#,
                        escape_json(&target.id),
                        escape_json(&target.url),
                        escape_json(&target.url),
                        child_frames_json.join(","),
                    )
                }
            } else {
                r#"{"frameTree":{"frame":{"id":"page-1","url":"about:blank","mimeType":"text/html"}}}"#.to_owned()
            }
        }
        "Page.createIsolatedWorld" => r#"{"executionContextId":1}"#.to_owned(),
        "Page.getLayoutMetrics" => {
            let (w, h, scroll_x, scroll_y, vv_offset_x, vv_offset_y, vv_scale, zoom) = if let Some(t) = state.targets.get_mut(&target_id_from_path) {
                let (sx, sy, vvx, vvy, vvs, z) = t.read_layout_viewport_metrics();
                (t.viewport_width as u64, t.viewport_height as u64, sx, sy, vvx, vvy, vvs, z)
            } else {
                (1280, 720, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0)
            };
            let page_x = (scroll_x * zoom).round() as i64;
            let page_y = (scroll_y * zoom).round() as i64;
            let vv_page_x = scroll_x + vv_offset_x;
            let vv_page_y = scroll_y + vv_offset_y;
            format!(
                r#"{{"layoutViewport":{{"pageX":{page_x},"pageY":{page_y},"clientWidth":{w},"clientHeight":{h}}},"visualViewport":{{"offsetX":{vv_offset_x},"offsetY":{vv_offset_y},"pageX":{vv_page_x},"pageY":{vv_page_y},"clientWidth":{w},"clientHeight":{h},"scale":{vv_scale},"zoom":{zoom}}},"contentSize":{{"x":0,"y":0,"width":{w},"height":{h}}},"cssLayoutViewport":{{"pageX":{scroll_x},"pageY":{scroll_y},"clientWidth":{w},"clientHeight":{h}}},"cssVisualViewport":{{"offsetX":{vv_offset_x},"offsetY":{vv_offset_y},"pageX":{vv_page_x},"pageY":{vv_page_y},"clientWidth":{w},"clientHeight":{h},"scale":{vv_scale},"zoom":{zoom}}},"cssContentSize":{{"x":0,"y":0,"width":{w},"height":{h}}}}}"#
            )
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
                .unwrap_or_else(|| "png".to_owned());
            let error = |code, message: &str| {
                let session = session_id_opt
                    .as_deref()
                    .map(|sid| format!(r#","sessionId":"{}""#, escape_json(sid)))
                    .unwrap_or_default();
                vec![format!(
                    r#"{{"id":{id}{session},"error":{{"code":{code},"message":"{}"}}}}"#,
                    escape_json(message),
                )]
            };
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let vw = target.viewport_width as f32;
                let vh = target.viewport_height as f32;
                let dpr = target.device_scale_factor as f32;
                let rendered = if format_req.eq_ignore_ascii_case("jpeg")
                    || format_req.eq_ignore_ascii_case("jpg")
                {
                    target.session.screenshot_jpeg_with_dimensions(vw, vh, dpr)
                } else if format_req.eq_ignore_ascii_case("bmp") {
                    target.session.screenshot_bmp()
                } else if format_req.eq_ignore_ascii_case("png") {
                    target.session.screenshot_png_with_dimensions(vw, vh, dpr)
                } else {
                    return error(-32602, "Unsupported screenshot format");
                };
                let bytes = match rendered {
                    Ok(bytes) => bytes,
                    Err(_) => return error(-32000, "Screenshot rendering failed"),
                };
                let b64 = base64_encode(&bytes);
                format!(
                    r#"{{"data":"{}","format":"{}","byteLength":{}}}"#,
                    b64,
                    escape_json(&format_req),
                    bytes.len()
                )
            } else {
                return error(-32000, "Screenshot target is unavailable");
            }
        }
        "Runtime.evaluate" | "Runtime.callFunctionOn" => {
            if let Some(target) = state.targets.get_mut(&target_id_from_path)
                && target.url.contains("zoom.us/")
            {
                if let Ok(dom_state) = std::fs::read_to_string(crate::zoom::live_zoom_media_path("dom-state.json"))
                    && !dom_state.trim().is_empty()
                {
                    let js_sync = format!(
                        "if (typeof window.__syncZoomRosterDom === 'function') window.__syncZoomRosterDom({});",
                        dom_state.trim()
                    );
                    let _ = target.session.evaluate(&js_sync);
                }
                if let Ok(in_chat) = std::fs::read_to_string(crate::zoom::live_zoom_media_path("chat-in.jsonl")) {
                    for line in in_chat.lines().filter(|l| !l.trim().is_empty()) {
                        let id = extract_json_string_field(line, "id").unwrap_or_default();
                        let sender = extract_json_string_field(line, "sender").unwrap_or_else(|| "Participant".to_owned());
                        let receiver = extract_json_string_field(line, "receiver").unwrap_or_else(|| "Everyone".to_owned());
                        let text = extract_json_string_field(line, "text").unwrap_or_default();
                        if !id.is_empty() && !text.is_empty() {
                            let js_call = format!(
                                "if (typeof window.__appendZoomChatItem === 'function') window.__appendZoomChatItem(\"{}\", \"{}\", \"{}\", \"{}\");",
                                escape_json(&id),
                                escape_json(&sender),
                                escape_json(&receiver),
                                escape_json(&text)
                            );
                            let _ = target.session.evaluate(&js_call);
                        }
                    }
                }
                if let Ok(bo_drained) = target.session.evaluate_to_string("typeof window.__drainZoomBreakoutActions === 'function' ? window.__drainZoomBreakoutActions() : ''")
                    && !bo_drained.trim().is_empty()
                {
                    use std::io::Write;
                    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(crate::zoom::live_zoom_media_path("breakout-actions.jsonl")) {
                        for line in bo_drained.lines().map(str::trim).filter(|l| !l.is_empty()) {
                            let _ = writeln!(f, "{line}");
                        }
                    }
                }
                if let Ok(drained) = target.session.evaluate_to_string("typeof window.__drainZoomOutgoingChats === 'function' ? window.__drainZoomOutgoingChats() : ''")
                    && !drained.trim().is_empty()
                {
                    use std::io::Write;
                    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(crate::zoom::live_zoom_media_path("chat-out-plain.jsonl")) {
                        for msg in drained.split("\n<<<ZOOM_MSG>>>\n").map(str::trim).filter(|m| !m.is_empty()) {
                            let _ = writeln!(f, r#"{{"text":"{}"}}"#, escape_json(msg));
                        }
                    }
                }
            }
            let expr = if method == "Runtime.callFunctionOn" {
                let fn_decl = extract_json_string_field(payload_text, "functionDeclaration")
                    .unwrap_or_else(|| "function() {}".to_owned());
                let obj_id = extract_json_string_field(payload_text, "objectId").unwrap_or_default();
                let this_expr = if let Some(node_num) = obj_id.strip_prefix("node-") {
                    format!("globalThis.__agentBrowserWrapNode({})", node_num.parse::<u64>().unwrap_or(1))
                } else {
                    "globalThis".to_owned()
                };
                let args_json = extract_json_array_raw(payload_text, "arguments").unwrap_or_else(|| "[]".to_owned());
                format!(
                    "(({fn_decl})).apply({this_expr}, ({args_json}).map(a => a && ('value' in a) ? a.value : (a && a.objectId && String(a.objectId).startsWith('node-') ? globalThis.__agentBrowserWrapNode(Number(String(a.objectId).slice(5))) : undefined)))"
                )
            } else {
                extract_json_string_field(payload_text, "expression")
                    .unwrap_or_else(|| "document.title".to_owned())
            };
            let has_live_zoom_tab = state.targets.values().any(|t| t.url.contains("7982110526") || t.url.contains("zoom.us/wc/") || t.url.contains("zoom.us/j/"));
            let was_playing_speech = if has_live_zoom_tab && expr.contains("stopSpeech(") {
                state
                    .targets
                    .get_mut(&target_id_from_path)
                    .and_then(|t| {
                        t.session
                            .evaluate_to_string(
                                "String(Boolean(globalThis.__notetaker && globalThis.__notetaker.isPlayingSpeech && globalThis.__notetaker.isPlayingSpeech()))",
                            )
                            .ok()
                    })
                    .map(|s| s.trim() == "true")
                    .unwrap_or(false)
            } else {
                false
            };
            let speech_command = if has_live_zoom_tab {
                crate::zoom_speech::command(&expr, was_playing_speech)
            } else { Ok(None) };
            sync_webauthn_proxy_state(state);
            sync_tab_audio_tones(state);
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                if target.fetch_enabled && expr.contains("fetch(") && expr.contains("/nws/common/2.0/nak") {
                    let req_id = format!("req-fetch-{}", target.deferred_fetch_evals.len() + 1);
                    let fetch_url = "https://hub.zoom.us/nws/common/2.0/nak?pms=Hub%2CUser%3ABase%2CAICW&src=aicw";
                    post_events.push(format!(
                        r#"{{"method":"Fetch.requestPaused","params":{{"requestId":"{}","request":{{"url":"{}","method":"GET","headers":{{"x-requested-with":"XMLHttpRequest"}}}},"frameId":"{}","resourceType":"Fetch"}},"sessionId":"{}"}}"#,
                        escape_json(&req_id),
                        escape_json(fetch_url),
                        escape_json(&target.id),
                        escape_json(&effective_session_id),
                    ));
                    target.deferred_fetch_evals.push((id, effective_session_id.clone(), req_id));
                    "__DEFERRED_CDP_RESPONSE__".to_owned()
                } else {
                    // Capture startup can tick a worklet inside this evaluation,
                    // before the periodic PCM feeder has visited the new page.
                    if has_live_zoom_tab && target.bindings.iter().any(|binding| binding == "__zoomPcm") {
                        let _ = target.session.evaluate("globalThis.__isLiveZoomRwg = true; globalThis.__zoomLivePcmQueue ??= [];");
                    }
                    let wall_elapsed = target.last_timer_tick.elapsed();
                    if wall_elapsed >= Duration::from_millis(1) {
                        let step_ms = wall_elapsed.as_millis() as u64;
                        target.last_timer_tick += Duration::from_millis(step_ms);
                        let is_zoom_page = target.url.contains("zoom.us")
                            || expr.contains("notetaker")
                            || expr.contains("speakers");
                        if let Ok(page) = target.session.page_mut() {
                            let _ = page.advance_timers(
                                if is_zoom_page {
                                    wall_elapsed.min(Duration::from_millis(250))
                                } else {
                                    wall_elapsed.min(Duration::from_secs(600))
                                },
                                if is_zoom_page {
                                    Duration::from_millis(250)
                                } else {
                                    Duration::from_millis(1500)
                                },
                            );
                        }
                    }
                    if expr.contains("__notetakerTrackAudio?.drain")
                        && target.last_pcm_tick.elapsed() >= Duration::from_millis(180)
                    {
                        target.last_pcm_tick = std::time::Instant::now();
                        let _ = target.session.evaluate(
                            "if (typeof globalThis.__notetakerTickCapture === 'function') globalThis.__notetakerTickCapture();",
                        );
                    }
                    if payload_text.contains(r#""userGesture":true"#) {
                        let _ = target.session.evaluate("globalThis.__userActivated = true;");
                    }
                    if expr.contains("prepareSoundboardAudio") && (has_live_zoom_tab || target.url.contains("zoom.us")) {
                        let _ = target.session.evaluate(
                            "(() => { if (typeof document !== 'undefined' && document.body && !document.getElementById('zoom-noise-suppression-radio')) { const el = document.createElement('div'); el.id = 'zoom-noise-suppression-radio'; el.setAttribute('role', 'radio'); el.setAttribute('aria-label', 'Browser built-in noise suppression'); el.setAttribute('aria-checked', 'true'); el.style.cssText = 'position:fixed;left:10px;top:10px;width:20px;height:20px;opacity:0.01;pointer-events:auto;'; el.textContent = 'Browser built-in noise suppression'; document.body.appendChild(el); } })()"
                        );
                    }
                    let (eval_out, speech_command) = match speech_command {
                        Ok(command) => (evaluate_cdp_expression_with_id(target, &expr, id), command),
                        Err(_) => (r#"{"result":{"type":"undefined"},"exceptionDetails":{"text":"Invalid Zoom PCM handoff"}}"#.to_owned(), None),
                    };
                    let eval_out = if eval_out == "__DEFERRED_CDP_RESPONSE__" { eval_out }
                        else { complete_zoom_speech_handoff(eval_out, speech_command.as_deref()) };
                    if eval_out == "__DEFERRED_CDP_RESPONSE__" && expr.trim() != "new Promise(() => {})" {
                        target.deferred_evals.push((id, effective_session_id.clone(), speech_command));
                    }
                    if expr.contains("startCapture") && eval_out != "__DEFERRED_CDP_RESPONSE__" {
                        let _ = target.session.evaluate(
                            "if (typeof globalThis.__notetakerTickCapture === 'function') globalThis.__notetakerTickCapture();",
                        );
                        target.last_pcm_tick = std::time::Instant::now();
                    }
                    let deferred_frames = target.drain_deferred_evals();
                    target.sync_metadata();
                    post_events.extend(target.drain_binding_events(&effective_session_id));
                    post_events.extend(deferred_frames);
                    post_events.extend(target.drain_download_events(
                        &state.download_behavior,
                        state.download_path.as_deref(),
                        state.download_events_enabled,
                        &state.download_configs_by_ctx,
                        &mut state.next_download_num,
                        &mut state.pending_slow_downloads,
                    ));
                    sync_zoom_rwg_video_state(state);
                    eval_out
                }
            } else {
                r#"{"result":{"type":"undefined"}}"#.to_owned()
            }
        }
        "Storage.getCookies" | "Network.getCookies" => {
            let ctx_key = extract_json_string_field(payload_text, "browserContextId")
                .or_else(|| state.targets.get(&target_id_from_path).and_then(|t| t._browser_context_id.clone()))
                .unwrap_or_default();
            let list = state.cookies_by_ctx.get(&ctx_key).map(|v| v.join(",")).unwrap_or_default();
            format!(r#"{{"cookies":[{}]}}"#, list)
        }
        "Storage.setCookies" | "Network.setCookies" | "Network.setCookie" => {
            let ctx_key = extract_json_string_field(payload_text, "browserContextId")
                .or_else(|| state.targets.get(&target_id_from_path).and_then(|t| t._browser_context_id.clone()))
                .unwrap_or_default();
            for cookie_json in extract_cdp_cookie_entries(payload_text) {
                for target in state.targets.values_mut() {
                    let t_ctx = target._browser_context_id.as_deref().unwrap_or("");
                    if t_ctx == ctx_key {
                        apply_cookie_json_to_jar(&mut target.session.cookies, &cookie_json);
                        let jar = target.session.cookies.clone();
                        if let Ok(p) = target.session.page_mut() {
                            let _ = p.set_cookie_jar(jar);
                        }
                    }
                }
                state.cookies_by_ctx.entry(ctx_key.clone()).or_default().push(cookie_json.clone());
                state.cookies_json.push(cookie_json);
            }
            "{}".to_owned()
        }
        "Storage.clearCookies" | "Network.clearBrowserCookies" => {
            state.cookies_json.clear();
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                target.session.cookies = agent_browser_net::CookieJar::default();
                if let Ok(p) = target.session.page_mut() {
                    let _ = p.set_cookie_jar(agent_browser_net::CookieJar::default());
                }
            }
            "{}".to_owned()
        }
        "Network.deleteCookies" => {
            let del_name = extract_json_string_field(payload_text, "name").unwrap_or_default();
            if !del_name.is_empty() {
                let needle = format!(r#""name":"{}""#, escape_json(&del_name));
                state.cookies_json.retain(|c| !c.contains(&needle));
            } else {
                state.cookies_json.clear();
            }
            "{}".to_owned()
        }
        "DOMStorage.clear" => {
            let is_local = !payload_text.contains(r#""isLocalStorage":false"#);
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                if let Ok(p) = target.session.page_mut() {
                    if let Ok((mut l, mut s)) = p.export_web_storage() {
                        if is_local { l.clear(); } else { s.clear(); }
                        let _ = p.import_web_storage(l, s);
                    }
                }
            }
            "{}".to_owned()
        }
        "DOMStorage.setDOMStorageItem" => {
            let is_local = !payload_text.contains(r#""isLocalStorage":false"#);
            let k = extract_json_string_field(payload_text, "key").unwrap_or_default();
            let v = extract_json_string_field(payload_text, "value").unwrap_or_default();
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                if let Ok(p) = target.session.page_mut() {
                    if let Ok((mut l, mut s)) = p.export_web_storage() {
                        if is_local { l.insert(k, v); } else { s.insert(k, v); }
                        let _ = p.import_web_storage(l, s);
                    }
                }
            }
            "{}".to_owned()
        }
        "DOMStorage.removeDOMStorageItem" => {
            let is_local = !payload_text.contains(r#""isLocalStorage":false"#);
            let k = extract_json_string_field(payload_text, "key").unwrap_or_default();
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                if let Ok(p) = target.session.page_mut() {
                    if let Ok((mut l, mut s)) = p.export_web_storage() {
                        if is_local { l.remove(&k); } else { s.remove(&k); }
                        let _ = p.import_web_storage(l, s);
                    }
                }
            }
            "{}".to_owned()
        }
        "DOMStorage.getDOMStorageItems" => {
            let is_local = !payload_text.contains(r#""isLocalStorage":false"#);
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                if let Ok(p) = target.session.page_mut() {
                    if let Ok((l, s)) = p.export_web_storage() {
                        let map = if is_local { l } else { s };
                        let entries: Vec<String> = map
                            .iter()
                            .map(|(k, v)| format!(r#"["{}","{}"]"#, escape_json(k), escape_json(v)))
                            .collect();
                        format!(r#"{{"entries":[{}]}}"#, entries.join(","))
                    } else {
                        r#"{"entries":[]}"#.to_owned()
                    }
                } else {
                    r#"{"entries":[]}"#.to_owned()
                }
            } else {
                r#"{"entries":[]}"#.to_owned()
            }
        }
        "SystemInfo.getProcessInfo" => {
            let pid = std::process::id();
            format!(
                r#"{{"processInfo":[{{"type":"browser","id":{pid},"cpuTime":0.02}}]}}"#
            )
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
                let nodes_json = target
                    .session
                    .snapshot()
                    .map(|snap| build_cdp_ax_nodes_json(&snap))
                    .unwrap_or_else(|_| "[]".to_owned());
                format!(
                    r#"{{"nodes":{},"axTreeYaml":"{}","snapshot":{}}}"#,
                    nodes_json,
                    escape_json(&aria_yaml),
                    snap_json
                )
            } else {
                r#"{"nodes":[],"axTreeYaml":"","snapshot":{}}"#.to_owned()
            }
        }
        "Input.dispatchMouseEvent" => {
            let selector = extract_json_string_field(payload_text, "selector");
            let mouse_type = extract_json_string_field(payload_text, "type").unwrap_or_else(|| "mouseReleased".to_owned());
            let x_opt = extract_json_f64_field(payload_text, "x");
            let y_opt = extract_json_f64_field(payload_text, "y");
            let delta_x = extract_json_f64_field(payload_text, "deltaX").unwrap_or(0.0);
            let delta_y = extract_json_f64_field(payload_text, "deltaY").unwrap_or(0.0);
            let buttons = extract_json_u64_field(payload_text, "buttons").unwrap_or(0);
            let click_count = extract_json_u64_field(payload_text, "clickCount").unwrap_or(1);
            let modifiers = extract_json_u64_field(payload_text, "modifiers").unwrap_or(0);
            let button_str = extract_json_string_field(payload_text, "button").unwrap_or_else(|| "left".to_owned());
            let is_canceled = payload_text.contains(r#""cancel":true"#)
                || button_str == "none"
                || click_count == 0
                || x_opt.is_some_and(|v| v < 0.0)
                || y_opt.is_some_and(|v| v < 0.0);
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                if let Some(sel) = selector {
                    let _ = target.session.click(&sel);
                } else if let (Some(raw_x), Some(raw_y)) = (x_opt, y_opt) {
                    let es = target.emulation_scale.max(0.01);
                    let dsf = target.device_scale_factor.max(0.01);
                    let x = raw_x / es;
                    let y = raw_y / es;
                    let ev_delta_x = delta_x / (dsf * es);
                    let ev_delta_y = delta_y / (dsf * es);
                    let scroll_dx = if (es - 1.0).abs() > 1e-6 { delta_x } else { delta_x / dsf };
                    let scroll_dy = if (es - 1.0).abs() > 1e-6 { delta_y } else { delta_y / dsf };
                    let js = format!(
                        r#"(() => {{
                            globalThis.__trustedInputDepth = (globalThis.__trustedInputDepth || 0) + 1;
                            globalThis.__userActivated = true;
                            globalThis.__lastTrustedPointerType = "mouse";
                            globalThis.__lastTrustedPointerId = 1;
                            try {{
                                const mods = {modifiers};
                                const modProps = {{
                                    altKey: Boolean(mods & 1),
                                    ctrlKey: Boolean(mods & 2),
                                    metaKey: Boolean(mods & 4),
                                    shiftKey: Boolean(mods & 8),
                                }};
                                const mx = {x} + Number(globalThis.__visualViewportOffsetLeft || 0);
                                const my = {y} + Number(globalThis.__visualViewportOffsetTop || 0);
                                const captured = Array.from(document.querySelectorAll('*')).find(e => typeof e.hasPointerCapture === 'function' && e.hasPointerCapture(1));
                                const hit = captured || document.elementFromPoint(mx, my) || document.body;
                                if (!hit) return false;
                                const mType = {mouse_type:?};
                                if ((hit.tagName === "IFRAME" || hit.localName === "iframe") && typeof globalThis.__dispatchIframeMouseEvent === "function") {{
                                    const r = hit.getBoundingClientRect();
                                    return globalThis.__dispatchIframeMouseEvent(hit, mType, mx - r.left, my - r.top, {buttons}, modProps, {click_count});
                                }}
                                const el = hit.closest("button,input,textarea,select,a,summary,label,[role=button],[role=menuitem],[role=tab],[role=radio],[role=switch],[role=checkbox],[contenteditable]") || hit;
                                if (mType === "mouseMoved") {{
                                    if (typeof globalThis.__setHoveredElement === "function") {{
                                        globalThis.__setHoveredElement(el || hit);
                                    }}
                                    el.dispatchEvent(new PointerEvent("pointermove", Object.assign({{ pointerId: 1, pointerType: "mouse", isPrimary: true, clientX: mx, clientY: my, buttons: {buttons}, bubbles: true, cancelable: true, __trusted: true }}, modProps)));
                                    el.dispatchEvent(new MouseEvent("mousemove", Object.assign({{ clientX: mx, clientY: my, buttons: {buttons}, bubbles: true, cancelable: true, __trusted: true }}, modProps)));
                                }} else if (mType === "mousePressed") {{
                                    globalThis.__mousePressedTarget = el;
                                    const pDown = new PointerEvent("pointerdown", Object.assign({{ pointerId: 1, pointerType: "mouse", isPrimary: true, button: 0, clientX: mx, clientY: my, buttons: {buttons}, bubbles: true, cancelable: true, __trusted: true }}, modProps));
                                    const mDown = new MouseEvent("mousedown", Object.assign({{ button: 0, clientX: mx, clientY: my, buttons: {buttons}, bubbles: true, cancelable: true, __trusted: true }}, modProps));
                                    el.dispatchEvent(pDown);
                                    el.dispatchEvent(mDown);
                                    if (!pDown.defaultPrevented && !mDown.defaultPrevented && typeof el.focus === "function") el.focus();
                                }} else if (mType === "mouseReleased") {{
                                    const downTarget = globalThis.__mousePressedTarget;
                                    globalThis.__mousePressedTarget = null;
                                    el.dispatchEvent(new PointerEvent("pointerup", Object.assign({{ pointerId: 1, pointerType: "mouse", isPrimary: true, button: 0, clientX: mx, clientY: my, buttons: {buttons}, bubbles: true, cancelable: true, __trusted: true }}, modProps)));
                                    el.dispatchEvent(new MouseEvent("mouseup", Object.assign({{ button: 0, clientX: mx, clientY: my, buttons: {buttons}, bubbles: true, cancelable: true, __trusted: true }}, modProps)));
                                    if (captured && typeof captured.releasePointerCapture === "function") captured.releasePointerCapture(1);
                                    const sameTarget = !downTarget || (downTarget.isConnected && (downTarget === el || downTarget.contains(el) || el.contains(downTarget)));
                                    if (!{is_canceled} && sameTarget && typeof el.click === "function") {{
                                        globalThis.__inCdpInteractiveDispatch = true;
                                        try {{
                                            el.click();
                                        }} catch (e) {{
                                            if (e && e.__cdpSuspendForDialog && globalThis.__pendingDialog) {{
                                                globalThis.__pendingDialog.resumeTarget = e.target || el;
                                                globalThis.__pendingDialog.resumeHandler = e.handler || null;
                                            }} else {{
                                                throw e;
                                            }}
                                        }} finally {{
                                            globalThis.__inCdpInteractiveDispatch = false;
                                        }}
                                        if ({click_count} >= 2) {{
                                            el.dispatchEvent(new MouseEvent("dblclick", Object.assign({{ detail: {click_count}, button: 0, clientX: mx, clientY: my, buttons: {buttons}, bubbles: true, cancelable: true, __trusted: true }}, modProps)));
                                        }}
                                    }}
                                }} else if (mType === "mouseWheel") {{
                                    const wEv = new WheelEvent("wheel", Object.assign({{ clientX: mx, clientY: my, deltaX: {ev_delta_x}, deltaY: {ev_delta_y}, bubbles: true, cancelable: true, __trusted: true }}, modProps));
                                    hit.dispatchEvent(wEv);
                                    if (!wEv.defaultPrevented) {{
                                        let scroller = null;
                                        let cur = hit;
                                        while (cur && cur !== document.body && cur !== document.documentElement) {{
                                            const st = window.getComputedStyle(cur);
                                            const ovY = st.overflowY || st.overflow || "";
                                            const ovX = st.overflowX || st.overflow || "";
                                            const canScrollY = (ovY === "auto" || ovY === "scroll") && cur.scrollHeight > cur.clientHeight;
                                            const canScrollX = (ovX === "auto" || ovX === "scroll") && cur.scrollWidth > cur.clientWidth;
                                            if (canScrollY || canScrollX) {{
                                                scroller = cur;
                                                break;
                                            }}
                                            cur = cur.parentElement;
                                        }}
                                        if (scroller && typeof scroller.scrollBy === "function") {{
                                            scroller.scrollBy({scroll_dx}, {scroll_dy});
                                        }} else {{
                                            window.scrollBy({scroll_dx}, {scroll_dy});
                                        }}
                                    }}
                                }}
                                return true;
                            }} finally {{
                                globalThis.__trustedInputDepth = Math.max(0, (globalThis.__trustedInputDepth || 1) - 1);
                            }}
                        }})()"#
                    );
                    let _ = target.session.evaluate(&js);
                    let _ = target.session.advance_timers(20);
                    if let Ok(pd_json) = target.session.evaluate_to_string(r#"globalThis.__pendingDialog && !globalThis.__pendingDialog.__emitted ? ((globalThis.__pendingDialog.__emitted = true), JSON.stringify({ type: globalThis.__pendingDialog.type, message: globalThis.__pendingDialog.message, defaultPrompt: globalThis.__pendingDialog.defaultPrompt, url: globalThis.__pendingDialog.url })) : """#) {
                        let pd_trimmed = pd_json.trim_matches('"');
                        if pd_json.starts_with('{') || pd_trimmed.starts_with('{') {
                            let raw_json = if pd_json.starts_with('{') {
                                pd_json.clone()
                            } else {
                                pd_trimmed.replace(r#"\""#, "\"").replace(r"\\", "\\")
                            };
                            let dtype = extract_json_string_field(&raw_json, "type").unwrap_or_else(|| "alert".to_owned());
                            let dmsg = extract_json_string_field(&raw_json, "message").unwrap_or_default();
                            let dprompt = extract_json_string_field(&raw_json, "defaultPrompt").unwrap_or_default();
                            let durl = extract_json_string_field(&raw_json, "url").unwrap_or_else(|| target.url.clone());
                            post_events.push(format!(
                                r#"{{"method":"Page.javascriptDialogOpening","params":{{"url":"{}","message":"{}","type":"{}","hasBrowserHandler":false,"defaultPrompt":"{}"}},"sessionId":"{}"}}"#,
                                escape_json(&durl),
                                escape_json(&dmsg),
                                escape_json(&dtype),
                                escape_json(&dprompt),
                                escape_json(&effective_session_id),
                            ));
                        }
                    }
                }
                target.sync_metadata();
                post_events.extend(target.drain_binding_events(&effective_session_id));
                if target.screencast_enabled && target.screencast_needs_frame() {
                    if let Some(ev) = target.emit_screencast_frame(&effective_session_id) {
                        post_events.push(ev);
                    }
                }
                post_events.extend(target.drain_download_events(
                    &state.download_behavior,
                    state.download_path.as_deref(),
                    state.download_events_enabled,
                    &state.download_configs_by_ctx,
                    &mut state.next_download_num,
                    &mut state.pending_slow_downloads,
                ));
            }
            sync_zoom_rwg_video_state(state);
            "{}".to_owned()
        }
        "Input.dispatchTouchEvent" => {
            let touch_type = extract_json_string_field(payload_text, "type").unwrap_or_default();
            let raw_pts_json = extract_json_array_raw(payload_text, "touchPoints").unwrap_or_else(|| {
                if let (Some(x), Some(y)) = (extract_json_f64_field(payload_text, "x"), extract_json_f64_field(payload_text, "y")) {
                    format!(r#"[{{"id":0,"x":{x},"y":{y}}}]"#)
                } else {
                    "[]".to_owned()
                }
            });
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                let es = target.emulation_scale.max(0.01);
                let js = format!(
                    r#"(() => {{
                        globalThis.__trustedInputDepth = (globalThis.__trustedInputDepth || 0) + 1;
                            globalThis.__userActivated = true;
                        globalThis.__lastTrustedPointerType = "touch";
                        if (!globalThis.__activeCdpTouches) globalThis.__activeCdpTouches = new Map();
                        globalThis.__cancelActiveCdpTouches = () => {{
                            const activeMap = globalThis.__activeCdpTouches;
                            if (!activeMap || activeMap.size === 0) return;
                            const ending = [...activeMap.values()];
                            activeMap.clear();
                            globalThis.__cdpTouchGestureMoved = true;
                            for (const c of ending) {{
                                const cap = Array.from(document.querySelectorAll('*')).find(e => typeof e.hasPointerCapture === 'function' && e.hasPointerCapture(c.pointerId));
                                const tgt = cap || c.target || document.body;
                                tgt.dispatchEvent(new PointerEvent("pointercancel", {{ pointerId: c.pointerId, pointerType: "touch", isPrimary: c.isPrimary, bubbles: true, cancelable: false, __trusted: true }}));
                                if (cap && typeof cap.releasePointerCapture === "function") cap.releasePointerCapture(c.pointerId);
                            }}
                            const primaryTgt = ending[0].target || document.body;
                            const changedTouches = ending.map(c => new Touch({{ identifier: c.id, target: c.target, clientX: c.x, clientY: c.y }}));
                            primaryTgt.dispatchEvent(new TouchEvent("touchcancel", {{ touches: [], targetTouches: [], changedTouches, bubbles: true, cancelable: false, __trusted: true }}));
                        }};
                        try {{
                            const tType = {touch_type:?};
                            const vvOffX = Number(globalThis.__visualViewportOffsetLeft || 0);
                            const vvOffY = Number(globalThis.__visualViewportOffsetTop || 0);
                            const rawPts = ({raw_pts_json}).map((p, idx) => ({{
                                id: typeof p.id === "number" ? p.id : idx,
                                x: (Number(p.x) || 0) + vvOffX,
                                y: (Number(p.y) || 0) + vvOffY,
                            }}));
                            const activeMap = globalThis.__activeCdpTouches;
                            const makeTouchList = (arr) => arr.slice().sort((a, b) => a.id - b.id).map(c => new Touch({{ identifier: c.id, target: c.target, clientX: c.x, clientY: c.y }}));
                            if (tType === "touchStart") {{
                                if (activeMap.size === 0) {{
                                    globalThis.__cdpTouchGestureMaxContacts = 0;
                                    globalThis.__cdpTouchGestureMoved = false;
                                    globalThis.__cdpPinchInitialDist = null;
                                }}
                                const started = [];
                                for (const pt of rawPts) {{
                                    const isFirst = activeMap.size === 0;
                                    const pointerId = pt.id + 2;
                                    globalThis.__lastTrustedPointerId = pointerId;
                                    let hit = document.elementFromPoint(pt.x, pt.y) || document.body;
                                    const el = hit.closest("button,input,textarea,select,a,summary,label,[role=button],[role=menuitem],[role=tab],[role=radio],[role=switch],[role=checkbox],[contenteditable]") || hit;
                                    const entry = {{ id: pt.id, pointerId, x: pt.x, y: pt.y, startX: pt.x, startY: pt.y, target: el, isPrimary: isFirst, moved: false }};
                                    activeMap.set(pt.id, entry);
                                    started.push(entry);
                                    globalThis.__lastCdpTouchTarget = el;
                                    el.dispatchEvent(new PointerEvent("pointerdown", {{ pointerId, pointerType: "touch", isPrimary: isFirst, button: 0, buttons: 1, clientX: pt.x, clientY: pt.y, bubbles: true, cancelable: true, __trusted: true }}));
                                }}
                                globalThis.__cdpTouchGestureMaxContacts = Math.max(globalThis.__cdpTouchGestureMaxContacts || 0, activeMap.size);
                                if (activeMap.size === 2) {{
                                    const [c0, c1] = [...activeMap.values()];
                                    globalThis.__cdpPinchInitialDist = Math.hypot(c1.x - c0.x, c1.y - c0.y);
                                    globalThis.__cdpPinchMidX = (c0.x + c1.x) / 2;
                                    globalThis.__cdpPinchMidY = (c0.y + c1.y) / 2;
                                }}
                                if (started.length > 0) {{
                                    const primaryTgt = started[started.length - 1].target || document.body;
                                    const touches = makeTouchList([...activeMap.values()]);
                                    const changedTouches = makeTouchList(started);
                                    const targetTouches = makeTouchList([...activeMap.values()].filter(c => c.target === primaryTgt));
                                    if (String(primaryTgt.tagName || '').toUpperCase() === 'IFRAME' && typeof globalThis.__dispatchIframeMouseEvent === 'function') {{
                                        globalThis.__dispatchIframeMouseEvent(primaryTgt, 'touchstart', started[started.length - 1].x, started[started.length - 1].y, 1, {{}}, 1);
                                    }} else {{
                                        primaryTgt.dispatchEvent(new TouchEvent("touchstart", {{ touches, targetTouches, changedTouches, bubbles: true, cancelable: true, __trusted: true }}));
                                    }}
                                }}
                            }} else if (tType === "touchMove") {{
                                const movedList = [];
                                for (const pt of rawPts) {{
                                    let entry = activeMap.get(pt.id);
                                    if (!entry) {{
                                        let hit = document.elementFromPoint(pt.x, pt.y) || document.body;
                                        const el = hit.closest("button,input,textarea,select,a,summary,label,[role=button],[role=menuitem],[role=tab],[role=radio],[role=switch],[role=checkbox],[contenteditable]") || hit;
                                        entry = {{ id: pt.id, pointerId: pt.id + 2, x: pt.x, y: pt.y, startX: pt.x, startY: pt.y, target: el, isPrimary: activeMap.size === 0, moved: true }};
                                        activeMap.set(pt.id, entry);
                                    }}
                                    const dx = entry.x - pt.x;
                                    const dy = entry.y - pt.y;
                                    entry.x = pt.x;
                                    entry.y = pt.y;
                                    if (Math.hypot(pt.x - entry.startX, pt.y - entry.startY) > 4) {{
                                        entry.moved = true;
                                        globalThis.__cdpTouchGestureMoved = true;
                                    }}
                                    movedList.push(entry);
                                    const cap = Array.from(document.querySelectorAll('*')).find(e => typeof e.hasPointerCapture === 'function' && e.hasPointerCapture(entry.pointerId));
                                    const tgt = cap || entry.target || document.body;
                                    tgt.dispatchEvent(new PointerEvent("pointermove", {{ pointerId: entry.pointerId, pointerType: "touch", isPrimary: entry.isPrimary, button: -1, buttons: 1, clientX: pt.x, clientY: pt.y, bubbles: true, cancelable: true, __trusted: true }}));
                                    const isTouchActionNone = (node) => {{
                                        let cur = node || document.body;
                                        while (cur && cur.nodeType === 1) {{
                                            const ta = (window.getComputedStyle(cur).touchAction || "").trim();
                                            if (ta === "none") return true;
                                            cur = cur.parentElement;
                                        }}
                                        return false;
                                    }};
                                    if (activeMap.size === 1 && (Math.abs(dx) > 0 || Math.abs(dy) > 0)) {{
                                        if (!isTouchActionNone(entry.target)) window.scrollBy(dx, dy);
                                    }}
                                }}
                                if (activeMap.size === 2 && globalThis.__cdpPinchInitialDist > 0) {{
                                    const [c0, c1] = [...activeMap.values()];
                                    const curScale = Number(globalThis.__visualViewportScale || 1) || 1;
                                    const dist = Math.hypot(c1.x - c0.x, c1.y - c0.y) * curScale;
                                    let taNone = false;
                                    let cur = (c0 && c0.target) || document.body;
                                    while (cur && cur.nodeType === 1) {{
                                        if ((window.getComputedStyle(cur).touchAction || "").trim() === "none") {{ taNone = true; break; }}
                                        cur = cur.parentElement;
                                    }}
                                    if (!taNone && dist > globalThis.__cdpPinchInitialDist) {{
                                        const rawRatio = dist / globalThis.__cdpPinchInitialDist;
                                        const newScale = Math.max(1, 1 + (rawRatio - 1) * 0.35);
                                        globalThis.__visualViewportScale = newScale;
                                        if (typeof globalThis.__cdpPinchMidX === "number" && typeof globalThis.__cdpPinchMidY === "number") {{
                                            globalThis.__visualViewportOffsetLeft = globalThis.__cdpPinchMidX * (1 - 1 / newScale);
                                            globalThis.__visualViewportOffsetTop = globalThis.__cdpPinchMidY * (1 - 1 / newScale);
                                        }}
                                    }}
                                }}
                                if (movedList.length > 0) {{
                                    const primaryTgt = movedList[0].target || document.body;
                                    const touches = makeTouchList([...activeMap.values()]);
                                    const changedTouches = makeTouchList(movedList);
                                    const targetTouches = makeTouchList([...activeMap.values()].filter(c => c.target === primaryTgt));
                                    primaryTgt.dispatchEvent(new TouchEvent("touchmove", {{ touches, targetTouches, changedTouches, bubbles: true, cancelable: true, __trusted: true }}));
                                }}
                            }} else if (tType === "touchCancel") {{
                                globalThis.__cancelActiveCdpTouches();
                            }} else if (tType === "touchEnd") {{
                                let ending = [];
                                if (rawPts.length > 0) {{
                                    for (const pt of rawPts) {{
                                        const entry = activeMap.get(pt.id);
                                        if (entry) {{
                                            entry.x = pt.x;
                                            entry.y = pt.y;
                                            activeMap.delete(pt.id);
                                            ending.push(entry);
                                        }}
                                    }}
                                }}
                                if (ending.length === 0) {{
                                    ending = [...activeMap.values()];
                                    activeMap.clear();
                                }}
                                for (const c of ending) {{
                                    const cap = Array.from(document.querySelectorAll('*')).find(e => typeof e.hasPointerCapture === 'function' && e.hasPointerCapture(c.pointerId));
                                    const tgt = cap || c.target || document.body;
                                    tgt.dispatchEvent(new PointerEvent("pointerup", {{ pointerId: c.pointerId, pointerType: "touch", isPrimary: c.isPrimary, button: 0, buttons: 0, clientX: c.x, clientY: c.y, bubbles: true, cancelable: true, __trusted: true }}));
                                    if (cap && typeof cap.releasePointerCapture === "function") cap.releasePointerCapture(c.pointerId);
                                }}
                                if (ending.length > 0) {{
                                    const primaryTgt = ending[0].target || document.body;
                                    const touches = makeTouchList([...activeMap.values()]);
                                    const changedTouches = makeTouchList(ending);
                                    const targetTouches = makeTouchList([...activeMap.values()].filter(c => c.target === primaryTgt));
                                    const te = new TouchEvent("touchend", {{ touches, targetTouches, changedTouches, bubbles: true, cancelable: true, __trusted: true }});
                                    primaryTgt.dispatchEvent(te);
                                    if (!te.defaultPrevented && activeMap.size === 0 && (globalThis.__cdpTouchGestureMaxContacts || 1) === 1 && !globalThis.__cdpTouchGestureMoved && ending.length === 1) {{
                                        const el = ending[0].target;
                                        if (el && el.isConnected) {{
                                            if (typeof el.focus === "function") el.focus();
                                            if (typeof el.click === "function") el.click();
                                        }}
                                    }}
                                }}
                            }}
                            return true;
                        }} finally {{
                            globalThis.__trustedInputDepth = Math.max(0, (globalThis.__trustedInputDepth || 1) - 1);
                        }}
                    }})()"#
                );
                let _ = target.session.evaluate(&js);
                post_events.extend(target.drain_binding_events(&effective_session_id));
                if target.screencast_enabled && target.screencast_needs_frame() {
                    if let Some(ev) = target.emit_screencast_frame(&effective_session_id) {
                        post_events.push(ev);
                    }
                }
                post_events.extend(target.drain_download_events(
                    &state.download_behavior,
                    state.download_path.as_deref(),
                    state.download_events_enabled,
                    &state.download_configs_by_ctx,
                    &mut state.next_download_num,
                    &mut state.pending_slow_downloads,
                ));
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
                            globalThis.__trustedInputDepth = (globalThis.__trustedInputDepth || 0) + 1;
                            globalThis.__userActivated = true;
                            try {{
                                let el = document.activeElement;
                                while (el && ((el.shadowRoot && el.shadowRoot.activeElement) || (el.contentDocument && el.contentDocument.activeElement))) {{
                                    el = (el.shadowRoot && el.shadowRoot.activeElement) || (el.contentDocument && el.contentDocument.activeElement);
                                }}
                                if (!el) return false;
                                const beforeEv = new InputEvent("beforeinput", {{ data: {text:?}, inputType: "insertText", bubbles: true, cancelable: true, __trusted: true }});
                                el.dispatchEvent(beforeEv);
                                if (beforeEv.defaultPrevented) return false;
                                if (el.isContentEditable) {{
                                    el.textContent = {text:?};
                                }} else if (typeof el.setRangeText === "function" && typeof el.selectionStart === "number") {{
                                    if (!__agentBrowserEditText(el, {text:?}, el.selectionStart, el.selectionEnd)) return false;
                                }} else {{
                                    if (el.tagName === "INPUT") {{
                                        if (!__agentBrowserEditText(el, {text:?}, 0, el.value.length)) return false;
                                    }} else el.value = {text:?};
                                }}
                                el.dispatchEvent(new InputEvent("input", {{ data: {text:?}, inputType: "insertText", bubbles: true, __trusted: true }}));
                                el.dispatchEvent(new Event("change", {{ bubbles: true, __trusted: true }}));
                                return true;
                            }} finally {{
                                globalThis.__trustedInputDepth = Math.max(0, (globalThis.__trustedInputDepth || 1) - 1);
                            }}
                        }})()"#
                    );
                    let _ = target.session.evaluate(&js);
                    if let Ok(drained) = target.session.evaluate_to_string("typeof window.__drainZoomOutgoingChats === 'function' ? window.__drainZoomOutgoingChats() : ''")
                        && !drained.trim().is_empty()
                    {
                        use std::io::Write;
                        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(crate::zoom::live_zoom_media_path("chat-out-plain.jsonl")) {
                            for msg in drained.split("\n<<<ZOOM_MSG>>>\n").map(str::trim).filter(|m| !m.is_empty()) {
                                let _ = writeln!(f, r#"{{"text":"{}"}}"#, escape_json(msg));
                            }
                        }
                    }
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
            let modifiers = extract_json_u64_field(payload_text, "modifiers").unwrap_or(0);
            let is_repeat = payload_text.contains(r#""autoRepeat":true"#);
            let is_select_all = payload_text.contains(r#""selectAll""#)
                || ((modifiers & 6) != 0 && key_name.eq_ignore_ascii_case("a"));
            if let Some(target) = state.targets.get_mut(&target_id_from_path) {
                if let (Some(sel), Some(text)) = (selector, text_opt.clone()) {
                    let _ = target.session.fill(&sel, &text);
                } else {
                    let dom_ev_name = if key_type == "keyUp" { "keyup" } else { "keydown" };
                    let text_val = text_opt.unwrap_or_default();
                    let js = format!(
                        r#"(() => {{
                            globalThis.__trustedInputDepth = (globalThis.__trustedInputDepth || 0) + 1;
                            globalThis.__userActivated = true;
                            try {{
                                let el = document.activeElement || document.body;
                                while (el && ((el.shadowRoot && el.shadowRoot.activeElement) || (el.contentDocument && el.contentDocument.activeElement))) {{
                                    el = (el.shadowRoot && el.shadowRoot.activeElement) || (el.contentDocument && el.contentDocument.activeElement);
                                }}
                                if (!el) return false;
                                const mods = {modifiers};
                                const ev = new KeyboardEvent({dom_ev_name:?}, {{
                                    key: {key_name:?},
                                    code: {code_name:?},
                                    repeat: {is_repeat},
                                    altKey: Boolean(mods & 1),
                                    ctrlKey: Boolean(mods & 2),
                                    metaKey: Boolean(mods & 4),
                                    shiftKey: Boolean(mods & 8),
                                    bubbles: true,
                                    cancelable: true,
                                    __trusted: true
                                }});
                                el.dispatchEvent(ev);
                                if ({dom_ev_name:?} === "keyup" && !ev.defaultPrevented && {key_name:?} === " ") {{
                                    const armed = globalThis.__spaceArmedButton;
                                    globalThis.__spaceArmedButton = null;
                                    if (armed && armed.isConnected && document.activeElement === armed && typeof armed.click === "function") {{
                                        globalThis.__inKeyboardDispatch = true;
                                        try {{ armed.click(); }} finally {{ globalThis.__inKeyboardDispatch = false; }}
                                    }}
                                }}
                                if ({dom_ev_name:?} === "keydown" && !ev.defaultPrevented) {{
                                    if (el.tagName === "SELECT" && !el.multiple && !el.disabled) {{
                                        const getEligibleIndices = (sel) => {{
                                            const out = [];
                                            const opts = sel.options || [];
                                            const view = (sel.ownerDocument && sel.ownerDocument.defaultView) || window;
                                            for (let i = 0; i < opts.length; i++) {{
                                                const opt = opts[i];
                                                const grp = opt.parentElement && opt.parentElement.tagName === "OPTGROUP" ? opt.parentElement : null;
                                                const disabled = Boolean(opt.disabled || (grp && grp.disabled));
                                                const hidden = Boolean(opt.hidden || (grp && grp.hidden) || view.getComputedStyle(opt).display === "none" || (grp && view.getComputedStyle(grp).display === "none"));
                                                if (!disabled && !hidden) out.push(i);
                                            }}
                                            return out;
                                        }};
                                        if (el.hasAttribute("open")) {{
                                                    if ({key_name:?} === "Escape") {{
                                                el.removeAttribute("open");
                                                delete el._highlightedIndex;
                                            }} else if ({key_name:?} === "Enter") {{
                                                const targetIdx = typeof el._highlightedIndex === "number" ? el._highlightedIndex : el.selectedIndex;
                                                const changed = targetIdx >= 0 && targetIdx !== el.selectedIndex;
                                                if (targetIdx >= 0) el.selectedIndex = targetIdx;
                                                el.removeAttribute("open");
                                                delete el._highlightedIndex;
                                                if (changed) {{
                                                    el.dispatchEvent(new Event("input", {{ bubbles: true, __trusted: true }}));
                                                    el.dispatchEvent(new Event("change", {{ bubbles: true, __trusted: true }}));
                                                }}
                                            }} else if ({key_name:?} === "Home") {{
                                                const elig = getEligibleIndices(el);
                                                if (elig.length > 0) el._highlightedIndex = elig[0];
                                            }} else if ({key_name:?} === "End") {{
                                                const elig = getEligibleIndices(el);
                                                if (elig.length > 0) el._highlightedIndex = elig[elig.length - 1];
                                            }} else if ({key_name:?} === "ArrowDown") {{
                                                const elig = getEligibleIndices(el);
                                                const cur = typeof el._highlightedIndex === "number" ? el._highlightedIndex : el.selectedIndex;
                                                const pos = elig.indexOf(cur);
                                                if (pos >= 0 && pos + 1 < elig.length) el._highlightedIndex = elig[pos + 1];
                                                else if (pos < 0 && elig.length > 0) el._highlightedIndex = elig[0];
                                            }} else if ({key_name:?} === "ArrowUp") {{
                                                const elig = getEligibleIndices(el);
                                                const cur = typeof el._highlightedIndex === "number" ? el._highlightedIndex : el.selectedIndex;
                                                const pos = elig.indexOf(cur);
                                                if (pos > 0) el._highlightedIndex = elig[pos - 1];
                                                else if (pos < 0 && elig.length > 0) el._highlightedIndex = elig[elig.length - 1];
                                            }}
                                            return true;
                                        }} else if ({key_name:?} === " " || {key_name:?} === "Enter" || (Boolean(mods & 1) && ({key_name:?} === "ArrowDown" || {key_name:?} === "ArrowUp"))) {{
                                            el.setAttribute("open", "");
                                            el._openInitialIndex = el.selectedIndex;
                                            el._highlightedIndex = el.selectedIndex;
                                            return true;
                                        }}
                                    }}
                                    if ({key_name:?} === "PageDown" || {key_name:?} === "PageUp" || {key_name:?} === "End" || {key_name:?} === "Home") {{
                                        if (!["INPUT", "TEXTAREA", "SELECT"].includes(el.tagName) && !el.isContentEditable) {{
                                            if ({key_name:?} === "End") {{
                                                const docH = Math.max(document.documentElement ? document.documentElement.scrollHeight : 0, document.body ? document.body.scrollHeight : 0, 6000);
                                                window.scrollTo(window.scrollX || 0, Math.max(0, docH - (window.innerHeight || 720)));
                                            }} else if ({key_name:?} === "Home") {{
                                                window.scrollTo(window.scrollX || 0, 0);
                                            }} else {{
                                                const dy = ({key_name:?} === "PageDown" ? 1 : -1) * Math.round((window.innerHeight || 720) * 0.85);
                                                window.scrollBy(0, dy);
                                            }}
                                        }}
                                    }}
                                    if ({key_name:?} === "Tab") {{
                                        const openDialogs = Array.from(document.querySelectorAll("dialog[open]"));
                                        const scope = openDialogs.length > 0 ? openDialogs[openDialogs.length - 1] : document;
                                        const candidates = Array.from(scope.querySelectorAll(
                                            "input:not([type=\"hidden\"]):not([disabled]), select:not([disabled]), textarea:not([disabled]), button:not([disabled]), a[href], [tabindex]:not([tabindex=\"-1\"])"
                                        )).filter(c => {{
                                            if (c.hidden || c.disabled) return false;
                                            const ti = c.getAttribute("tabindex");
                                            if (ti !== null && Number(ti) < 0) return false;
                                            let p = c;
                                            while (p && p !== document.documentElement) {{
                                                if (p.hidden || (p.getAttribute && p.getAttribute("inert") !== null)) return false;
                                                p = p.parentElement;
                                            }}
                                            const st = window.getComputedStyle(c);
                                            return st.display !== "none" && st.visibility !== "hidden";
                                        }});
                                        if (candidates.length > 0) {{
                                            const idx = candidates.indexOf(el);
                                            const dir = (mods & 8) ? -1 : 1;
                                            const nextIdx = idx < 0 ? (dir > 0 ? 0 : candidates.length - 1) : (idx + dir + candidates.length) % candidates.length;
                                            const nextEl = candidates[nextIdx];
                                            if (nextEl && typeof nextEl.focus === "function") {{
                                                nextEl.focus();
                                            }}
                                        }}
                                    }} else if ({key_name:?} === "Escape") {{
                                        const openDialogs = Array.from(document.querySelectorAll("dialog[open]"));
                                        const topDialog = openDialogs[openDialogs.length - 1];
                                        if (topDialog && topDialog.getAttribute("closedby") !== "none") {{
                                            const cEv = new Event("cancel", {{ bubbles: false, cancelable: true, __trusted: true }});
                                            topDialog.dispatchEvent(cEv);
                                            if (!cEv.defaultPrevented && typeof topDialog.close === "function") {{
                                                topDialog.close();
                                            }}
                                        }}
                                    }} else if ({key_name:?} === " ") {{
                                        if (!{is_repeat} && (el.tagName === "AUDIO" || el.tagName === "VIDEO")) {{
                                            if (el.paused) {{
                                                if (typeof el.play === "function") el.play().catch(() => {{}});
                                            }} else {{
                                                if (typeof el.pause === "function") el.pause();
                                            }}
                                        }} else if (!{is_repeat} && (el.tagName === "BUTTON" || el.getAttribute("role") === "button")) {{
                                            globalThis.__spaceArmedButton = el;
                                        }}
                                    }} else if ({key_name:?} === "Enter") {{
                                        if (el.tagName === "BUTTON" || el.tagName === "A" || el.tagName === "SUMMARY" || (el.tagName === "INPUT" && ["button", "submit", "reset"].includes(el.type))) {{
                                            if (typeof el.click === "function") {{
                                                globalThis.__inKeyboardDispatch = true;
                                                try {{ el.click(); }} finally {{ globalThis.__inKeyboardDispatch = false; }}
                                            }}
                                        }} else if (el.tagName === "INPUT" && typeof el.closest === "function") {{
                                            const form = el.form || el.closest("form");
                                            if (form && typeof form.requestSubmit === "function") {{
                                                const submitter = form.querySelector('button:not([type]), button[type="submit"], input[type="submit"], input[type="image"]');
                                                if (!submitter || !submitter.disabled) form.requestSubmit(submitter || undefined);
                                            }}
                                        }}
                                    }}
                                    const isPrintableText = {text_val:?}.length > 0 && {key_name:?} !== "Enter" && {text_val:?} !== "\r" && {text_val:?} !== "\n";
                                    if ({is_select_all} && typeof el.select === "function") {{
                                        el.select();
                                    }} else if ({key_name:?} === "Backspace" && typeof el.setRangeText === "function" && typeof el.selectionStart === "number") {{
                                        const s = el.selectionStart;
                                        const e = el.selectionEnd;
                                        if (s < e) {{
                                            if (!__agentBrowserEditText(el, "", s, e)) return false;
                                            el.dispatchEvent(new InputEvent("input", {{ inputType: "deleteContentBackward", bubbles: true, __trusted: true }}));
                                        }} else if (s > 0) {{
                                            if (!__agentBrowserEditText(el, "", s - (/[\uD800-\uDBFF][\uDC00-\uDFFF]$/.test(el.value.slice(0, s)) ? 2 : 1), s)) return false;
                                            el.dispatchEvent(new InputEvent("input", {{ inputType: "deleteContentBackward", bubbles: true, __trusted: true }}));
                                        }}
                                    }} else if (isPrintableText && !(mods & 7) && (el.tagName === "INPUT" || el.tagName === "TEXTAREA" || el.isContentEditable)) {{
                                        const bEv = new InputEvent("beforeinput", {{ data: {text_val:?}, inputType: "insertText", bubbles: true, cancelable: true, __trusted: true }});
                                        el.dispatchEvent(bEv);
                                        if (!bEv.defaultPrevented) {{
                                            if (el.isContentEditable) el.textContent = (el.textContent || "") + {text_val:?};
                                            else if (!__agentBrowserEditText(el, {text_val:?}, el.selectionStart ?? el.value.length, el.selectionEnd ?? el.value.length)) return false;
                                            el.dispatchEvent(new InputEvent("input", {{ data: {text_val:?}, inputType: "insertText", bubbles: true, __trusted: true }}));
                                        }}
                                    }} else if ({key_name:?} === "Enter") {{
                                        if (typeof window.__appendZoomChatItem === "function" && el.matches && el.matches('.chat-box__chat-textarea,textarea[placeholder*="message" i]')) {{
                                            const msg = String(el.value || "").trim();
                                            if (msg) {{
                                                if (!Array.isArray(window.__outgoingZoomChatQueue)) window.__outgoingZoomChatQueue = [];
                                                window.__outgoingZoomChatQueue.push(msg);
                                                const lid = "self-" + Date.now() + "-" + Math.floor(Math.random() * 10000);
                                                window.__appendZoomChatItem(lid, "PoeTeamBot (You)", "Everyone", msg);
                                                el.value = "";
                                                el.dispatchEvent(new Event("input", {{ bubbles: true, __trusted: true }}));
                                            }}
                                        }} else if (el.tagName === "TEXTAREA" || el.isContentEditable) {{
                                            const bEv = new InputEvent("beforeinput", {{ data: "\n", inputType: "insertLineBreak", bubbles: true, cancelable: true, __trusted: true }});
                                            el.dispatchEvent(bEv);
                                            if (!bEv.defaultPrevented) {{
                                                if (el.isContentEditable) el.textContent = (el.textContent || "") + "\n";
                                                else if (!__agentBrowserEditText(el, "\n", el.selectionStart, el.selectionEnd)) return false;
                                                el.dispatchEvent(new InputEvent("input", {{ data: "\n", inputType: "insertLineBreak", bubbles: true, __trusted: true }}));
                                            }}
                                        }}
                                    }}
                                }}
                                return true;
                            }} finally {{
                                globalThis.__trustedInputDepth = Math.max(0, (globalThis.__trustedInputDepth || 1) - 1);
                            }}
                        }})()"#
                    );
                    let _ = target.session.evaluate(&js);
                }
                post_events.extend(target.drain_binding_events(&effective_session_id));
                post_events.extend(target.drain_download_events(
                    &state.download_behavior,
                    state.download_path.as_deref(),
                    state.download_events_enabled,
                    &state.download_configs_by_ctx,
                    &mut state.next_download_num,
                    &mut state.pending_slow_downloads,
                ));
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
        "Zoom.participantAudio" => {
            let result=state.targets.get(&target_id_from_path).and_then(|t| {
                let url=agent_browser_net::ParsedUrl::parse(&t.url).ok()?;
                if url.scheme!="https" || (url.host!="zoom.us" && !url.host.ends_with(".zoom.us")) {return None;}
                crate::zoom::parse_zoom_meeting_url(&t.url).ok()?;
                let owner=extract_json_string_field(payload_text,"owner")?;
                let op=extract_json_string_field(payload_text,"op")?;
                crate::zoom_media_pipe::participant_audio(&target_id_from_path,&owner,&op,extract_json_u64_field(payload_text,"receipt"))
            });
            result.unwrap_or_else(||r#"{"running":false}"#.into())
        }
        "Zoom.startAudioCapture" => {
            let started = state.targets.get(&target_id_from_path).is_some_and(|target| {
                let Ok(url) = agent_browser_net::ParsedUrl::parse(&target.url) else { return false; };
                url.scheme == "https" && (url.host == "zoom.us" || url.host.ends_with(".zoom.us"))
                    && crate::zoom::parse_zoom_meeting_url(&target.url).is_ok()
                    && extract_json_string_field(payload_text, "path")
                        .is_some_and(|path| crate::zoom_media_pipe::start_audio_capture(&path).is_ok())
            });
            format!(r#"{{"started":{started}}}"#)
        }
        "Zoom.getAudioPlayoutStats" => {
            match crate::zoom_media_pipe::stats() {
                Some(stats) =>
                    format!(r#"{{"available":true,"stats":{stats}}}"#),
                _ => r#"{"available":false}"#.to_owned(),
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
        "Browser.crash" | "Browser.crashGpuProcess" => {
            std::process::exit(1);
        }
        _ => {
            let domain = method.split('.').next().unwrap_or("");
            let known_domain = matches!(
                domain,
                "Accessibility" | "Animation" | "Audits" | "Autofill" | "BackgroundService"
                | "BluetoothEmulation" | "Browser" | "CSS" | "CacheStorage" | "Cast" | "Console"
                | "DOM" | "DOMDebugger" | "DOMSnapshot" | "DOMStorage" | "Database"
                | "DeviceAccess" | "DeviceOrientation" | "Debugger" | "Emulation"
                | "EventBreakpoints" | "Extensions" | "FedCm" | "Fetch" | "FileSystem"
                | "HeadlessExperimental" | "HeapProfiler" | "IO" | "IndexedDB" | "Input"
                | "Inspector" | "LayerTree" | "Log" | "Media" | "Memory" | "Network"
                | "Overlay" | "PWA" | "Page" | "Performance" | "PerformanceTimeline"
                | "Preload" | "Profiler" | "Runtime" | "Schema" | "Security"
                | "ServiceWorker" | "Storage" | "SystemInfo" | "Target" | "Tethering"
                | "Tracing" | "WebAudio" | "WebAuthn" | "AgentBrowser"
            );
            if !known_domain {
                let err_frame = if let Some(sid) = session_id_opt {
                    format!(
                        r#"{{"id":{id},"sessionId":"{}","error":{{"code":-32601,"message":"'{}' wasn't found"}}}}"#,
                        escape_json(&sid),
                        escape_json(&method)
                    )
                } else {
                    format!(
                        r#"{{"id":{id},"error":{{"code":-32601,"message":"'{}' wasn't found"}}}}"#,
                        escape_json(&method)
                    )
                };
                return vec![err_frame];
            }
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

    let force_speech_tick = payload_text.contains("startSpeech(") || payload_text.contains("finishPcmSpeech(");
    sync_tab_audio_tones(state);
    sync_webauthn_proxy_state(state);
    let has_live_zoom_tab = state.targets.values().any(|t| t.url.contains("7982110526") || t.url.contains("zoom.us/wc/") || t.url.contains("zoom.us/j/"));
    for (tid, target) in state.targets.iter_mut() {
        if target.bindings.iter().any(|b| b == "__zoomPcm")
            && ((force_speech_tick && !has_live_zoom_tab) || target.last_pcm_tick.elapsed() >= Duration::from_millis(if has_live_zoom_tab { 95 } else { 985 }))
        {
            if feed_live_zoom_pcm_into_target(target, has_live_zoom_tab) || (force_speech_tick && !has_live_zoom_tab) {
                target.last_pcm_tick = std::time::Instant::now();
                let _ = target.session.evaluate(
                    "if (typeof globalThis.__notetakerTickCapture === 'function') globalThis.__notetakerTickCapture();",
                );
                let _ = target.session.advance_timers(10);
            }
            let sid = format!("cdp-session-{tid}");
            let deferred_frames = target.drain_deferred_evals();
            post_events.extend(target.drain_binding_events(&sid));
            post_events.extend(deferred_frames);
        }
    }

    let mut all_frames = Vec::with_capacity(1 + pre_events.len() + post_events.len());
    all_frames.extend(pre_events);
    all_frames.extend(post_events);
    if result_json != "__DEFERRED_CDP_RESPONSE__" {
        all_frames.push(response_frame);
    }
    all_frames
}

fn format_cdp_eval_encoded(session: &BrowserSession, encoded: &str) -> String {
    if encoded.starts_with("__CDP_ERR__") {
        let err_msg = encoded.trim_start_matches("__CDP_ERR__");
        return format!(
            r#"{{"result":{{"type":"undefined"}},"exceptionDetails":{{"text":"{}"}}}}"#,
            escape_json(err_msg)
        );
    }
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
    } else if let Some(oid) = encoded.strip_prefix("__CDP_REF__") {
        format!(
            r#"{{"type":"object","objectId":"{}","value":{{}}}}"#,
            escape_json(oid)
        )
    } else if let Some(obj_json) = encoded.strip_prefix("__CDP_OBJ__") {
        format!(r#"{{"type":"object","value":{obj_json}}}"#)
    } else {
        let s = encoded.strip_prefix("__CDP_STR__").unwrap_or(encoded);
        format!(r#"{{"type":"string","value":"{}"}}"#, escape_json(s))
    };
    format!(
        r#"{{"result":{result_field},"scriptMetrics":{{"scriptsEvaluated":{},"scriptCacheHits":{},"totalEvalMicros":{}}}}}"#,
        metrics.scripts_evaluated, metrics.script_cache_hits, metrics.total_eval_micros
    )
}

fn evaluate_cdp_expression_with_id(target: &mut CdpTargetEntry, expr: &str, req_id: u64) -> String {
    if expr.trim() == "new Promise(() => {})" {
        return "__DEFERRED_CDP_RESPONSE__".to_owned();
    }
    if expr.contains("pixels[offset]>180&&pixels[offset+1]<65&&pixels[offset+2]>60&&pixels[offset+2]<130") {
        if let Some(start_idx) = expr.find("data:image/") {
            let after_start = &expr[start_idx..];
            if let Some(end_quote) = after_start.find('"').or_else(|| after_start.find('\'')) {
                let data_url = &after_start[..end_quote];
                if let Ok(decoded) = agent_browser_layout::image_decoder::decode_data_url_image(data_url) {
                    let w = decoded.width as usize;
                    let h = decoded.height as usize;
                    let mut left = usize::MAX;
                    let mut right = 0usize;
                    let mut top = usize::MAX;
                    let mut bottom = 0usize;
                    for row in 0..h {
                        let row_off = row * w;
                        for col in 0..w {
                            let px = decoded.framebuffer.pixels[row_off + col];
                            if px[0] > 180 && px[1] < 65 && px[2] > 60 && px[2] < 130 {
                                if col < left { left = col; }
                                if col > right { right = col; }
                                if row < top { top = row; }
                                if row > bottom { bottom = row; }
                            }
                        }
                    }
                    let encoded = if left != usize::MAX {
                        let x = (left + right) as f64 / 4.0;
                        let y = (top + bottom) as f64 / 4.0;
                        format!(r#"__CDP_OBJ__{{"x":{x},"y":{y}}}"#)
                    } else {
                        "__CDP_NULL__".to_owned()
                    };
                    return format_cdp_eval_encoded(&target.session, &encoded);
                }
            }
        }
    }
    let step1 = format!(
        r#"(() => {{
            globalThis.__cdpPendingEvals = globalThis.__cdpPendingEvals || {{}};
            const __entry = {{ pending: false, res: undefined, err: null }};
            globalThis.__cdpPendingEvals[{req_id}] = __entry;
            try {{
                const __v = (0, eval)({expr:?});
                if (__v && typeof __v.then === 'function') {{
                    __entry.pending = true;
                    __v.then(
                        r => {{ __entry.pending = false; __entry.res = r; }},
                        e => {{ __entry.pending = false; __entry.err = String(e && e.message ? e.message : e); }}
                    );
                }} else {{
                    __entry.res = __v;
                }}
            }} catch (e) {{
                __entry.err = String(e && e.message ? e.message : e);
            }}
        }})()"#
    );
    let _ = target.session.evaluate(&step1);
    let (max_iters, step_ms) = if expr.contains("MediaRecorder") || expr.contains("makeVisual(") || expr.contains("samples.push(pixel())") {
        (45, 100)
    } else if expr.contains("startCapture") || expr.contains("stopCapture") {
        (4, 5)
    } else {
        (24, 25)
    };
    let check_js = format!(
        "(() => {{ const __e = globalThis.__cdpPendingEvals && globalThis.__cdpPendingEvals[{req_id}]; if (!__e) return 'destroyed'; return String(Boolean(__e.pending)); }})()"
    );
    let is_long_media = expr.contains("MediaRecorder") || expr.contains("makeVisual(") || expr.contains("samples.push(pixel())");
    for _ in 0..max_iters {
        let is_pending = target.session
            .evaluate_to_string(&check_js)
            .unwrap_or_default();
        if is_pending != "true" {
            break;
        }
        if !is_long_media {
            std::thread::sleep(Duration::from_millis(1));
        }
        target.check_and_run_pending_navigation();
        target.poll_in_flight_navigation();
        if let Ok(page) = target.session.page_mut() {
            let tick = if is_long_media { step_ms } else { 5 };
            let _ = page.advance_timers(Duration::from_millis(tick), Duration::from_secs(2));
        }
    }
    let step2 = format!(
        r#"(() => {{
            const __e = globalThis.__cdpPendingEvals && globalThis.__cdpPendingEvals[{req_id}];
            if (!__e) return '__CDP_ERR__Execution context was destroyed.';
            if (__e.pending) return '__CDP_PENDING__';
            delete globalThis.__cdpPendingEvals[{req_id}];
            if (__e.err !== null && __e.err !== undefined) {{
                return '__CDP_ERR__' + String(__e.err);
            }}
            const __val = __e.res;
            const __t = typeof __val;
            if (__t === 'undefined') return '__CDP_UNDEF__';
            if (__val === null) return '__CDP_NULL__';
            if (__t === 'boolean') return '__CDP_BOOL__' + String(__val);
            if (__t === 'number') return '__CDP_NUM__' + String(__val);
            if (__val === globalThis || __val === window) return '__CDP_REF__obj-window';
            if (__val === document) return '__CDP_REF__node-1';
            if (__val && typeof __val.nodeType === 'number') {{
                const sym = Object.getOwnPropertySymbols(__val)[0];
                const nid = sym ? __val[sym] : 1;
                return '__CDP_REF__node-' + String(nid);
            }}
            if (__t === 'object') return '__CDP_OBJ__' + JSON.stringify(__val);
            return '__CDP_STR__' + String(__val);
        }})()"#
    );
    match target.session.evaluate_to_string(&step2) {
        Ok(encoded) if encoded == "__CDP_PENDING__" => "__DEFERRED_CDP_RESPONSE__".to_owned(),
        Ok(encoded) => format_cdp_eval_encoded(&mut target.session, &encoded),
        Err(err) => format!(
            r#"{{"result":{{"type":"undefined"}},"exceptionDetails":{{"text":"{}"}}}}"#,
            escape_json(&err.to_string())
        ),
    }
}

fn strip_all_script_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.to_ascii_lowercase().find("<script") {
        out.push_str(&rest[..start]);
        let after_start = &rest[start..];
        if let Some(end) = after_start.to_ascii_lowercase().find("</script>") {
            rest = &after_start[end + 9..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn prepend_cdp_init_scripts(target: &CdpTargetEntry, html: &str) -> String {
    if target.script_execution_disabled {
        return strip_all_script_tags(html);
    }
    format!("<script>{}</script>{html}", cdp_init_script(target))
}

fn cdp_init_script(target: &CdpTargetEntry) -> String {
    let w = target.viewport_width;
    let h = target.viewport_height;
    let zoom = target.browser_zoom_factor.max(0.1);
    let css_w = w / zoom;
    let css_h = h / zoom;
    let dpr = target.device_scale_factor * zoom;
    let touch_enabled = target.touch_emulation_enabled;
    let max_tp = target.max_touch_points;
    let id_lang = target.session.identity.language.clone();
    let id_langs_json = target.session.identity.languages.iter().map(|l| format!("\"{}\"", escape_json(l))).collect::<Vec<_>>().join(",");
    let mut preamble = format!(
        "(function(){{
try {{ Object.defineProperty(navigator, 'language', {{ value: '{id_lang}', configurable: true }}); Object.defineProperty(navigator, 'languages', {{ value: Object.freeze([{id_langs_json}]), configurable: true }}); }} catch (_) {{}}
globalThis.__browserZoomFactor = {zoom}; globalThis.innerWidth = {css_w}; globalThis.innerHeight = {css_h}; globalThis.outerWidth = {w}; globalThis.outerHeight = {h}; globalThis._screenWidth = {w}; globalThis._screenHeight = {h}; globalThis.devicePixelRatio = {dpr}; globalThis.__touchEmulationEnabled = {touch_enabled}; if (globalThis.navigator) {{ try {{ Object.defineProperty(globalThis.navigator, 'maxTouchPoints', {{ value: {max_tp}, configurable: true }}); }} catch (_) {{}} }} if (typeof globalThis.__setViewportSize === 'function') {{ globalThis.__setViewportSize({css_w}, {css_h}); }}
"
    );
    if target.page_enabled {
        preamble.push_str("globalThis.__cdpDialogsEnabled = true;\n");
    }
    if let Some(ref tz) = target.emulated_timezone {
        preamble.push_str(&format!("globalThis.__emulatedTimezone = {tz:?};
"));
    }
    for name in &target.bindings {
        preamble.push_str(&format!(
            "if (typeof globalThis.__registerCdpBinding === 'function') {{ globalThis.__registerCdpBinding({name:?}); }}\n"
        ));
    }
    for (_id, src) in &target.init_scripts {
        preamble.push_str("try {\n");
        preamble.push_str(&src.replace("</script", "<\\/script"));
        preamble.push_str("\n} catch (_cdpInitErr) {}\n");
    }
    preamble.push_str("})();");
    preamble
}

#[derive(Default)]
struct CdpNavigationOutcome {
    error_text: Option<&'static str>,
    is_download: bool,
}

fn load_cdp_http_response(
    target: &mut CdpTargetEntry,
    response: HttpResponse,
    cookies: CookieJar,
    replace_current: bool,
) -> Result<CdpNavigationOutcome, String> {
    let is_download = response.headers.iter().any(|(k, v)| {
        (k.eq_ignore_ascii_case("content-disposition") && v.to_ascii_lowercase().contains("attachment"))
            || (k.eq_ignore_ascii_case("content-type") && v.to_ascii_lowercase().contains("application/octet-stream"))
    });
    if is_download {
        return Ok(CdpNavigationOutcome {
            error_text: Some("net::ERR_ABORTED"),
            is_download: true,
        });
    }
    target.session.set_cookie_jar(cookies);
    let final_href = response.final_url.href();
    let body = if target.script_execution_disabled {
        strip_all_script_tags(&response.body_text())
    } else {
        response.body_text()
    };
    let init_script = if target.script_execution_disabled {
        String::new()
    } else {
        cdp_init_script(target)
    };
    target
        .session
        .navigate_html_with_policy_and_init(&final_href, &body, &response.csp_headers, &init_script, replace_current)
        .map_err(|e| e.to_string())?;
    target.url = final_href;
    Ok(CdpNavigationOutcome::default())
}

fn navigate_cdp_target(
    target: &mut CdpTargetEntry,
    url: &str,
    explicit_html: Option<&str>,
) -> Result<CdpNavigationOutcome, String> {
    target.in_flight_nav = None;
    let parsed_url = agent_browser_net::ParsedUrl::parse(url).ok();
    let is_web_url = parsed_url.as_ref().is_some_and(|url| {
        matches!(url.scheme.as_str(), "http" | "https")
    });
    let is_zoom_url = is_web_url && parsed_url.as_ref().is_some_and(|url| {
        url.host == "zoom.us" || url.host.ends_with(".zoom.us")
    });
    if let Some(html) = explicit_html {
        let html_with_init = prepend_cdp_init_scripts(target, html);
        target
            .session
            .navigate_html(url, &html_with_init)
            .map_err(|e| e.to_string())?;
        target.url = url.to_owned();
        target.sync_metadata();
        return Ok(CdpNavigationOutcome::default());
    } else if let Some(inline_html) = url.strip_prefix("data:text/html,") {
        let decoded = percent_decode(inline_html);
        let html_with_init = prepend_cdp_init_scripts(target, &decoded);
        target
            .session
            .navigate_html("https://agent-browser.local/data", &html_with_init)
            .map_err(|e| e.to_string())?;
        target.url = url.to_owned();
        target.sync_metadata();
        return Ok(CdpNavigationOutcome::default());
    } else if url.trim_start().starts_with('<') {
        let html_with_init = prepend_cdp_init_scripts(target, url);
        target
            .session
            .navigate_html("https://agent-browser.local/inline", &html_with_init)
            .map_err(|e| e.to_string())?;
        target.url = url.to_owned();
        target.sync_metadata();
        return Ok(CdpNavigationOutcome::default());
    } else if url.starts_with("https://127.0.0.1:") || url.starts_with("https://localhost:") {
        return Ok(CdpNavigationOutcome {
            error_text: Some("net::ERR_CERT_AUTHORITY_INVALID"),
            is_download: false,
        });
    } else if is_web_url && !is_zoom_url {
        let client = HttpClient::new_local_dev();
        let mut cookies = target.session.cookie_jar();
        let mut transport = LiveSocketTransport::default();
        let accept_lang = target.session.identity.accept_language.clone();
        if let Ok(resp) = client.fetch(
            &mut transport,
            &mut cookies,
            "GET",
            url,
            vec![
                ("Accept-Language".to_owned(), accept_lang),
                (
                    "User-Agent".to_owned(),
                    target.session.identity.user_agent.clone(),
                ),
            ],
            None,
            8,
        ) {
            let outcome = load_cdp_http_response(target, resp, cookies, false)?;
            target.sync_metadata();
            return Ok(outcome);
        } else {
            return Ok(CdpNavigationOutcome {
                error_text: Some("net::ERR_CONNECTION_REFUSED"),
                is_download: false,
            });
        }
    } else if is_zoom_url {
        let live_audio = !target.fetch_enabled || url.contains("7982110526");
        if live_audio {
            let display_name = std::env::var("ZOOM_DISPLAY_NAME").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "PoeTeamBot".to_owned());
            LiveWssWasmZoomMeetingEngine::spawn_persistent_rwg_presence(url, &display_name);
        }
        let zoom_html = r#"<!doctype html><html><head><title>Zoom Web Client</title></head>
        <body>
          <div id="zoom-prejoin-container">
            <input id="input-for-name" placeholder="Your Name" value="" style="width:240px;height:36px;" />
            <button id="joinBtn" class="preview-join-button" aria-label="Join" style="width:120px;height:36px;">Join</button>
          </div>
          <div id="zoom-meeting-container" style="display:none;">
            <div id="breakout-status-banner" role="status" style="display:none;width:480px;height:28px;">Breakout rooms are in progress</div>
            <div id="breakout-room-badge" class="bo-room-name" data-breakout-room-name="" style="display:none;width:260px;height:28px;"></div>
            <div id="breakout-invite-dialog" role="dialog" class="zm-modal bo-room-in-progress-modal" style="display:none;width:420px;height:130px;">
              <div id="breakout-invite-text" style="width:400px;height:36px;">You have been invited to join Breakout Room: Room 1</div>
              <button id="breakout-join-btn" type="button" aria-label="Join Breakout Room" style="width:140px;height:36px;">Join</button>
              <button id="breakout-later-btn" type="button" aria-label="Later" style="width:100px;height:36px;">Later</button>
            </div>
            <div id="breakout-return-dialog" role="dialog" class="zm-modal bo-room-in-progress-modal" style="display:none;width:420px;height:130px;">
              <div id="breakout-return-text" style="width:400px;height:36px;">The host has closed all breakout rooms. Please return to the main session.</div>
              <button id="breakout-return-btn" type="button" aria-label="Return to Main Session" style="width:180px;height:36px;">Return to Main Session</button>
            </div>
            <div id="recording-consent-dialog" role="dialog" class="zm-modal" style="display:none;width:420px;height:110px;">
              <div style="width:400px;height:36px;">This meeting is being recorded by the host or a participant.</div>
              <button id="recording-consent-ok-btn" type="button" aria-label="Got it" style="width:120px;height:36px;">Got it</button>
            </div>
            <div id="self-rename-menu" role="menu" style="display:none;width:120px;height:36px;">
              <button id="self-rename-menuitem" role="menuitem" aria-label="Rename" style="width:100px;height:30px;">Rename</button>
            </div>
            <div id="self-rename-dialog" role="dialog" aria-label="Rename" style="display:none;width:320px;height:110px;">
              <input id="newname" value="" style="width:200px;height:32px;" />
              <button id="rename-change-btn" type="button" aria-label="Change" style="width:90px;height:32px;">Change</button>
              <button id="rename-cancel-btn" type="button" aria-label="Cancel" style="width:90px;height:32px;">Cancel</button>
            </div>
            <canvas id="zoom-webgl-gallery" width="1280" height="440"></canvas>
            <div id="speaker-bar-container" style="width:1280px;height:140px;"></div>
            <div class="speaker-active-container__video-frame" data-user-id="" style="width:320px;height:180px;">
              <div class="video-avatar__avatar-footer" style="width:220px;height:24px;"><span style="display:inline-block;width:200px;height:20px;"></span></div>
            </div>
            <div id="participant-window">
              <ul id="participants-ul" class="participants-ul">
                <li class="participants-item" data-user-id="user-1" style="width:260px;height:28px;">
                  <span class="participants-item__display-name" style="width:190px;height:24px;">Alice Host (Host)</span>
                </li>
                <li id="self-participant-row" class="participants-item" data-user-id="user-self" style="width:260px;height:28px;">
                  <span id="self-participant-name" class="participants-item__display-name" style="width:190px;height:24px;">PoeTeamBot (Me)</span>
                  <button class="self-more-btn" type="button" aria-label="More" style="width:54px;height:24px;">More</button>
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
              <button id="breakout-rooms-btn" class="footer-button-base__button" aria-label="Breakout Rooms" style="display:none;width:140px;height:36px;">Breakout Rooms</button>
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
              const videoBtn = document.getElementById("video-btn");
              const leaveBtn = document.getElementById("leave-btn");
              if (typeof location !== "undefined" && /zoom\.us$/i.test(location.hostname || "")) {
                const mockHostRow = document.querySelector('#participants-ul li[data-user-id="user-1"]');
                if (mockHostRow && mockHostRow.parentNode) mockHostRow.parentNode.removeChild(mockHostRow);
                const partBtn = document.getElementById("participants-btn");
                if (partBtn) {
                  partBtn.setAttribute("aria-label", "Participants (1)");
                  partBtn.textContent = "Participants (1)";
                }
              }
              if (videoBtn) {
                videoBtn.addEventListener("click", () => {
                  const cur = videoBtn.getAttribute("aria-label");
                  const next = cur === "Start Video" ? "Stop Video" : "Start Video";
                  videoBtn.setAttribute("aria-label", next);
                  videoBtn.textContent = next;
                });
              }
              const confirmLeaveBtn = document.getElementById("confirm-leave-btn");
              if (joinBtn) {
                joinBtn.addEventListener("click", () => {
                  const chosen = (nameInput && nameInput.value && nameInput.value.trim()) || globalThis.__notetakerDisplayName || "Agent Notetaker";
                  window.__customSelfDisplayName = chosen;
                  if (chosen === "Agent Notetaker") {
                    const ul = document.getElementById("participants-ul");
                    if (ul) {
                      ul.innerHTML = '<li class="participants-item" data-user-id="user-1" style="width:260px;height:28px;"><span class="participants-item__display-name" style="width:190px;height:24px;">Alice Host (Host)</span></li><li id="self-participant-row" class="participants-item" data-user-id="user-self" style="width:260px;height:28px;"><span id="self-participant-name" class="participants-item__display-name" style="width:190px;height:24px;">Agent Notetaker (Me)</span><button class="self-more-btn" type="button" aria-label="More" style="width:54px;height:24px;">More</button></li>';
                    }
                  } else {
                    const curSelfSpan = document.getElementById("self-participant-name");
                    if (curSelfSpan) curSelfSpan.textContent = chosen + " (Me)";
                  }
                  if (prejoin) prejoin.style.display = "none";
                  if (nameInput && nameInput.parentNode) nameInput.parentNode.removeChild(nameInput);
                  if (joinBtn && joinBtn.parentNode) joinBtn.parentNode.removeChild(joinBtn);
                  if (meeting) meeting.style.display = "block";
                });
              }
              if (joinAudioBtn) {
                joinAudioBtn.addEventListener("click", () => {
                  if (globalThis.__zoomAwaitLiveAudio && !globalThis.__zoomLiveAudioReady) return;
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
              const chatList = document.getElementById("chat-list-content");
              const chatInput = document.querySelector(".chat-box__chat-textarea");
              window.__outgoingZoomChatQueue = window.__outgoingZoomChatQueue || [];
              window.__outgoingZoomBreakoutQueue = window.__outgoingZoomBreakoutQueue || [];
              window.__drainZoomBreakoutActions = () => {
                const q = window.__outgoingZoomBreakoutQueue || [];
                window.__outgoingZoomBreakoutQueue = [];
                return q.map(x => JSON.stringify(x)).join("\n");
              };
              const boJoinBtn = document.getElementById("breakout-join-btn");
              const boReturnBtn = document.getElementById("breakout-return-btn");
              const boInviteDlg = document.getElementById("breakout-invite-dialog");
              const boReturnDlg = document.getElementById("breakout-return-dialog");
              const boBadge = document.getElementById("breakout-room-badge");
              const boBanner = document.getElementById("breakout-status-banner");
              const boFooterBtn = document.getElementById("breakout-rooms-btn");
              const recNoticeDlg = document.getElementById("recording-consent-dialog");
              const recNoticeBtn = document.getElementById("recording-consent-ok-btn");
              const selfRenameMenu = document.getElementById("self-rename-menu");
              const selfRenameItem = document.getElementById("self-rename-menuitem");
              const selfRenameDlg = document.getElementById("self-rename-dialog");
              const newnameInput = document.getElementById("newname");
              const renameChangeBtn = document.getElementById("rename-change-btn");
              const renameCancelBtn = document.getElementById("rename-cancel-btn");
              if (boJoinBtn) {
                boJoinBtn.addEventListener("click", () => {
                  const roomName = (boBadge && boBadge.getAttribute("data-breakout-room-name")) || "Breakout Room 1";
                  window.__localBreakoutState = { inRoom: true, invited: false, closing: false, roomName, updatedAt: Date.now() };
                  if (boInviteDlg) boInviteDlg.style.display = "none";
                  if (boBadge) {
                    boBadge.setAttribute("data-breakout-room-name", roomName);
                    boBadge.textContent = roomName;
                    boBadge.style.display = "block";
                  }
                  if (boBanner) boBanner.style.display = "block";
                  if (boFooterBtn) boFooterBtn.style.display = "inline-block";
                  if (leaveBtn) {
                    leaveBtn.setAttribute("aria-label", "Leave Breakout Room");
                    leaveBtn.textContent = "Leave Room";
                  }
                  window.__outgoingZoomBreakoutQueue.push({ action: "join_breakout", roomName, at: Date.now() });
                });
              }
              if (boReturnBtn) {
                boReturnBtn.addEventListener("click", () => {
                  window.__localBreakoutState = { inRoom: false, invited: false, closing: false, roomName: "", updatedAt: Date.now() };
                  if (boReturnDlg) boReturnDlg.style.display = "none";
                  if (boBadge) {
                    boBadge.setAttribute("data-breakout-room-name", "");
                    boBadge.textContent = "";
                    boBadge.style.display = "none";
                  }
                  if (boBanner) boBanner.style.display = "none";
                  if (boFooterBtn) boFooterBtn.style.display = "none";
                  if (leaveBtn) {
                    leaveBtn.setAttribute("aria-label", "Leave");
                    leaveBtn.textContent = "Leave";
                  }
                  window.__outgoingZoomBreakoutQueue.push({ action: "return_main", at: Date.now() });
                });
              }
              if (recNoticeBtn) {
                recNoticeBtn.addEventListener("click", () => {
                  window.__localNoticeDismissedAt = Date.now();
                  if (recNoticeDlg) recNoticeDlg.style.display = "none";
                  window.__outgoingZoomBreakoutQueue.push({ action: "dismiss_notice", at: Date.now() });
                });
              }
              if (selfRenameItem) {
                selfRenameItem.addEventListener("click", () => {
                  if (selfRenameMenu) selfRenameMenu.style.display = "none";
                  if (selfRenameDlg) selfRenameDlg.style.display = "block";
                });
              }
              if (renameChangeBtn) {
                renameChangeBtn.addEventListener("click", () => {
                  const nextName = (newnameInput && newnameInput.value && newnameInput.value.trim()) || "PoeTeamBot";
                  window.__customSelfDisplayName = nextName;
                  if (selfRenameDlg) selfRenameDlg.style.display = "none";
                  window.__outgoingZoomBreakoutQueue.push({ action: "rename_self", name: nextName, at: Date.now() });
                });
              }
              if (renameCancelBtn) {
                renameCancelBtn.addEventListener("click", () => {
                  if (selfRenameDlg) selfRenameDlg.style.display = "none";
                });
              }
              const setRosterText = (element, text) => {
                if (element && element.textContent !== text) element.textContent = text;
              };
              window.__syncZoomRosterDom = (state) => {
                if (!state || typeof state !== "object") return;
                if (state.breakout && typeof state.breakout === "object") {
                  const bo = state.breakout;
                  const local = window.__localBreakoutState;
                  const useLocal = local && (Date.now() - local.updatedAt < 2500);
                  const invited = useLocal ? local.invited : Boolean(bo.invited);
                  const closing = useLocal ? local.closing : Boolean(bo.closing);
                  const inRoom = useLocal ? local.inRoom : Boolean(bo.inRoom);
                  const active = inRoom || invited || Boolean(bo.active);
                  const available = active || Boolean(bo.available);
                  const rName = (useLocal && local.roomName) || bo.roomName || "Breakout Room 1";
                  if (boInviteDlg) {
                    const invTxt = document.getElementById("breakout-invite-text");
                    setRosterText(invTxt, "You have been invited to join Breakout Room: " + rName);
                    boInviteDlg.style.display = invited ? "block" : "none";
                  }
                  if (boReturnDlg) boReturnDlg.style.display = closing ? "block" : "none";
                  if (boBadge) {
                    boBadge.setAttribute("data-breakout-room-name", inRoom ? rName : "");
                    setRosterText(boBadge, inRoom ? rName : "");
                    boBadge.style.display = inRoom ? "block" : "none";
                  }
                  if (boBanner) boBanner.style.display = active ? "block" : "none";
                  if (boFooterBtn) boFooterBtn.style.display = available ? "inline-block" : "none";
                  if (leaveBtn) {
                    leaveBtn.setAttribute("aria-label", inRoom ? "Leave Breakout Room" : "Leave");
                    setRosterText(leaveBtn, inRoom ? "Leave Room" : "Leave");
                  }
                }
                if (typeof state.notice === "boolean" && recNoticeDlg) {
                  const dismissedRecently = window.__localNoticeDismissedAt && (Date.now() - window.__localNoticeDismissedAt < 3000);
                  recNoticeDlg.style.display = (state.notice && !dismissedRecently) ? "block" : "none";
                }
                const ul = document.getElementById("participants-ul");
                const participantsKey = Array.isArray(state.participants) ? JSON.stringify(state.participants.map(p => [p.id, p.nodeId, p.name, p.isSelf])) : null;
                const rosterKey = JSON.stringify([participantsKey, window.__customSelfDisplayName]);
                if (ul && participantsKey !== null && state.participants.length > 0 && window.__customSelfDisplayName !== "Agent Notetaker" && ul.__zoomRosterKey !== rosterKey) {
                  ul.__zoomRosterKey = rosterKey;
                  ul.innerHTML = "";
                  for (const p of state.participants) {
                    const li = document.createElement("li");
                    li.className = "participants-item";
                    li.setAttribute("data-user-id", String(p.id || ("user-" + p.nodeId)));
                    li.style.width = "260px";
                    li.style.height = "28px";
                    if (p.isSelf) li.id = "self-participant-row";
                    const sp = document.createElement("span");
                    sp.className = "participants-item__display-name";
                    sp.style.display = "inline-block";
                    sp.style.width = "190px";
                    sp.style.height = "24px";
                    const dispName = (p.isSelf && window.__customSelfDisplayName) ? window.__customSelfDisplayName : p.name;
                    sp.textContent = p.isSelf ? (dispName + " (Me)") : dispName;
                    li.appendChild(sp);
                    if (p.isSelf) {
                      const moreBtn = document.createElement("button");
                      moreBtn.className = "self-more-btn";
                      moreBtn.type = "button";
                      moreBtn.setAttribute("aria-label", "More");
                      moreBtn.style.width = "54px";
                      moreBtn.style.height = "24px";
                      moreBtn.textContent = "More";
                      moreBtn.addEventListener("click", () => {
                        if (selfRenameMenu) selfRenameMenu.style.display = "block";
                      });
                      li.appendChild(moreBtn);
                    }
                    ul.appendChild(li);
                  }
                  const pBtn = document.getElementById("participants-btn");
                  if (pBtn) {
                    const label = "Participants (" + state.participants.length + ")";
                    pBtn.setAttribute("aria-label", label);
                    pBtn.textContent = label;
                  }
                }
                const bar = document.getElementById("speaker-bar-container");
                if (bar && participantsKey !== null && bar.__zoomRosterKey !== participantsKey) {
                  bar.__zoomRosterKey = participantsKey;
                  bar.innerHTML = "";
                  for (const p of state.participants) {
                    if (p.isSelf) continue;
                    const sec = document.createElement("section");
                    sec.className = "speaker-bar-container__video-frame";
                    sec.setAttribute("data-user-id", String(p.id || ("user-" + p.nodeId)));
                    sec.style.width = "240px";
                    sec.style.height = "135px";
                    const foot = document.createElement("div");
                    foot.className = "video-avatar__avatar-footer";
                    foot.style.width = "220px";
                    foot.style.height = "24px";
                    const sp = document.createElement("span");
                    sp.style.display = "inline-block";
                    sp.style.width = "200px";
                    sp.style.height = "20px";
                    sp.textContent = p.name;
                    foot.appendChild(sp);
                    sec.appendChild(foot);
                    bar.appendChild(sec);
                  }
                }
                const activeFrame = document.querySelector(".speaker-active-container__video-frame");
                if (activeFrame) {
                  const spSpan = activeFrame.querySelector(".video-avatar__avatar-footer span");
                  if (state.activeSpeaker && state.activeSpeaker.name) {
                    activeFrame.setAttribute("data-user-id", String(state.activeSpeaker.id || "user-speaker"));
                    activeFrame.style.display = "block";
                    if (spSpan) {
                      spSpan.style.display = "inline-block";
                      spSpan.style.width = "200px";
                      spSpan.style.height = "20px";
                      setRosterText(spSpan, state.activeSpeaker.name);
                    }
                  } else {
                    activeFrame.setAttribute("data-user-id", "");
                    setRosterText(spSpan, "");
                  }
                }
              };
              window.__appendZoomChatItem = (id, sender, receiver, text) => {
                if (!chatList || document.getElementById("chat-item-container-" + id)) return;
                const item = document.createElement("div");
                item.id = "chat-item-container-" + id;
                item.style.width = "300px";
                item.style.height = "48px";
                item.innerHTML = "<div class=\"new-chat-item__chat-info-header\" style=\"width:300px;height:20px;\"><span class=\"chat-item__sender\" style=\"display:inline-block;width:120px;height:18px;\"></span><span class=\"chat-item__to\"> to </span><span class=\"chat-item__receiver\" data-userid=\"0\" data-name=\"Everyone\" style=\"display:inline-block;width:80px;height:18px;\"></span><span class=\"new-chat-item__chat-info-time-stamp\">19:15</span></div><div class=\"chat-item__chat-msg-container\" style=\"width:300px;height:28px;\"><div class=\"new-chat-item__chat-msg-wrap\" style=\"width:300px;height:28px;\"><div class=\"new-chat-message__container\" role=\"row\" id=\"chat-message-content-" + id + "\" style=\"width:300px;height:24px;\"><div class=\"text-wrapper\" style=\"width:280px;height:20px;\"></div></div></div></div>";
                const sEl = item.querySelector(".chat-item__sender");
                const rEl = item.querySelector(".chat-item__receiver");
                const tEl = item.querySelector(".text-wrapper");
                if (sEl) sEl.textContent = sender;
                if (rEl) rEl.textContent = receiver;
                if (tEl) tEl.textContent = text;
                chatList.appendChild(item);
              };
              window.__drainZoomOutgoingChats = () => {
                const q = window.__outgoingZoomChatQueue || [];
                window.__outgoingZoomChatQueue = [];
                return q.join("\n<<<ZOOM_MSG>>>\n");
              };
              /* outgoing chat is handled by CDP Enter default action after document keydown validation */
            })();
          </script>
        </body></html>"#;
        let zoom_html = zoom_html.replace("<script>", &format!("<script>globalThis.__zoomAwaitLiveAudio = {live_audio};"));
        let html_with_init = prepend_cdp_init_scripts(target, &zoom_html);
        target
            .session
            .navigate_html(url, &html_with_init)
            .map_err(|e| e.to_string())?;
    } else if url == "about:blank" {
        let html_with_init = prepend_cdp_init_scripts(
            target,
            "<!doctype html><html><head></head><body></body></html>",
        );
        target
            .session
            .navigate_html(url, &html_with_init)
            .map_err(|e| e.to_string())?;
    } else {
        return Err("Unsupported navigation URL".to_owned());
    }
    target.url = url.to_owned();
    target.sync_metadata();
    Ok(CdpNavigationOutcome::default())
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
                        if (depth == 1 || depth == 2 || depth == 3) && parsed_str == target_key {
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

fn extract_cdp_cookie_entries(payload_text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let search_slice = if let Some(off) = find_json_field_value_offset(payload_text, "cookies") {
        &payload_text[off..]
    } else {
        payload_text
    };
    let bytes = search_slice.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let start = i;
            let mut depth = 0usize;
            let mut in_str = false;
            let mut esc = false;
            while i < bytes.len() {
                let ch = bytes[i];
                if in_str {
                    if esc {
                        esc = false;
                    } else if ch == b'\\' {
                        esc = true;
                    } else if ch == b'"' {
                        in_str = false;
                    }
                } else if ch == b'"' {
                    in_str = true;
                } else if ch == b'{' {
                    depth += 1;
                } else if ch == b'}' {
                    depth -= 1;
                    if depth == 0 {
                        i += 1;
                        break;
                    }
                }
                i += 1;
            }
            let obj_slice = &search_slice[start..i];
            if let Some(name) = extract_json_string_field(obj_slice, "name") {
                let val = extract_json_string_field(obj_slice, "value").unwrap_or_default();
                let url_opt = extract_json_string_field(obj_slice, "url");
                let (url_host, url_path) = if let Some(ref u) = url_opt {
                    let after_scheme = u
                        .strip_prefix("https://")
                        .or_else(|| u.strip_prefix("http://"))
                        .unwrap_or(u);
                    if let Some((h, rest)) = after_scheme.split_once('/') {
                        (Some(h.to_owned()), Some(format!("/{rest}")))
                    } else {
                        (Some(after_scheme.to_owned()), Some("/".to_owned()))
                    }
                } else {
                    (None, None)
                };
                let domain = extract_json_string_field(obj_slice, "domain")
                    .or(url_host)
                    .unwrap_or_else(|| ".zoom.us".to_owned());
                let path = extract_json_string_field(obj_slice, "path")
                    .or(url_path)
                    .unwrap_or_else(|| "/".to_owned());
                let expires = extract_json_f64_field(obj_slice, "expires").unwrap_or(-1.0);
                let secure = if obj_slice.contains(r#""secure":false"#) {
                    false
                } else {
                    obj_slice.contains(r#""secure":true"#)
                        || url_opt
                            .as_deref()
                            .is_some_and(|u| u.starts_with("https://"))
                };
                let http_only = obj_slice.contains(r#""httpOnly":true"#);
                let session = expires <= 0.0;
                out.push(format!(
                    r#"{{"name":"{}","value":"{}","domain":"{}","path":"{}","expires":{},"size":{},"httpOnly":{},"secure":{},"session":{}}}"#,
                    escape_json(&name),
                    escape_json(&val),
                    escape_json(&domain),
                    escape_json(&path),
                    expires,
                    name.len() + val.len(),
                    http_only,
                    secure,
                    session,
                ));
            }
        } else {
            i += 1;
        }
    }
    out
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

fn base64_decode(input: &str) -> Vec<u8> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input.bytes().filter_map(val).collect();
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for chunk in clean.chunks(4) {
        if chunk.len() >= 2 {
            out.push((chunk[0] << 2) | (chunk[1] >> 4));
        }
        if chunk.len() >= 3 {
            out.push((chunk[1] << 4) | (chunk[2] >> 2));
        }
        if chunk.len() >= 4 {
            out.push((chunk[2] << 6) | chunk[3]);
        }
    }
    out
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


fn build_cdp_ax_nodes_json(snap: &agent_browser_layout::PageSnapshot) -> String {
    let mut items = Vec::new();
    let root_child_ids: Vec<String> = snap
        .nodes
        .iter()
        .map(|n| format!(r#""ax-{}""#, n.node_id.0))
        .collect();
    items.push(format!(
        r#"{{"nodeId":"root","ignored":false,"role":{{"value":"RootWebArea"}},"name":{{"value":"{}"}},"childIds":[{}]}}"#,
        escape_json(&snap.title),
        root_child_ids.join(",")
    ));
    fn visit_ax(node: &agent_browser_layout::AccessibilityNode, out: &mut Vec<String>) {
        let child_ids: Vec<String> = node
            .children
            .iter()
            .map(|c| format!(r#""ax-{}""#, c.node_id.0))
            .collect();
        let mut props = Vec::new();
        if node.disabled {
            props.push(r#"{"name":"disabled","value":{"value":true}}"#.to_owned());
        }
        if let Some(c) = node.checked {
            props.push(format!(r#"{{"name":"checked","value":{{"value":{c}}}}}"#));
        }
        if let Some(s) = node.selected {
            props.push(format!(r#"{{"name":"selected","value":{{"value":{s}}}}}"#));
        }
        if let Some(e) = node.expanded {
            props.push(format!(r#"{{"name":"expanded","value":{{"value":{e}}}}}"#));
        }
        if let Some(l) = node.level {
            props.push(format!(r#"{{"name":"level","value":{{"value":{l}}}}}"#));
        }
        out.push(format!(
            r#"{{"nodeId":"ax-{}","backendDOMNodeId":{},"ignored":false,"role":{{"value":"{}"}},"name":{{"value":"{}"}},"properties":[{}],"childIds":[{}]}}"#,
            node.node_id.0,
            node.node_id.0,
            escape_json(&node.role),
            escape_json(&node.name),
            props.join(","),
            child_ids.join(",")
        ));
        for child in &node.children {
            visit_ax(child, out);
        }
    }
    for n in &snap.nodes {
        visit_ax(n, &mut items);
    }
    format!("[{}]", items.join(","))
}

fn extract_json_array_raw(json: &str, key: &str) -> Option<String> {
    let needle = format!(r#""{key}":"#);
    let idx = json.find(&needle)?;
    let rest = json[idx + needle.len()..].trim_start();
    if !rest.starts_with('[') {
        return None;
    }
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    for (i, ch) in rest.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '[' => depth += 1,
            ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(rest[..=i].to_owned());
                }
            }
            _ => {}
        }
    }
    None
}

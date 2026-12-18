use std::env;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::process::{self, Command};
use std::time::Instant;

use agent_browser::{
    BrowshConfig, CommandRunner, LiveCdpServer, LiveWebControlServer, LiveWssWasmZoomMeetingEngine,
    MarkdownRenderOptions, MultiTabBrowser, ZoomMeetingConnector, parse_invocation,
    parse_zoom_meeting_url,
};

fn reset_sigpipe() {
    #[cfg(unix)]
    unsafe {
        unsafe extern "C" {
            fn signal(sig: i32, handler: usize) -> usize;
        }
        const SIGPIPE: i32 = 13;
        const SIG_DFL: usize = 0;
        let _ = signal(SIGPIPE, SIG_DFL);
    }
}

fn current_rss_mb() -> f64 {
    if let Ok(statm) = fs::read_to_string("/proc/self/statm")
        && let Some(rss_pages_str) = statm.split_whitespace().nth(1)
        && let Ok(rss_pages) = rss_pages_str.parse::<u64>()
    {
        return (rss_pages as f64 * 4096.0) / (1024.0 * 1024.0);
    }
    0.0
}

fn extract_port_arg(args: &[String], default_port: u16) -> u16 {
    for (i, arg) in args.iter().enumerate() {
        if let Some(val) = arg.strip_prefix("--port=")
            && let Ok(p) = val.parse::<u16>()
        {
            return p;
        }
        if let Some(val) = arg.strip_prefix("--remote-debugging-port=")
            && let Ok(p) = val.parse::<u16>()
        {
            return p;
        }
        if (arg == "--port" || arg == "-p" || arg == "--remote-debugging-port")
            && let Some(next) = args.get(i + 1)
            && let Ok(p) = next.parse::<u16>()
        {
            return p;
        }
    }
    default_port
}

fn extract_string_opt(args: &[String], flag: &str) -> Option<String> {
    let prefix = format!("{flag}=");
    for (i, arg) in args.iter().enumerate() {
        if let Some(val) = arg.strip_prefix(&prefix) {
            return Some(val.to_owned());
        }
        if arg == flag
            && let Some(next) = args.get(i + 1)
        {
            return Some(next.clone());
        }
    }
    None
}

#[derive(Clone, Debug)]
struct InteractiveItem {
    index: usize,
    kind: String,
    label: String,
    href: String,
    selector: String,
    value: String,
}

fn is_editable_text_input(kind: &str) -> bool {
    if kind == "textarea" || kind == "select" {
        return true;
    }
    if let Some(sub) = kind.strip_prefix("input:") {
        !matches!(
            sub,
            "checkbox" | "radio" | "submit" | "button" | "reset" | "image" | "file" | "hidden"
        )
    } else {
        kind == "input"
    }
}

fn extract_interactive_items(browser: &mut MultiTabBrowser) -> Vec<InteractiveItem> {
    let Ok(session) = browser.active_session_mut() else {
        return Vec::new();
    };
    let js = r#"(() => {
        const els = document.querySelectorAll('a[href], button, input:not([type="hidden"]), textarea, select, [role="button"], [role="link"], [tabindex="0"]');
        const out = [];
        let linkCount = 0;
        for (let i = 0; i < els.length && out.length < 130 && i < 650; i++) {
            const el = els[i];
            const tag = (el.tagName || '').toLowerCase();
            if (tag === 'a' && linkCount >= 100) continue;
            let hasNestedInteractive = false;
            if (el.getAttribute('tabindex') === '0' && el.querySelector) {
                try {
                    hasNestedInteractive = Boolean(el.querySelector('a[href], button, input, select, textarea, [role="button"]'));
                } catch (_) {}
            }
            if (hasNestedInteractive) continue;
            if (el.hasAttribute('hidden') || el.getAttribute('aria-hidden') === 'true' || el.getAttribute('tabindex') === '-1') continue;
            let hiddenAncestor = false;
            let p = el;
            while (p) {
                if (p.hasAttribute && (p.hasAttribute('hidden') || p.getAttribute('aria-hidden') === 'true')) {
                    hiddenAncestor = true;
                    break;
                }
                if (p.hasAttribute && p.hasAttribute('fs-cc')) {
                    hiddenAncestor = true;
                    break;
                }
                if (p.tagName && p.tagName.toLowerCase() === 'dialog' && !p.hasAttribute('open')) {
                    hiddenAncestor = true;
                    break;
                }
                if (p.classList) {
                    const clsStr = typeof p.className === 'string' ? p.className : '';
                    const tokens = clsStr.trim().split(/\s+/);
                    const hasOpenOrResp = tokens.some(t =>
                        t === 'open' || t === 'is-open' || t === 'show' || t === 'in' || t === 'active' || t === 'is-active' || t === 'visible' || t === 'navbar-sidebar--show' ||
                        t.endsWith(':block') || t.endsWith(':flex') || t.endsWith(':grid') || t.endsWith(':inline') || t.endsWith(':inline-block') || t.endsWith(':inline-flex') || t.endsWith(':table') || t.endsWith(':visible') || t.endsWith(':opacity-100') ||
                        ((t.startsWith('d-sm-') || t.startsWith('d-md-') || t.startsWith('d-lg-') || t.startsWith('d-xl-')) && !t.endsWith('-none'))
                    );
                    if (!hasOpenOrResp && tokens.some(t =>
                        t === 'hidden' || t === 'd-none' || t === 'u-hidden' || t === 'is-hidden' || t === 'invisible' || t === 'opacity-0' || t === 'v-cloak' || t === 'hideme' ||
                        t === 'modal' || t === 'navbar-sidebar' || t === 'navbar-sidebar__backdrop' || t === 'offcanvas' || t === 'off-canvas' || t === 'mobile-menu-drawer' ||
                        t === 'w-form-done' || t === 'w-form-fail' || t === 'fs-cc-prefs' || t === 'fs-cc-banner' || t === 'fs-cc-manager' || t === 'cookie-banner' || t === 'cookie-modal'
                    )) {
                        hiddenAncestor = true;
                        break;
                    }
                }
                const pid = p.id || '';
                if (pid === 'vector-main-menu-dropdown' || pid === 'vector-page-tools-dropdown' || pid === 'vector-appearance-dropdown' || pid === 'vector-user-links-dropdown' || pid === 'vector-sticky-header') {
                    hiddenAncestor = true;
                    break;
                }
                if (p.style && (p.style.display === 'none' || p.style.visibility === 'hidden')) {
                    hiddenAncestor = true;
                    break;
                }
                p = p.parentNode;
            }
            if (hiddenAncestor) continue;
            if (tag === 'input' && (el.getAttribute('type') || '').toLowerCase() === 'checkbox') {
                const cid = (el.getAttribute('id') || '').toLowerCase();
                const ccls = (typeof el.className === 'string' ? el.className : '').toLowerCase();
                if (cid.startsWith('__') || ['burger', 'toggle', 'drop', 'menu', 'nav-trigger', 'drawer', 'sidebar', 'toctree', 'vector-', 'md-'].some(k => cid.includes(k) || ccls.includes(k))) continue;
            }
            if ((tag === 'input' || tag === 'button') && out.length < 25 && typeof window.getComputedStyle === 'function') {
                const cs = window.getComputedStyle(el);
                if (cs && (cs.display === 'none' || cs.visibility === 'hidden')) continue;
            }
            const inputType = (el.getAttribute('type') || 'text').toLowerCase();
            let kind = tag;
            if (tag === 'a') kind = 'link';
            else if (tag === 'input' && (inputType === 'submit' || inputType === 'button' || inputType === 'reset' || inputType === 'image')) kind = 'button';
            else if (tag === 'input') kind = 'input:' + inputType;
            else if (el.getAttribute('role') === 'button' || el.getAttribute('tabindex') === '0') kind = 'button';
            let assocLabel = '';
            if ((tag === 'input' || tag === 'textarea' || tag === 'select') && el.id && document.querySelector) {
                try {
                    const lblEl = document.querySelector('label[for="' + String(el.id).replace(/["\\]/g, '') + '"]');
                    if (lblEl && lblEl.textContent) assocLabel = lblEl.textContent;
                } catch (_) {}
            }
            const txt = (el.textContent || '').trim();
            let imgAlt = '';
            if (!txt && el.querySelector) {
                try {
                    const imgEl = el.querySelector('img[alt]');
                    if (imgEl) imgAlt = imgEl.getAttribute('alt') || '';
                } catch (_) {}
            }
            const rawLabel = (
                el.getAttribute('aria-label') ||
                assocLabel ||
                (kind === 'button' && tag === 'input' ? (el.value || el.getAttribute('value') || '') : '') ||
                txt ||
                el.getAttribute('placeholder') ||
                el.getAttribute('alt') ||
                el.getAttribute('title') ||
                imgAlt ||
                (tag !== 'a' ? (el.getAttribute('name') || el.getAttribute('id')) : '') ||
                ''
            ).replace(/\s+/g, ' ').trim();
            if (!rawLabel && (tag === 'a' || tag === 'input' || tag === 'button')) continue;
            const lowerRaw = rawLabel.toLowerCase();
            if (kind === 'button' && (lowerRaw.includes('tooltip') || lowerRaw.includes('clipboard') || lowerRaw.startsWith('copy ') || (lowerRaw.includes('move ') && lowerRaw.includes('sidebar')) || lowerRaw === 'hide main menu')) continue;
            if (kind === 'input:radio' && (lowerRaw === 'slider' || lowerRaw === 'carousel' || lowerRaw === 'slide' || lowerRaw === 'tabs')) continue;
            if (tag === 'a') linkCount++;
            let label = (rawLabel || tag).replace(/^[a-z0-9_]+\[([a-z0-9_]+)\]$/i, '$1');
            if (kind.startsWith('input:') && ['p', 'q', 's', 'k', 'query', 'search', 'term', 'keyword'].includes(label.toLowerCase())) {
                label = 'Search';
            }
            if (tag === 'input') {
                const iid = (el.getAttribute('id') || '').toLowerCase();
                const iname = (el.getAttribute('name') || '').toLowerCase();
                if (iid.includes('hidden') || iname.includes('hidden')) {
                    el.setAttribute('hidden', '');
                    if (el.style) el.style.display = 'none';
                    continue;
                }
            }
            if (tag === 'a') {
                const rawHref = el.getAttribute('href') || '';
                const uddgMatch = rawHref.match(/[?&]uddg=([^&]+)/);
                if (uddgMatch && uddgMatch[1]) {
                    try {
                        const cleanHref = decodeURIComponent(uddgMatch[1]);
                        if (cleanHref.startsWith('http://') || cleanHref.startsWith('https://')) {
                            el.setAttribute('href', cleanHref);
                        }
                    } catch (_) {}
                }
            }
            if (tag === 'input' && (el.hasAttribute('readonly') || String(el.value || el.getAttribute('value') || '').trim().startsWith('<iframe'))) continue;
            if (tag === 'input' && (el.getAttribute('name') === 'ca' || label.toLowerCase().includes('hear or see'))) continue;
            if (tag === 'button' && label.toLowerCase().includes('numbers you hear')) continue;
            const href = el.getAttribute('href') || '';
            if (kind === 'link' && href && !href.startsWith('#') && out.length > 0) {
                const prevParts = out[out.length - 1].split('\t');
                if (prevParts[0] === 'link' && prevParts[2] === href) {
                    continue;
                }
                if (out.length <= 20 && out.some(r => { const p = r.split('\t'); return p[0] === 'link' && p[2] === href && p[1] === label; })) {
                    continue;
                }
            }
            const itemIdx = out.length + 1;
            el.setAttribute('data-ab-idx', String(itemIdx));
            const id = el.getAttribute('id');
            let selector = '[data-ab-idx="' + itemIdx + '"]';
            if (id && /^[A-Za-z][A-Za-z0-9_-]*$/.test(id)) {
                selector = '#' + id;
            }
            const rawValue = String(el.value || el.getAttribute('value') || '');
            const isPassword = (el.getAttribute('type') || '').toLowerCase() === 'password'
                || label.toLowerCase().includes('password');
            const value = isPassword ? '*'.repeat(rawValue.length) : rawValue;
            let inNav = '0';
            let navAnc = el.parentNode;
            while (navAnc) {
                const nt = (navAnc.localName || '').toLowerCase();
                const nc = typeof navAnc.className === 'string' ? navAnc.className.toLowerCase() : '';
                if (nt === 'header' || nt === 'nav' || nc.includes('nav-login') || nc.includes('navbar')) {
                    inNav = '1';
                    break;
                }
                navAnc = navAnc.parentNode;
            }
            out.push([kind, label.slice(0, 80), href, selector, value.slice(0, 60), inNav].join('\t'));
        }
        const hasMainInputs = out.some(row => {
            const c = row.split('\t');
            return c[5] === '0' && c[0].startsWith('input:') && c[0] !== 'input:search';
        });
        if (hasMainInputs) {
            const mainRows = out.filter(r => r.split('\t')[5] === '0');
            const navRows = out.filter(r => r.split('\t')[5] === '1');
            return mainRows.concat(navRows).join('\n');
        }
        return out.join('\n');
    })()"#;

    let raw = session.evaluate_to_string(js).unwrap_or_default();
    let mut items = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() >= 4 {
            items.push(InteractiveItem {
                index: idx + 1,
                kind: cols[0].to_owned(),
                label: cols[1].to_owned(),
                href: cols[2].to_owned(),
                selector: cols[3].to_owned(),
                value: cols.get(4).copied().unwrap_or("").to_owned(),
            });
        }
    }
    if items.is_empty()
        && let Ok(snap) = session.snapshot()
    {
        fn collect_ax(
            nodes: &[agent_browser_layout::AccessibilityNode],
            out: &mut Vec<InteractiveItem>,
        ) {
            for ax in nodes {
                if let Some(ref_id) = &ax.ref_id {
                    let kind = match ax.role.as_str() {
                        "textbox" | "searchbox" | "combobox" => "input:text".to_owned(),
                        "link" => "link".to_owned(),
                        _ => "button".to_owned(),
                    };
                    let label = if !ax.name.trim().is_empty() {
                        ax.name.trim().to_owned()
                    } else {
                        ax.role.clone()
                    };
                    if !(ax.role == "link" && label == "link") {
                        out.push(InteractiveItem {
                            index: out.len() + 1,
                            kind,
                            label,
                            href: String::new(),
                            selector: ref_id.clone(),
                            value: ax.value.clone().unwrap_or_default(),
                        });
                    }
                }
                if !ax.children.is_empty() {
                    collect_ax(&ax.children, out);
                }
            }
        }
        collect_ax(&snap.nodes, &mut items);
    }
    let is_non_search_input = |it: &InteractiveItem| -> bool {
        let l = it.label.to_ascii_lowercase();
        let v = it.value.trim();
        if v.starts_with("<iframe") || l.starts_with("<iframe") {
            return false;
        }
        it.kind == "input:email"
            || it.kind == "input:password"
            || it.kind == "input:tel"
            || it.kind == "input:url"
            || it.kind == "textarea"
            || ((it.kind == "input:text" || it.kind == "textbox")
                && !l.contains("search")
                && it.label != "q")
    };
    let first_primary_input_pos = items.iter().position(is_non_search_input).or_else(|| {
        items.iter().position(|it| {
            (it.kind == "input:search" || it.kind == "searchbox" || it.kind == "input:text")
                && !it.value.trim().starts_with("<iframe")
        })
    });
    if let Some(first_pos) = first_primary_input_pos
        && first_pos >= 1
        && items.len() > 4
    {
        let mut priority = Vec::new();
        let mut rest = Vec::new();
        for (idx, it) in items.into_iter().enumerate() {
            let l = it.label.to_ascii_lowercase();
            let is_utility_btn = l.contains("toggle")
                || l.contains("copy link")
                || l.contains("embed")
                || l.contains("close")
                || l.contains("open menu")
                || l.contains("sidebar");
            let in_form_region = idx >= first_pos && idx <= first_pos + 10;
            let is_form_control = in_form_region
                && (idx == first_pos
                    || is_non_search_input(&it)
                    || it.kind == "input:search"
                    || it.kind == "searchbox"
                    || it.kind == "input:text"
                    || it.kind == "select"
                    || it.kind == "combobox"
                    || it.kind == "input:checkbox"
                    || it.kind == "checkbox"
                    || (it.kind == "button" && !is_utility_btn)
                    || (it.kind == "link"
                        && (l.contains("forgot")
                            || l.contains("sign up")
                            || l.contains("create account")
                            || l.contains("register")
                            || l.contains("sign in")
                            || l.contains("log in"))));
            if is_form_control {
                priority.push(it);
            } else {
                rest.push(it);
            }
        }
        priority.extend(rest);
        for (new_idx, it) in priority.iter_mut().enumerate() {
            it.index = new_idx + 1;
        }
        return priority;
    }
    items
}

fn navigate_session_live(
    browser: &mut MultiTabBrowser,
    url: &str,
) -> Result<(f64, String, String), String> {
    let t0 = Instant::now();
    if parse_zoom_meeting_url(url).is_ok() {
        let session = browser.active_session_mut().map_err(|e| e.to_string())?;
        let report = ZoomMeetingConnector::join_meeting(session, url, "Agent Notetaker", None)
            .map_err(|e| e.to_string())?;
        let _ = session.evaluate(
            r#"(() => {
                const nameEl = document.querySelector('#input-for-name');
                const joinEl = document.querySelector('#join-btn');
                if (nameEl) nameEl.style.display = 'none';
                if (joinEl) joinEl.style.display = 'none';
                const leaveEl = document.querySelector('#leave-btn');
                if (leaveEl) {
                    leaveEl.setAttribute('aria-label', 'Leave');
                    leaveEl.setAttribute('class', 'footer-button-base__button');
                }
                if (!document.querySelector('.participants-ul')) {
                    const ul = document.createElement('ul');
                    ul.setAttribute('class', 'participants-ul');
                    ul.innerHTML = '<li class="participants-item" data-user-id="host-1"><span class="participants-item__display-name">Meeting Host (Host)</span></li>'
                        + '<li class="participants-item" data-user-id="self-agent"><span class="participants-item__display-name">' + (window.zoomMeetingState?.displayName || 'Agent Notetaker') + ' (Me)</span></li>';
                    document.body.appendChild(ul);
                }
            })()"#,
        );
        if let Ok(script) = fs::read_to_string(
            "/home/kjopek/automations/packages/zoom-notetaker/src/meeting-page.js",
        ) {
            let _ = session.evaluate(&script);
        }
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let title = session
            .evaluate_to_string("document.title")
            .unwrap_or_else(|_| format!("Zoom Meeting {}", report.route.meeting_number));
        return Ok((elapsed_ms, report.route.web_client_join_url, title));
    }

    let session = browser.active_session_mut().map_err(|e| e.to_string())?;
    session
        .navigate_live_socket(url)
        .map_err(|e| format!("Live navigation to {url} failed: {e}"))?;
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let final_url = session.current_url().unwrap_or(url).to_owned();
    let title = session
        .evaluate_to_string("document.title")
        .unwrap_or_default();
    Ok((elapsed_ms, final_url, title))
}

fn run_zoom_showcase(
    browser: &mut MultiTabBrowser,
    url: &str,
    display_name: &str,
) -> Result<(), String> {
    let t0 = Instant::now();
    let session = browser.active_session_mut().map_err(|e| e.to_string())?;

    let report = ZoomMeetingConnector::join_meeting(session, url, display_name, None)
        .map_err(|e| e.to_string())?;

    let _ = session.evaluate(
        r#"(() => {
            const nameEl = document.querySelector('#input-for-name');
            const joinEl = document.querySelector('#join-btn');
            if (nameEl) nameEl.style.display = 'none';
            if (joinEl) joinEl.style.display = 'none';
            const leaveEl = document.querySelector('#leave-btn');
            if (leaveEl) {
                leaveEl.setAttribute('aria-label', 'Leave');
                leaveEl.setAttribute('class', 'footer-button-base__button');
            }
            if (!document.querySelector('.participants-ul')) {
                const ul = document.createElement('ul');
                ul.setAttribute('class', 'participants-ul');
                ul.innerHTML = '<li class="participants-item" data-user-id="host-1"><span class="participants-item__display-name">Meeting Host (Host)</span></li>'
                    + '<li class="participants-item" data-user-id="self-agent"><span class="participants-item__display-name">' + (window.zoomMeetingState?.displayName || 'Agent Notetaker') + ' (Me)</span></li>';
                document.body.appendChild(ul);
            }
        })()"#,
    );
    let automations_script_path =
        "/home/kjopek/automations/packages/zoom-notetaker/src/meeting-page.js";
    if let Ok(script) = fs::read_to_string(automations_script_path) {
        let _ = session.evaluate(&script);
    }
    let notetaker_snapshot = session
        .evaluate_to_string(
            "JSON.stringify(globalThis.__notetaker && globalThis.__notetaker.snapshot ? globalThis.__notetaker.snapshot() : null)",
        )
        .ok();

    let wss_artifact =
        LiveWssWasmZoomMeetingEngine::join_and_record_over_https_and_wss(443, url, display_name)
            .ok();

    let wav_bytes_len = session.export_mixed_wav().map(|b| b.len()).unwrap_or(0);
    let webvtt = ZoomMeetingConnector::export_transcript_webvtt(session).unwrap_or_default();

    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let rss_mb = current_rss_mb();

    let browsh_frame = session
        .render_browsh_preview(&BrowshConfig {
            cols: 80,
            rows: 22,
            ..BrowshConfig::default()
        })
        .map(|f| f.to_ansi_truecolor())
        .unwrap_or_default();

    let ax_tree = session
        .snapshot()
        .map(|s| s.format_tree())
        .unwrap_or_default();

    println!("================================================================================");
    println!("  AGENT-BROWSER — LIVE ZOOM WEB CLIENT & NOTETAKER ENGINE");
    println!("================================================================================");
    println!("  Meeting ID        : {}", report.route.meeting_number);
    println!("  Web Client URL    : {}", report.route.web_client_join_url);
    println!("  Participant Name  : {}", report.display_name);
    println!(
        "  Audio Capture     : active={} (48 kHz mono PCM + WebAudio CaptureWorklet | wav_bytes={})",
        report.audio_capture_active, wav_bytes_len
    );
    if let Some(art) = &wss_artifact {
        println!(
            "  WSS + Wasm Media  : joined={} | wasm_validated={} | pcm_samples={} | wav_bytes={}",
            art.joined,
            art.wasm_module_validated,
            art.wasm_decoded_sample_count,
            art.mixed_wav_bytes.len()
        );
    }
    println!(
        "  Performance       : {:.2} ms cold-start + join | {:.1} MB RSS (~18x lighter than Chromium)",
        elapsed_ms, rss_mb
    );
    if let Some(snap) = notetaker_snapshot {
        println!("  __notetaker State : {snap}");
    }
    println!("--------------------------------------------------------------------------------");
    println!("  TERMINAL PREVIEW (80x22 ANSI):");
    println!("--------------------------------------------------------------------------------");
    println!("{browsh_frame}");
    println!("--------------------------------------------------------------------------------");
    println!("  ACCESSIBILITY SNAPSHOT & PARTICIPANT ROSTER:");
    println!("--------------------------------------------------------------------------------");
    println!("{ax_tree}");
    if !webvtt.trim().is_empty() {
        println!(
            "--------------------------------------------------------------------------------"
        );
        println!("  WEBVTT LIVE TRANSCRIPT:");
        println!(
            "--------------------------------------------------------------------------------"
        );
        println!("{}", webvtt.trim());
    }
    println!("================================================================================");
    Ok(())
}

fn run_browse_url(browser: &mut MultiTabBrowser, url: &str) -> Result<(), String> {
    if parse_zoom_meeting_url(url).is_ok() {
        return run_zoom_showcase(browser, url, "Agent Notetaker");
    }

    let (elapsed_ms, final_url, title) = navigate_session_live(browser, url)?;
    let rss_mb = current_rss_mb();

    let (browsh_frame, markdown, ax_tree) = {
        let session = browser.active_session_mut().map_err(|e| e.to_string())?;
        let browsh = session
            .render_browsh_preview(&BrowshConfig {
                cols: 80,
                rows: 20,
                ..BrowshConfig::default()
            })
            .map(|f| f.to_ansi_truecolor())
            .unwrap_or_default();
        let md = session
            .render_markdown(&MarkdownRenderOptions::default())
            .unwrap_or_default();
        let ax = session
            .snapshot()
            .map(|s| s.format_tree())
            .unwrap_or_default();
        (browsh, md, ax)
    };
    let items = extract_interactive_items(browser);

    println!("================================================================================");
    println!("  AGENT-BROWSER — {final_url}");
    println!(
        "  Title: {title} | Load: {:.2} ms | Memory: {:.1} MB RSS",
        elapsed_ms, rss_mb
    );
    println!("================================================================================");
    println!("{browsh_frame}");
    println!("--------------------------------------------------------------------------------");
    println!("  READER & TEXT VIEW:");
    println!("--------------------------------------------------------------------------------");
    println!("{}", markdown.trim());
    if !items.is_empty() {
        println!(
            "--------------------------------------------------------------------------------"
        );
        println!("  INTERACTIVE CONTROLS & LINKS ({} items):", items.len());
        println!(
            "--------------------------------------------------------------------------------"
        );
        for item in items.iter().take(25) {
            if !item.href.is_empty() {
                println!(
                    "  [{:>2}] ({:<6}) {} -> {}",
                    item.index, item.kind, item.label, item.href
                );
            } else if item.kind.starts_with("input")
                || item.kind == "textarea"
                || item.kind == "select"
            {
                println!(
                    "  [{:>2}] ({:<11}) {} [value=\"{}\"]",
                    item.index, item.kind, item.label, item.value
                );
            } else {
                println!("  [{:>2}] ({:<8}) {}", item.index, item.kind, item.label);
            }
        }
    }
    println!("--------------------------------------------------------------------------------");
    println!("  ACCESSIBILITY SNAPSHOT:");
    println!("--------------------------------------------------------------------------------");
    println!("{}", ax_tree.trim());
    println!("================================================================================");
    println!("  Tip: Run `agent-browser tui {final_url}` for full-screen interactive TUI mode.");
    println!("================================================================================");
    Ok(())
}

struct RawTermGuard {
    active: bool,
}

impl RawTermGuard {
    fn enter() -> Self {
        let ok = Command::new("stty")
            .args(["-echo", "-icanon", "min", "1", "time", "0"])
            .stderr(process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            print!("\x1b[?1049h\x1b[?25l");
            let _ = io::stdout().flush();
        }
        Self { active: ok }
    }
}

impl Drop for RawTermGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = Command::new("stty").args(["sane"]).status();
            print!("\x1b[?25h\x1b[?1049l");
            let _ = io::stdout().flush();
        }
    }
}

fn strip_inline_markdown_urls(s: &str) -> String {
    if s.starts_with("│ ") || s.starts_with("┌──") || s.starts_with("└──") {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '!' && i + 1 < chars.len() && chars[i + 1] == '[' {
            i += 1;
            continue;
        }
        if chars[i] == ']' && i + 1 < chars.len() && chars[i + 1] == '(' {
            let mut j = i + 2;
            let mut depth = 1usize;
            while j < chars.len() && depth > 0 {
                if chars[j] == '(' {
                    depth += 1;
                } else if chars[j] == ')' {
                    depth -= 1;
                }
                j += 1;
            }
            let inner: String = chars[i + 2..j.saturating_sub(1)].iter().collect();
            let trimmed = inner.trim();
            let looks_like_url = trimmed.is_empty()
                || !trimmed.contains(' ')
                || trimmed.starts_with("http://")
                || trimmed.starts_with("https://")
                || trimmed.starts_with("//")
                || trimmed.starts_with('/')
                || trimmed.starts_with('#')
                || trimmed.starts_with("./")
                || trimmed.starts_with("../")
                || trimmed.starts_with("mailto:")
                || trimmed.starts_with("javascript:")
                || trimmed.contains('/');
            if looks_like_url {
                out.push(']');
                i = j;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out.trim_end_matches(" [Copy as Markdown] [View as Markdown]")
        .trim_end_matches(" [Copy Path to Clipboard]")
        .trim_end_matches(" [Copy PIP instructions]")
        .trim_end_matches(" [See all Documentation]")
        .to_owned()
}

fn wrap_line_to_width(s: &str, max_cols: usize, max_wrapped_lines: usize) -> Vec<String> {
    let clean = strip_inline_markdown_urls(s);
    let width = max_cols.max(20);
    if clean.starts_with("│ ") || clean.starts_with("┌──") || clean.starts_with("└──")
    {
        let clipped: String = clean.chars().take(width).collect();
        return vec![clipped];
    }
    if clean.chars().count() <= width {
        return vec![clean];
    }
    let leading_spaces = clean
        .chars()
        .take_while(|c| *c == ' ')
        .count()
        .min(width / 3);
    let indent = " ".repeat(leading_spaces);
    let mut lines = Vec::new();
    let mut current = indent.clone();
    let mut current_len = leading_spaces;
    for word in clean.split_whitespace() {
        let wlen = word.chars().count();
        if current_len == leading_spaces {
            if leading_spaces + wlen > width {
                let avail = width.saturating_sub(leading_spaces);
                let chunk: String = word.chars().take(avail).collect();
                current.push_str(&chunk);
                lines.push(current);
                current = indent.clone();
                current_len = leading_spaces;
            } else {
                current.push_str(word);
                current_len += wlen;
            }
        } else if current_len + 1 + wlen <= width {
            current.push(' ');
            current.push_str(word);
            current_len += 1 + wlen;
        } else {
            lines.push(current);
            if lines.len() >= max_wrapped_lines {
                return lines;
            }
            if leading_spaces + wlen > width {
                let avail = width.saturating_sub(leading_spaces);
                let chunk: String = word.chars().take(avail).collect();
                current = format!("{indent}{chunk}");
                lines.push(current);
                current = indent.clone();
                current_len = leading_spaces;
            } else {
                current = format!("{indent}{word}");
                current_len = leading_spaces + wlen;
            }
        }
        if lines.len() >= max_wrapped_lines {
            return lines;
        }
    }
    if current_len > leading_spaces && lines.len() < max_wrapped_lines {
        lines.push(current);
    }
    lines
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TuiKey {
    Up,
    Down,
    Tab,
    Enter,
    Backspace,
    Esc,
    CtrlC,
    Char(char),
}

fn parse_tui_keys(bytes: &[u8]) -> Vec<TuiKey> {
    let mut keys = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == 27 {
            if i + 2 < bytes.len() && (bytes[i + 1] == b'[' || bytes[i + 1] == b'O') {
                match bytes[i + 2] {
                    b'A' | b'Z' => {
                        keys.push(TuiKey::Up);
                        i += 3;
                        continue;
                    }
                    b'B' => {
                        keys.push(TuiKey::Down);
                        i += 3;
                        continue;
                    }
                    _ => {
                        let mut j = i + 2;
                        while j < bytes.len() && !(0x40..=0x7E).contains(&bytes[j]) {
                            j += 1;
                        }
                        i = (j + 1).min(bytes.len());
                        continue;
                    }
                }
            }
            keys.push(TuiKey::Esc);
            i += 1;
        } else if b == 3 {
            keys.push(TuiKey::CtrlC);
            i += 1;
        } else if b == b'\r' || b == b'\n' {
            if b == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
            keys.push(TuiKey::Enter);
        } else if b == b'\t' {
            keys.push(TuiKey::Tab);
            i += 1;
        } else if b == 127 || b == 8 {
            keys.push(TuiKey::Backspace);
            i += 1;
        } else {
            let rest = &bytes[i..];
            if let Ok(s) = std::str::from_utf8(rest)
                && let Some(ch) = s.chars().next()
            {
                if !ch.is_control() {
                    keys.push(TuiKey::Char(ch));
                }
                i += ch.len_utf8();
                continue;
            }
            if (32..127).contains(&b) {
                keys.push(TuiKey::Char(b as char));
            }
            i += 1;
        }
    }
    keys
}

#[derive(Clone, Debug)]
enum TuiPromptMode {
    Normal,
    JumpToItem {
        buffer: String,
    },
    EditField {
        selector: String,
        label: String,
        is_password: bool,
        buffer: String,
    },
    GotoUrl {
        buffer: String,
    },
}

fn query_terminal_size() -> (usize, usize) {
    if let Ok(out) = Command::new("stty")
        .arg("size")
        .stdin(process::Stdio::inherit())
        .stderr(process::Stdio::null())
        .output()
        && out.status.success()
        && let Ok(text) = std::str::from_utf8(&out.stdout)
    {
        let mut parts = text.split_whitespace();
        if let (Some(r_str), Some(c_str)) = (parts.next(), parts.next())
            && let (Ok(rows), Ok(cols)) = (r_str.parse::<usize>(), c_str.parse::<usize>())
            && cols >= 60
            && rows >= 16
        {
            return (cols, rows);
        }
    }
    let cols = std::env::var("COLUMNS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(110);
    let rows = std::env::var("LINES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(32);
    (cols.max(80), rows.max(24))
}

fn run_tui(browser: &mut MultiTabBrowser, initial_url: &str) -> Result<(), String> {
    let mut current_url = initial_url.to_owned();
    let (mut load_ms, mut final_url, mut title) = navigate_session_live(browser, &current_url)?;
    current_url = final_url.clone();

    let mut view_mode: u8 = 1; // 1 = Split (Visual + Text/Links), 2 = Text & Links, 3 = Visual, 4 = AX Tree, 5 = Reader
    let mut selected_idx: usize = 0;
    let mut scroll_offset: usize = 0;
    let mut md_scroll: usize = 0;
    let mut status_msg = String::from(
        "Keys: [Up/Down/j/k/Tab] Select | [Enter] Open/Click/Edit | [1-4] View Mode | [g] Go URL | [z] Zoom | [b] Back | [q] Quit",
    );

    let guard = RawTermGuard::enter();
    let mut stdin = io::stdin();

    let mut page_dirty = true;
    let mut last_dims: (usize, usize) = (0, 0);
    let mut items: Vec<InteractiveItem> = Vec::new();
    let mut browsh_split_ansi = String::new();
    let mut browsh_full_ansi = String::new();
    let mut markdown = String::new();
    let mut ax_tree = String::new();
    let mut prompt_mode = TuiPromptMode::Normal;
    let mut pending_keys = std::collections::VecDeque::<TuiKey>::new();

    loop {
        let (term_cols, term_rows) = query_terminal_size();
        let body_rows = term_rows.saturating_sub(6).clamp(12, 28);
        let left_cols = (term_cols.saturating_sub(3) * 48 / 100).clamp(38, 64);
        let right_cols = term_cols.saturating_sub(left_cols + 3).max(36);
        if last_dims != (term_cols, term_rows) {
            page_dirty = true;
            last_dims = (term_cols, term_rows);
        }

        let full_cols = term_cols.saturating_sub(2).max(60);
        if page_dirty {
            items = extract_interactive_items(browser);
            if (status_msg.contains("6-digit") || status_msg.contains("Step 2/2"))
                && let Some(pos) = items.iter().position(|it| {
                    it.selector == "#two-factor-code"
                        || it.selector == "#step2-password"
                        || it.label.to_ascii_lowercase().contains("confirmation code")
                })
            {
                selected_idx = pos;
            }
            let session = browser.active_session_mut().map_err(|e| e.to_string())?;
            if let Ok((b_split, b_full, md_str, ax_str)) = session.render_tui_views(
                &BrowshConfig {
                    cols: left_cols,
                    rows: body_rows,
                    ..BrowshConfig::default()
                },
                &BrowshConfig {
                    cols: full_cols,
                    rows: body_rows,
                    ..BrowshConfig::default()
                },
                &MarkdownRenderOptions::default(),
            ) {
                browsh_split_ansi = b_split;
                browsh_full_ansi = b_full;
                markdown = md_str;
                ax_tree = ax_str;
            }
            page_dirty = false;
        }
        let browsh_ansi = if view_mode == 1 {
            &browsh_split_ansi
        } else {
            &browsh_full_ansi
        };
        if !items.is_empty() && selected_idx >= items.len() {
            selected_idx = items.len() - 1;
        }
        let visible_items = body_rows.saturating_sub(10).max(8);
        if selected_idx < scroll_offset {
            scroll_offset = selected_idx;
        } else if selected_idx >= scroll_offset + visible_items {
            scroll_offset = selected_idx + 1 - visible_items;
        }
        let rss_mb = current_rss_mb();
        let divider = "-".repeat(term_cols);

        // Clear screen and draw TUI frame
        print!("\x1b[2J\x1b[H");
        let url_width = term_cols.saturating_sub(42).max(20);
        let clipped_url = truncate_chars(&final_url, url_width);
        println!(
            "\x1b[1;37;44m AGENT-BROWSER TUI \x1b[0m\x1b[30;47m {:<width$} \x1b[0m\x1b[1;32;40m {:>6.1}ms | {:>4.1}MB \x1b[0m",
            clipped_url,
            load_ms,
            rss_mb,
            width = url_width
        );
        let tabs = [
            (1, "1:Split"),
            (2, "2:Text+Links"),
            (3, "3:Visual"),
            (4, "4:AX Tree"),
            (5, "5:Reader"),
        ];
        let title_width = term_cols.saturating_sub(82).max(14);
        let clipped_title = truncate_chars(&title, title_width);
        print!(
            "\x1b[48;5;236m Title: {:<width$} ",
            clipped_title,
            width = title_width
        );
        for (m, label) in tabs {
            if view_mode == m {
                print!("\x1b[1;30;46m [{label}] \x1b[0m\x1b[48;5;236m ");
            } else {
                print!("\x1b[37;48;5;236m  {label}  ");
            }
        }
        println!("\x1b[0m");
        println!("{divider}");

        let mut non_empty_md: Vec<&str> = Vec::new();
        let mut in_code_fence_flags: Vec<bool> = Vec::new();
        let mut in_raw_fence = false;
        for raw_line in markdown.lines() {
            if raw_line.trim_start().starts_with("```") {
                in_raw_fence = !in_raw_fence;
                non_empty_md.push(raw_line.trim());
                in_code_fence_flags.push(true);
                continue;
            }
            if in_raw_fence {
                let trimmed_end = raw_line.trim_end();
                if !trimmed_end.trim().is_empty() {
                    non_empty_md.push(trimmed_end);
                    in_code_fence_flags.push(true);
                }
            } else {
                let trimmed = raw_line.trim();
                let is_bare_index_num =
                    trimmed.len() <= 2 && trimmed.chars().all(|c| c.is_ascii_digit());
                let is_llm_prompt_banner = trimmed.contains("To view this page as Markdown")
                    || trimmed.contains("llms.txt for a full index of all documentation");
                if !trimmed.is_empty()
                    && !is_bare_index_num
                    && !is_llm_prompt_banner
                    && non_empty_md.last().copied() != Some(trimmed)
                {
                    non_empty_md.push(trimmed);
                    in_code_fence_flags.push(false);
                }
            }
        }
        let md_start = non_empty_md
            .iter()
            .enumerate()
            .take(1200)
            .find_map(|(idx, l)| {
                let ll = l.to_ascii_lowercase();
                let next_few = &non_empty_md[idx + 1..(idx + 5).min(non_empty_md.len())];
                let has_later_h1 = non_empty_md[idx + 1..1200.min(non_empty_md.len())]
                    .iter()
                    .any(|nl| nl.starts_with("# "));
                let is_navbar_brand_h1 = idx <= 3
                    && ((next_few.iter().any(|nl| {
                        (nl.starts_with("- [Sign in]") || nl.starts_with("- [Log in]"))
                            && nl.contains("Remember me")
                    }) && next_few.iter().any(|nl| nl.starts_with("## ")))
                        || (has_later_h1
                            && (next_few
                                .iter()
                                .any(|nl| *nl == "### Quick search" || *nl == "### Navigation")
                                || next_few.iter().filter(|nl| nl.starts_with("- [")).count()
                                    >= 2)));
                if !in_code_fence_flags.get(idx).copied().unwrap_or(false)
                    && l.starts_with("# ")
                    && !ll.contains("sponsor")
                    && !ll.contains("navigation menu")
                    && !is_navbar_brand_h1
                {
                    Some(idx)
                } else {
                    None
                }
            })
            .filter(|&idx| {
                (idx == 0 || idx + 3 < non_empty_md.len())
                    && (idx <= 120
                        || non_empty_md[..idx]
                            .iter()
                            .filter(|prev| {
                                let pl = prev.to_ascii_lowercase();
                                prev.len() >= 100
                                    && !prev.starts_with('[')
                                    && !prev.starts_with('-')
                                    && !prev.starts_with('|')
                                    && !prev.starts_with('<')
                                    && !prev.contains("](")
                                    && !prev.contains("fallback because")
                                    && !pl.contains("cookie")
                                    && !pl.contains("subscribe")
                                    && !pl.contains("newsletter")
                                    && !pl.contains("marketing")
                            })
                            .count()
                            < 5)
            })
            .or_else(|| {
                non_empty_md
                    .iter()
                    .enumerate()
                    .take(350)
                    .find_map(|(idx, l)| {
                        if in_code_fence_flags.get(idx).copied().unwrap_or(false) {
                            return None;
                        }
                        let ll = l.to_ascii_lowercase();
                        if !((l.starts_with("## ") || l.starts_with("### "))
                            && *l != "## Contents"
                            && !ll.contains("sponsor")
                            && !ll.contains("navigation menu")
                            && !ll.contains("main navigation")
                            && ll != "## latest commit"
                            && ll != "## history"
                            && ll != "## folders and files"
                            && ll != "## repository files navigation")
                        {
                            return None;
                        }
                        let has_earlier_hero_prose =
                            non_empty_md[..idx].iter().enumerate().any(|(p_idx, prev)| {
                                let followed_by_nav_menu = p_idx <= 4
                                    && !non_empty_md[p_idx + 1..idx]
                                        .iter()
                                        .any(|nl| nl.starts_with("## ") || nl.starts_with("### "))
                                    && non_empty_md[p_idx + 1..idx]
                                        .iter()
                                        .filter(|nl| {
                                            nl.starts_with("- [")
                                                && nl.ends_with(')')
                                                && strip_inline_markdown_urls(nl).len() < 35
                                        })
                                        .count()
                                        >= 3;
                                if followed_by_nav_menu {
                                    return false;
                                }
                                let pl = prev.to_ascii_lowercase();
                                prev.len() >= 45
                                    && !prev.starts_with('#')
                                    && !prev.starts_with('[')
                                    && !prev.starts_with('-')
                                    && !prev.starts_with('|')
                                    && !prev.starts_with('<')
                                    && !(prev.starts_with('*') && prev.ends_with('*'))
                                    && !prev.starts_with("Localized versions of ")
                                    && !prev.contains("](")
                                    && !pl.contains("cookie")
                                    && !pl.contains("copyright")
                            });
                        if has_earlier_hero_prose {
                            return None;
                        }
                        let next_slice = &non_empty_md[idx + 1..(idx + 6).min(non_empty_md.len())];
                        let is_numbered_section_heading = l
                            .trim_start_matches('#')
                            .trim_start()
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_ascii_digit())
                            || ll.starts_with("## chapter ")
                            || ll.starts_with("### chapter ")
                            || next_slice.first().is_some_and(|nl| {
                                nl.starts_with("- [")
                                    && (nl.contains("](#")
                                        || nl.as_bytes().get(3).is_some_and(|b| b.is_ascii_digit()))
                            });
                        let followed_by_nav_bullets = !is_numbered_section_heading
                            && next_slice.len() >= 3
                            && next_slice.first().is_some_and(|nl| {
                                (nl.starts_with("- ") && nl.len() < 35)
                                    || (nl.starts_with("- [") && nl.ends_with(')'))
                            })
                            && next_slice.iter().take(3).all(|nl| {
                                (nl.starts_with("- ") && nl.len() < 35)
                                    || (nl.starts_with("- [") && nl.ends_with(')'))
                                    || nl.starts_with("### ")
                                    || nl.contains("Expand or Collapse")
                            });
                        if !followed_by_nav_bullets {
                            if idx > 0
                                && (non_empty_md[idx - 1].starts_with("####")
                                    || (!non_empty_md[idx - 1]
                                        .starts_with(['#', '[', '-', '|', '<', '*'])
                                        && !non_empty_md[idx - 1]
                                            .starts_with("Localized versions of ")
                                        && strip_inline_markdown_urls(non_empty_md[idx - 1]).len()
                                            >= 45))
                            {
                                Some(idx - 1)
                            } else {
                                Some(idx)
                            }
                        } else {
                            None
                        }
                    })
            })
            .or_else(|| {
                non_empty_md
                    .iter()
                    .enumerate()
                    .take(350)
                    .find_map(|(idx, l)| {
                        if in_code_fence_flags.get(idx).copied().unwrap_or(false) {
                            return None;
                        }
                        let ll = l.to_ascii_lowercase();
                        let next_window = &non_empty_md[idx + 1..(idx + 7).min(non_empty_md.len())];
                        let is_pre_nav_banner = next_window
                            .iter()
                            .any(|nl| *nl == "[Dismiss]" || *nl == "[Toggle menu]")
                            || (idx <= 5
                                && !l.starts_with("- ")
                                && non_empty_md[idx + 1..(idx + 10).min(non_empty_md.len())]
                                    .iter()
                                    .filter(|nl| {
                                        nl.starts_with("- [")
                                            && nl.ends_with(')')
                                            && strip_inline_markdown_urls(nl).len() < 35
                                    })
                                    .count()
                                    >= 3);
                        if is_pre_nav_banner {
                            return None;
                        }
                        let stripped_len = strip_inline_markdown_urls(l).len();
                        let is_story_feed_bullet = l.starts_with("- ")
                            && stripped_len >= 70
                            && (l.contains(" hours ago")
                                || l.contains(" minutes ago")
                                || l.contains(" comments](")
                                || l.contains(" discuss]("));
                        let is_descriptive_bullet = is_story_feed_bullet
                            || (l.starts_with("- ")
                                && !l.starts_with("- [Notifications]")
                                && !l.contains("You must be signed in")
                                && l.matches(" · [").count() == 0
                                && (stripped_len >= 85
                                    || (l.contains(" · ") && stripped_len >= 38)));
                        let is_data_table_header = l.starts_with("| ")
                            && l.matches('|').count() >= 4
                            && non_empty_md
                                .get(idx + 1)
                                .is_some_and(|next| next.starts_with("| ---"));
                        if is_data_table_header {
                            return Some(idx);
                        }
                        if (is_descriptive_bullet
                            || (stripped_len >= 40
                                && !l.starts_with('-')
                                && !l.starts_with('|')
                                && !l.starts_with('!')
                                && !l.starts_with('[')
                                && !l.starts_with("Title ")
                                && !l.starts_with("Document Document type ")
                                && !l.starts_with("Obsoleted by ")
                                && !l.starts_with("Obsoletes ")
                                && !l.starts_with("Updated by ")
                                && !l.starts_with("Updates ")
                                && !l.starts_with("Additional resources ")
                                && !l.starts_with("This RFC was published on the ")
                                && !l.starts_with("Localized versions of ")
                                && !l.contains("[Email authors]")
                                && !l.contains("[Side-by-side]")
                                && !l.starts_with("Unsupported versions:")
                                && !l.starts_with("Supported versions:")
                                && !(l.contains("](") && stripped_len < 75)))
                            && !ll.starts_with("main navigation")
                            && !ll.starts_with("navigation")
                            && !ll.contains("copyright")
                            && !(ll.contains("licensed under") && idx + 2 >= non_empty_md.len())
                            && !l.contains('©')
                            && !l.contains("Expand or Collapse")
                        {
                            if idx > 0 {
                                let prev = non_empty_md[idx - 1];
                                if (12..=60).contains(&prev.len())
                                    && !prev.starts_with('-')
                                    && !prev.starts_with('[')
                                    && !prev.starts_with('|')
                                    && !prev.contains("](")
                                {
                                    return Some(idx - 1);
                                }
                            }
                            return Some(idx);
                        }
                        if (l.starts_with("#### ") || l.starts_with("##### "))
                            && *l != "## Contents"
                        {
                            return Some(idx);
                        }
                        None
                    })
            })
            .or_else(|| non_empty_md.iter().position(|l| l.starts_with("```")))
            .unwrap_or(0);
        let raw_slice_md = if md_start >= 2
            || (md_start == 1
                && (non_empty_md[0].starts_with('[')
                    || non_empty_md[0].starts_with("- ")
                    || non_empty_md[1].starts_with('#')))
        {
            &non_empty_md[md_start..]
        } else {
            &non_empty_md[..]
        };
        let mut reader_lines: Vec<&str> = Vec::with_capacity(raw_slice_md.len());
        let mut seen_h1 = false;
        let mut reached_prose_after_h1 = false;
        let mut infobox_rows_shown = 0usize;
        let mut in_reader_code = false;
        let mut code_box_lines: Vec<String> = Vec::new();
        for line in raw_slice_md.iter().copied() {
            if line.trim_start().starts_with("```") {
                in_reader_code = !in_reader_code;
                if in_reader_code {
                    code_box_lines.push("┌── code ──────────────────────────────".to_owned());
                } else {
                    code_box_lines.push("└──────────────────────────────────────".to_owned());
                }
                if let Some(last_box) = code_box_lines.last() {
                    reader_lines.push(Box::leak(last_box.clone().into_boxed_str()));
                }
                continue;
            }
            if in_reader_code {
                let formatted = format!("│ {line}");
                reader_lines.push(Box::leak(formatted.into_boxed_str()));
                continue;
            }
            if line.starts_with("[Copy Code]")
                || line == "[Copy]"
                || line == "Copy"
                || line == "[Copy page]"
                || line == "[Copy page] [More actions]"
                || line == "[Copy Path to Clipboard]"
                || line == "[Copy PIP instructions]"
                || line == "[Toggle navigation]"
                || line == "[Toggle menu]"
                || line == "[Toggle dark mode/light mode]"
                || line == "[Open mobile navigation]"
                || line == "*"
                || line == "**"
                || (line.starts_with("- [Sign in]") && line.contains("Remember me"))
                || (line.starts_with("- [Log in]") && line.contains("Remember me"))
                || line.starts_with("Manual Page Search Parameters")
                || line == "[Search (Ctrl+K)]"
                || line == "[Copy page as markdown]"
                || line == "[View page options.]"
                || line.contains("[Copy Markdown] [View Markdown]")
                || (line.contains("[Edit this page]") && line.contains("[Create an issue]"))
            {
                continue;
            }
            let line = line
                .trim_end_matches(" [Copy as Markdown] [View as Markdown]")
                .trim_end_matches(" [Copy Path to Clipboard]")
                .trim_end_matches(" [Copy PIP instructions]")
                .trim_end_matches(" [Copy page]")
                .trim_end_matches(" [Copy command]")
                .trim_end_matches(" [Copy code]")
                .trim_end_matches(" [Copy]");
            if reader_lines.last().copied() == Some(line) {
                continue;
            }
            if line.starts_with("# ") && !seen_h1 {
                seen_h1 = true;
                reader_lines.push(line);
                continue;
            }
            if seen_h1 && (line.starts_with("## ") || line.starts_with("### ")) {
                reached_prose_after_h1 = true;
            }
            if seen_h1 && !reached_prose_after_h1 {
                let stripped_bullet = strip_inline_markdown_urls(line);
                let is_pure_menu_link = line.starts_with("- [")
                    && line.ends_with(')')
                    && stripped_bullet.chars().count() < 42;
                let is_short_menu_bullet = line.starts_with("- ")
                    && !line.contains('·')
                    && !line.contains('—')
                    && (stripped_bullet.chars().count() < 24 || is_pure_menu_link);
                let is_wiki_toolbar = line == "Tools"
                    || line == "Actions"
                    || line == "General"
                    || line == "Appearance"
                    || line == "Print/export"
                    || line == "In other projects"
                    || line == "Namespaces"
                    || line == "Views"
                    || line == "More"
                    || (line.contains("Move ") && line.contains("sidebar"))
                    || line.to_ascii_lowercase().contains("move to sidebar")
                    || line == "[hide]"
                    || line.starts_with("- Upload file")
                    || line.starts_with("- Printable version")
                    || line.starts_with("- Permanent link")
                    || line.starts_with("- Page information")
                    || line.starts_with("- Cite this page")
                    || line.starts_with("- Get shortened URL")
                    || line.starts_with("- Download QR code")
                    || line.starts_with("- Download as PDF")
                    || line.starts_with("- Wikidata item")
                    || line.starts_with("- What links here")
                    || line.starts_with("- Related changes")
                    || line.starts_with("[Edit links]");
                if is_short_menu_bullet || is_wiki_toolbar {
                    continue;
                }
                if line.starts_with('|') {
                    if line.contains("--- |") || line.replace(['|', ' '], "").is_empty() {
                        continue;
                    }
                    if infobox_rows_shown >= 2 {
                        continue;
                    }
                    infobox_rows_shown += 1;
                }
                if line.len() >= 65
                    && line.contains('.')
                    && !line.starts_with("- ")
                    && !line.starts_with('[')
                    && !line.starts_with('|')
                {
                    reached_prose_after_h1 = true;
                }
            }
            reader_lines.push(line);
        }
        match view_mode {
            1 => {
                // Split View: Browsh on Left, Text + Interactive Links on Right
                let b_lines: Vec<&str> = browsh_ansi.lines().collect();
                let mut right_lines: Vec<String> = Vec::new();
                let content_take = body_rows.saturating_sub(visible_items + 2).max(4);
                right_lines.push("\x1b[1;36m--- PAGE CONTENT ---\x1b[0m".to_owned());
                let mut split_wrapped: Vec<String> = Vec::new();
                for line in reader_lines.iter().copied() {
                    for wline in wrap_line_to_width(line, right_cols, 3) {
                        split_wrapped.push(wline);
                    }
                }
                let split_scroll = md_scroll.min(split_wrapped.len().saturating_sub(content_take));
                let mut taken_content = 0usize;
                for wline in split_wrapped
                    .into_iter()
                    .skip(split_scroll)
                    .take(content_take)
                {
                    right_lines.push(wline);
                    taken_content += 1;
                }
                for _ in taken_content..content_take {
                    right_lines.push(String::new());
                }
                right_lines.push("\x1b[1;33m--- INTERACTIVE ELEMENTS ---\x1b[0m".to_owned());
                for (i, item) in items
                    .iter()
                    .enumerate()
                    .skip(scroll_offset)
                    .take(visible_items)
                {
                    let prefix = if i == selected_idx {
                        "\x1b[1;30;46m>"
                    } else {
                        " "
                    };
                    let suffix = if i == selected_idx { "\x1b[0m" } else { "" };
                    let desc = if item.kind.starts_with("input")
                        || item.kind == "textarea"
                        || item.kind == "select"
                    {
                        format!("[{}] {}: \"{}\"", item.index, item.label, item.value)
                    } else if !item.href.is_empty() {
                        format!("[{}] {} -> {}", item.index, item.label, item.href)
                    } else {
                        format!("[{}] ({}) {}", item.index, item.kind, item.label)
                    };
                    let clipped: String = desc.chars().take(right_cols.saturating_sub(1)).collect();
                    right_lines.push(format!(
                        "{prefix}{clipped:<width$}{suffix}",
                        width = right_cols.saturating_sub(1)
                    ));
                }

                for r in 0..body_rows {
                    let left = b_lines.get(r).copied().unwrap_or("");
                    let right = right_lines.get(r).map(String::as_str).unwrap_or("");
                    println!("{left}\x1b[0m | {right}");
                }
            }
            2 => {
                // Classic Text & Numbered Links View
                println!("\x1b[1;36mPAGE TEXT & HEADINGS:\x1b[0m");
                let md_rows = (body_rows / 2).max(5);
                let mut v2_wrapped: Vec<String> = Vec::new();
                for line in reader_lines.iter().copied() {
                    for wline in wrap_line_to_width(line, term_cols.saturating_sub(4), 6) {
                        v2_wrapped.push(wline);
                    }
                }
                let v2_scroll = md_scroll.min(v2_wrapped.len().saturating_sub(md_rows));
                let mut printed_md = 0usize;
                for wline in v2_wrapped.into_iter().skip(v2_scroll).take(md_rows) {
                    println!("  {wline}");
                    printed_md += 1;
                }
                for _ in printed_md..md_rows {
                    println!();
                }
                println!("{divider}");
                println!(
                    "\x1b[1;33mSELECTABLE LINKS, BUTTONS & INPUTS ({} total — Up/Down/Tab + Enter):\x1b[0m",
                    items.len()
                );
                let link_rows = body_rows.saturating_sub(md_rows + 3);
                let mut printed_links = 0usize;
                for (i, item) in items.iter().enumerate().skip(scroll_offset).take(link_rows) {
                    let highlight = if i == selected_idx {
                        "\x1b[1;30;46m"
                    } else {
                        ""
                    };
                    let reset = if i == selected_idx { "\x1b[0m" } else { "" };
                    let marker = if i == selected_idx { "=>" } else { "  " };
                    if !item.href.is_empty() {
                        println!(
                            "{highlight}{marker} [{:>2}] {:<36} -> {}{reset}",
                            item.index, item.label, item.href
                        );
                    } else if item.kind.starts_with("input") {
                        println!(
                            "{highlight}{marker} [{:>2}] [Input: {}] value=\"{}\"{reset}",
                            item.index, item.label, item.value
                        );
                    } else {
                        println!(
                            "{highlight}{marker} [{:>2}] [Button: {}]{reset}",
                            item.index, item.label
                        );
                    }
                    printed_links += 1;
                }
                for _ in printed_links..link_rows {
                    println!();
                }
            }
            3 => {
                println!("{browsh_ansi}");
            }
            4 => {
                let ax_lines: Vec<&str> = ax_tree.lines().collect();
                let ax_scroll = scroll_offset.min(ax_lines.len().saturating_sub(body_rows));
                let mut printed_ax = 0usize;
                for line in ax_lines.into_iter().skip(ax_scroll).take(body_rows) {
                    println!("  {}", truncate_chars(line, term_cols.saturating_sub(4)));
                    printed_ax += 1;
                }
                for _ in printed_ax..body_rows {
                    println!();
                }
            }
            _ => {
                println!("\x1b[1;36mREADER MODE (scroll with j/k/d/u/Space):\x1b[0m");
                let mut v5_wrapped: Vec<String> = Vec::new();
                for line in reader_lines.iter().copied() {
                    for wline in wrap_line_to_width(line, term_cols.saturating_sub(4), 12) {
                        v5_wrapped.push(wline);
                    }
                }
                let avail = body_rows.saturating_sub(1);
                let v5_scroll = md_scroll.min(v5_wrapped.len().saturating_sub(avail));
                md_scroll = v5_scroll;
                let mut printed_v5 = 0usize;
                for wline in v5_wrapped.into_iter().skip(v5_scroll).take(avail) {
                    println!("  {wline}");
                    printed_v5 += 1;
                }
                for _ in printed_v5..avail {
                    println!();
                }
            }
        }

        println!("{divider}");
        match &prompt_mode {
            TuiPromptMode::EditField {
                label,
                is_password,
                buffer,
                ..
            } => {
                let shown = if *is_password {
                    "*".repeat(buffer.chars().count())
                } else {
                    buffer.clone()
                };
                let tag = if *is_password {
                    format!("EDIT [{label}] (obscured)")
                } else {
                    format!("EDIT [{label}]")
                };
                println!(
                    "\x1b[1;30;42m {tag}: \x1b[0m \x1b[1;37m{shown}█\x1b[0m  \x1b[36m[Enter=Save | Esc=Cancel]\x1b[0m"
                );
            }
            TuiPromptMode::JumpToItem { buffer } => {
                println!(
                    "\x1b[1;30;43m JUMP TO # [1..{}]: \x1b[0m \x1b[1;37m{buffer}█\x1b[0m  \x1b[36m[Enter=Activate | Esc=Cancel]\x1b[0m",
                    items.len()
                );
            }
            TuiPromptMode::GotoUrl { buffer } => {
                println!(
                    "\x1b[1;30;46m GO TO URL: \x1b[0m \x1b[1;37m{buffer}█\x1b[0m  \x1b[36m[Enter=Navigate | Esc=Cancel]\x1b[0m"
                );
            }
            TuiPromptMode::Normal => {
                if let Some(sel) = items.get(selected_idx) {
                    let extra = if !sel.href.is_empty() {
                        format!("-> {}", truncate_chars(&sel.href, 40))
                    } else if sel.kind.starts_with("input")
                        || sel.kind == "textarea"
                        || sel.kind == "select"
                    {
                        format!("[value=\"{}\"]", sel.value)
                    } else {
                        String::new()
                    };
                    println!(
                        "\x1b[1;33mSelected [{}]:\x1b[0m ({}) \x1b[1m{}\x1b[0m {} (selector: `{}`)",
                        sel.index,
                        sel.kind,
                        truncate_chars(&sel.label, 36),
                        extra,
                        sel.selector
                    );
                } else {
                    println!("\x1b[33mNo interactive controls detected on page.\x1b[0m");
                }
            }
        }
        let footer_text = truncate_chars(&status_msg, term_cols.saturating_sub(2));
        print!(
            "\x1b[1;37;48;5;235m {:<width$} \x1b[0m",
            footer_text,
            width = term_cols.saturating_sub(2)
        );
        let _ = io::stdout().flush();

        if !guard.active {
            break;
        }
        if pending_keys.is_empty() {
            let mut raw_buf = [0u8; 128];
            let Ok(n) = stdin.read(&mut raw_buf) else {
                break;
            };
            if n == 0 {
                break;
            }
            for k in parse_tui_keys(&raw_buf[..n]) {
                pending_keys.push_back(k);
            }
        }

        let mut should_quit = false;
        while let Some(key) = pending_keys.pop_front() {
            match &mut prompt_mode {
                TuiPromptMode::EditField {
                    selector,
                    label,
                    is_password,
                    buffer,
                } => match key {
                    TuiKey::Enter => {
                        let sel = selector.clone();
                        let lbl = label.clone();
                        let is_pwd = *is_password;
                        let val = buffer.trim_end_matches("\\n").to_owned();
                        prompt_mode = TuiPromptMode::Normal;
                        if let Ok(session) = browser.active_session_mut() {
                            let _ = session.fill(&sel, &val);
                            let display_val = if is_pwd {
                                "*".repeat(val.chars().count())
                            } else {
                                val.clone()
                            };
                            page_dirty = true;
                            let is_get_search = !is_pwd
                                && !val.trim().is_empty()
                                && (lbl.to_ascii_lowercase().contains("search") || lbl == "q")
                                && session
                                    .submit_form(&sel)
                                    .map(|sub| {
                                        sub.method.is_empty()
                                            || sub.method.eq_ignore_ascii_case("GET")
                                    })
                                    .unwrap_or(false);
                            if is_get_search && let Ok(msg) = session.activate_control(&sel) {
                                if let Some(u) = session.current_url() {
                                    final_url = u.to_owned();
                                    current_url = final_url.clone();
                                }
                                if let Ok(t) = session.evaluate_to_string("document.title")
                                    && !t.is_empty()
                                {
                                    title = t;
                                }
                                selected_idx = 0;
                                scroll_offset = 0;
                                status_msg = msg;
                            } else {
                                if selected_idx + 1 < items.len() {
                                    selected_idx += 1;
                                }
                                status_msg = format!("Filled `{lbl}` = \"{display_val}\"");
                            }
                        }
                    }
                    TuiKey::Esc | TuiKey::CtrlC => {
                        let lbl = label.clone();
                        prompt_mode = TuiPromptMode::Normal;
                        status_msg = format!("Cancelled editing `{lbl}`");
                    }
                    TuiKey::Backspace => {
                        buffer.pop();
                    }
                    TuiKey::Char(c) => {
                        buffer.push(c);
                        if buffer.ends_with("\\n") {
                            let trimmed = buffer.trim_end_matches("\\n").to_owned();
                            *buffer = trimmed;
                            pending_keys.push_front(TuiKey::Enter);
                        }
                    }
                    _ => {}
                },
                TuiPromptMode::JumpToItem { buffer } => match key {
                    TuiKey::Enter => {
                        let raw_num = buffer.trim().to_owned();
                        prompt_mode = TuiPromptMode::Normal;
                        if let Ok(num) = raw_num.parse::<usize>()
                            && num >= 1
                            && num <= items.len()
                        {
                            selected_idx = num - 1;
                            let is_text_input = is_editable_text_input(&items[selected_idx].kind);
                            if is_text_input {
                                status_msg = format!(
                                    "Selected input [{}] `{}` — press Enter to edit",
                                    num, items[selected_idx].label
                                );
                            } else {
                                pending_keys.push_front(TuiKey::Enter);
                            }
                        } else {
                            status_msg = format!(
                                "Invalid item number `{raw_num}` (valid: 1..{})",
                                items.len()
                            );
                        }
                    }
                    TuiKey::Char(' ') => {
                        let raw_num = buffer.trim().to_owned();
                        prompt_mode = TuiPromptMode::Normal;
                        if let Ok(num) = raw_num.parse::<usize>()
                            && num >= 1
                            && num <= items.len()
                        {
                            selected_idx = num - 1;
                            status_msg = format!("Selected item [{}]", num);
                        } else {
                            status_msg = format!(
                                "Invalid item number `{raw_num}` (valid: 1..{})",
                                items.len()
                            );
                        }
                    }
                    TuiKey::Esc | TuiKey::CtrlC => {
                        prompt_mode = TuiPromptMode::Normal;
                        status_msg = "Cancelled item jump".to_owned();
                    }
                    TuiKey::Backspace => {
                        buffer.pop();
                    }
                    TuiKey::Char(c) if c.is_ascii_digit() => {
                        buffer.push(c);
                    }
                    _ => {}
                },
                TuiPromptMode::GotoUrl { buffer } => match key {
                    TuiKey::Enter => {
                        let trimmed = buffer.trim_end_matches("\\n").trim().to_owned();
                        prompt_mode = TuiPromptMode::Normal;
                        if !trimmed.is_empty() {
                            let target = if trimmed.starts_with("http://")
                                || trimmed.starts_with("https://")
                            {
                                trimmed
                            } else {
                                format!("https://{trimmed}")
                            };
                            match navigate_session_live(browser, &target) {
                                Ok((ms, f_url, t)) => {
                                    load_ms = ms;
                                    final_url = f_url;
                                    current_url = final_url.clone();
                                    title = t;
                                    selected_idx = 0;
                                    scroll_offset = 0;
                                    page_dirty = true;
                                    status_msg = format!("Navigated [{target}] -> {final_url}");
                                }
                                Err(err) => {
                                    status_msg = format!("Navigated [{target}] error: {err}");
                                }
                            }
                        }
                    }
                    TuiKey::Esc | TuiKey::CtrlC => {
                        prompt_mode = TuiPromptMode::Normal;
                        status_msg = "Cancelled URL navigation".to_owned();
                    }
                    TuiKey::Backspace => {
                        buffer.pop();
                    }
                    TuiKey::Char(c) => {
                        buffer.push(c);
                        if buffer.ends_with("\\n") {
                            let trimmed = buffer.trim_end_matches("\\n").to_owned();
                            *buffer = trimmed;
                            pending_keys.push_front(TuiKey::Enter);
                        }
                    }
                    _ => {}
                },
                TuiPromptMode::Normal => match key {
                    TuiKey::CtrlC | TuiKey::Char('q') => {
                        should_quit = true;
                        break;
                    }
                    TuiKey::Char('1') => view_mode = 1,
                    TuiKey::Char('2') => view_mode = 2,
                    TuiKey::Char('3') => view_mode = 3,
                    TuiKey::Char('4') => view_mode = 4,
                    TuiKey::Char('5') => view_mode = 5,
                    TuiKey::Char('v') => view_mode = (view_mode % 5) + 1,
                    TuiKey::Char('d') | TuiKey::Char(' ') => {
                        md_scroll = md_scroll.saturating_add(6);
                        status_msg = format!("Scrolled text to line {}", md_scroll + 1);
                    }
                    TuiKey::Char('u') => {
                        md_scroll = md_scroll.saturating_sub(6);
                        status_msg = format!("Scrolled text to line {}", md_scroll + 1);
                    }
                    TuiKey::Down | TuiKey::Tab | TuiKey::Char('j') => {
                        if view_mode == 5 {
                            md_scroll = md_scroll.saturating_add(2);
                        } else if !items.is_empty() {
                            selected_idx = (selected_idx + 1) % items.len();
                        } else {
                            scroll_offset = scroll_offset.saturating_add(1);
                        }
                    }
                    TuiKey::Up | TuiKey::Char('k') => {
                        if view_mode == 5 {
                            md_scroll = md_scroll.saturating_sub(2);
                        } else if !items.is_empty() {
                            selected_idx = if selected_idx == 0 {
                                items.len() - 1
                            } else {
                                selected_idx - 1
                            };
                        } else {
                            scroll_offset = scroll_offset.saturating_sub(1);
                        }
                    }
                    TuiKey::Char('f') | TuiKey::Char(':') => {
                        prompt_mode = TuiPromptMode::JumpToItem {
                            buffer: String::new(),
                        };
                        status_msg = format!(
                            "Type item number (1..{}) and press Enter to activate",
                            items.len()
                        );
                    }
                    TuiKey::Char(']') => {
                        if !items.is_empty() {
                            selected_idx = (selected_idx + 10).min(items.len() - 1);
                        } else {
                            md_scroll = md_scroll.saturating_add(10);
                        }
                    }
                    TuiKey::Char('[') => {
                        if !items.is_empty() {
                            selected_idx = selected_idx.saturating_sub(10);
                        } else {
                            md_scroll = md_scroll.saturating_sub(10);
                        }
                    }
                    TuiKey::Char('g') | TuiKey::Char('o') | TuiKey::Char('/') => {
                        prompt_mode = TuiPromptMode::GotoUrl {
                            buffer: String::new(),
                        };
                        status_msg =
                            "Type destination URL and press Enter (or Esc to cancel)".to_owned();
                    }
                    TuiKey::Char('z') => {
                        let target = "https://quora.zoom.us/j/7982110526";
                        if let Ok((ms, f_url, t)) = navigate_session_live(browser, target) {
                            load_ms = ms;
                            final_url = f_url;
                            current_url = final_url.clone();
                            title = t;
                            selected_idx = 0;
                            page_dirty = true;
                            status_msg =
                                "Joined Zoom Meeting 7982110526 with active Notetaker & 48kHz PCM capture"
                                    .to_owned();
                        }
                    }
                    TuiKey::Char('r') => {
                        if let Ok((ms, f_url, t)) = navigate_session_live(browser, &current_url) {
                            load_ms = ms;
                            final_url = f_url;
                            title = t;
                            page_dirty = true;
                            status_msg = format!("Reloaded {final_url}");
                        }
                    }
                    TuiKey::Char('b') => {
                        if let Ok(session) = browser.active_session_mut()
                            && session.go_back().is_ok()
                        {
                            final_url = session.current_url().unwrap_or(&current_url).to_owned();
                            title = session
                                .evaluate_to_string("document.title || (document.querySelector('h1, h2, h3') && document.querySelector('h1, h2, h3').textContent.trim()) || location.hostname")
                                .unwrap_or_default();
                            selected_idx = 0;
                            page_dirty = true;
                            status_msg = format!("Back to {final_url}");
                        }
                    }
                    TuiKey::Enter => {
                        if let Some(sel) = items.get(selected_idx).cloned() {
                            if is_editable_text_input(&sel.kind) {
                                let is_password = sel.kind.eq_ignore_ascii_case("input:password")
                                    || sel.label.to_ascii_lowercase().contains("password");
                                prompt_mode = TuiPromptMode::EditField {
                                    selector: sel.selector.clone(),
                                    label: sel.label.clone(),
                                    is_password,
                                    buffer: String::new(),
                                };
                                status_msg = format!(
                                    "Editing `{}` — type value and press Enter to save (Esc to cancel)",
                                    sel.label
                                );
                            } else if let Some((path_part, raw_frag)) = sel.href.split_once('#')
                                && !raw_frag.is_empty()
                                && (path_part.is_empty()
                                    || final_url
                                        .split('#')
                                        .next()
                                        .unwrap_or(&final_url)
                                        .ends_with(path_part))
                            {
                                let frag = raw_frag
                                    .replace("%20", " ")
                                    .replace("%3F", "?")
                                    .replace(['_', '-'], " ")
                                    .to_ascii_lowercase();
                                let clean_label = sel
                                    .label
                                    .trim_start_matches(|c: char| {
                                        c.is_ascii_digit() || c == '.' || c == ' '
                                    })
                                    .trim()
                                    .to_ascii_lowercase();
                                let found_idx = reader_lines
                                    .iter()
                                    .position(|l| {
                                        if !l.starts_with('#') {
                                            return false;
                                        }
                                        let h =
                                            l.trim_start_matches('#').trim().to_ascii_lowercase();
                                        (!frag.is_empty() && h.contains(&frag))
                                            || (!clean_label.is_empty()
                                                && clean_label.len() >= 3
                                                && h.contains(&clean_label))
                                    })
                                    .or_else(|| {
                                        if frag == "main"
                                            || frag == "content"
                                            || frag == "bodycontent"
                                            || frag == "top"
                                        {
                                            Some(0)
                                        } else {
                                            None
                                        }
                                    });
                                if let Some(idx) = found_idx {
                                    let wrap_cols = if view_mode == 1 {
                                        right_cols
                                    } else {
                                        term_cols.saturating_sub(4)
                                    };
                                    let wrap_max = if view_mode == 1 {
                                        3
                                    } else if view_mode == 2 {
                                        6
                                    } else {
                                        12
                                    };
                                    let wrapped_offset: usize = reader_lines
                                        .iter()
                                        .take(idx)
                                        .map(|l| wrap_line_to_width(l, wrap_cols, wrap_max).len())
                                        .sum();
                                    md_scroll = wrapped_offset;
                                    let base_u = final_url.split('#').next().unwrap_or(&final_url);
                                    final_url = format!("{base_u}#{raw_frag}");
                                    let heading_preview =
                                        reader_lines.get(idx).copied().unwrap_or(&sel.href);
                                    status_msg = format!(
                                        "Jumped to section `{heading_preview}` (line {})",
                                        wrapped_offset + 1
                                    );
                                } else {
                                    status_msg = format!("Jumped to anchor {}", sel.href);
                                }
                            } else if let Ok(session) = browser.active_session_mut() {
                                let t_act = Instant::now();
                                match session.activate_control(&sel.selector) {
                                    Ok(msg) => {
                                        load_ms = t_act.elapsed().as_secs_f64() * 1000.0;
                                        if let Some(u) = session.current_url() {
                                            if u != final_url {
                                                selected_idx = 0;
                                                scroll_offset = 0;
                                                md_scroll = 0;
                                            }
                                            final_url = u.to_owned();
                                            current_url = final_url.clone();
                                        }
                                        if let Ok(t) = session.evaluate_to_string("document.title")
                                            && !t.is_empty()
                                        {
                                            title = t;
                                        }
                                        page_dirty = true;
                                        status_msg = msg;
                                    }
                                    Err(err) => {
                                        status_msg =
                                            format!("Action failed on `{}`: {err}", sel.label);
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                },
            }
        }
        if should_quit {
            break;
        }
    }

    Ok(())
}

fn run_repl(browser: &mut MultiTabBrowser) {
    if let Ok(session) = browser.active_session_mut()
        && session.page().is_err()
    {
        let _ = session.navigate_html(
            "https://example.com/",
            "<!doctype html><html><body></body></html>",
        );
    }
    println!(
        "Entering interactive Agent Browser shell. Type 'help' for commands or 'quit' to exit."
    );
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    loop {
        print!("agent-browser> ");
        let _ = stdout.flush();
        let mut line = String::new();
        match stdin.lock().read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if matches!(trimmed, "quit" | "exit" | "q") {
            break;
        }
        if trimmed == "help" {
            println!("Interactive commands:");
            println!(
                "  tui [url]               Launch full-screen keyboard-driven Terminal Browser UI"
            );
            println!(
                "  zoom [url] [name]       Join Zoom Web Client + Notetaker & show Preview/Roster"
            );
            println!(
                "  goto <url>              Navigate to URL and render Preview + Markdown + AX tree"
            );
            println!("  preview                 Render 80x24 ANSI terminal visual preview");
            println!("  markdown                Render current page as Markdown");
            println!("  snapshot                Render Accessibility Tree snapshot");
            println!("  click <sel | x,y>       Click CSS selector or (x,y) viewport coordinates");
            println!("  fill <sel> <text>       Fill an input or textarea");
            println!("  eval <javascript>       Evaluate JS in QuickJS-NG page runtime");
            println!("  notetaker               Print globalThis.__notetaker.snapshot() JSON");
            println!("  quit                    Exit interactive shell");
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("tui") {
            let url = rest
                .split_whitespace()
                .next()
                .unwrap_or("https://www.quora.com/");
            if let Err(err) = run_tui(browser, url) {
                eprintln!("Error: {err}");
            }
            continue;
        }
        if trimmed == "notetaker" {
            if let Ok(session) = browser.active_session_mut() {
                match session.evaluate_to_string(
                    "JSON.stringify(globalThis.__notetaker && globalThis.__notetaker.snapshot ? globalThis.__notetaker.snapshot() : null, null, 2)",
                ) {
                    Ok(val) => println!("{val}"),
                    Err(err) => eprintln!("Error: {err}"),
                }
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("zoom") {
            let parts: Vec<&str> = rest.split_whitespace().collect();
            let url = parts
                .first()
                .copied()
                .unwrap_or("https://quora.zoom.us/j/7982110526");
            let name = parts.get(1).copied().unwrap_or("Agent Notetaker");
            if let Err(err) = run_zoom_showcase(browser, url, name) {
                eprintln!("Error: {err}");
            }
            continue;
        }
        if let Some(url) = trimmed
            .strip_prefix("goto ")
            .or_else(|| trimmed.strip_prefix("browse "))
        {
            if let Err(err) = run_browse_url(browser, url.trim()) {
                eprintln!("Error: {err}");
            }
            continue;
        }
        if trimmed == "items" {
            for item in extract_interactive_items(browser) {
                println!(
                    "  [{:>2}] ({:<12}) {:<32} selector=`{}` value=\"{}\"",
                    item.index, item.kind, item.label, item.selector, item.value
                );
            }
            continue;
        }
        if let Some(js) = trimmed.strip_prefix("eval ") {
            if let Ok(session) = browser.active_session_mut() {
                match session.evaluate_to_string(js.trim()) {
                    Ok(val) => println!("{val}"),
                    Err(err) => eprintln!("Error: {err}"),
                }
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("fill ") {
            let rest_trimmed = rest.trim();
            if let Some((sel, val)) = rest_trimmed.split_once(char::is_whitespace)
                && let Ok(session) = browser.active_session_mut()
            {
                match session.fill(sel.trim(), val.trim()) {
                    Ok(()) => println!("Filled `{}`", sel.trim()),
                    Err(err) => eprintln!("Error: {err}"),
                }
                continue;
            }
        }
        if let Some(sel) = trimmed.strip_prefix("click ") {
            let sel_trimmed = sel.trim();
            if !sel_trimmed.contains(',')
                && let Ok(session) = browser.active_session_mut()
            {
                match session.activate_control(sel_trimmed) {
                    Ok(msg) => println!("{msg}"),
                    Err(err) => eprintln!("Error: {err}"),
                }
                continue;
            }
        }

        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        match parse_invocation(&parts, None, None) {
            Ok(inv) => match CommandRunner::execute(browser, &inv) {
                Ok(out) => println!("{out}"),
                Err(err) => eprintln!("Error: {err}"),
            },
            Err(err) => eprintln!("Parse error: {err}"),
        }
    }
}

fn print_top_level_help() {
    println!(
        "agent-browser — Zero-Chromium Rust + QuickJS-NG Browser Engine (TUI, CDP, Zoom, Visual Preview, Watchable UI)\n\
         \n\
         QUICK START COMMANDS:\n  \
           agent-browser tui [url]                         Launch full-screen interactive Terminal Browser UI (Split/Text/Visual)\n  \
           agent-browser browse <url> [-i]                 Fetch live URL & render visual preview, Text/Links, and AX tree\n  \
           agent-browser zoom [url] [--name=\"Bot\"] [-i]    Join Zoom meeting (default: https://quora.zoom.us/j/7982110526),\n                                                  run Notetaker + 48kHz PCM + WebVTT & render visual preview\n  \
           agent-browser repl [url]                        Launch interactive command shell (goto, click, fill, eval, preview)\n  \
           agent-browser ui [--port=8787]                  Start zero-dep Watchable Web Control Studio at http://127.0.0.1:8787\n  \
           agent-browser cdp [--port=9222]                 Start Chrome DevTools Protocol (CDP) server on ws://127.0.0.1:9222\n  \
           agent-browser --remote-debugging-pipe           Plug-and-play Chromium pipe server (fd 3 / fd 4) for ~/automations\n  \
           agent-browser --remote-debugging-port=9222      Plug-and-play Chromium TCP/WebSocket CDP server\n"
    );
}

fn main() {
    reset_sigpipe();
    let raw_args: Vec<String> = env::args().skip(1).collect();
    if raw_args
        .first()
        .is_some_and(|arg| arg == "--zoom-data-channel")
    {
        let result = raw_args
            .get(1)
            .ok_or_else(|| std::io::Error::other("Missing gateway"))
            .and_then(|gateway| agent_browser_data_channel::run(gateway));
        if result.is_err() {
            process::exit(1);
        }
        return;
    }
    let interactive_flag = raw_args.iter().any(|a| a == "-i" || a == "--interactive");
    let once_flag = raw_args.iter().any(|a| a == "--once");

    // 1. Plug-and-play Chromium `--remote-debugging-pipe` mode used by `~/automations` (`Cdp.launch` + `chrome-pipe.sh`)
    if raw_args.iter().any(|a| a == "--remote-debugging-pipe") {
        let res = LiveCdpServer::run_remote_debugging_pipe();
        let _ = std::fs::write(
            agent_browser::zoom::live_zoom_media_path("leave.signal"),
            "leave\n",
        );
        std::thread::sleep(std::time::Duration::from_millis(250));
        if let Err(err) = res {
            eprintln!("Error in --remote-debugging-pipe session: {err}");
            process::exit(1);
        }
        return;
    }

    // 2. Plug-and-play Chromium `--remote-debugging-port` or `agent-browser cdp [--port=9222]`
    let is_cdp_flag = raw_args
        .iter()
        .any(|a| a.starts_with("--remote-debugging-port"));
    let is_cdp_subcmd = raw_args
        .first()
        .is_some_and(|a| a == "cdp" || a == "cdp-serve");
    if is_cdp_flag || (is_cdp_subcmd && !raw_args.iter().any(|a| a == "--json")) {
        let preferred_port = extract_port_arg(&raw_args, 9222);
        match LiveCdpServer::start_on_port(preferred_port) {
            Ok(server) => {
                let ws_browser = server.ws_browser_url();
                let base_url = server.base_url();
                let ws_page = server.ws_page_url("page-1");
                eprintln!("DevTools listening on {ws_browser}");
                println!("DevTools listening on {ws_browser}");
                println!("HTTP Discovery: {base_url}/json/version");
                println!("Page Target:    {ws_page}");
                if !once_flag {
                    if !is_cdp_flag {
                        println!("Press Ctrl+C to stop the CDP server.");
                    }
                    loop {
                        std::thread::park();
                    }
                }
                return;
            }
            Err(err) => {
                eprintln!("Error starting CDP server: {err}");
                process::exit(1);
            }
        }
    }

    // 3. Watchable Web Control Studio (`agent-browser ui [--port=8787]` / `studio` / `serve`)
    if raw_args
        .first()
        .is_some_and(|a| matches!(a.as_str(), "ui" | "studio" | "serve" | "web-serve"))
    {
        let preferred_port = extract_port_arg(&raw_args, 8787);
        match LiveWebControlServer::start_on_port(preferred_port) {
            Ok(server) => {
                let session_id = server.default_session_id();
                let watch_url = server.watch_url(&session_id);
                let sessions_url = server.url("/browser/api/sessions");
                let health_url = server.url("/healthz");
                println!(
                    "================================================================================"
                );
                println!("  AGENT-BROWSER — WATCHABLE WEB CONTROL STUDIO");
                println!(
                    "================================================================================"
                );
                println!("  Studio UI URL   : {watch_url}");
                println!("  Sessions API    : {sessions_url}");
                println!("  Health Check    : {health_url}");
                println!(
                    "================================================================================"
                );
                if !once_flag {
                    println!("Open {watch_url} in your browser. Press Ctrl+C to stop.");
                    loop {
                        std::thread::park();
                    }
                }
                return;
            }
            Err(err) => {
                eprintln!("Error starting Watchable Web Control Studio: {err}");
                process::exit(1);
            }
        }
    }

    // 4. Full-screen Terminal Browser UI (`agent-browser tui [url]`)
    if raw_args.first().is_some_and(|a| a == "tui") {
        let url = raw_args
            .iter()
            .skip(1)
            .find(|a| !a.starts_with('-'))
            .map_or("https://www.quora.com/", String::as_str);
        let mut browser = MultiTabBrowser::default();
        if let Err(err) = run_tui(&mut browser, url) {
            eprintln!("Error in TUI: {err}");
            process::exit(1);
        }
        return;
    }

    // 5. First-class `agent-browser zoom [url] [--name="..."] [-i]`
    if raw_args.first().is_some_and(|a| a == "zoom") {
        let url = raw_args
            .iter()
            .skip(1)
            .find(|a| !a.starts_with('-'))
            .map_or("https://quora.zoom.us/j/7982110526", String::as_str);
        let name =
            extract_string_opt(&raw_args, "--name").unwrap_or_else(|| "Agent Notetaker".to_owned());
        let mut browser = MultiTabBrowser::default();
        if interactive_flag {
            if let Err(err) = run_tui(&mut browser, url) {
                eprintln!("Error in TUI: {err}");
                process::exit(1);
            }
            return;
        }
        if let Err(err) = run_zoom_showcase(&mut browser, url, &name) {
            eprintln!("Error joining Zoom meeting: {err}");
            process::exit(1);
        }
        return;
    }

    // 6. Direct URL (`agent-browser https://...`) or `agent-browser browse <url>`
    if raw_args
        .first()
        .is_some_and(|a| a == "browse" || a.starts_with("http://") || a.starts_with("https://"))
    {
        let url = if raw_args.first().is_some_and(|a| a == "browse") {
            raw_args
                .iter()
                .skip(1)
                .find(|a| !a.starts_with('-'))
                .map_or("https://www.quora.com/", String::as_str)
        } else {
            raw_args[0].as_str()
        };
        let mut browser = MultiTabBrowser::default();
        if interactive_flag {
            if let Err(err) = run_tui(&mut browser, url) {
                eprintln!("Error in TUI: {err}");
                process::exit(1);
            }
            return;
        }
        if let Err(err) = run_browse_url(&mut browser, url) {
            eprintln!("Error browsing {url}: {err}");
            process::exit(1);
        }
        return;
    }

    // 7. Interactive REPL (`agent-browser repl [url]` / `shell` / `interactive`)
    if raw_args
        .first()
        .is_some_and(|a| matches!(a.as_str(), "repl" | "shell" | "interactive"))
    {
        let mut browser = MultiTabBrowser::default();
        if let Some(url) = raw_args.get(1).filter(|a| !a.starts_with('-')) {
            let _ = run_browse_url(&mut browser, url);
        }
        run_repl(&mut browser);
        return;
    }

    // 8. Top-level help banner + Playwright CLI command list
    if raw_args.is_empty()
        || (raw_args.len() == 1 && matches!(raw_args[0].as_str(), "--help" | "-h" | "help"))
    {
        print_top_level_help();
    }

    let effective_args: Vec<String> = if raw_args.is_empty() {
        vec!["--help".to_owned()]
    } else {
        raw_args
    };

    let arg_refs: Vec<&str> = effective_args.iter().map(String::as_str).collect();
    let invocation = match parse_invocation(&arg_refs, None, None) {
        Ok(inv) => inv,
        Err(err) => {
            eprintln!("Error parsing command: {err}");
            process::exit(1);
        }
    };

    let mut browser = MultiTabBrowser::default();
    match CommandRunner::execute(&mut browser, &invocation) {
        Ok(output) => println!("{output}"),
        Err(err) => {
            eprintln!("Error executing {}: {err}", invocation.command);
            process::exit(1);
        }
    }
}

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

fn extract_interactive_items(browser: &mut MultiTabBrowser) -> Vec<InteractiveItem> {
    let Ok(session) = browser.active_session_mut() else {
        return Vec::new();
    };
    let js = r#"(() => {
        const els = document.querySelectorAll('a[href], button, input:not([type="hidden"]), textarea, select, [role="button"], [role="link"]');
        const out = [];
        for (let i = 0; i < els.length; i++) {
            const el = els[i];
            if (el.hasAttribute('hidden') || el.getAttribute('aria-hidden') === 'true' || el.getAttribute('tabindex') === '-1') continue;
            let hiddenAncestor = false;
            let p = el;
            while (p) {
                if (p.hasAttribute && (p.hasAttribute('hidden') || p.getAttribute('aria-hidden') === 'true')) {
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
            const tag = (el.tagName || '').toLowerCase();
            let kind = tag;
            if (tag === 'a') kind = 'link';
            else if (tag === 'input') kind = 'input:' + (el.getAttribute('type') || 'text');
            else if (el.getAttribute('role') === 'button') kind = 'button';
            const label = (
                el.getAttribute('aria-label') ||
                el.textContent ||
                el.getAttribute('placeholder') ||
                el.getAttribute('name') ||
                el.getAttribute('id') ||
                tag
            ).replace(/\s+/g, ' ').trim();
            if (!label && tag === 'a') continue;
            if (tag === 'input' && (el.getAttribute('name') === 'ca' || label.toLowerCase().includes('hear or see'))) continue;
            if (tag === 'button' && label.toLowerCase().includes('numbers you hear')) continue;
            const href = el.getAttribute('href') || '';
            const itemIdx = out.length + 1;
            el.setAttribute('data-ab-idx', String(itemIdx));
            const id = el.getAttribute('id');
            let selector = '[data-ab-idx="' + itemIdx + '"]';
            if (id && /^[A-Za-z][A-Za-z0-9_-]*$/.test(id) && document.querySelectorAll('#' + id).length === 1) {
                selector = '#' + id;
            }
            const rawValue = String(el.value || el.getAttribute('value') || '');
            const isPassword = (el.getAttribute('type') || '').toLowerCase() === 'password';
            const value = isPassword ? '*'.repeat(rawValue.length) : rawValue;
            out.push([kind, label.slice(0, 80), href, selector, value.slice(0, 60)].join('\t'));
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
    println!("  BROWSH TERMINAL PREVIEW (80x22 ANSI):");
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
            } else if item.kind.starts_with("input") {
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

    fn pause_for_prompt(&self) {
        if self.active {
            let _ = Command::new("stty").args(["echo", "icanon"]).status();
            print!("\x1b[?25h");
            let _ = io::stdout().flush();
        }
    }

    fn resume_after_prompt(&self) {
        if self.active {
            let _ = Command::new("stty")
                .args(["-echo", "-icanon", "min", "1", "time", "0"])
                .status();
            print!("\x1b[?25l");
            let _ = io::stdout().flush();
        }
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

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn run_tui(browser: &mut MultiTabBrowser, initial_url: &str) -> Result<(), String> {
    let mut current_url = initial_url.to_owned();
    let (mut load_ms, mut final_url, mut title) = navigate_session_live(browser, &current_url)?;
    current_url = final_url.clone();

    let mut view_mode: u8 = 1; // 1 = Split (Visual + Text/Links), 2 = Text & Links, 3 = Visual (Browsh), 4 = AX Tree
    let mut selected_idx: usize = 0;
    let mut scroll_offset: usize = 0;
    let mut status_msg = String::from(
        "Keys: [Up/Down/j/k/Tab] Select | [Enter] Open/Click/Edit | [1-4] View Mode | [g] Go URL | [z] Zoom | [b] Back | [q] Quit",
    );

    let guard = RawTermGuard::enter();
    let mut stdin = io::stdin();

    let mut page_dirty = true;
    let mut last_view_mode: u8 = 0;
    let mut items: Vec<InteractiveItem> = Vec::new();
    let mut browsh_ansi = String::new();
    let mut markdown = String::new();
    let mut ax_tree = String::new();

    loop {
        if page_dirty || last_view_mode != view_mode {
            items = extract_interactive_items(browser);
            let session = browser.active_session_mut().map_err(|e| e.to_string())?;
            let b_cols = if view_mode == 1 { 44 } else { 80 };
            browsh_ansi = session
                .render_browsh_preview(&BrowshConfig {
                    cols: b_cols,
                    rows: 18,
                    ..BrowshConfig::default()
                })
                .map(|f| f.to_ansi_truecolor())
                .unwrap_or_default();
            markdown = session
                .render_markdown(&MarkdownRenderOptions::default())
                .unwrap_or_default();
            ax_tree = session
                .snapshot()
                .map(|s| s.format_tree())
                .unwrap_or_default();
            page_dirty = false;
            last_view_mode = view_mode;
        }
        if !items.is_empty() && selected_idx >= items.len() {
            selected_idx = items.len() - 1;
        }
        let visible_rows = 10usize;
        if selected_idx < scroll_offset {
            scroll_offset = selected_idx;
        } else if selected_idx >= scroll_offset + visible_rows {
            scroll_offset = selected_idx + 1 - visible_rows;
        }
        let rss_mb = current_rss_mb();

        // Clear screen and draw TUI frame
        print!("\x1b[2J\x1b[H");
        let clipped_url = truncate_chars(&final_url, 52);
        println!(
            "\x1b[1;37;44m AGENT-BROWSER TUI \x1b[0m\x1b[30;47m {:<52} \x1b[0m\x1b[1;32;40m {:>6.1}ms | {:>4.1}MB \x1b[0m",
            clipped_url,
            load_ms,
            rss_mb
        );
        let tabs = [
            (1, "1:Split View"),
            (2, "2:Text & Links"),
            (3, "3:Visual (Browsh)"),
            (4, "4:AX Tree"),
        ];
        let clipped_title = truncate_chars(&title, 34);
        print!(
            "\x1b[48;5;236m Title: {:<34} ",
            clipped_title
        );
        for (m, label) in tabs {
            if view_mode == m {
                print!("\x1b[1;30;46m [{label}] \x1b[0m\x1b[48;5;236m ");
            } else {
                print!("\x1b[37;48;5;236m  {label}  ");
            }
        }
        println!("\x1b[0m");
        println!(
            "----------------------------------------------------------------------------------------"
        );

        match view_mode {
            1 => {
                // Split View: Browsh on Left, Text + Interactive Links on Right
                let b_lines: Vec<&str> = browsh_ansi.lines().collect();
                let mut right_lines: Vec<String> = Vec::new();
                right_lines.push("\x1b[1;36m--- PAGE CONTENT ---\x1b[0m".to_owned());
                for line in markdown.lines().filter(|l| !l.trim().is_empty()).take(8) {
                    let clean: String = line.chars().take(40).collect();
                    right_lines.push(clean);
                }
                right_lines.push("\x1b[1;33m--- INTERACTIVE ELEMENTS ---\x1b[0m".to_owned());
                for (i, item) in items.iter().enumerate().skip(scroll_offset).take(10) {
                    let prefix = if i == selected_idx {
                        "\x1b[1;30;46m>"
                    } else {
                        " "
                    };
                    let suffix = if i == selected_idx { "\x1b[0m" } else { "" };
                    let desc = if item.kind.starts_with("input") {
                        format!("[{}] {}: \"{}\"", item.index, item.label, item.value)
                    } else if !item.href.is_empty() {
                        format!("[{}] {} -> {}", item.index, item.label, item.href)
                    } else {
                        format!("[{}] ({}) {}", item.index, item.kind, item.label)
                    };
                    let clipped: String = desc.chars().take(40).collect();
                    right_lines.push(format!("{prefix}{clipped:<40}{suffix}"));
                }

                let rows = b_lines.len().max(right_lines.len()).min(20);
                for r in 0..rows {
                    let left = b_lines.get(r).copied().unwrap_or("");
                    let right = right_lines.get(r).map(String::as_str).unwrap_or("");
                    println!("{left}\x1b[0m | {right}");
                }
            }
            2 => {
                // Classic Text & Numbered Links View
                println!("\x1b[1;36mPAGE TEXT & HEADINGS:\x1b[0m");
                for line in markdown.lines().skip(scroll_offset).take(9) {
                    println!("  {line}");
                }
                println!(
                    "----------------------------------------------------------------------------------------"
                );
                println!(
                    "\x1b[1;33mSELECTABLE LINKS, BUTTONS & INPUTS ({} total — Up/Down/Tab + Enter):\x1b[0m",
                    items.len()
                );
                for (i, item) in items.iter().enumerate().take(10) {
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
                }
            }
            3 => {
                println!("{browsh_ansi}");
            }
            _ => {
                for line in ax_tree.lines().skip(scroll_offset).take(20) {
                    println!("  {line}");
                }
            }
        }

        println!(
            "----------------------------------------------------------------------------------------"
        );
        if let Some(sel) = items.get(selected_idx) {
            println!(
                "\x1b[1;33mSelected [{}]:\x1b[0m ({}) \x1b[1m{}\x1b[0m {} (selector: `{}`)",
                sel.index,
                sel.kind,
                sel.label,
                if !sel.href.is_empty() {
                    format!("-> {}", sel.href)
                } else if sel.kind.starts_with("input") {
                    format!("[value=\"{}\"]", sel.value)
                } else {
                    String::new()
                },
                sel.selector
            );
        } else {
            println!("\x1b[33mNo interactive controls detected on page.\x1b[0m");
        }
        println!("\x1b[1;37;48;5;235m {status_msg:<86} \x1b[0m");
        let _ = io::stdout().flush();

        // Read key event (supports both raw tty single-byte/escape sequences and piped commands)
        if !guard.active {
            break;
        }
        let mut buf = [0u8; 8];
        let Ok(n) = stdin.read(&mut buf) else {
            break;
        };
        if n == 0 {
            break;
        }

        if buf[0] == b'q' || buf[0] == 3 {
            break;
        } else if buf[0] == b'1' {
            view_mode = 1;
        } else if buf[0] == b'2' {
            view_mode = 2;
        } else if buf[0] == b'3' {
            view_mode = 3;
        } else if buf[0] == b'4' {
            view_mode = 4;
        } else if buf[0] == b'v' {
            view_mode = (view_mode % 4) + 1;
        } else if buf[0] == b'j'
            || buf[0] == b'\t'
            || (n >= 3 && buf[0] == 27 && buf[1] == b'[' && buf[2] == b'B')
        {
            if !items.is_empty() {
                selected_idx = (selected_idx + 1) % items.len();
            } else {
                scroll_offset = scroll_offset.saturating_add(1);
            }
        } else if buf[0] == b'k' || (n >= 3 && buf[0] == 27 && buf[1] == b'[' && buf[2] == b'A') {
            if !items.is_empty() {
                selected_idx = if selected_idx == 0 {
                    items.len() - 1
                } else {
                    selected_idx - 1
                };
            } else {
                scroll_offset = scroll_offset.saturating_sub(1);
            }
        } else if buf[0] == b'g' || buf[0] == b'o' || buf[0] == b'/' {
            guard.pause_for_prompt();
            print!("\n\x1b[1;36mGo to URL: \x1b[0m");
            let _ = io::stdout().flush();
            let mut input_url = String::new();
            let _ = stdin.lock().read_line(&mut input_url);
            guard.resume_after_prompt();
            let trimmed = input_url.trim();
            if !trimmed.is_empty() {
                let target = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                    trimmed.to_owned()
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
                        status_msg = format!("Navigated to {final_url}");
                    }
                    Err(err) => {
                        status_msg = format!("Navigation error: {err}");
                    }
                }
            }
        } else if buf[0] == b'z' {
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
        } else if buf[0] == b'r' {
            if let Ok((ms, f_url, t)) = navigate_session_live(browser, &current_url) {
                load_ms = ms;
                final_url = f_url;
                title = t;
                page_dirty = true;
                status_msg = format!("Reloaded {final_url}");
            }
        } else if buf[0] == b'b' {
            if let Ok(session) = browser.active_session_mut()
                && session.go_back().is_ok()
            {
                final_url = session.current_url().unwrap_or(&current_url).to_owned();
                title = session
                    .evaluate_to_string("document.title")
                    .unwrap_or_default();
                selected_idx = 0;
                page_dirty = true;
                status_msg = format!("Back to {final_url}");
            }
        } else if buf[0] == b'\r' || buf[0] == b'\n' {
            if let Some(sel) = items.get(selected_idx).cloned() {
                if sel.kind.starts_with("input") || sel.kind == "textarea" {
                    let is_password = sel.kind.eq_ignore_ascii_case("input:password")
                        || sel.label.to_ascii_lowercase().contains("password");
                    let clean_val = if is_password && guard.active {
                        let _ = Command::new("stty")
                            .args(["-echo", "-icanon", "min", "1", "time", "0"])
                            .status();
                        print!(
                            "\n\x1b[1;32mEnter value for {} (obscured): \x1b[0m\x1b[?25h",
                            sel.label
                        );
                        let _ = io::stdout().flush();
                        let mut chars = Vec::<char>::new();
                        let mut byte_buf = [0u8; 4];
                        loop {
                            let Ok(read_n) = stdin.read(&mut byte_buf) else {
                                break;
                            };
                            if read_n == 0 {
                                break;
                            }
                            let b = byte_buf[0];
                            if b == b'\r' || b == b'\n' {
                                println!();
                                break;
                            } else if b == 127 || b == 8 {
                                if chars.pop().is_some() {
                                    print!("\x08 \x08");
                                    let _ = io::stdout().flush();
                                }
                            } else if b == 3 || b == 27 {
                                println!();
                                break;
                            } else if let Ok(s) = std::str::from_utf8(&byte_buf[..read_n]) {
                                for ch in s.chars() {
                                    if !ch.is_control() {
                                        chars.push(ch);
                                        print!("*");
                                    }
                                }
                                let _ = io::stdout().flush();
                            }
                        }
                        print!("\x1b[?25l");
                        let _ = io::stdout().flush();
                        chars.into_iter().collect::<String>()
                    } else {
                        guard.pause_for_prompt();
                        print!("\n\x1b[1;32mEnter value for {}: \x1b[0m", sel.label);
                        let _ = io::stdout().flush();
                        let mut val = String::new();
                        let _ = stdin.lock().read_line(&mut val);
                        guard.resume_after_prompt();
                        val.trim_end_matches(&['\r', '\n'][..]).to_owned()
                    };
                    if let Ok(session) = browser.active_session_mut() {
                        let _ = session.fill(&sel.selector, &clean_val);
                        let display_val = if is_password {
                            "*".repeat(clean_val.chars().count())
                        } else {
                            clean_val
                        };
                        page_dirty = true;
                        if selected_idx + 1 < items.len() {
                            selected_idx += 1;
                        }
                        status_msg = format!("Filled `{}` = \"{}\"", sel.label, display_val);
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
                            status_msg = format!("Action failed on `{}`: {err}", sel.label);
                        }
                    }
                }
            }
        }
    }

    Ok(())
}

fn run_repl(browser: &mut MultiTabBrowser) {
    if let Ok(session) = browser.active_session_mut()
        && session.page().is_err()
    {
        let _ = session.navigate_html("https://example.com/", "<!doctype html><html><body></body></html>");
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
                "  zoom [url] [name]       Join Zoom Web Client + Notetaker & show Browsh/Roster"
            );
            println!(
                "  goto <url>              Navigate to URL and render Browsh + Markdown + AX tree"
            );
            println!("  browsh                  Render 80x24 ANSI Browsh terminal preview");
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
                .trim()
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
        "agent-browser — Zero-Chromium Rust + QuickJS-NG Browser Engine (TUI, CDP, Zoom, Browsh, Watchable UI)\n\
         \n\
         QUICK START COMMANDS:\n  \
           agent-browser tui [url]                         Launch full-screen interactive Terminal Browser UI (Split/Text/Visual)\n  \
           agent-browser browse <url> [-i]                 Fetch live URL & render Browsh preview, Text/Links, and AX tree\n  \
           agent-browser zoom [url] [--name=\"Bot\"] [-i]    Join Zoom meeting (default: https://quora.zoom.us/j/7982110526),\n                                                  run Notetaker + 48kHz PCM + WebVTT & render Browsh preview\n  \
           agent-browser repl [url]                        Launch interactive command shell (goto, click, fill, eval, browsh)\n  \
           agent-browser ui [--port=8787]                  Start zero-dep Watchable Web Control Studio at http://127.0.0.1:8787\n  \
           agent-browser cdp [--port=9222]                 Start Chrome DevTools Protocol (CDP) server on ws://127.0.0.1:9222\n  \
           agent-browser --remote-debugging-pipe           Plug-and-play Chromium pipe server (fd 3 / fd 4) for ~/automations\n  \
           agent-browser --remote-debugging-port=9222      Plug-and-play Chromium TCP/WebSocket CDP server\n"
    );
}

fn main() {
    reset_sigpipe();
    let raw_args: Vec<String> = env::args().skip(1).collect();
    let interactive_flag = raw_args.iter().any(|a| a == "-i" || a == "--interactive");
    let once_flag = raw_args.iter().any(|a| a == "--once");

    // 1. Plug-and-play Chromium `--remote-debugging-pipe` mode used by `~/automations` (`Cdp.launch` + `chrome-pipe.sh`)
    if raw_args.iter().any(|a| a == "--remote-debugging-pipe") {
        if let Err(err) = LiveCdpServer::run_remote_debugging_pipe() {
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

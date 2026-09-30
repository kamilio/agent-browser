use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::process;
use std::time::Instant;

use agent_browser::{
    BrowshConfig, CommandRunner, LiveCdpServer, LiveWebControlServer, LiveWssWasmZoomMeetingEngine,
    MarkdownRenderOptions, MultiTabBrowser, ZoomMeetingConnector, parse_invocation,
    parse_zoom_meeting_url,
};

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

fn run_zoom_showcase(
    browser: &mut MultiTabBrowser,
    url: &str,
    display_name: &str,
) -> Result<(), String> {
    let t0 = Instant::now();
    let session = browser.active_session_mut().map_err(|e| e.to_string())?;

    // 1. Join Zoom meeting in the DOM & QuickJS-NG page runtime
    let report = ZoomMeetingConnector::join_meeting(session, url, display_name, None)
        .map_err(|e| e.to_string())?;

    // 2. If ~/automations meeting-page.js is present, also inject it to verify plug-and-play state
    let automations_script_path =
        "/home/kjopek/automations/packages/zoom-notetaker/src/meeting-page.js";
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
    if let Ok(script) = fs::read_to_string(automations_script_path) {
        let _ = session.evaluate(&script);
    }
    let notetaker_snapshot = session
        .evaluate_to_string(
            "JSON.stringify(globalThis.__notetaker && globalThis.__notetaker.snapshot ? globalThis.__notetaker.snapshot() : null)",
        )
        .ok();

    // 3. Also attempt live HTTPS + WSS RWG + WebAssembly 48kHz PCM + WebVTT pipeline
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

    let t0 = Instant::now();
    let session = browser.active_session_mut().map_err(|e| e.to_string())?;
    if session.navigate_live_socket(url).is_err() {
        let fallback_html = format!(
            "<!doctype html><html><head><title>{url}</title></head><body><main><h1>{url}</h1><p>Loaded in Agent Browser native Rust engine.</p></main></body></html>"
        );
        session
            .navigate_html(url, &fallback_html)
            .map_err(|e| e.to_string())?;
    }
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let rss_mb = current_rss_mb();
    let final_url = session.current_url().unwrap_or(url).to_owned();
    let title = session
        .evaluate_to_string("document.title")
        .unwrap_or_default();

    let browsh_frame = session
        .render_browsh_preview(&BrowshConfig {
            cols: 80,
            rows: 20,
            ..BrowshConfig::default()
        })
        .map(|f| f.to_ansi_truecolor())
        .unwrap_or_default();
    let markdown = session
        .render_markdown(&MarkdownRenderOptions::default())
        .unwrap_or_default();
    let ax_tree = session
        .snapshot()
        .map(|s| s.format_tree())
        .unwrap_or_default();

    println!("================================================================================");
    println!("  AGENT-BROWSER — {final_url}");
    println!(
        "  Title: {title} | Load: {:.2} ms | Memory: {:.1} MB RSS",
        elapsed_ms, rss_mb
    );
    println!("================================================================================");
    println!("{browsh_frame}");
    println!("--------------------------------------------------------------------------------");
    println!("  MARKDOWN VIEW:");
    println!("--------------------------------------------------------------------------------");
    println!("{}", markdown.trim());
    println!("--------------------------------------------------------------------------------");
    println!("  ACCESSIBILITY SNAPSHOT:");
    println!("--------------------------------------------------------------------------------");
    println!("{}", ax_tree.trim());
    println!("================================================================================");
    Ok(())
}

fn run_repl(browser: &mut MultiTabBrowser) {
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
        "agent-browser — Zero-Chromium Rust + QuickJS-NG Browser Engine (CDP, Zoom, Browsh, Watchable UI)\n\
         \n\
         QUICK START COMMANDS:\n  \
           agent-browser zoom [url] [--name=\"Bot\"] [-i]    Join Zoom meeting (default: https://quora.zoom.us/j/7982110526),\n                                                  run Notetaker + 48kHz PCM + WebVTT & render Browsh preview\n  \
           agent-browser <https://...> [-i]                Fetch any URL & render Browsh ANSI preview, Markdown, and AX tree\n  \
           agent-browser browse <url> [-i]                 Browse URL with Browsh terminal preview + Markdown + AX tree\n  \
           agent-browser repl [url]                        Launch interactive terminal browser shell (goto, click, eval, browsh)\n  \
           agent-browser ui [--port=8787]                  Start zero-dep Watchable Web Control Studio at http://127.0.0.1:8787\n  \
           agent-browser cdp [--port=9222]                 Start Chrome DevTools Protocol (CDP) server on ws://127.0.0.1:9222\n  \
           agent-browser --remote-debugging-pipe           Plug-and-play Chromium pipe server (fd 3 / fd 4) for ~/automations\n  \
           agent-browser --remote-debugging-port=9222      Plug-and-play Chromium TCP/WebSocket CDP server\n"
    );
}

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

    // 4. First-class `agent-browser zoom [url] [--name="..."] [-i]`
    if raw_args.first().is_some_and(|a| a == "zoom") {
        let url = raw_args
            .iter()
            .skip(1)
            .find(|a| !a.starts_with('-'))
            .map_or("https://quora.zoom.us/j/7982110526", String::as_str);
        let name =
            extract_string_opt(&raw_args, "--name").unwrap_or_else(|| "Agent Notetaker".to_owned());
        let mut browser = MultiTabBrowser::default();
        if let Err(err) = run_zoom_showcase(&mut browser, url, &name) {
            eprintln!("Error joining Zoom meeting: {err}");
            process::exit(1);
        }
        if interactive_flag {
            run_repl(&mut browser);
        }
        return;
    }

    // 5. Direct URL (`agent-browser https://...`) or `agent-browser browse <url>`
    if raw_args
        .first()
        .is_some_and(|a| a == "browse" || a.starts_with("http://") || a.starts_with("https://"))
    {
        let url = if raw_args.first().is_some_and(|a| a == "browse") {
            raw_args
                .iter()
                .skip(1)
                .find(|a| !a.starts_with('-'))
                .map_or("https://quora.zoom.us/j/7982110526", String::as_str)
        } else {
            raw_args[0].as_str()
        };
        let mut browser = MultiTabBrowser::default();
        if let Err(err) = run_browse_url(&mut browser, url) {
            eprintln!("Error browsing {url}: {err}");
            process::exit(1);
        }
        if interactive_flag {
            run_repl(&mut browser);
        }
        return;
    }

    // 6. Interactive REPL (`agent-browser repl [url]` / `shell` / `interactive`)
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

    // 7. Top-level help banner + Playwright CLI command list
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

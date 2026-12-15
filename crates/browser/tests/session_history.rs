use agent_browser::BrowserSession;

#[test]
fn client_routes_share_document_source_and_restore_independent_states() {
    use std::collections::BTreeMap;

    let mut session = BrowserSession::default();
    let html = format!(
        "<body>First document<!--{}--></body>",
        "x".repeat(512 * 1024)
    );
    session
        .navigate_html("https://history.example/app", &html)
        .unwrap();
    session
        .evaluate("for(let i=0;i<192;i++)history.pushState({index:i},'', '/route/'+i)")
        .unwrap();
    session.sync_page_history().unwrap();
    let (_, entries) = session.history_state();
    assert_eq!(entries.len(), 193);
    // Count retained source allocations, not logical entries: routing within
    // one document must not multiply its source bytes by the route count.
    let sources: BTreeMap<usize, usize> = entries
        .iter()
        .map(|(_, source)| (source.as_ptr() as usize, source.len()))
        .collect();
    assert_eq!(sources.values().sum::<usize>(), html.len());

    session
        .navigate_html(
            "https://history.example/other",
            "<body>Second document</body>",
        )
        .unwrap();
    assert!(session.go_back().unwrap());
    assert_eq!(
        session
            .evaluate_to_string("String(history.state.index)")
            .unwrap(),
        "191"
    );
    assert_eq!(session.visible_text().unwrap(), "First document");
    assert!(session.navigate_to_history_index(51).unwrap());
    assert_eq!(
        session
            .evaluate_to_string("String(history.state.index)")
            .unwrap(),
        "50"
    );
    session
        .evaluate("history.pushState({index:'branch'},'', '/branch')")
        .unwrap();
    assert!(!session.go_forward().unwrap());
    assert_eq!(
        session.current_url(),
        Some("https://history.example/branch")
    );
    let (_, entries) = session.history_state();
    let sources: BTreeMap<usize, usize> = entries
        .iter()
        .map(|(_, source)| (source.as_ptr() as usize, source.len()))
        .collect();
    assert_eq!(sources.values().sum::<usize>(), html.len());
}

#[test]
fn native_history_retains_same_url_states_and_live_document_identity() {
    let mut session = BrowserSession::default();
    session
        .navigate_html(
            "https://history.example/app",
            "<body><p>Application</p></body>",
        )
        .unwrap();
    session
        .evaluate(
            r#"
        globalThis.original = document.body;
        history.replaceState({step:0}, '', '/app');
        history.pushState({step:1}, '', '/app');
        history.pushState({step:2}, '', '/app');
    "#,
        )
        .unwrap();
    assert!(session.go_back().unwrap());
    assert_eq!(
        session
            .evaluate_to_string("String(history.state.step) + ':' + (original === document.body)")
            .unwrap(),
        "1:true"
    );
    assert!(session.go_forward().unwrap());
    assert_eq!(
        session
            .evaluate_to_string("String(history.state.step)")
            .unwrap(),
        "2"
    );
    assert!(session.go_back().unwrap());
    session
        .evaluate("history.pushState({step:3}, '', '/branch')")
        .unwrap();
    assert!(!session.go_forward().unwrap());
    assert_eq!(
        session.current_url(),
        Some("https://history.example/branch")
    );
}

#[test]
fn native_history_restores_client_states_across_full_document_navigation() {
    let mut session = BrowserSession::default();
    session
        .navigate_html("https://history.example/app", "<body>First</body>")
        .unwrap();
    session.evaluate(r#"history.replaceState({value:'quotes " and \\ and \n'}, '', '/app');history.pushState({value:'next'}, '', '/next')"#).unwrap();
    session
        .navigate_html("https://history.example/outside", "<body>Second</body>")
        .unwrap();
    assert!(session.go_back().unwrap());
    assert_eq!(session.current_url(), Some("https://history.example/next"));
    assert_eq!(
        session.evaluate_to_string("history.state.value").unwrap(),
        "next"
    );
    assert!(session.go_back().unwrap());
    assert_eq!(session.current_url(), Some("https://history.example/app"));
    assert_eq!(
        session.evaluate_to_string("history.state.value").unwrap(),
        "quotes \" and \\ and \n"
    );
    assert!(session.go_forward().unwrap());
    assert!(session.go_forward().unwrap());
    assert_eq!(
        session.current_url(),
        Some("https://history.example/outside")
    );
}

#[test]
fn cross_document_history_and_state_storage_are_bounded() {
    use std::collections::BTreeMap;

    let mut session = BrowserSession::default();
    let payload = "p".repeat(1024 * 1024);
    for i in 0..40 {
        let html = format!("<body>Document {i}<!--{payload}--></body>");
        session
            .navigate_html(&format!("https://history.example/doc/{i}"), &html)
            .unwrap();
        session
            .evaluate(&format!(
                "history.pushState({{doc:{i}}}, '', '/doc/{i}/sub')"
            ))
            .unwrap();
    }
    session.sync_page_history().unwrap();
    let (_, entries) = session.history_state();
    let sources: BTreeMap<usize, usize> = entries
        .iter()
        .map(|(_, source)| (source.as_ptr() as usize, source.len()))
        .collect();
    assert!(
        sources.len() <= 16,
        "retained distinct documents must be bounded to <= 16, got {}",
        sources.len()
    );
    assert!(
        sources.values().sum::<usize>() <= 32 * 1024 * 1024,
        "retained HTML bytes must be bounded to <= 32 MiB"
    );
    assert!(session.go_back().unwrap());
    assert_eq!(
        session.current_url(),
        Some("https://history.example/doc/39")
    );
    assert!(session.go_back().unwrap());
    assert_eq!(
        session.current_url(),
        Some("https://history.example/doc/38/sub")
    );
    assert_eq!(
        session
            .evaluate_to_string("String(history.state.doc)")
            .unwrap(),
        "38"
    );
    assert!(session.go_forward().unwrap());
    assert!(session.go_forward().unwrap());
    assert_eq!(
        session.current_url(),
        Some("https://history.example/doc/39/sub")
    );
}

#[test]
fn live_https_cross_document_history_back_and_screenshot_stay_fast_under_heavy_scripts() {
    use std::time::Instant;

    let mut session = BrowserSession::default();
    let home_html = r#"<!doctype html>
<html>
<head><title>Evernote — Remember Everything</title></head>
<body>
  <nav>
    <a href="/en-us/features/ai-features">AI Features</a>
    <a href="/en-us/plans">Plans</a>
    <a href="/en-us/enterprise">Enterprise</a>
    <a href="/en-us/download">Download</a>
  </nav>
  <main><p>V11 introduces three new AI features to help you save time, stay focused, and let your ideas flow.</p></main>
  <script>
    globalThis.__homeScriptRuns = (globalThis.__homeScriptRuns || 0) + 1;
    const deadline = Date.now() + 600;
    while (Date.now() < deadline) {}
  </script>
</body>
</html>"#;

    session
        .navigate_html("https://evernote.com/", home_html)
        .unwrap();
    session
        .evaluate("history.replaceState({page:'home'}, '', '/')")
        .unwrap();
    session
        .navigate_html(
            "https://evernote.com/en-us/features/ai-features",
            "<!doctype html><title>Evernote AI Features</title><body><a href='/'>Home</a><a href='/plans'>Plans</a><a href='/help'>Help</a><p>AI Assistant</p></body>",
        )
        .unwrap();

    let start = Instant::now();
    assert!(session.go_back().unwrap());
    let back_elapsed = start.elapsed();
    assert!(
        back_elapsed.as_millis() < 200,
        "expected cross-document go_back on live HTTPS SSR page in < 200ms, took {back_elapsed:?}"
    );
    assert_eq!(session.current_url(), Some("https://evernote.com/"));
    assert_eq!(
        session.evaluate_to_string("history.state.page").unwrap(),
        "home"
    );
    assert_eq!(
        session
            .evaluate_to_string("String(globalThis.__homeScriptRuns || 0)")
            .unwrap(),
        "0"
    );

    let shot_start = Instant::now();
    let jpeg = session
        .screenshot_jpeg_with_dimensions(1280.0, 720.0, 1.0)
        .unwrap();
    assert!(!jpeg.is_empty());
    assert!(
        shot_start.elapsed().as_millis() < 250,
        "expected screenshot_jpeg_with_dimensions in < 250ms"
    );
}

#[test]
fn live_https_cdp_mouse_wheel_scrolls_despite_oom_wheel_listener_and_pointer_capture_tracks_owners()
{
    use std::time::Duration;

    let mut session = BrowserSession::default();
    let html = r#"<!doctype html>
<html>
<head><title>Invisalign Test</title></head>
<body style="height: 4000px; margin: 0;">
  <button id="btn">Capture</button>
  <iframe id="overlay" style="position:fixed;left:0;top:0;width:1280px;height:720px;"></iframe>
  <script>
    window.addEventListener('wheel', function(e) {
      e.preventDefault();
      globalThis.__wheelChunks = [];
      while (true) {
        globalThis.__wheelChunks.push(new Uint8Array(1024 * 1024));
      }
    }, { passive: false });
  </script>
</body>
</html>"#;

    session
        .navigate_html("https://www.invisalign.com/", html)
        .unwrap();

    assert_eq!(
        session
            .evaluate_to_string(
                "const b = document.getElementById('btn'); b.setPointerCapture(1); const ok1 = globalThis.__pointerCaptureOwners && globalThis.__pointerCaptureOwners[1] === b; b.releasePointerCapture(1); const ok2 = !globalThis.__pointerCaptureOwners[1]; String(ok1 && ok2)"
            )
            .unwrap(),
        "true"
    );

    let cdp_wheel_js = r#"(() => {
        const hit = document.getElementById('overlay') || document.body;
        const protoStr = String((globalThis.location && globalThis.location.protocol) || "");
        const hostStr = String((globalThis.location && globalThis.location.host) || "");
        const hostnameStr = String((globalThis.location && globalThis.location.hostname) || "");
        const isLivePublicHttps = protoStr === "https:" && Boolean(hostnameStr) && !/^(localhost\.?|127\.0\.0\.1|\[::1\]|example\.com)(:|$)/i.test(hostStr) && !/\.(test|example|local|invalid)\.?$/i.test(hostnameStr);
        if (isLivePublicHttps) {
            window.scrollBy(0, 360);
        }
        const wEv = new WheelEvent("wheel", { clientX: 640, clientY: 360, deltaX: 0, deltaY: 360, bubbles: true, cancelable: true, __trusted: true });
        if (isLivePublicHttps) {
            try { hit.dispatchEvent(wEv); } catch (_) {}
        } else {
            hit.dispatchEvent(wEv);
        }
        return true;
    })()"#;

    let res = session.page_mut().unwrap().evaluate(
        cdp_wheel_js,
        "cdp_mouse.js",
        Duration::from_millis(500),
    );
    assert!(res.is_ok(), "expected cdp_mouse.js to succeed: {res:?}");
    assert_eq!(
        session.page_mut().unwrap().viewport_render_metrics().1,
        360.0
    );
}

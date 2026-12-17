use agent_browser::BrowserSession;

#[test]
fn live_navigation_keeps_initialization_scripts_within_the_session_budget() {
    for delays in [vec![900], vec![650, 650, 650]] {
        let mut transport = agent_browser_net::InMemoryTransport::new();
        let url = "https://login.vendor.invalid/start";
        let mut html = String::from("<!doctype html><body><script>globalThis.steps=0</script>");
        for delay in &delays {
            html.push_str(&format!("<script>{{const end=Date.now()+{delay};while(Date.now()<end){{}};steps++}}</script>"));
        }
        html.push_str("<script>document.body.innerHTML='<input name=identifier>'</script>");
        transport.register(url, 200, vec![], html.into_bytes());
        let mut browser = BrowserSession::default();
        browser.navigate_via_http(&mut transport, url).unwrap();
        assert_eq!(
            browser.evaluate_to_string("steps").unwrap(),
            delays.len().to_string()
        );
        assert_eq!(
            browser
                .evaluate_to_string("!!document.querySelector('input[name=identifier]')")
                .unwrap(),
            "true"
        );
    }
}

#[test]
fn live_navigation_and_timer_polls_finish_form_initialization_within_the_session_deadline() {
    for delay in [1, 100, 350] {
        let mut transport = agent_browser_net::InMemoryTransport::new();
        let url = "https://login.vendor.invalid/start";
        transport.register(url, 200, vec![], format!(r#"<!doctype html><body><script>
            setTimeout(() => {{
                const end = Date.now() + 450;
                while (Date.now() < end) {{}}
                document.body.innerHTML = '<form><input name="identifier"><input name="password" type="password"></form>';
            }}, {delay});
        </script>"#).into_bytes());
        let mut browser = BrowserSession::default();
        browser.navigate_via_http(&mut transport, url).unwrap();
        browser.advance_timers(500).unwrap();
        assert_eq!(
            browser.evaluate_to_string("!!document.querySelector('input[name=identifier]') && !!document.querySelector('input[type=password]')").unwrap(),
            "true",
            "form initialization at {delay} ms was interrupted"
        );
    }
}

#[test]
fn public_https_login_redirects_do_not_require_a_click() {
    for (script, method, target, replace) in [
        (
            "location.assign('/callback')",
            "GET",
            "https://login.vendor.com/callback",
            false,
        ),
        (
            "location.replace('/callback')",
            "GET",
            "https://login.vendor.com/callback",
            true,
        ),
        (
            "location.href='https://service.vendor.com/home'",
            "GET",
            "https://service.vendor.com/home",
            false,
        ),
        (
            "location.reload()",
            "RELOAD",
            "https://login.vendor.com/start",
            false,
        ),
    ] {
        let mut browser = BrowserSession::default();
        browser
            .navigate_html("https://login.vendor.com/start", "<p>Login</p>")
            .unwrap();
        browser.evaluate(script).unwrap();
        let state = browser.evaluate_to_string(
            "JSON.stringify([__pendingPageNavigation.method,__pendingPageNavigation.url,!!__pendingPageNavigation.replace])"
        ).unwrap();
        assert_eq!(state, format!(r#"["{method}","{target}",{replace}]"#));
        assert_eq!(
            browser.current_url(),
            Some("https://login.vendor.com/start"),
            "transport owner follows queued navigation"
        );
    }
}

#[test]
fn optional_cross_origin_chooser_has_a_window_without_exposing_its_document() {
    let mut browser = BrowserSession::default();
    browser
        .navigate_html(
            "https://login.vendor.com/start",
            "<iframe src='https://chooser.vendor.com/'></iframe>",
        )
        .unwrap();
    browser.evaluate(r#"
        const frame = document.querySelector('iframe'), win = frame.contentWindow;
        if (!win || win !== frame.contentWindow || win.self !== win || frame.contentDocument !== null)
            throw Error('wrong frame identity');
        for (const key of ['document','localStorage','navigator','location']) {
            try { win[key]; throw Error('exposed foreign '+key); }
            catch (e) { if (e.name !== 'SecurityError') throw e; }
        }
        let acknowledged = false;
        window.addEventListener('message', () => acknowledged = true);
        win.postMessage({messageType:'login',login:'fixture@example.com'}, 'https://chooser.vendor.com');
        try { win.postMessage(()=>{}, '*'); throw Error('function cloned'); }
        catch(e) { if(e.name !== 'DataCloneError') throw e; }
        try { win.postMessage({}, 'not a URL'); throw Error('bad origin accepted'); }
        catch(e) { if(e.name !== 'SyntaxError') throw e; }
        setTimeout(()=>{window.chooserFallback=true},1000);
        window.chooserAcknowledged = () => acknowledged;
        const detached = document.createElement('iframe');
        if (detached.contentWindow !== null) throw Error('detached context');
    "#).unwrap();
    browser.advance_timers(1000).unwrap();
    assert_eq!(
        browser
            .evaluate_to_string("chooserFallback && !chooserAcknowledged()")
            .unwrap(),
        "true"
    );
}

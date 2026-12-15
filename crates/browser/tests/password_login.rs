use agent_browser::BrowserSession;

#[test]
fn password_fill_preserves_form_state_and_sends_only_successful_controls() {
    let mut browser = BrowserSession::default();
    browser.navigate_html("https://login.example/", r#"
        <input form="login" name="before" value="first">
        <form id="login" method="post" action="/signin">
          <input id="username" name="username">
          <input id="password" type="password" name="password" autocomplete="current-password">
          <input id="unnamed" type="password" value="must-not-submit">
          <input name="wrong-form" form="other" value="must-not-submit">
          <input name="invalid-form" form="missing" value="must-not-submit">
          <input name="disabled" disabled value="must-not-submit">
          <input id="readonly" name="fixed" readonly value="fixed">
          <button id="submit" disabled type="submit" name="action" value="login">Sign in</button>
        </form>
        <form id="other"></form>
        <input form="login" name="after" value="last">
        <script>globalThis.events=[];document.getElementById('password').addEventListener('input',e=>events.push([e.type,e.target.value]));document.getElementById('password').addEventListener('change',e=>events.push([e.type,e.target.value]));</script>
    "#).unwrap();
    browser.fill("#username", "alice+qa@example.com").unwrap();
    browser.fill("#password", "p&+ =é🔑").unwrap();
    assert_eq!(
        browser
            .evaluate_to_string("document.getElementById('submit').disabled")
            .unwrap(),
        "true",
        "filling must not bypass page validation"
    );
    assert!(browser.fill("#readonly", "changed").is_err());
    assert_eq!(
        browser
            .evaluate_to_string("JSON.stringify(events)")
            .unwrap(),
        "[[\"input\",\"p&+ =é🔑\"],[\"change\",\"p&+ =é🔑\"]]"
    );
    let submission = browser.submit_form("#login").unwrap();
    assert_eq!(submission.method, "POST");
    assert_eq!(
        submission.to_urlencoded(),
        "before=first&username=alice%2Bqa%40example.com&password=p%26%2B+%3D%C3%A9%F0%9F%94%91&fixed=fixed&after=last"
    );
    assert!(
        !browser
            .snapshot()
            .unwrap()
            .format_tree()
            .contains("p&+ =é🔑")
    );
    assert!(!browser.visible_text().unwrap().contains("p&+ =é🔑"));
}

#[test]
fn activation_respects_disabled_required_and_hidden_password_steps() {
    let mut browser = BrowserSession::default();
    browser.navigate_html("https://login.example/", r#"
      <form><input id='username' required><div id='step' hidden style='display:none'><input type='password'></div>
      <button id='disabled' disabled>Sign in</button><button id='next'>Continue</button></form>
      <script>globalThis.submits=0;document.querySelector('form').addEventListener('submit',e=>{submits++;e.preventDefault()})</script>
    "#).unwrap();
    assert!(browser.activate_control("#disabled").is_err());
    browser.activate_control("#next").unwrap();
    assert_eq!(browser.evaluate_to_string("submits").unwrap(), "0");
    browser.fill("#username", "alice").unwrap();
    browser
        .evaluate("document.cookie = 'flow=latest; Secure; Path=/'")
        .unwrap();
    browser.activate_control("#next").unwrap();
    assert_eq!(browser.evaluate_to_string("submits").unwrap(), "1");
    assert!(
        browser
            .evaluate_to_string("document.cookie")
            .unwrap()
            .contains("flow=latest")
    );
    assert_eq!(browser.evaluate_to_string("document.getElementById('disabled').disabled && document.getElementById('step').hidden && getComputedStyle(document.getElementById('step')).display === 'none'").unwrap(), "true");
}

#[test]
fn clicking_and_enter_keep_the_queued_password_post_for_the_transport_owner() {
    use agent_browser_net::{HttpTransport, NetError, ParsedUrl, RawHttpExchange};
    struct Login;
    impl HttpTransport for Login {
        fn send(
            &mut self,
            method: &str,
            url: &ParsedUrl,
            headers: &[(String, String)],
            body: Option<&[u8]>,
        ) -> Result<RawHttpExchange, NetError> {
            assert_eq!(method, "POST");
            assert_eq!(url.href(), "https://login.example.test/signin");
            assert_eq!(body.unwrap(), b"username=alice&password=p%26%2B+%3D");
            assert!(headers.contains(&("Origin".into(), "https://login.example.test".into())));
            Ok(RawHttpExchange {status:200, headers:vec![("Set-Cookie".into(),"session=fixture; Secure; HttpOnly; Path=/".into())], body:b"<main id='done'></main><script>document.getElementById('done').textContent='Signed in'</script>".to_vec()})
        }
    }
    for enter in [false, true] {
        let mut browser = BrowserSession::default();
        browser.navigate_html("https://login.example.test/", "<form id='login' method='post' action='/signin'><input name='username' value='alice'><input id='password' type='password' name='password'><button id='submit'>Sign in</button></form>").unwrap();
        browser.fill("#password", "p&+ =").unwrap();
        if enter {
            browser.press_key(Some("#password"), "Enter").unwrap();
        } else {
            browser.click("#submit").unwrap();
        }
        assert!(browser.follow_pending_navigation(&mut Login).unwrap());
        assert_eq!(
            browser.current_url(),
            Some("https://login.example.test/signin")
        );
        assert!(browser.visible_text().unwrap().contains("Signed in"));
        assert!(!browser.follow_pending_navigation(&mut Login).unwrap());
    }
}

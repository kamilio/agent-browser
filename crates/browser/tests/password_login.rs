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

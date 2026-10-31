use agent_browser::BrowserSession;
use agent_browser_net::InMemoryTransport;

#[test]
fn http_charset_applies_before_scripts_and_survives_history() {
    let url = "http://encoding.test/legacy";
    let mut transport = InMemoryTransport::new();
    let mut body = b"<meta charset=utf-8><body><p>".to_vec();
    body.extend_from_slice(b"\xe6</p><script>globalThis.seen = document.characterSet + ':' + document.querySelector('p').textContent</script>");
    transport.register(
        url,
        200,
        vec![(
            "Content-Type".into(),
            "text/html; charset=\"cp1251\"".into(),
        )],
        body,
    );
    let mut browser = BrowserSession::default();
    browser.navigate_via_http(&mut transport, url).unwrap();
    assert_eq!(
        browser.evaluate_to_string("seen").unwrap(),
        "windows-1251:ж"
    );
    browser
        .navigate_html("http://encoding.test/next", "<body>next")
        .unwrap();
    assert!(browser.go_back().unwrap());
    assert_eq!(
        browser
            .evaluate_to_string(
                "document.characterSet + ':' + document.querySelector('p').textContent"
            )
            .unwrap(),
        "windows-1251:ж"
    );
}

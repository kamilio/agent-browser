use agent_browser::BrowserSession;
use agent_browser_net::InMemoryTransport;

#[test]
fn saml_form_post_executes_destination_scripts_and_retains_cookies() {
    let mut transport = InMemoryTransport::new();
    transport.register("https://zoom.example.test/signin", 200, vec![], br#"
        <form id="saml" method="post" action="https://okta.example.test/sso"><input type="hidden" name="SAMLRequest" value="fixture"></form>
        <script>document.getElementById('saml').submit()</script>
    "#.to_vec());
    transport.register("https://okta.example.test/sso", 200, vec![("Set-Cookie".into(), "login_flow=started; Secure; Path=/".into())], br#"
        <main id="widget"></main><script>
        document.getElementById('widget').innerHTML='<input name="username"><input name="password" type="password">';
        globalThis.widgetCookie=document.cookie;
        document.cookie='widget_started=yes; Secure; Path=/';
        </script>
    "#.to_vec());
    let mut browser = BrowserSession::default();
    browser
        .navigate_via_http(&mut transport, "https://zoom.example.test/signin")
        .unwrap();
    let posted = transport
        .recorded_requests
        .iter()
        .find(|(method, _, _)| method == "POST")
        .unwrap();
    assert!(
        posted
            .2
            .contains(&("Origin".into(), "https://zoom.example.test".into()))
    );
    assert_eq!(browser.current_url(), Some("https://okta.example.test/sso"));
    assert_eq!(
        browser
            .evaluate_to_string("document.querySelectorAll('#widget input').length")
            .unwrap(),
        "2"
    );
    assert!(
        browser
            .evaluate_to_string("widgetCookie")
            .unwrap()
            .contains("login_flow=started")
    );
    assert!(
        browser
            .evaluate_to_string("document.cookie")
            .unwrap()
            .contains("widget_started=yes")
    );
}

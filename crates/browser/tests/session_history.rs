use agent_browser::BrowserSession;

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

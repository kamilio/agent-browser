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

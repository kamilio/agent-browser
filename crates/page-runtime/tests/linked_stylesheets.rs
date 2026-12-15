use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;
fn limits() -> Limits {
    Limits {
        memory_bytes: 32 << 20,
        stack_bytes: 1 << 20,
        source_bytes: 2 << 20,
    }
}
#[test]
fn linked_css_cascades_in_document_order_before_scripts_and_tracks_disable() {
    let mut page = PageRuntime::load_html_with_setup(
        limits(),
        r#"
      <link id="sheet" rel="stylesheet" href="/login.css">
      <style>#field {color:blue}</style>
      <div id="field">Sign in</div><div id="fallback">Cookies disabled</div>
      <script>globalThis.seen=getComputedStyle(document.getElementById('fallback')).display</script>
    "#,
        "https://login.example/",
        None,
        Duration::from_secs(2),
        |page| {
            page.register_virtual_response_with_headers(
                "/login.css",
                200,
                vec![("content-type".into(), "text/css".into())],
                b"#field{color:red;width:300px}#fallback{display:none}",
            )
        },
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("seen", "result.js", Duration::from_secs(2))
            .unwrap(),
        "none"
    );
    assert_eq!(
        page.evaluate_to_string(
            "getComputedStyle(document.getElementById('field')).color",
            "result.js",
            Duration::from_secs(2)
        )
        .unwrap(),
        "rgb(0, 0, 255)"
    );
    assert!(
        !page
            .extract_visible_text()
            .unwrap()
            .contains("Cookies disabled")
    );
    page.evaluate(
        "document.getElementById('sheet').setAttribute('disabled','')",
        "disable.js",
        Duration::from_secs(2),
    )
    .unwrap();
    assert!(
        page.extract_visible_text()
            .unwrap()
            .contains("Cookies disabled")
    );
    page.evaluate("document.getElementById('sheet').removeAttribute('disabled');document.getElementById('sheet').href='/changed.css'","change.js",Duration::from_secs(2)).unwrap();
    assert!(
        page.extract_visible_text()
            .unwrap()
            .contains("Cookies disabled"),
        "stale CSS must not survive href change"
    );
}
#[test]
fn csp_mime_and_integrity_failures_do_not_apply_css() {
    for (policy, mime, integrity) in [
        ("style-src 'none'", "text/css", ""),
        ("style-src 'self'", "text/html", ""),
        ("style-src 'self'", "text/css", "sha384-invalid"),
    ] {
        let html = format!(
            "<link rel='stylesheet' href='/bad.css' integrity='{integrity}'><div id='field'>visible</div>"
        );
        let mut page = PageRuntime::load_html_with_setup(
            limits(),
            &html,
            "https://login.example/",
            None,
            Duration::from_secs(2),
            |page| {
                page.set_csp_header(policy)?;
                page.register_virtual_response_with_headers(
                    "/bad.css",
                    200,
                    vec![("content-type".into(), mime.into())],
                    b"#field{display:none}",
                )
            },
        )
        .unwrap();
        assert_eq!(
            page.evaluate_to_string(
                "getComputedStyle(document.getElementById('field')).display",
                "result.js",
                Duration::from_secs(2)
            )
            .unwrap(),
            "block"
        );
    }
}

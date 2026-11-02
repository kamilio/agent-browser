use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

// Public-domain WPT font (fonts/Ahem.ttf, upstream b05966edb580).
const FONT: &[u8] = include_bytes!("fixtures/Ahem.ttf");
const LIMITS: Limits = Limits {
    memory_bytes: 32 << 20,
    stack_bytes: 1 << 20,
    source_bytes: 2 << 20,
};
const TIMEOUT: Duration = Duration::from_secs(3);

#[test]
fn stylesheet_font_changes_layout_before_load_without_reading_the_font_api() {
    let mut page = PageRuntime::load_html_with_setup(
        LIMITS,
        r#"<link rel="stylesheet" href="/assets/fonts.css"><span id="probe">AAAA</span>
           <script>onload = () => globalThis.atLoad = probe.offsetWidth</script>"#,
        "https://doc.test/page",
        None,
        TIMEOUT,
        |page| {
            page.register_virtual_response_with_headers(
                "/assets/fonts.css",
                200,
                vec![("Content-Type".into(), "text/css".into())],
                br#"@font-face {font-family:example; src:url(bad.otf),url(good.ttf)}
                #probe {font:20px/1 example}"#,
            )?;
            page.register_virtual_response_with_headers(
                "/assets/bad.otf",
                200,
                vec![],
                b"invalid font",
            )?;
            page.register_virtual_response_with_headers("/assets/good.ttf", 200, vec![], FONT)
        },
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(20), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string(
            "[atLoad, probe.offsetWidth, [...document.fonts][0].status].join(',')",
            "font.js",
            TIMEOUT
        )
        .unwrap(),
        "80,80,loaded"
    );
}

#[test]
fn cross_origin_fonts_require_cors_and_redirects_must_satisfy_font_src() {
    let mut page = PageRuntime::load_html_with_setup(
        LIMITS,
        "<body>",
        "https://doc.test/",
        None,
        TIMEOUT,
        |page| {
            page.set_csp_header("font-src 'self' https://cdn.test; connect-src 'none'")?;
            page.register_virtual_response_with_headers(
                "https://cdn.test/allowed",
                200,
                vec![(
                    "Access-Control-Allow-Origin".into(),
                    "https://doc.test".into(),
                )],
                FONT,
            )?;
            page.register_virtual_response_with_headers(
                "https://cdn.test/no-cors",
                200,
                vec![],
                FONT,
            )?;
            page.register_virtual_response_with_headers(
                "/redirect",
                302,
                vec![("Location".into(), "https://other.test/blocked".into())],
                b"",
            )?;
            page.register_virtual_response_with_headers(
                "https://other.test/blocked",
                200,
                vec![("Access-Control-Allow-Origin".into(), "*".into())],
                FONT,
            )
        },
    )
    .unwrap();
    page.evaluate(
        r#"
        const urls = ['https://cdn.test/allowed','https://cdn.test/no-cors','/redirect'];
        const requests = urls.map(url => {
            const f = new FontFace('sample', 'url("'+url+'")');
            if (f.load() !== f.loaded || f.status !== 'loading') throw Error('unstable load');
            return f.loaded.then(() => f.status, e => f.status + ':' + e.name);
        });
        Promise.all(requests).then(r => globalThis.result = r.join(','));
    "#,
        "font.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(40), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("result", "font.js", TIMEOUT)
            .unwrap(),
        "loaded,error:NetworkError,error:NetworkError"
    );
}

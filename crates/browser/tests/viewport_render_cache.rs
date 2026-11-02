use agent_browser::BrowserSession;

#[test]
fn repeated_rendering_tracks_dom_and_viewport_without_accumulating_transforms() {
    let mut browser = BrowserSession::default();
    browser
        .navigate_html(
            "https://render.example/",
            "<style>body{margin:0;background:white}#marker{width:100px;height:100px;background:red}@media(max-width:300px){#marker{background:blue}}</style><body><div id='marker'></div><div style='height:2000px'></div></body>",
        )
        .unwrap();
    browser
        .evaluate(
            "__setViewportSize(400,300); globalThis.innerWidth=400; globalThis.innerHeight=300",
        )
        .unwrap();
    let original_geometry = browser
        .evaluate_to_string(
            "JSON.stringify(document.getElementById('marker').getBoundingClientRect())",
        )
        .unwrap();
    let first = browser
        .screenshot_png_with_dimensions(400.0, 300.0, 1.0)
        .unwrap();
    let narrow = browser
        .screenshot_png_with_dimensions(200.0, 300.0, 1.0)
        .unwrap();
    assert_ne!(first, narrow);
    let scaled = browser
        .screenshot_jpeg_with_dimensions(400.0, 300.0, 2.0)
        .unwrap();
    let mut decoder = jpeg_decoder::Decoder::new(scaled.as_slice());
    let pixels = decoder.decode().unwrap();
    let info = decoder.info().unwrap();
    assert_eq!((info.width, info.height), (800, 600));
    let offset = (20 * 800 + 20) * 3;
    assert!(pixels[offset] > 245 && pixels[offset + 1] < 10 && pixels[offset + 2] < 10);
    let narrow_jpeg = browser
        .screenshot_jpeg_with_dimensions(200.0, 300.0, 1.0)
        .unwrap();
    let pixels = jpeg_decoder::Decoder::new(narrow_jpeg.as_slice())
        .decode()
        .unwrap();
    let offset = (20 * 200 + 20) * 3;
    assert!(pixels[offset] < 10 && pixels[offset + 1] < 10 && pixels[offset + 2] > 245);
    assert_eq!(
        first,
        browser
            .screenshot_png_with_dimensions(400.0, 300.0, 1.0)
            .unwrap()
    );
    assert_eq!(
        original_geometry,
        browser
            .evaluate_to_string(
                "JSON.stringify(document.getElementById('marker').getBoundingClientRect())"
            )
            .unwrap()
    );
    browser.evaluate("window.scrollTo(0,100)").unwrap();
    let scrolled = browser
        .screenshot_png_with_dimensions(400.0, 300.0, 1.0)
        .unwrap();
    assert_ne!(first, scrolled);
    assert_eq!(
        scrolled,
        browser
            .screenshot_png_with_dimensions(400.0, 300.0, 1.0)
            .unwrap()
    );
    browser.evaluate("window.scrollTo(0,0)").unwrap();
    assert_eq!(
        first,
        browser
            .screenshot_png_with_dimensions(400.0, 300.0, 1.0)
            .unwrap()
    );
    browser
        .evaluate("document.getElementById('marker').style.background='green'")
        .unwrap();
    assert_ne!(
        first,
        browser
            .screenshot_png_with_dimensions(400.0, 300.0, 1.0)
            .unwrap()
    );
}

#[test]
fn playwright_resize_updates_layout_and_retained_media_queries() {
    let page = agent_browser::PlaywrightBrowser::launch().new_page();
    page.set_content(
        "<style>@media(max-width:450px){#wide{display:none}}</style><div id=wide></div>",
    )
    .unwrap();
    page.evaluate("globalThis.narrow = matchMedia('(max-width:450px)')")
        .unwrap();
    page.set_viewport_size(400, 300).unwrap();
    assert_eq!(page.viewport_size().unwrap(), (400, 300));
    assert_eq!(
        page.evaluate("narrow.matches && getComputedStyle(wide).display === 'none'")
            .unwrap(),
        "true"
    );
    page.set_viewport_size(800, 600).unwrap();
    assert_eq!(
        page.evaluate("!narrow.matches && getComputedStyle(wide).display !== 'none'")
            .unwrap(),
        "true"
    );
}

#[test]
fn coordinate_input_reaches_controls_inside_closed_shadow_roots() {
    let page = agent_browser::PlaywrightBrowser::launch().new_page();
    page.set_content("<div id='host'></div>").unwrap();
    page.evaluate(
        r#"
        const root = host.attachShadow({mode:'closed'});
        const button = document.createElement('button');
        button.style.cssText = 'position:fixed;left:10px;top:10px;width:100px;height:40px';
        root.appendChild(button);
        let clicks = 0;
        button.onclick = () => clicks++;
        if (document.elementFromPoint(30,30) !== host || root.elementFromPoint(30,30) !== button)
            throw Error('shadow hit was not scoped');
    "#,
    )
    .unwrap();
    page.mouse().click(30., 30.).unwrap();
    page.mouse().click(-1., -1.).unwrap();
    assert_eq!(page.evaluate("clicks").unwrap(), "1");
}

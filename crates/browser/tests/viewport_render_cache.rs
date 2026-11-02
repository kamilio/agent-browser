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

#[test]
fn inline_edits_keep_descendant_styles_and_intervening_stylesheet_changes() {
    let page = agent_browser::PlaywrightBrowser::launch().new_page();
    page.set_content("<style id=sheet>#marker{height:10px}</style><section id=outer><div id=marker></div></section>").unwrap();
    assert_eq!(
        page.evaluate(
            r#"
            const marker = document.getElementById('marker'), outer = marker.parentNode;
            const values = [marker.offsetHeight];
            outer.style.fontSize = '27px';
            values.push(getComputedStyle(marker).fontSize);
            outer.style.width = '120px';
            document.getElementById('sheet').textContent = '#marker{height:42px}';
            outer.style.width = '150px';
            values.push(marker.offsetHeight, marker.offsetWidth);
            values.join(',')
        "#
        )
        .unwrap(),
        "10,27px,42,150"
    );
}

#[test]
fn inline_edit_updates_relational_selectors_outside_edited_subtree() {
    let page = agent_browser::PlaywrightBrowser::launch().new_page();
    page.set_content("<style>aside{height:3px}section:has([style]) + aside{height:24px}</style><section><b></b></section><aside></aside>").unwrap();
    assert_eq!(
        page.evaluate(
            r#"
            const aside = document.querySelector('aside'), before = aside.offsetHeight;
            document.querySelector('b').style.color = 'red';
            [before, aside.offsetHeight].join(',')
        "#
        )
        .unwrap(),
        "3,24"
    );
}

#[test]
fn inline_edit_recomputes_percentage_spacing_in_resized_sibling() {
    let page = agent_browser::PlaywrightBrowser::launch().new_page();
    page.set_content("<style>main{display:flex;width:400px}aside{width:200px}section{flex:1}b{display:block;padding-left:10%;margin-left:5%}</style><main><aside></aside><section><b></b></section></main>").unwrap();
    assert_eq!(
        page.evaluate(r#"
            const b = document.querySelector('b');
            const spacing = () => [getComputedStyle(b).paddingLeft, getComputedStyle(b).marginLeft].join(',');
            const before = spacing();
            document.querySelector('aside').style.width = '100px';
            [before,spacing()].join(',')
        "#).unwrap(),
        "20px,10px,30px,15px"
    );
}

#[test]
fn repeated_grid_templates_use_their_own_width_gap_and_font() {
    let page = agent_browser::PlaywrightBrowser::launch().new_page();
    page.set_content("<style>main{display:grid;grid-template-columns:2em 1fr;width:100px;gap:4px;font-size:10px}#other{width:160px;font-size:15px;gap:10px}</style><main><b></b><b></b></main><main id=other><b></b><b></b></main>").unwrap();
    assert_eq!(
        page.evaluate(r#"
            const widths = () => Array.from(document.querySelectorAll('b'), el => el.offsetWidth).join(',');
            const initial = widths();
            document.querySelector('main').style.fontSize = '12px';
            [initial,widths()].join(';')
        "#).unwrap(),
        "20,76,30,120;24,72,30,120"
    );
}

#[test]
fn inline_custom_property_changes_cross_only_inheriting_subtrees() {
    let page = agent_browser::PlaywrightBrowser::launch().new_page();
    page.set_content("<style>b{display:block;width:var(--size)}</style><main style='--size:10px'><section><b></b></section><aside style='--size:20px'><section><b></b></section></aside></main>").unwrap();
    assert_eq!(
        page.evaluate(r#"
            const widths = () => Array.from(document.querySelectorAll('b'), el => el.offsetWidth).join(',');
            const initial = widths();
            document.querySelector('main').style.setProperty('--size','30px');
            [initial,widths()].join(';')
        "#).unwrap(),
        "10,20;30,20"
    );
}

#[test]
fn body_offset_origin_tracks_the_containing_block() {
    let page = agent_browser::PlaywrightBrowser::launch().new_page();
    page.set_content("<!doctype html><body style='margin:8px 11px;border:2px solid;padding:3px'><div id=target></div></body>").unwrap();
    assert_eq!(
        page.evaluate(r#"
            const target = document.getElementById('target');
            const offsets = () => [target.offsetParent === document.body, target.offsetLeft, target.offsetTop].join(',');
            const initial = offsets();
            document.body.style.position = 'relative';
            const relative = offsets();
            document.body.style.position = 'static';
            document.body.style.transform = 'translateX(20px)';
            [initial, relative, offsets()].join(';')
        "#).unwrap(),
        "true,16,13;true,3,3;true,3,3"
    );
}

#[test]
fn stretched_canvas_reflows_its_sibling_without_resizing_its_bitmap() {
    let page = agent_browser::PlaywrightBrowser::launch().new_page();
    page.set_content("<style>main{display:flex;height:64px}article{border:2px solid;padding:6px}canvas{display:block;height:50%;border:1px solid;padding:2px}</style><main><article><canvas width=20 height=10></canvas><div></div></article></main>").unwrap();
    assert_eq!(
        page.evaluate(r#"
            const [main, item, tile, next] = ['main','article','canvas','div'].map(s => document.querySelector(s));
            const sizes = () => [item.offsetWidth, tile.offsetWidth, tile.offsetHeight,
                next.offsetTop - tile.offsetTop, getComputedStyle(tile).width, getComputedStyle(tile).height, tile.width, tile.height].join(',');
            const before = sizes();
            main.style.height = '104px';
            [before, sizes()].join(';')
        "#).unwrap(),
        "70,54,30,30,48px,24px,20,10;110,94,50,50,88px,44px,20,10"
    );
}

#[test]
fn positioned_stretch_tracks_logical_insets_after_direction_and_width_changes() {
    let page = agent_browser::PlaywrightBrowser::launch().new_page();
    page.set_content("<style>main{position:relative;width:80px;height:40px;padding:5px}aside{position:absolute;inset-inline:6px 12px;width:stretch;margin:0 2px;border:1px solid}</style><main><aside></aside></main>").unwrap();
    assert_eq!(
        page.evaluate(r#"
            const cb = document.querySelector('main'), item = cb.firstElementChild;
            const bounds = () => [item.offsetLeft, item.offsetWidth].join(',');
            const first = bounds();
            cb.style.direction = 'rtl';
            cb.style.width = '100px';
            [first,bounds()].join(';')
        "#).unwrap(),
        "8,68;14,88"
    );
}

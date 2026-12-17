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
fn changing_control_appearance_invalidates_paint_without_removing_text() {
    let mut browser = BrowserSession::default();
    browser.navigate_html("https://render.example/", "<!doctype html><style>body{margin:0;background:white}input{display:block;box-sizing:border-box;width:100px;height:30px;border:0;padding:0;background:green;color:black;appearance:none}</style><body><input id=c value=hello>").unwrap();
    let plain = browser
        .screenshot_png_with_dimensions(120., 60., 1.)
        .unwrap();
    let pixels = agent_browser_layout::decode_png(&plain)
        .unwrap()
        .framebuffer;
    assert_eq!(pixels.get_pixel(0, 0), Some([0, 128, 0, 255]));
    assert!(pixels.pixels.contains(&[0, 0, 0, 255]));
    browser
        .evaluate("document.getElementById('c').style.appearance='auto'")
        .unwrap();
    let decorated = browser
        .screenshot_png_with_dimensions(120., 60., 1.)
        .unwrap();
    assert_eq!(
        agent_browser_layout::decode_png(&decorated)
            .unwrap()
            .framebuffer
            .get_pixel(0, 0),
        Some([120, 128, 140, 255])
    );
    browser
        .evaluate("document.getElementById('c').style.appearance='none'")
        .unwrap();
    assert_eq!(
        plain,
        browser
            .screenshot_png_with_dimensions(120., 60., 1.)
            .unwrap()
    );
    assert_eq!(
        browser
            .evaluate_to_string("document.getElementById('c').value")
            .unwrap(),
        "hello"
    );
}

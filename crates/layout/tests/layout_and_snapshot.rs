use agent_browser_dom::{DocumentLimits, DocumentQueries, parse_html_document};
use agent_browser_layout::{
    Display, LayoutTree, PageSnapshot, Visibility, extract_markdown, extract_visible_text,
    serialize_form,
};

#[test]
fn generated_block_and_cyclic_padding_contribute_to_max_content_size() {
    let tree = parse_html_document(
        r#"<style>main{width:max-content}main::before{content:"";display:block;width:75px;height:15px}
        span{padding-left:calc(0% + 90px)}</style><main id="host"><div id="row"><span>x</span></div></main>"#,
        "about:blank", None,
    ).unwrap();
    let layout = LayoutTree::compute(&tree, 400., 300.);
    let rect = |id| layout.rect_of(DocumentQueries::get_element_by_id(&tree, tree.root(), id).unwrap().unwrap());
    assert_eq!(rect("host").width, 98.);
    assert_eq!(rect("row").y - rect("host").y, 15.);
}

#[test]
fn captions_surround_the_painted_grid_and_move_following_siblings() {
    let tree = parse_html_document(
        r#"<style>
            main { display:table; width:20px; height:30px; caption-side:bottom; background:red }
            header, footer, aside { display:table-caption }
            header { caption-side:top; width:40px; height:10px; margin:1px 2px 3px 4px }
            footer { height:8px }
            aside { position:absolute; height:100px }
        </style><main id="table"><footer id="bottom"></footer><div id="row" style="height:4px"></div>
            <header id="top"></header><aside></aside></main><div id="next"></div>"#,
        "about:blank",
        None,
    ).unwrap();
    let layout = LayoutTree::compute(&tree, 320.0, 200.0);
    let rect = |id| {
        layout.rect_of(
            DocumentQueries::get_element_by_id(&tree, tree.root(), id)
                .unwrap()
                .unwrap(),
        )
    };
    let table = rect("table");
    assert_eq!((table.width, table.height), (46.0, 52.0));
    assert_eq!(rect("top").x, table.x + 4.0);
    assert_eq!(rect("top").y, table.y + 1.0);
    assert_eq!(rect("row").y, table.y + 14.0);
    assert_eq!(rect("bottom").y, table.y + 44.0);
    assert_eq!(rect("next").y, table.bottom());
    let frame = agent_browser_layout::render_page_to_framebuffer(&tree, &layout);
    let pixel = |dy| frame.get_pixel(table.x as u32 + 5, table.y as u32 + dy);
    assert_eq!(pixel(15), Some([255, 0, 0, 255]));
    assert_ne!(pixel(5), pixel(15));
    assert_ne!(pixel(45), pixel(15));
}

#[test]
fn logical_sizes_use_the_cascaded_writing_mode_before_competing_with_physical_sizes() {
    let tree = parse_html_document(
        r#"<style>
            main { writing-mode: var(--mode); --mode: sideways-lr }
            #target { inline-size: 70px !important; min-block-size: 45px }
        </style><main><div id="target" style="height: 2px; width: 10px"></div></main>"#,
        "about:blank",
        None,
    ).unwrap();
    let id = DocumentQueries::get_element_by_id(&tree, tree.root(), "target").unwrap().unwrap();
    let layout = LayoutTree::compute(&tree, 800.0, 600.0);
    let rect = layout.rect_of(id);
    assert_eq!((rect.width, rect.height), (45.0, 70.0));
    let style = layout.style_of(id).unwrap();
    assert_eq!(style.get_property_value("height"), "70px");
    assert_eq!(style.get_property_value("min-width"), "45px");
    assert_eq!(style.get_property_value("writing-mode"), "sideways-lr");
}

#[test]
fn computes_css_cascade_flex_box_layout_and_hit_testing() {
    let tree = parse_html_document(
        r#"<!doctype html>
        <html>
            <head>
                <style>
                    body { margin: 0; padding: 10px; }
                    .toolbar { display: flex; flex-direction: row; gap: 12px; width: 400px; }
                    .btn { width: 100px; height: 40px; }
                    #primary { width: 140px !important; background-color: rgb(11, 92, 255); }
                    .hidden-panel { display: none; }
                    .invisible-note { visibility: hidden; }
                </style>
            </head>
            <body>
                <div class="toolbar">
                    <button id="primary" class="btn" style="width: 80px;">Join Audio</button>
                    <button id="secondary" class="btn">Leave</button>
                </div>
                <div class="hidden-panel">Secret panel</div>
                <p class="invisible-note">Invisible text</p>
            </body>
        </html>"#,
        "https://app.zoom.us/wc/7982110526/join",
        Some(DocumentLimits::default()),
    )
    .unwrap();

    let layout = LayoutTree::compute(&tree, 1280.0, 720.0);
    let primary = DocumentQueries::get_element_by_id(&tree, tree.root(), "primary")
        .unwrap()
        .unwrap();
    let secondary = DocumentQueries::get_element_by_id(&tree, tree.root(), "secondary")
        .unwrap()
        .unwrap();
    let hidden = DocumentQueries::query_selector(&tree, tree.root(), ".hidden-panel")
        .unwrap()
        .unwrap();
    let invisible = DocumentQueries::query_selector(&tree, tree.root(), ".invisible-note")
        .unwrap()
        .unwrap();

    // !important in stylesheet beats inline style width: 80px
    let primary_rect = layout.rect_of(primary);
    assert_eq!(primary_rect.width, 140.0);
    assert_eq!(primary_rect.height, 40.0);

    // Flex row places secondary after primary + 12px gap
    let secondary_rect = layout.rect_of(secondary);
    assert_eq!(secondary_rect.x, primary_rect.right() + 12.0);
    assert_eq!(secondary_rect.width, 100.0);

    assert_eq!(layout.style_of(hidden).unwrap().display, Display::None);
    assert!(!layout.is_visible(hidden));
    assert_eq!(
        layout.style_of(invisible).unwrap().visibility,
        Visibility::Hidden
    );
    assert!(!layout.is_visible(invisible));

    // Hit testing finds primary and secondary buttons at their centers
    let (px, py) = primary_rect.center();
    assert_eq!(layout.element_from_point(px, py), Some(primary));
    let (sx, sy) = secondary_rect.center();
    assert_eq!(layout.element_from_point(sx, sy), Some(secondary));
}

#[test]
fn builds_accessibility_snapshot_refs_markdown_and_form_submission() {
    let tree = parse_html_document(
        r#"<!doctype html>
        <html>
            <head><title>Zoom Web Client</title></head>
            <body>
                <main>
                    <h1>Join Meeting</h1>
                    <p>Review our <a href="https://zoom.us/terms">Terms of Service</a> before joining.</p>
                    <form id="join-form" action="/wc/7982110526/join" method="post">
                        <label for="input-for-name">Your Name</label>
                        <input id="input-for-name" name="display_name" value="Notetaker Bot">
                        <input type="checkbox" id="remember-me" name="remember" value="1" checked>
                        <input type="checkbox" id="mute-on-entry" name="mute" value="1">
                        <button id="join-btn" type="submit" name="intent" value="join">Join</button>
                    </form>
                </main>
            </body>
        </html>"#,
        "https://app.zoom.us/wc/7982110526/join", Some(DocumentLimits::default()),
    )
    .unwrap();

    let layout = LayoutTree::compute(&tree, 1280.0, 720.0);
    let snapshot = PageSnapshot::build(&tree, &layout);

    let formatted = snapshot.format_tree();
    assert!(formatted.contains("heading \"Join Meeting\""));
    assert!(formatted.contains("link \"Terms of Service\" [@e1]"));
    assert!(formatted.contains("textbox \"Your Name\" [@e2] value=\"Notetaker Bot\""));
    assert!(formatted.contains("checkbox [@e3] [checked]"));
    assert!(formatted.contains("button \"Join\" [@e5]"));

    let input_id = DocumentQueries::get_element_by_id(&tree, tree.root(), "input-for-name")
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.resolve_ref("@e2"), Some(input_id));
    assert_eq!(snapshot.resolve_ref("e2"), Some(input_id));

    let text = extract_visible_text(&tree, &layout);
    assert!(text.contains("Join Meeting"));
    assert!(text.contains("Review our Terms of Service before joining."));

    let md = extract_markdown(&tree, &layout);
    assert!(md.contains("# Join Meeting"));
    assert!(md.contains("[Terms of Service](https://zoom.us/terms)"));

    let join_btn = DocumentQueries::get_element_by_id(&tree, tree.root(), "join-btn")
        .unwrap()
        .unwrap();
    let submission = serialize_form(&tree, join_btn).unwrap();
    assert_eq!(submission.method, "POST");
    assert_eq!(submission.action, "/wc/7982110526/join");
    assert_eq!(
        submission.to_urlencoded(),
        "display_name=Notetaker+Bot&remember=1&intent=join"
    );
}

#[test]
fn computes_css_grid_tracks_math_functions_and_hex_color_normalization() {
    use agent_browser_dom::{DocumentLimits, DocumentQueries, parse_html_document};
    use agent_browser_layout::LayoutTree;

    let tree = parse_html_document(
        r#"<!doctype html>
        <html>
            <head>
                <style>
                    body { margin: 0; padding: 0; }
                    #grid {
                        display: grid;
                        grid-template-columns: repeat(2, 1fr);
                        gap: 20px;
                        width: calc(400px + 20px);
                        color: #0b5cff;
                    }
                    .tile { height: clamp(30px, 48px, 60px); }
                </style>
            </head>
            <body>
                <div id="grid">
                    <div id="t1" class="tile">One</div>
                    <div id="t2" class="tile">Two</div>
                    <div id="t3" class="tile">Three</div>
                </div>
            </body>
        </html>"#,
        "https://app.zoom.us/wc/7982110526/join",
        Some(DocumentLimits::default()),
    )
    .unwrap();

    let layout = LayoutTree::compute(&tree, 1280.0, 720.0);
    let grid = DocumentQueries::get_element_by_id(&tree, tree.root(), "grid")
        .unwrap()
        .unwrap();
    let t1 = DocumentQueries::get_element_by_id(&tree, tree.root(), "t1")
        .unwrap()
        .unwrap();
    let t2 = DocumentQueries::get_element_by_id(&tree, tree.root(), "t2")
        .unwrap()
        .unwrap();
    let t3 = DocumentQueries::get_element_by_id(&tree, tree.root(), "t3")
        .unwrap()
        .unwrap();

    assert_eq!(layout.style_of(grid).unwrap().color, "rgb(11, 92, 255)");
    assert_eq!(layout.rect_of(grid).width, 420.0);
    assert_eq!(layout.rect_of(t1).width, 200.0);
    assert_eq!(layout.rect_of(t1).height, 48.0);
    assert_eq!(layout.rect_of(t2).x, 220.0);
    assert_eq!(layout.rect_of(t3).y, 68.0);
}

#[test]
fn absolute_colors_agree_in_supports_computed_style_and_paint() {
    use agent_browser_dom::{DocumentQueries, parse_html_document};
    use agent_browser_layout::{LayoutTree, render_page_to_framebuffer, supports_css_value};

    for (css, computed, rgb) in [
        ("hwb(120 30% 50%)", "rgb(77, 128, 77)", [77, 128, 77]),
        ("hsl(90, 25%, 50%)", "rgb(128, 159, 96)", [128, 159, 96]),
        (
            "color(display-p3 1 0 0)",
            "color(display-p3 1 0 0)",
            [255, 0, 0],
        ),
        ("lightgrey", "rgb(211, 211, 211)", [211, 211, 211]),
        ("rgb(from red 0 r g)", "color(srgb 0 1 0)", [0, 255, 0]),
        ("color-mix(in srgb, red, blue)", "color(srgb 0.5 0 0.5)", [128, 0, 128]),
    ] {
        assert!(supports_css_value("background-color", css));
        let html = format!(
            "<body style='margin:0'><div style='width:8px;height:8px;background-color:{css}'></div>"
        );
        let tree = parse_html_document(&html, "about:blank", None).unwrap();
        let layout = LayoutTree::compute(&tree, 8.0, 8.0);
        let id = DocumentQueries::query_selector(&tree, tree.root(), "div")
            .unwrap()
            .unwrap();
        assert_eq!(layout.style_of(id).unwrap().background_color, computed);
        let [r, g, b] = rgb;
        assert_eq!(
            render_page_to_framebuffer(&tree, &layout).get_pixel(4, 4),
            Some([r, g, b, 255])
        );
    }
    for invalid in [
        "#ggg",
        "rgb(1, 2%, 3)",
        "hsl(0, none, 0%)",
        "hsl(0 50% 50%)junk",
    ] {
        assert!(!supports_css_value("color", invalid));
    }
}

#[test]
fn rasterizes_layout_boxes_backgrounds_and_text_to_bmp_framebuffer() {
    use agent_browser_dom::{DocumentLimits, DocumentQueries, parse_html_document};
    use agent_browser_layout::{LayoutTree, render_page_to_framebuffer};

    let tree = parse_html_document(
        r#"<!doctype html>
        <html>
            <head>
                <style>
                    body { margin: 0; padding: 0; }
                    #banner { width: 120px; height: 40px; background-color: #0b5cff; color: #ffffff; }
                </style>
            </head>
            <body>
                <div id="banner">JOIN</div>
            </body>
        </html>"#,
        "https://app.zoom.us/wc/7982110526/join",
        Some(DocumentLimits::default()),
    )
    .unwrap();

    let layout = LayoutTree::compute(&tree, 320.0, 200.0);
    let banner = DocumentQueries::get_element_by_id(&tree, tree.root(), "banner")
        .unwrap()
        .unwrap();
    let rect = layout.rect_of(banner);

    let fb = render_page_to_framebuffer(&tree, &layout);
    // Pixel inside banner background is Zoom Blue rgb(11, 92, 255)
    assert_eq!(
        fb.get_pixel((rect.x as u32) + 100, (rect.y as u32) + 20),
        Some([11, 92, 255, 255])
    );

    let bmp = fb.to_bmp();
    assert_eq!(&bmp[0..2], b"BM");
    assert_eq!(bmp.len(), 54 + (320 * 200 * 4));
}

#[test]
fn canvas_partial_clear_reveals_its_background() {
    use agent_browser_dom::{DocumentLimits, DocumentQueries, parse_html_document};
    use agent_browser_layout::{LayoutTree, render_page_to_framebuffer};

    let tree = parse_html_document(r#"<canvas id="c" width="4" height="2" style="width:4px;height:2px;background-color:blue" data-canvas-ops="fillRect|0|0|4|2|#ff0000;clearRect|1|0|2|1"></canvas>"#,
        "https://canvas.test/", Some(DocumentLimits::default())).unwrap();
    let layout = LayoutTree::compute(&tree, 50., 50.);
    let canvas = DocumentQueries::get_element_by_id(&tree, tree.root(), "c")
        .unwrap()
        .unwrap();
    let rect = layout.rect_of(canvas);
    let fb = render_page_to_framebuffer(&tree, &layout);
    let (x, y) = (rect.x as u32, rect.y as u32);
    assert_eq!(fb.get_pixel(x, y), Some([255, 0, 0, 255]));
    assert_eq!(fb.get_pixel(x + 1, y), Some([0, 0, 255, 255]));
    assert_eq!(fb.get_pixel(x + 1, y + 1), Some([255, 0, 0, 255]));
}

#[test]
fn parses_svg_paths_computes_bounds_and_rasterizes_svg_shapes_to_framebuffer() {
    use agent_browser_layout::{parse_svg_path, render_page_to_framebuffer, svg_path_bounds};

    let cmds = parse_svg_path("M 10 10 L 50 10 L 50 40 Z");
    let bounds = svg_path_bounds(&cmds).unwrap();
    assert_eq!(bounds.x, 10.0);
    assert_eq!(bounds.y, 10.0);
    assert_eq!(bounds.width, 40.0);
    assert_eq!(bounds.height, 30.0);

    let tree = parse_html_document(
        r##"<!doctype html>
        <html>
            <head>
                <style>
                    body { margin: 0; padding: 0; }
                    svg { display: block; width: 100px; height: 100px; }
                </style>
            </head>
            <body>
                <svg viewBox="0 0 100 100">
                    <rect x="0" y="0" width="100" height="100" fill="#102030" />
                    <path d="M 20 20 L 80 20 L 80 80 L 20 80 Z" fill="#ff0000" />
                    <circle cx="50" cy="50" r="15" fill="#00ff00" />
                </svg>
            </body>
        </html>"##,
        "https://app.zoom.us/wc/7982110526/join",
        None,
    )
    .unwrap();

    let layout = LayoutTree::compute(&tree, 200.0, 200.0);
    let fb = render_page_to_framebuffer(&tree, &layout);

    // Background rect pixel at (5, 5) -> #102030 = [16, 32, 48, 255]
    assert_eq!(fb.get_pixel(5, 5), Some([16, 32, 48, 255]));
    // Filled polygon path pixel at (25, 25) -> #ff0000 = [255, 0, 0, 255]
    assert_eq!(fb.get_pixel(25, 25), Some([255, 0, 0, 255]));
    // Filled circle center pixel at (50, 50) -> #00ff00 = [0, 255, 0, 255]
    assert_eq!(fb.get_pixel(50, 50), Some([0, 255, 0, 255]));
}

#[test]
fn evaluates_css_custom_properties_media_queries_and_details_dialog_visibility() {
    let tree = parse_html_document(
        r##"<!doctype html>
        <html>
            <head>
                <style>
                    :root {
                        --zoom-brand: #0b5cff;
                        --panel-w: 320px;
                    }
                    @media screen and (min-width: 800px) {
                        #banner {
                            width: var(--panel-w, 100px);
                            background-color: var(--zoom-brand);
                        }
                    }
                    @media screen and (max-width: 500px) {
                        #banner {
                            width: 999px;
                        }
                    }
                </style>
            </head>
            <body>
                <div id="banner">Zoom Banner</div>
                <details id="closed-details">
                    <summary id="summary-el">Audio Settings</summary>
                    <p id="hidden-body">Secret codec panel</p>
                </details>
                <dialog id="closed-modal">Hidden Modal</dialog>
                <dialog id="open-modal" open>Visible Modal</dialog>
            </body>
        </html>"##,
        "https://app.zoom.us/wc/7982110526/join",
        None,
    )
    .unwrap();

    let layout = LayoutTree::compute(&tree, 1280.0, 720.0);
    let banner = DocumentQueries::get_element_by_id(&tree, tree.root(), "banner")
        .unwrap()
        .unwrap();
    let banner_style = layout.style_of(banner).unwrap();
    assert_eq!(banner_style.background_color, "rgb(11, 92, 255)");
    assert_eq!(banner_style.get_property_value("--zoom-brand"), "#0b5cff");
    assert_eq!(layout.rect_of(banner).width, 320.0);

    let summary_el = DocumentQueries::get_element_by_id(&tree, tree.root(), "summary-el")
        .unwrap()
        .unwrap();
    let hidden_body = DocumentQueries::get_element_by_id(&tree, tree.root(), "hidden-body")
        .unwrap()
        .unwrap();
    assert!(layout.is_visible(summary_el));
    assert!(!layout.is_visible(hidden_body));

    let closed_modal = DocumentQueries::get_element_by_id(&tree, tree.root(), "closed-modal")
        .unwrap()
        .unwrap();
    let open_modal = DocumentQueries::get_element_by_id(&tree, tree.root(), "open-modal")
        .unwrap()
        .unwrap();
    assert!(!layout.is_visible(closed_modal));
    assert!(layout.is_visible(open_modal));
}

#[test]
fn decodes_png_gif_jpeg_svg_images_and_computes_intrinsic_img_layout() {
    use agent_browser_layout::{
        ImageFormat, adler32, crc32, decode_base64, decode_data_url_image, decode_gif, decode_jpeg,
        decode_png, decode_svg_image,
    };

    assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    assert_eq!(adler32(b"Wikipedia"), 0x11e6_0398);

    // 1x1 red pixel PNG (base64)
    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    let png_bytes = decode_base64(png_b64).expect("base64 decode");
    let png = decode_png(&png_bytes).expect("decode png");
    assert_eq!(png.format, ImageFormat::Png);
    assert_eq!((png.width, png.height), (1, 1));
    assert_eq!(png.framebuffer.get_pixel(0, 0), Some([255, 0, 0, 127]));

    // 1x1 blue pixel GIF89a
    let gif_b64 = "R0lGODdhAQABAIAAAP///wAAACH5BAEAAAEALAAAAAABAAEAAAICTAEAOw==";
    let gif_bytes = decode_base64(gif_b64).expect("gif base64");
    let gif = decode_gif(&gif_bytes).expect("decode gif");
    assert_eq!(gif.format, ImageFormat::Gif);
    assert_eq!((gif.width, gif.height), (1, 1));

    let red = [255, 0, 0, 255].repeat(32 * 16);
    let jpeg_bytes =
        agent_browser_layout::image_decoder::encode_canvas_image(32, 16, &red, Some(95)).unwrap();
    let jpeg = decode_jpeg(&jpeg_bytes).expect("decode jpeg");
    assert_eq!(jpeg.format, ImageFormat::Jpeg);
    assert_eq!((jpeg.width, jpeg.height), (32, 16));
    let [r, g, b, a] = jpeg.framebuffer.get_pixel(31, 15).unwrap();
    assert!(r >= 250 && g < 4 && b < 4 && a == 255);

    // SVG image with viewBox="0 0 24 12"
    let svg = decode_svg_image(
        br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 12"><rect x="0" y="0" width="24" height="12" fill="rgb(0, 255, 0)"/></svg>"#,
    )
    .expect("decode svg");
    assert_eq!(svg.format, ImageFormat::Svg);
    assert_eq!((svg.width, svg.height), (24, 12));
    assert_eq!(svg.framebuffer.get_pixel(4, 4), Some([0, 255, 0, 255]));

    // Even a tiny image can contain a very long offscreen line.
    let clipped = decode_svg_image(
        r##"<svg width="3" height="2"><line x1="-1e12" y1="1" x2="1e12" y2="1" stroke="#é0"/></svg>"##.as_bytes(),
    )
    .expect("decode clipped SVG line");
    assert_eq!(
        clipped.framebuffer.pixels,
        [
            [0; 4],
            [0; 4],
            [0; 4],
            [0, 0, 0, 255],
            [0, 0, 0, 255],
            [0, 0, 0, 255]
        ]
    );

    // Layout intrinsic size from <img src="data:image/svg+xml,...">
    let html = r#"<!doctype html><html><body><img id="logo" src="data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='48' height='24'><rect width='48' height='24' fill='rgb(255,0,0)'/></svg>"></body></html>"#;
    let tree = parse_html_document(html, "https://example.com/", None).expect("parse html");
    let layout = LayoutTree::compute(&tree, 800.0, 600.0);
    let img_id = agent_browser_dom::DocumentQueries::get_element_by_id(&tree, tree.root(), "logo")
        .expect("query")
        .expect("logo img");
    let rect = layout.rect_of(img_id);
    assert_eq!((rect.width, rect.height), (48.0, 24.0));
    let decoded_url = decode_data_url_image(
        "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
    )
    .expect("data url decode");
    assert_eq!((decoded_url.width, decoded_url.height), (1, 1));
}

#[test]
fn generated_id_locators_round_trip_css_and_locator_string_escapes() {
    use agent_browser_layout::{
        generate_playwright_locator, parse_target_locator, resolve_target_locator,
    };
    let tree = parse_html_document("<span id=\"-0.a'\\ 🌱\"></span>", "about:blank", None).unwrap();
    let element = DocumentQueries::query_selector(&tree, tree.root(), "span")
        .unwrap()
        .unwrap();
    let layout = LayoutTree::compute(&tree, 800.0, 600.0);
    let generated = generate_playwright_locator(&tree, &layout, element).unwrap();
    assert_eq!(generated.strategy, "id");
    let locator = parse_target_locator(&generated.locator).unwrap().unwrap();
    assert_eq!(
        resolve_target_locator(&tree, &layout, &locator).unwrap(),
        [element]
    );
}

#[test]
fn semantic_target_locators_and_html_aria_table_extraction_work() {
    use agent_browser_layout::{extract_tables, parse_target_locator, resolve_target_locator};

    let html = r#"<!doctype html>
    <html>
      <body>
        <label for="input-for-name">Your Name</label>
        <input id="input-for-name" type="text" placeholder="Enter your display name" />
        <img id="avatar" src="avatar.png" alt="Participant Avatar" />
        <button id="join-btn" data-testid="wc-join-btn" title="Join Zoom Meeting">Ask to Join</button>

        <table id="roster-table">
          <caption>Meeting Participants</caption>
          <thead>
            <tr><th scope="col">Name</th><th scope="col">Role</th></tr>
          </thead>
          <tbody>
            <tr><td>Alice Host</td><td>Host</td></tr>
            <tr><td>Agent Notetaker</td><td>Guest</td></tr>
          </tbody>
        </table>

        <div id="aria-grid" role="table" aria-label="Audio Stats">
          <div role="row">
            <div role="columnheader">Speaker</div>
            <div role="columnheader">Rate</div>
          </div>
          <div role="row">
            <div role="cell">Alice Host</div>
            <div role="cell">16000 Hz</div>
          </div>
        </div>
      </body>
    </html>"#;

    let tree = parse_html_document(html, "https://app.zoom.us/wc/7982110526/join", None)
        .expect("parse html");
    let layout = LayoutTree::compute(&tree, 1024.0, 768.0);

    let by_label = parse_target_locator(r#"getByLabel("Your Name", { exact: true })"#)
        .expect("parse label")
        .expect("some locator");
    let label_matches = resolve_target_locator(&tree, &layout, &by_label).expect("resolve label");
    assert_eq!(label_matches.len(), 1);
    assert_eq!(
        tree.get(label_matches[0]).unwrap().get_attribute("id"),
        Some("input-for-name")
    );

    let by_placeholder = parse_target_locator(r#"getByPlaceholder("display name")"#)
        .expect("parse placeholder")
        .expect("some");
    assert_eq!(
        resolve_target_locator(&tree, &layout, &by_placeholder).expect("resolve placeholder"),
        label_matches
    );

    let by_role =
        parse_target_locator(r#"getByRole("button", { name: "Ask to Join", exact: true })"#)
            .expect("parse role")
            .expect("some");
    let role_matches = resolve_target_locator(&tree, &layout, &by_role).expect("resolve role");
    assert_eq!(role_matches.len(), 1);
    assert_eq!(
        tree.get(role_matches[0]).unwrap().get_attribute("id"),
        Some("join-btn")
    );

    let by_text = parse_target_locator(r#"getByText("Ask to Join")"#)
        .expect("parse text")
        .expect("some");
    assert_eq!(
        resolve_target_locator(&tree, &layout, &by_text).expect("resolve text"),
        role_matches
    );

    let by_testid = parse_target_locator(r#"getByTestId("wc-join-btn")"#)
        .expect("parse testid")
        .expect("some");
    assert_eq!(
        resolve_target_locator(&tree, &layout, &by_testid).expect("resolve testid"),
        role_matches
    );

    let by_title = parse_target_locator(r#"getByTitle("Join Zoom Meeting")"#)
        .expect("parse title")
        .expect("some");
    assert_eq!(
        resolve_target_locator(&tree, &layout, &by_title).expect("resolve title"),
        role_matches
    );

    let by_alt = parse_target_locator(r#"getByAltText("Participant Avatar")"#)
        .expect("parse alt")
        .expect("some");
    let alt_matches = resolve_target_locator(&tree, &layout, &by_alt).expect("resolve alt");
    assert_eq!(
        tree.get(alt_matches[0]).unwrap().get_attribute("id"),
        Some("avatar")
    );

    let tables = extract_tables(&tree, &layout);
    assert_eq!(tables.len(), 2);
    assert_eq!(tables[0].kind, "native-table-source-v1");
    assert_eq!(tables[0].caption.as_deref(), Some("Meeting Participants"));
    assert_eq!(
        tables[0].headers,
        vec!["Name".to_owned(), "Role".to_owned()]
    );
    assert_eq!(tables[0].rows.len(), 3);
    let md = tables[0].to_markdown();
    assert!(md.contains("**Meeting Participants**"));
    assert!(md.contains("| Alice Host | Host |"));

    assert_eq!(tables[1].kind, "native-aria-table-source-v1");
    assert_eq!(tables[1].caption.as_deref(), Some("Audio Stats"));
    assert_eq!(
        tables[1].headers,
        vec!["Speaker".to_owned(), "Rate".to_owned()]
    );
}

#[test]
fn svg_linear_gradients_and_css_text_transform_work() {
    use agent_browser_layout::{
        TextTransform, apply_text_transform, extract_visible_text, render_page_to_framebuffer,
    };

    assert_eq!(
        apply_text_transform("hello zoom world", TextTransform::Capitalize),
        "Hello Zoom World"
    );
    assert_eq!(
        apply_text_transform("AB", TextTransform::FullWidth),
        "\u{FF21}\u{FF22}"
    );

    let html = r#"<!doctype html>
    <html>
      <head>
        <style>
          .upper { text-transform: uppercase; }
          .cap { text-transform: capitalize; }
        </style>
      </head>
      <body style="margin:0;">
        <p class="upper">zoom meeting active</p>
        <p class="cap">participant audio stream</p>
        <svg width="40" height="20" viewBox="0 0 40 20">
          <defs>
            <linearGradient id="g1" x1="0%" y1="0%" x2="100%" y2="0%">
              <stop offset="0%" stop-color="rgb(255, 0, 0)" />
              <stop offset="100%" stop-color="rgb(0, 0, 255)" />
            </linearGradient>
          </defs>
          <rect x="0" y="0" width="40" height="20" fill="url(#g1)" />
        </svg>
      </body>
    </html>"#;

    let tree = parse_html_document(html, "https://app.zoom.us/wc/7982110526/join", None)
        .expect("parse html");
    let layout = LayoutTree::compute(&tree, 200.0, 200.0);
    let visible = extract_visible_text(&tree, &layout);
    assert!(visible.contains("ZOOM MEETING ACTIVE"));
    assert!(visible.contains("Participant Audio Stream"));

    let fb = render_page_to_framebuffer(&tree, &layout);
    let svg_id = agent_browser_dom::DocumentQueries::query_selector(&tree, tree.root(), "svg")
        .unwrap()
        .unwrap();
    let svg_rect = layout.rect_of(svg_id);
    let py = (svg_rect.y as u32) + 5;
    let left_px = fb.get_pixel((svg_rect.x as u32) + 1, py).unwrap();
    let right_px = fb.get_pixel((svg_rect.x as u32) + 38, py).unwrap();
    // Left side of gradient is red-dominant; right side is blue-dominant
    assert!(left_px[0] > 200 && left_px[2] < 40);
    assert!(right_px[2] > 200 && right_px[0] < 40);
}

#[test]
fn extracts_code_source_contexts_json_pointers_and_collapsed_table_borders() {
    use agent_browser_dom::parse_html_document;
    use agent_browser_layout::{
        CollapsedBorderStyle, CollapsedTableBorderCandidate, CollapsedTableBorderKind,
        extract_code_source_contexts, resolve_collapsed_table_border, validate_json_source_pointer,
    };

    let tree = parse_html_document(
        r#"<pre class="language-rust"><code class="rust"><span class="kw">fn</span> <strong>main</strong>() {}</code></pre>"#,
        "https://example.com",
        None,
    )
    .expect("parse html");
    let blocks = extract_code_source_contexts(&tree);
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].text, "fn main() {}");
    assert_eq!(blocks[0].attributes.len(), 2);
    assert_eq!(blocks[0].ranges.len(), 2);
    assert_eq!(blocks[0].ranges[0].kind, "class");
    assert_eq!(blocks[0].ranges[1].kind, "emphasis");

    let segs = validate_json_source_pointer("/items/0/a~1b~0c").expect("valid pointer");
    assert_eq!(segs, vec!["items", "0", "a/b~c"]);
    assert!(validate_json_source_pointer("missing-slash").is_err());

    let candidates = [
        CollapsedTableBorderCandidate {
            style: CollapsedBorderStyle::Solid,
            width: 1.0,
            color: [100, 100, 100, 255],
            kind: CollapsedTableBorderKind::Table,
        },
        CollapsedTableBorderCandidate {
            style: CollapsedBorderStyle::Solid,
            width: 2.0,
            color: [255, 0, 0, 255],
            kind: CollapsedTableBorderKind::Cell,
        },
    ];
    let winner = resolve_collapsed_table_border(&candidates).expect("winner");
    assert_eq!(winner.width, 2.0);
    assert_eq!(winner.kind, CollapsedTableBorderKind::Cell);
}

#[test]
fn rasterizes_css_borders_accent_color_text_decorations_and_grapheme_boundaries() {
    use agent_browser_dom::parse_html_document;
    use agent_browser_layout::{
        LayoutTree, render_page_to_framebuffer, text_grapheme_boundaries, word_spacing_advance,
    };

    let bounds = text_grapheme_boundaries("A\r\ne\u{0301}").expect("grapheme boundaries");
    // "A" (0..1), "\r\n" (1..3), "e\u{0301}" (3..5)
    assert_eq!(bounds, vec![0, 1, 3, 5]);
    assert_eq!(word_spacing_advance(' ', 6.0, 4.0).expect("space"), 10.0);
    assert_eq!(word_spacing_advance('a', 6.0, 4.0).expect("letter"), 6.0);
    assert!(word_spacing_advance(' ', 4.0, -8.0).is_err());

    let mut tree = parse_html_document(
        r#"<!doctype html><html><body style="margin:0">
            <div style="width:40px;height:20px;border-top:2px solid #ff0000;border-color:#ff0000">
                <span style="text-decoration:underline;text-decoration-color:#00ff00">Link</span>
            </div>
            <input type="checkbox" checked style="width:16px;height:16px;accent-color:#0000ff">
        </body></html>"#,
        "https://example.com",
        None,
    )
    .expect("parse html");
    let layout = LayoutTree::compute(&tree, 120.0, 80.0);
    let fb = render_page_to_framebuffer(&tree, &layout);
    // Top border pixel at (5, 0) should be red (#ff0000)
    assert_eq!(fb.get_pixel(5, 0), Some([255, 0, 0, 255]));
    let check = DocumentQueries::query_selector(&tree, tree.root(), "input")
        .unwrap()
        .unwrap();
    let rect = layout.rect_of(check);
    let point = (rect.x as u32 + 3, rect.y as u32 + 3);
    assert_eq!(fb.get_pixel(point.0, point.1), Some([0, 0, 255, 255]));
    tree.set_control_checked(check, false).unwrap();
    let fb = render_page_to_framebuffer(&tree, &layout);
    assert_ne!(fb.get_pixel(point.0, point.1), Some([0, 0, 255, 255]));
}

#[test]
fn parses_border_radius_css_content_and_collects_css_diagnostics() {
    use agent_browser_layout::{
        CornerRadii, CssDiagnosticCollector, parse_border_radius, parse_css_content,
    };

    assert_eq!(
        parse_border_radius("8px 16px"),
        Some(CornerRadii {
            top_left: 8.0,
            top_right: 16.0,
            bottom_right: 8.0,
            bottom_left: 16.0,
        })
    );

    let bullet = parse_css_content("\"\\2022  Item\"").expect("parse css content");
    assert_eq!(bullet.text.as_deref(), Some("\u{2022} Item"));

    let mut diag = CssDiagnosticCollector::new(2);
    diag.record(
        "unimplemented-css-property",
        "rule",
        Some("backdrop-filter"),
        Some("blur(4px)"),
        Some(".card"),
        true,
    );
    let snap = diag.snapshot();
    assert_eq!(snap.sampled_occurrences, 1);
    assert_eq!(
        snap.applicable_issues.get("unimplemented-css-property"),
        Some(&1)
    );
}

#[test]
fn parses_css_imports_places_table_rowspan_colspan_slots_and_sizes_columns() {
    use agent_browser_layout::{
        TableColumnContribution, TableSlotCellInput, compute_table_column_sizing,
        parse_css_imports, place_table_slots,
    };

    let imports = parse_css_imports(
        r#"@charset "utf-8"; @import url("reset.css"); @import "theme.css" screen and (min-width: 600px); body { color: black; }"#,
    );
    assert_eq!(imports.len(), 2);
    assert_eq!(imports[0].url, "reset.css");
    assert_eq!(imports[1].url, "theme.css");
    assert_eq!(imports[1].media, "screen and (min-width: 600px)");

    // Row 0: Cell 1 (rowspan=2, colspan=1), Cell 2 (rowspan=1, colspan=2)
    // Row 1: Cell 3 (rowspan=1, colspan=2) -> must skip col 0 because Cell 1 occupies (1, 0)
    let rows = vec![
        vec![
            TableSlotCellInput {
                id: 1,
                col_span: 1,
                row_span: 2,
            },
            TableSlotCellInput {
                id: 2,
                col_span: 2,
                row_span: 1,
            },
        ],
        vec![TableSlotCellInput {
            id: 3,
            col_span: 2,
            row_span: 1,
        }],
    ];
    let placement = place_table_slots(&rows);
    assert_eq!(placement.column_count, 3);
    assert_eq!(placement.row_count, 2);
    let cell3 = placement.cells.iter().find(|c| c.id == 3).expect("cell 3");
    assert_eq!((cell3.row_start, cell3.col_start, cell3.col_end), (1, 1, 3));

    let sizing = compute_table_column_sizing(
        2,
        &[
            TableColumnContribution {
                column: 0,
                span: 1,
                min_content: 40.0,
                max_content: 80.0,
            },
            TableColumnContribution {
                column: 1,
                span: 1,
                min_content: 60.0,
                max_content: 100.0,
            },
        ],
        200.0,
        0.0,
    );
    assert_eq!(sizing.sizes.len(), 2);
    assert!((sizing.used_width - 200.0).abs() < 1e-3);
}

#[test]
fn sizes_table_rows_with_vertical_align_caches_selectors_and_detects_css_var_cycles() {
    use agent_browser_dom::NodeId;
    use agent_browser_layout::{
        StyleSelectorCache, TableRowContribution, TableVerticalAlign, compute_table_row_sizing,
        resolve_custom_properties_with_cycle_detection,
    };
    use std::collections::BTreeMap;

    let row_sizing = compute_table_row_sizing(
        2,
        &[
            TableRowContribution {
                id: 10,
                row: 0,
                span: 1,
                height: 20.0,
                baseline: Some(14.0),
                vertical_align: TableVerticalAlign::Middle,
            },
            TableRowContribution {
                id: 11,
                row: 0,
                span: 1,
                height: 40.0,
                baseline: Some(28.0),
                vertical_align: TableVerticalAlign::Top,
            },
        ],
        0.0,
        None,
    );
    assert_eq!(row_sizing.sizes[0], 40.0);
    let cell10 = row_sizing
        .cells
        .iter()
        .find(|c| c.id == 10)
        .expect("cell 10");
    assert_eq!(cell10.offset, 10.0); // (40 - 20) / 2 for Middle alignment

    let mut cache = StyleSelectorCache::new();
    cache.set(".btn", vec![NodeId(1), NodeId(2)]);
    assert_eq!(cache.get(".btn"), Some(&[NodeId(1), NodeId(2)][..]));

    let mut specified = BTreeMap::new();
    specified.insert("--a".to_owned(), "var(--b)".to_owned());
    specified.insert("--b".to_owned(), "var(--a)".to_owned());
    specified.insert("--c".to_owned(), "var(--a, 16px)".to_owned());
    let resolved = resolve_custom_properties_with_cycle_detection(&specified, &BTreeMap::new());
    assert_eq!(resolved.get("--a"), Some(&None));
    assert_eq!(resolved.get("--b"), Some(&None));
    assert_eq!(resolved.get("--c"), Some(&Some("16px".to_owned())));
}

#[test]
fn resolves_block_alignment_auto_margins_outlines_and_list_styles() {
    use agent_browser_layout::{
        BlockAlignmentOverflow, BlockAlignmentPosition, BlockWidthInput,
        block_content_alignment_offset, format_list_item_marker, parse_css_list_style,
        parse_css_outline_from_properties, resolve_block_content_alignment, resolve_block_width,
    };
    use std::collections::BTreeMap;

    let align = resolve_block_content_alignment("safe center").expect("safe center");
    assert_eq!(align.position, BlockAlignmentPosition::Center);
    assert_eq!(align.overflow, BlockAlignmentOverflow::Safe);
    assert_eq!(block_content_alignment_offset(align, 100.0, 40.0), 30.0);
    assert_eq!(block_content_alignment_offset(align, 20.0, 40.0), 0.0); // safe overflow clamps negative free space to 0

    let centered = resolve_block_width(BlockWidthInput {
        containing_width: 800.0,
        specified_width: Some(500.0),
        min_width: None,
        max_width: None,
        padding_left: 0.0,
        padding_right: 0.0,
        border_left: 0.0,
        border_right: 0.0,
        margin_left: None,
        margin_right: None,
        border_box: true,
        rtl: false,
    });
    assert_eq!(centered.margin_left, 150.0);
    assert_eq!(centered.margin_right, 150.0);
    assert_eq!(centered.content_offset, 150.0);

    let mut props = BTreeMap::new();
    props.insert("outline".to_owned(), "2px solid #ff0000".to_owned());
    props.insert("outline-offset".to_owned(), "4px".to_owned());
    let outline = parse_css_outline_from_properties(&props, "rgb(0, 0, 0)").expect("outline");
    assert_eq!(outline.width, 2.0);
    assert_eq!(outline.offset, 4.0);
    assert_eq!(outline.color, [255, 0, 0, 255]);

    let list_style = parse_css_list_style("decimal-leading-zero inside").expect("list style");
    assert_eq!(list_style.style_type, "decimal-leading-zero");
    assert_eq!(list_style.position, "inside");
    assert_eq!(format_list_item_marker(&list_style.style_type, 3), "03. ");
}

#[test]
fn logical_box_properties_aliases_text_indent_and_unicode_titlecase_work() {
    use agent_browser_dom::parse_html_document;
    use agent_browser_layout::{
        LayoutTree, TextIndentSpec, TextTransform, apply_text_transform, canonical_css_property,
        parse_css_text_indent,
    };

    assert_eq!(canonical_css_property("-webkit-box-sizing"), "box-sizing");
    assert_eq!(canonical_css_property("word-wrap"), "overflow-wrap");
    assert_eq!(
        apply_text_transform("ßtraße ǆungla", TextTransform::Capitalize),
        "Sstraße \u{01c5}ungla"
    );
    assert_eq!(
        parse_css_text_indent("2em hanging each-line", 16.0, 400.0),
        Some(TextIndentSpec {
            size_px: 32.0,
            hanging: true,
            each_line: true,
        })
    );

    let tree = parse_html_document(
        r#"<!doctype html><html><body>
            <div id="box" style="padding-inline: 12px 24px; margin-block: 8px 16px; -webkit-text-decoration-line: underline;">Text</div>
        </body></html>"#,
        "https://example.com",
        None,
    )
    .expect("parse html");
    let layout = LayoutTree::compute(&tree, 400.0, 300.0);
    let box_id = agent_browser_dom::DocumentQueries::query_selector(&tree, tree.root(), "#box")
        .unwrap()
        .expect("find #box");
    let style = layout.style_of(box_id).expect("style of #box");
    assert_eq!((style.padding.left, style.padding.right), (12.0, 24.0));
    assert_eq!((style.margin.top, style.margin.bottom), (8.0, 16.0));
    assert_eq!(
        style
            .properties
            .get("text-decoration-line")
            .map(String::as_str),
        Some("underline")
    );
}

#[test]
fn hit_tests_control_caret_offset_and_propagates_aria_disabled_to_snapshot() {
    use agent_browser_dom::parse_html_document;
    use agent_browser_layout::{LayoutTree, PageSnapshot, hit_test_control_caret_offset};

    // Each character at font_size=16 has char_w=8.0, line_h=20.0
    let offset_line0 = hit_test_control_caret_offset("hello\nworld", 16.0, 0.0, 25.0, 5.0);
    assert_eq!(offset_line0, 3); // 25.0 / 8.0 = 3rd char in line 0
    let offset_line1 = hit_test_control_caret_offset("hello\nworld", 16.0, 0.0, 17.0, 25.0);
    assert_eq!(offset_line1, 6 + 2); // "hello\n" (6) + 2nd char in line 1 = 8

    let tree = parse_html_document(
        r#"<!doctype html><html><body>
            <section aria-disabled="true">
                <button>Disabled By Ancestor</button>
            </section>
        </body></html>"#,
        "https://example.com",
        None,
    )
    .expect("parse html");
    let layout = LayoutTree::compute(&tree, 400.0, 300.0);
    let snap = PageSnapshot::build(&tree, &layout);
    let aria_yaml = snap.to_aria_yaml();
    assert!(aria_yaml.contains("disabled") && snap.format_tree().contains("[disabled]"));
}

#[test]
fn css_paint_flex_and_grid_declarations_normalize_per_spec() {
    use agent_browser_layout::{
        blockify_display, is_css_paint_property, is_flex_display, is_grid_display,
        parse_flex_declarations, parse_grid_declarations, parse_paint_value,
    };

    assert!(is_css_paint_property("fill"));
    assert!(is_css_paint_property("stroke-linecap"));
    assert_eq!(parse_paint_value("opacity", "75%"), Some("75%".to_owned()));
    assert_eq!(
        parse_paint_value("stroke-linecap", "ROUND"),
        Some("round".to_owned())
    );
    assert_eq!(parse_paint_value("stroke-miterlimit", "0.5"), None);

    assert!(is_flex_display("inline-flex"));
    assert_eq!(blockify_display("inline-flex"), "flex");
    assert_eq!(
        parse_flex_declarations("flex", "2"),
        Some(vec![
            ("flex-grow", "2".to_owned()),
            ("flex-shrink", "1".to_owned()),
            ("flex-basis", "0%".to_owned()),
        ])
    );
    assert_eq!(
        parse_flex_declarations("flex-flow", "wrap column"),
        Some(vec![
            ("flex-direction", "column".to_owned()),
            ("flex-wrap", "wrap".to_owned()),
        ])
    );

    assert!(is_grid_display("grid"));
    assert_eq!(
        parse_grid_declarations("grid-area", "header"),
        Some(vec![
            ("grid-row-start", "header".to_owned()),
            ("grid-column-start", "header".to_owned()),
            ("grid-row-end", "header".to_owned()),
            ("grid-column-end", "header".to_owned()),
        ])
    );
}

#[test]
fn css_border_text_decoration_and_font_size_keywords_normalize_per_spec() {
    use agent_browser_layout::{
        is_border_shorthand, normalize_border_width, parse_border_shorthand,
        parse_text_decoration_declarations, resolve_absolute_font_size_px,
    };

    assert!(is_border_shorthand("border-top"));
    assert_eq!(normalize_border_width("thin"), Some("1px".to_owned()));
    assert_eq!(normalize_border_width("medium"), Some("3px".to_owned()));
    assert_eq!(normalize_border_width("thick"), Some("5px".to_owned()));

    let border = parse_border_shorthand("border-top", "thin solid red").unwrap();
    assert_eq!(
        border,
        vec![
            ("border-top-width".to_owned(), "1px".to_owned()),
            ("border-top-style".to_owned(), "solid".to_owned()),
            ("border-top-color".to_owned(), "red".to_owned()),
        ]
    );

    let td =
        parse_text_decoration_declarations("text-decoration", "line-through underline red 2px")
            .unwrap();
    assert_eq!(
        td,
        vec![
            ("text-decoration-line", "underline line-through".to_owned()),
            ("text-decoration-thickness", "2px".to_owned()),
            ("text-decoration-style", "solid".to_owned()),
            ("text-decoration-color", "red".to_owned()),
        ]
    );

    assert_eq!(resolve_absolute_font_size_px("medium"), Some(16.0));
    assert_eq!(resolve_absolute_font_size_px("xx-large"), Some(32.0));
}

#[test]
fn font_weight_text_indent_and_font_family_normalize_per_spec() {
    use agent_browser_layout::{
        compute_font_weight, match_font_weight, normalize_font_family, parse_text_indent,
    };

    assert_eq!(compute_font_weight("bolder", "400"), Some("700".to_owned()));
    assert_eq!(
        compute_font_weight("lighter", "700"),
        Some("400".to_owned())
    );
    assert_eq!(match_font_weight(500.0), Some(400));
    assert_eq!(match_font_weight(600.0), Some(700));

    assert_eq!(
        parse_text_indent("each-line 24px hanging"),
        Some("24px hanging each-line".to_owned())
    );
    assert_eq!(
        normalize_font_family("Inter, 'Agent Mono', monospace"),
        Some(r#""Inter", "Agent Mono", monospace"#.to_owned())
    );
}

#[test]
fn css_outline_radius_list_and_table_properties_normalize_per_spec() {
    use agent_browser_layout::{
        parse_list_style_declarations, parse_outline_declarations, parse_radius_declarations,
        parse_table_value,
    };

    assert_eq!(
        parse_outline_declarations("outline", "auto 2px").unwrap(),
        vec![
            ("outline-width", "2px".to_owned()),
            ("outline-style", "auto".to_owned()),
            ("outline-color", "auto".to_owned()),
        ]
    );

    assert_eq!(
        parse_radius_declarations("border-radius", "4px 8px / 10%").unwrap(),
        vec![
            ("border-top-left-radius", "4px 10%".to_owned()),
            ("border-top-right-radius", "8px 10%".to_owned()),
            ("border-bottom-right-radius", "4px 10%".to_owned()),
            ("border-bottom-left-radius", "8px 10%".to_owned()),
        ]
    );

    assert_eq!(
        parse_list_style_declarations("list-style", "inside square").unwrap(),
        vec![
            ("list-style-position", "inside".to_owned()),
            ("list-style-image", "none".to_owned()),
            ("list-style-type", "square".to_owned()),
        ]
    );

    assert_eq!(
        parse_table_value("border-spacing", "4px 8px"),
        Some("4px 8px".to_owned())
    );
    assert_eq!(parse_table_value("border-spacing", "10%"), None);
}

#[test]
fn css_logical_spacing_aliases_and_table_slot_placement_work() {
    use agent_browser_layout::{
        TableSlotCell, TableSlotCellInput, TableSlotGroupInput, TableSlotRowInput,
        logical_spacing_physical_property, parse_logical_spacing_declarations, place_table_cells,
        resolve_css_property_alias,
    };

    assert_eq!(
        logical_spacing_physical_property("margin-inline-start"),
        Some("margin-left")
    );
    assert_eq!(
        parse_logical_spacing_declarations("padding-block", "8px 16px").unwrap(),
        vec![
            ("padding-block-start", "8px".to_owned()),
            ("padding-block-end", "16px".to_owned()),
        ]
    );
    assert_eq!(
        resolve_css_property_alias("-webkit-box-sizing"),
        "box-sizing"
    );
    assert_eq!(resolve_css_property_alias("word-wrap"), "overflow-wrap");

    let placement = place_table_cells(&[TableSlotGroupInput {
        id: 1,
        rows: vec![
            TableSlotRowInput {
                id: 10,
                cells: vec![
                    TableSlotCellInput {
                        id: 100,
                        col_span: 1,
                        row_span: 0, // spans downward through entire group
                    },
                    TableSlotCellInput {
                        id: 101,
                        col_span: 2,
                        row_span: 1,
                    },
                ],
            },
            TableSlotRowInput {
                id: 11,
                cells: vec![TableSlotCellInput {
                    id: 102,
                    col_span: 2,
                    row_span: 1,
                }],
            },
        ],
    }])
    .unwrap();
    assert_eq!(placement.column_count, 3);
    assert_eq!(placement.row_count, 2);
    assert_eq!(
        placement.cells[0],
        TableSlotCell {
            id: 100,
            col_start: 0,
            col_end: 1,
            row_start: 0,
            row_end: 2,
        }
    );
    assert_eq!(
        placement.cells[2],
        TableSlotCell {
            id: 102,
            col_start: 1,
            col_end: 3,
            row_start: 1,
            row_end: 2,
        }
    );
}

#[test]
fn font_metrics_font_style_slope_and_text_transform_style_work() {
    use agent_browser_layout::{
        font_style_slope, native_font_x_height, parse_font_style, parse_text_transform_style,
    };

    let xh = native_font_x_height(16.0, 400.0).unwrap();
    assert!((xh - 10.0).abs() < 1e-4);
    assert_eq!(parse_font_style("ITALIC"), Some("italic"));
    assert!((font_style_slope("oblique").unwrap() - 14.0f32.to_radians().tan()).abs() < 1e-5);
    assert_eq!(
        parse_text_transform_style("full-size-kana uppercase full-width"),
        Some("uppercase full-width full-size-kana".to_owned())
    );
}

#[test]
fn css_length_math_and_custom_property_resolution_cache_work() {
    use agent_browser_layout::{
        CustomPropertyResolutionCache, evaluate_css_length_math, split_length_components,
    };
    use std::collections::BTreeMap;

    assert_eq!(
        split_length_components("calc(10px + 5px) min(20px, 50%)"),
        Some(vec![
            "calc(10px + 5px)".to_owned(),
            "min(20px, 50%)".to_owned(),
        ])
    );
    let calc_px = evaluate_css_length_math(
        "calc(50% - 20px + 2rem)",
        400.0,
        16.0,
        16.0,
        (1280.0, 720.0),
    )
    .unwrap();
    assert!((calc_px - 212.0).abs() < 1e-4);

    let clamped =
        evaluate_css_length_math("clamp(100px, 50vw, 300px)", 0.0, 16.0, 16.0, (800.0, 600.0))
            .unwrap();
    assert!((clamped - 300.0).abs() < 1e-4);

    let mut cache = CustomPropertyResolutionCache::new(16);
    let mut parent = BTreeMap::new();
    parent.insert("--brand".to_owned(), "#2d8cff".to_owned());
    let decls = vec![("--spacing".to_owned(), "12px".to_owned())];
    let r1 = cache.resolve(&decls, &parent);
    let r2 = cache.resolve(&decls, &parent);
    assert_eq!(r1, r2);
    assert_eq!(cache.retained_len(), 1);
    assert_eq!(r1.get("--brand").map(String::as_str), Some("#2d8cff"));
    assert_eq!(r1.get("--spacing").map(String::as_str), Some("12px"));
}

#[test]
fn collapsed_table_border_conflict_resolution_follows_css21_rules() {
    use agent_browser_layout::{
        CollapsedBorderCandidate, CollapsedBorderStyle, resolve_collapsed_border_winner,
    };

    let cell_border = CollapsedBorderCandidate {
        style: CollapsedBorderStyle::Solid,
        width: 2.0,
        color: [255, 0, 0, 255],
        owner_id: 10,
        role_priority: 6,
    };
    let table_wider = CollapsedBorderCandidate {
        style: CollapsedBorderStyle::Dashed,
        width: 4.0,
        color: [0, 0, 255, 255],
        owner_id: 1,
        role_priority: 1,
    };
    let hidden = CollapsedBorderCandidate {
        style: CollapsedBorderStyle::Hidden,
        width: 1.0,
        color: [0, 0, 0, 255],
        owner_id: 11,
        role_priority: 5,
    };

    // Wider border beats narrower border even with lower role priority
    assert_eq!(
        resolve_collapsed_border_winner(&cell_border, &table_wider).owner_id,
        1
    );
    // border-style: hidden suppresses all borders on that edge
    let suppressed = resolve_collapsed_border_winner(&table_wider, &hidden);
    assert_eq!(suppressed.style, CollapsedBorderStyle::Hidden);
    assert_eq!(suppressed.width, 0.0);
}

#[test]
fn rounded_box_overlap_scaling_insets_and_hit_testing_work() {
    use agent_browser_layout::{
        CornerRadius, EdgeSizes, create_rounded_box, inset_rounded_box, rounded_box_contains,
    };

    // 100x40 box with 80px horizontal radii on top -> scaled by 100 / 160 = 0.625 -> 50px each
    let r = CornerRadius {
        horizontal: 80.0,
        vertical: 20.0,
    };
    let rbox = create_rounded_box(0.0, 0.0, 100.0, 40.0, [r, r, r, r]);
    assert!((rbox.radii[0].horizontal - 50.0).abs() < 1e-4);
    assert!(!rounded_box_contains(&rbox, 1.0, 1.0)); // clipped outside top-left ellipse
    assert!(rounded_box_contains(&rbox, 50.0, 20.0)); // inside center

    let inner = inset_rounded_box(
        &rbox,
        EdgeSizes {
            top: 4.0,
            right: 4.0,
            bottom: 4.0,
            left: 4.0,
        },
    );
    assert!((inner.width - 92.0).abs() < 1e-4);
    assert!((inner.radii[0].horizontal - 46.0).abs() < 1e-4);
}

#[test]
fn atomic_inline_baseline_disclosure_marker_and_text_font_extent_work() {
    use agent_browser_layout::{
        AtomicInlineBlockMetrics, DisclosureMarker, atomic_inline_baseline, disclosure_marker_text,
        text_font_extent,
    };

    assert_eq!(
        atomic_inline_baseline(&AtomicInlineBlockMetrics {
            border_box_height: 30.0,
            margin_top: 4.0,
            margin_bottom: 6.0,
            baseline: None,
        }),
        36.0
    );
    assert_eq!(
        disclosure_marker_text(&DisclosureMarker {
            marker_type: "decimal-leading-zero".to_owned(),
            ordinal: Some(7),
        })
        .unwrap(),
        Some("07. ".to_owned())
    );
    let ext = text_font_extent(16.0, None);
    assert_eq!(ext.advance, 10.0);
    assert_eq!(ext.ascent, 14.0);
    assert_eq!(ext.above, 16.0);
    assert_eq!(ext.below, 4.0);
}

#[test]
fn inline_edge_middle_image_alt_markdown_outline_and_color_scheme_work() {
    use agent_browser_layout::{
        ColorSchemePreference, InlineMiddleBox, describe_image_alternative, effective_color_scheme,
        inline_edge_extents, inline_middle_baseline, outline_markdown_source,
        validate_color_scheme_preference,
    };

    let edge = inline_edge_extents(12.0, 4.0, 20.0, 18.0);
    assert_eq!(edge.above, 14.0);
    assert_eq!(edge.below, 6.0);
    assert_eq!(edge.height, 20.0);

    let mid = inline_middle_baseline(
        16.0,
        400,
        "sans-serif",
        InlineMiddleBox {
            border_box_height: 20.0,
            margin_top: 2.0,
            margin_bottom: 2.0,
        },
    )
    .unwrap();
    assert!((mid - 15.0).abs() < 1e-4);

    let alt = describe_image_alternative("  Speaker   View  ", 16.0).unwrap();
    assert_eq!(alt.text, "Speaker View");
    assert_eq!(alt.width, 120.0);
    assert_eq!(alt.height, 16.0);

    let md = "---\ntitle: Spec\n---\n# Heading One #\n```rust\n# Not a heading\n```\n## Subheading\nText";
    let outline = outline_markdown_source(md).unwrap();
    assert_eq!(outline.leading_metadata_lines, 3);
    assert_eq!(outline.matched_headings, 2);
    assert_eq!(outline.entries[0].title, "Heading One");
    assert_eq!(outline.entries[0].start_line, 4);
    assert_eq!(outline.entries[0].end_line, 9);
    assert_eq!(outline.entries[1].title, "Subheading");

    let pref = validate_color_scheme_preference(Some("dark")).unwrap();
    assert_eq!(effective_color_scheme(pref), ColorSchemePreference::Dark);
    assert_eq!(
        effective_color_scheme(validate_color_scheme_preference(None).unwrap()),
        ColorSchemePreference::Light
    );
}

#[test]
fn overflow_policy_predicates_and_scrollport_detection_work() {
    use agent_browser_layout::{
        OverflowStyle, OverflowValue, clips_overflow, establishes_scrollport, overflow_box_display,
        scrolls_overflow, user_scrolls_overflow,
    };

    assert!(!clips_overflow(OverflowValue::Visible));
    assert!(clips_overflow(OverflowValue::Clip));
    assert!(!scrolls_overflow(OverflowValue::Clip));
    assert!(scrolls_overflow(OverflowValue::Hidden));
    assert!(!user_scrolls_overflow(OverflowValue::Hidden));
    assert!(user_scrolls_overflow(OverflowValue::Auto));
    assert!(establishes_scrollport(OverflowStyle {
        x: OverflowValue::Visible,
        y: OverflowValue::Scroll,
    }));
    assert!(overflow_box_display("inline-flex"));
    assert!(!overflow_box_display("inline"));
}

#[test]
fn relative_insets_and_replaced_element_aspect_ratio_sizing_work() {
    use agent_browser_layout::{resolve_relative_insets, resolve_replaced_size};

    let (left, top) = resolve_relative_insets("auto", "10%", "12px", "auto", 200.0, Some(100.0));
    assert_eq!(left, -20.0);
    assert_eq!(top, 12.0);

    let size = resolve_replaced_size(
        1920.0,
        1080.0,
        Some(320.0),
        None,
        0.0,
        None,
        0.0,
        None,
        4.0,
        4.0,
        true,
    )
    .unwrap();
    assert_eq!(size.content_width, 320.0);
    assert_eq!(size.content_height, 180.0);
    assert_eq!(size.border_box_width, 324.0);
    assert_eq!(size.border_box_height, 184.0);
}

#[test]
fn shrink_to_fit_width_word_spacing_and_sticky_axis_offset_work() {
    use agent_browser_layout::{
        resolve_shrink_to_fit_box_width, sticky_axis_offset, word_spacing_advance,
    };

    let stf =
        resolve_shrink_to_fit_box_width(300.0, 120.0, 400.0, None, 0.0, Some(250.0), 10.0, 20.0)
            .unwrap();
    assert_eq!(stf.available_width, 270.0);
    assert_eq!(stf.tentative_content_width, 270.0);
    assert_eq!(stf.content_width, 250.0);
    assert_eq!(stf.clamped_by, "max-width");

    assert_eq!(word_spacing_advance(' ', 5.0, 3.0).unwrap(), 8.0);
    assert_eq!(word_spacing_advance('A', 5.0, 3.0).unwrap(), 5.0);
    assert!(word_spacing_advance(' ', 5.0, -6.0).is_err());

    let offset = sticky_axis_offset(Some(10.0), None, 50.0, 200.0, 30.0, 40.0, 20.0, 300.0);
    assert_eq!(offset, 30.0);
}

#[test]
fn css_interaction_pointer_events_and_cursor_keywords_work() {
    use agent_browser_layout::{
        compute_cursor, compute_pointer_events, is_css_interaction_property,
        parse_interaction_value,
    };

    assert!(is_css_interaction_property("pointer-events"));
    assert!(is_css_interaction_property("cursor"));
    assert_eq!(
        parse_interaction_value(" POINTER ", "cursor"),
        Some("pointer".to_owned())
    );
    assert_eq!(parse_interaction_value("hand", "cursor"), None);
    assert_eq!(compute_pointer_events(Some("none"), "auto"), "none");
    assert_eq!(compute_pointer_events(Some("inherit"), "none"), "none");
    assert_eq!(compute_cursor(Some("grab"), "auto"), "grab");
}

#[test]
fn fieldset_and_legend_user_agent_defaults_work() {
    use agent_browser_layout::{fieldset_box_defaults, fieldset_paint_defaults};

    let fs_box = fieldset_box_defaults("fieldset").unwrap();
    assert!(fs_box.contains(&("min-width", "min-content")));
    let leg_box = fieldset_box_defaults("legend").unwrap();
    assert_eq!(
        leg_box,
        vec![("padding-left", "2px"), ("padding-right", "2px")]
    );
    let fs_paint = fieldset_paint_defaults("fieldset").unwrap();
    assert_eq!(fs_paint.len(), 4);
    assert!(fieldset_paint_defaults("legend").is_none());
}

#[test]
fn markdown_html_document_prefix_detects_html5_scaffold() {
    use agent_browser_layout::markdown_html_document_prefix;

    assert_eq!(
        markdown_html_document_prefix("<!DOCTYPE html><html><body># Not Markdown"),
        Some(27)
    );
    assert_eq!(
        markdown_html_document_prefix("# Pure Markdown\n<!DOCTYPE html>"),
        None
    );
}

#[test]
fn text_transform_word_spacing_text_indent_and_table_slot_placement_work() {
    use agent_browser_layout::{
        TableSlotCellInput, TableSlotGroupInput, TableSlotRowInput, parse_text_indent,
        parse_text_transform, place_table_cells, resolve_text_indent_px, word_spacing_advance,
    };

    assert_eq!(
        parse_text_transform("full-width UPPERCASE"),
        Some("uppercase full-width".to_owned())
    );
    assert_eq!(parse_text_transform("none"), Some("none".to_owned()));
    assert!(parse_text_transform("uppercase lowercase").is_none());

    assert_eq!(word_spacing_advance(' ', 8.0, 4.0).unwrap(), 12.0);
    assert_eq!(word_spacing_advance('A', 8.0, 4.0).unwrap(), 8.0);
    assert!(word_spacing_advance(' ', 4.0, -10.0).is_err());

    assert_eq!(
        parse_text_indent("each-line 20% hanging"),
        Some("20% hanging each-line".to_owned())
    );
    let (size, hanging, each_line) = resolve_text_indent_px("10% hanging", 300.0).unwrap();
    assert_eq!(size, 30.0);
    assert!(hanging);
    assert!(!each_line);

    let placement = place_table_cells(&[TableSlotGroupInput {
        id: 1,
        rows: vec![
            TableSlotRowInput {
                id: 10,
                cells: vec![
                    TableSlotCellInput {
                        id: 100,
                        col_span: 1,
                        row_span: 2,
                    },
                    TableSlotCellInput {
                        id: 101,
                        col_span: 2,
                        row_span: 1,
                    },
                ],
            },
            TableSlotRowInput {
                id: 11,
                cells: vec![TableSlotCellInput {
                    id: 102,
                    col_span: 2,
                    row_span: 1,
                }],
            },
        ],
    }])
    .unwrap();
    assert_eq!(placement.column_count, 3);
    assert_eq!(placement.row_count, 2);
    assert_eq!(placement.cells[2].col_start, 1);
    assert_eq!(placement.cells[2].col_end, 3);
}

#[test]
fn paginate_document_pdf_clips_avoids_splitting_text_lines() {
    use agent_browser_layout::{PdfClipRect, paginate_document_pdf_clips};

    // Viewport is 800x100, content is 250px tall, with a line spanning y=92..108
    let clips = paginate_document_pdf_clips(800, 100, 250.0, &[(92.0, 108.0)]).unwrap();
    assert_eq!(
        clips,
        vec![
            PdfClipRect {
                x: 0,
                y: 0,
                width: 800,
                height: 92
            },
            PdfClipRect {
                x: 0,
                y: 92,
                width: 800,
                height: 100
            },
            PdfClipRect {
                x: 0,
                y: 192,
                width: 800,
                height: 58
            },
        ]
    );
}

#[test]
fn generated_content_value_and_display_blockification_work() {
    use agent_browser_layout::{generated_content_value, resolve_generated_content_display};

    assert_eq!(generated_content_value(Some("inherit"), "\"*\""), "\"*\"");
    assert_eq!(generated_content_value(Some("unset"), "\"*\""), "normal");
    assert_eq!(
        resolve_generated_content_display(Some("inline"), "block", "flex", "static"),
        Some(("block".to_owned(), None))
    );
    assert_eq!(
        resolve_generated_content_display(Some("inline"), "block", "block", "absolute"),
        Some(("block".to_owned(), Some("inline".to_owned())))
    );
}

#[test]
fn image_checksums_and_markdown_source_links_work() {
    use agent_browser_layout::{
        MarkdownSourceLinkEntry, adler32_checksum, crc32_checksum, extract_markdown_source_links,
    };

    assert_eq!(crc32_checksum(b"123456789"), 0xcbf4_3926);
    assert_eq!(adler32_checksum(b"Wikipedia"), 0x11e6_0398);

    let md = "# Standup\nJoin [Quora Zoom](https://quora.zoom.us/j/7982110526) or <https://app.zoom.us/wc/join>.\n```\n[Ignored](https://example.com)\n```\n![Avatar](https://example.com/a.png)\n";
    let links = extract_markdown_source_links(md);
    assert_eq!(
        links,
        vec![
            MarkdownSourceLinkEntry {
                label: "Quora Zoom".to_owned(),
                destination: "https://quora.zoom.us/j/7982110526".to_owned(),
                line: 2,
                column: 6,
            },
            MarkdownSourceLinkEntry {
                label: "https://app.zoom.us/wc/join".to_owned(),
                destination: "https://app.zoom.us/wc/join".to_owned(),
                line: 2,
                column: 58,
            },
        ]
    );
}

#[test]
fn out_of_flow_axis_and_overflow_clip_chain_work() {
    use agent_browser_layout::{
        NATIVE_EXPOSED_COLOR_DEPTH, NATIVE_RASTER_COMPONENT_BITS, OverflowClipNode, OverflowRect,
        intersect_overflow_clip_chain, native_motion_preference, resolve_out_of_flow_axis,
    };

    assert_eq!(NATIVE_RASTER_COMPONENT_BITS, 8);
    assert_eq!(NATIVE_EXPOSED_COLOR_DEPTH, 24);
    assert_eq!(
        native_motion_preference(),
        ("native-ua-motion-preference", "no-preference")
    );

    let centered =
        resolve_out_of_flow_axis(Some(10.0), Some(10.0), 100.0, 200.0, None, None, false).unwrap();
    assert!((centered.margin_start - 40.0).abs() < 1e-6);
    assert!((centered.offset - 50.0).abs() < 1e-6);

    let clipped = intersect_overflow_clip_chain(
        &[OverflowClipNode {
            rect: OverflowRect {
                x: 10.0,
                y: 20.0,
                width: 80.0,
                height: 60.0,
            },
            clip_x: true,
            clip_y: true,
        }],
        OverflowRect {
            x: 0.0,
            y: 0.0,
            width: 50.0,
            height: 50.0,
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        clipped,
        OverflowRect {
            x: 10.0,
            y: 20.0,
            width: 40.0,
            height: 30.0,
        }
    );
}

#[test]
fn relative_insets_and_flex_static_position_work() {
    use agent_browser_layout::{resolve_flex_static_position, resolve_relative_insets};

    assert_eq!(
        resolve_relative_insets("12px", "99px", "auto", "8px", 200.0, Some(100.0)),
        (12.0, -8.0)
    );

    let (left, top) = resolve_flex_static_position(
        10.0, 20.0, 200.0, 100.0, 60.0, 40.0, "row", "nowrap", "center", "flex-end", "auto", true,
        true,
    )
    .unwrap();
    assert!((left - 80.0).abs() < 1e-6);
    assert!((top - 80.0).abs() < 1e-6);
}

#[test]
fn plan_pairwise_letter_spacing_averages_adjacent_runs() {
    use agent_browser_layout::{TextSpacingSegment, plan_pairwise_letter_spacing};

    let plan = plan_pairwise_letter_spacing(&[
        TextSpacingSegment {
            id: 1,
            text: "A".to_owned(),
            white_space: "normal".to_owned(),
            letter_spacing: 2.0,
        },
        TextSpacingSegment {
            id: 2,
            text: "B".to_owned(),
            white_space: "normal".to_owned(),
            letter_spacing: 6.0,
        },
    ]);
    assert_eq!(plan, vec![(1, 0, 4.0)]);
}

#[test]
fn resolve_flex_intrinsic_contribution_respects_basis_and_edges() {
    use agent_browser_layout::resolve_flex_intrinsic_contribution;

    let contrib = resolve_flex_intrinsic_contribution(
        40.0,
        100.0,
        true,
        Some(80.0),
        None,
        None,
        Some(60.0),
        0.0,
        1.0,
        10.0,
        5.0,
        5.0,
        false,
        false,
    )
    .unwrap();
    assert!((contrib - 80.0).abs() < 1e-6);
}

#[test]
fn jpeg_idct_and_sampling_work() {
    use agent_browser_layout::{
        NATIVE_HEADLESS_DEVICE_PIXEL_RATIO, inverse_jpeg_block, jpeg_sampling_working_bytes,
        scale_jpeg_quantization, upsample_jpeg_sample_row,
    };

    assert_eq!(NATIVE_HEADLESS_DEVICE_PIXEL_RATIO, 1);
    let q = [16u16; 64];
    let scaled = scale_jpeg_quantization(&q);
    let coeffs = [0i32; 64];
    let block = inverse_jpeg_block(&coeffs, &scaled);
    assert!(block.iter().all(|&b| b == 128));

    assert_eq!(jpeg_sampling_working_bytes(100, 2, 2, 2, 2), 0);
    assert_eq!(jpeg_sampling_working_bytes(100, 1, 2, 2, 2), 3300);
    let row = upsample_jpeg_sample_row(&[10, 30], 4, 1, 2);
    assert_eq!(row.len(), 4);
    assert_eq!(row[0], 10);
    assert_eq!(row[3], 30);
}

#[test]
fn resolve_outside_marker_rect_positions_marker_left_of_border_box() {
    use agent_browser_layout::resolve_outside_marker_rect;

    let rect = resolve_outside_marker_rect(3, 40.0, 20.0, 34.0, 12.0, 16.0, 16.0);
    assert!((rect.x - 24.0).abs() < 1e-6);
    assert!((rect.offset_y - 2.0).abs() < 1e-6);
    assert!((rect.y - 22.0).abs() < 1e-6);
}

#[test]
fn apply_opacity_layer_alpha_scales_and_clears_zero_alpha_pixels() {
    use agent_browser_layout::apply_opacity_layer_alpha;

    let mut pixels = vec![200, 100, 50, 100, 200, 100, 50, 1];
    apply_opacity_layer_alpha(&mut pixels, 0.2).unwrap();
    assert_eq!(pixels, vec![200, 100, 50, 20, 0, 0, 0, 0]);
}

#[test]
fn project_collapsed_table_borders_and_source_glyph_coordinates_work() {
    use agent_browser_layout::{
        CollapsedBorderSegmentInput, project_collapsed_table_borders,
        source_glyph_coordinates_equal,
    };

    assert!(source_glyph_coordinates_equal(10.0, 10.0 + f64::EPSILON));
    assert!(!source_glyph_coordinates_equal(10.0, 10.01));

    let paints = project_collapsed_table_borders(
        1,
        1,
        &[0.0],
        100.0,
        &[0.0],
        40.0,
        &[
            CollapsedBorderSegmentInput {
                horizontal: true,
                row: 0,
                column: 0,
                width: 2.0,
                owner_kind: "cell".to_owned(),
                owner_id: 1,
                color: [0, 0, 0, 255],
            },
            CollapsedBorderSegmentInput {
                horizontal: false,
                row: 0,
                column: 0,
                width: 4.0,
                owner_kind: "table".to_owned(),
                owner_id: 2,
                color: [255, 0, 0, 255],
            },
        ],
    )
    .unwrap();
    assert_eq!(paints.len(), 2);
    // Width 2.0 horizontal segment comes first and extends by half of vertical width (4.0 / 2 = 2.0)
    assert!((paints[0].x - -2.0).abs() < 1e-6);
    assert!((paints[0].width - 102.0).abs() < 1e-6);
}

#[test]
fn resolve_text_decoration_geometry_computes_thickness_and_offsets() {
    use agent_browser_layout::resolve_text_decoration_geometry;

    let geom = resolve_text_decoration_geometry("medium", "auto", 16.0, 800.0, 1000.0, 8.0);
    assert!((geom.thickness - 3.0).abs() < 1e-6);
    assert!((geom.underline_offset - 1.0).abs() < 1e-6);
    assert!((geom.overline_offset - -12.8).abs() < 1e-6);
    assert!((geom.strike_offset - -4.0).abs() < 1e-6);
}

#[test]
fn outline_geometry_and_rounded_border_side_classification_work() {
    use agent_browser_layout::{
        classify_rounded_border_side, is_outline_stroke_pixel_covered, resolve_outline_box_geometry,
    };

    let geom = resolve_outline_box_geometry(10.0, 20.0, 100.0, 50.0, "double", 3.0, 2.0).unwrap();
    assert!((geom.x - 5.0).abs() < 1e-6);
    assert!((geom.outer_width - 110.0).abs() < 1e-6);
    assert!(is_outline_stroke_pixel_covered("double", 3.0, 0.5, 10.0));
    assert!(!is_outline_stroke_pixel_covered("double", 3.0, 1.5, 10.0));

    let side = classify_rounded_border_side(
        0.0,
        0.0,
        100.0,
        100.0,
        [(10.0, 10.0); 4],
        [4.0, 4.0, 4.0, 4.0],
        50.0,
        1.0,
    );
    assert_eq!(side, Some(0)); // top border
}

#[test]
fn unicode_casing_text_transform_word_spacing_and_utf8_byte_length_work() {
    use agent_browser_layout::{
        UNICODE_CASING_VERSION, apply_text_transform_mode, parse_text_transform,
        unicode_titlecase_mapping, utf8_byte_length, word_spacing_advance,
    };

    assert_eq!(UNICODE_CASING_VERSION, "16.0.0");
    assert_eq!(unicode_titlecase_mapping('ß'), Some("Ss"));
    assert_eq!(unicode_titlecase_mapping('ﬀ'), Some("Ff"));

    assert_eq!(
        parse_text_transform(" full-width  capitalize "),
        Some("capitalize full-width".to_owned())
    );
    assert_eq!(parse_text_transform("none"), Some("none".to_owned()));
    assert_eq!(parse_text_transform("uppercase lowercase"), None);

    assert_eq!(
        apply_text_transform_mode("ßeta ﬀlow", "capitalize").unwrap(),
        "Sseta Fflow"
    );
    assert_eq!(
        apply_text_transform_mode("zoom audio", "uppercase").unwrap(),
        "ZOOM AUDIO"
    );

    assert_eq!(word_spacing_advance(' ', 4.0, 2.5).unwrap(), 6.5);
    assert_eq!(word_spacing_advance('A', 8.0, 2.5).unwrap(), 8.0);
    assert!(word_spacing_advance('\u{1361}', 4.0, 2.0).is_err());

    assert_eq!(utf8_byte_length("Zoom ß 😀"), 12);
}

#[test]
fn compress_zlib_stored_and_paint_canvas_rgba_subrect_work() {
    use agent_browser_layout::{compress_zlib_stored, paint_canvas_rgba_subrect};

    let res = compress_zlib_stored(b"zoom-audio-frame").unwrap();
    assert_eq!(res.mode, "stored");
    assert_eq!(res.literals, 16);
    assert_eq!(&res.bytes[0..2], &[0x78, 0x01]);
    assert_eq!(&res.bytes[7..23], b"zoom-audio-frame");

    let src = [255u8, 0, 0, 255];
    let mut dst = [0u8, 0, 255, 255];
    paint_canvas_rgba_subrect(
        &mut dst,
        1,
        1,
        &src,
        1,
        1,
        [0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0],
        0.5,
    );
    assert!(dst[0] > 100 && dst[2] > 100 && dst[3] == 255);
}

#[test]
fn compute_element_offsets_and_element_sizes_work() {
    use agent_browser_layout::{compute_element_offsets, compute_element_sizes};

    let offsets = compute_element_offsets(false, 45.0, 82.0, Some((7, 10.0, 20.0, 2.0, 3.0)));
    assert_eq!(offsets.offset_parent, Some(7));
    assert_eq!(offsets.offset_left, 33);
    assert_eq!(offsets.offset_top, 59);

    let sizes = compute_element_sizes(
        true, 200.0, 100.0, 16.0, 12.0, 2.0, 2.0, 3.0, 3.0, 200.0, 100.0,
    );
    assert_eq!(sizes.client_width, 196);
    assert_eq!(sizes.client_height, 94);
    assert_eq!(sizes.client_left, 2);
    assert_eq!(sizes.client_top, 3);
    assert_eq!(sizes.offset_width, 200);
    assert_eq!(sizes.offset_height, 100);
}

#[test]
fn decompress_zlib_stored_and_broken_image_alternative_text_work() {
    use agent_browser_layout::{
        broken_image_alternative_text, compress_zlib_stored, decompress_zlib_stored,
    };

    let compressed = compress_zlib_stored(b"zoom-pcm-audio-payload").unwrap();
    let inflated = decompress_zlib_stored(&compressed.bytes).unwrap();
    assert_eq!(inflated.bytes, b"zoom-pcm-audio-payload");
    assert_eq!(inflated.blocks, 1);

    assert_eq!(
        broken_image_alternative_text(
            "img",
            Some("Participant Avatar"),
            false,
            false,
            false,
            false,
            true
        ),
        Some("Participant Avatar".to_owned())
    );
    assert_eq!(
        broken_image_alternative_text("img", Some(""), false, false, false, false, true),
        None
    );
}

#[test]
fn text_grapheme_boundaries_and_consolidate_source_glyphs_work() {
    use agent_browser_layout::{
        SourceGlyphRun, consolidate_source_glyphs, source_glyph_coordinates_equal,
        text_grapheme_boundaries,
    };

    let boundaries = text_grapheme_boundaries("e\u{0301}x").unwrap();
    assert_eq!(boundaries, vec![0, 2, 3]);
    assert!(source_glyph_coordinates_equal(10.0, 10.0 + f64::EPSILON));

    let runs = vec![
        SourceGlyphRun {
            reference: "e1".to_owned(),
            formatting_id: 1,
            offset: 0,
            code_units: 1,
            line: 0,
            x: 10.0,
            y: 20.0,
            advance: 6.0,
            font_size: 16.0,
            visible: true,
            supported: true,
            transformed: true,
        },
        SourceGlyphRun {
            reference: "e1".to_owned(),
            formatting_id: 1,
            offset: 0,
            code_units: 1,
            line: 0,
            x: 16.0,
            y: 20.0,
            advance: 6.0,
            font_size: 16.0,
            visible: true,
            supported: true,
            transformed: true,
        },
    ];
    let merged = consolidate_source_glyphs(&runs).unwrap();
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].advance, 12.0);
}

#[test]
fn captioned_table_width_and_table_cell_percentage_contribution_work() {
    use agent_browser_layout::{resolve_captioned_table_width, table_cell_percentage_contribution};

    let width = resolve_captioned_table_width(
        None, false, 12.0, 4.0, None, None, 500.0, 120.0, 320.0, 200.0,
    );
    assert_eq!(width.content_width, 320.0);
    assert_eq!(width.border_box_width, 336.0);

    let contrib = table_cell_percentage_contribution(1, 2, 80.0, 160.0, 12.0, Some(50.0), false);
    assert_eq!(contrib.min_content, 92.0);
    assert_eq!(contrib.max_content, 172.0);
    assert_eq!(contrib.percentage, Some(0.5));
    assert_eq!(contrib.percentage_offset, 12.0);
}

#[test]
fn evaluate_double_click_sequence_tracks_default_actions_and_cancellation() {
    use agent_browser_layout::{DoubleClickAttempt, evaluate_double_click_sequence};

    let summary = evaluate_double_click_sequence(
        DoubleClickAttempt {
            detail: 1,
            interaction: true,
            canceled: false,
            default_action: None,
        },
        DoubleClickAttempt {
            detail: 2,
            interaction: true,
            canceled: true,
            default_action: None,
        },
        false,
        false,
    )
    .unwrap();
    assert!(summary.completed_double_click);
    assert!(summary.canceled);
}

#[test]
fn resolve_editable_caret_anchor_checks_focus_collapse_and_transparency() {
    use agent_browser_layout::{EditableCaretStatus, resolve_editable_caret_anchor};

    let (status, anchor) = resolve_editable_caret_anchor(
        true,
        true,
        true,
        "e5",
        4,
        24.0,
        12.0,
        18.0,
        [10, 20, 30, 255],
    );
    assert_eq!(status, EditableCaretStatus::Ready);
    assert_eq!(anchor.unwrap().height, 18.0);
    assert_eq!(
        resolve_editable_caret_anchor(true, true, true, "e5", 4, 24.0, 12.0, 18.0, [0, 0, 0, 0]).0,
        EditableCaretStatus::Transparent
    );
}

#[test]
fn compute_element_scroll_metrics_clamps_to_scrollport_overflow() {
    use agent_browser_layout::compute_element_scroll_metrics;

    let metrics =
        compute_element_scroll_metrics(200.0, 150.0, 480.0, 600.0, 500.0, 220.0, true, true);
    assert_eq!(metrics.scroll_width, 480);
    assert_eq!(metrics.scroll_height, 600);
    assert_eq!(metrics.scroll_left, 280);
    assert_eq!(metrics.scroll_top, 220);

    let non_scrolling =
        compute_element_scroll_metrics(200.0, 150.0, 480.0, 600.0, 50.0, 50.0, false, false);
    assert_eq!(non_scrolling.scroll_left, 0);
    assert_eq!(non_scrolling.scroll_top, 0);
}

#[test]
fn resolve_flex_line_items_distributes_grow_auto_margins_and_justify() {
    use agent_browser_layout::{FlexJustification, FlexLineItemInput, resolve_flex_line_items};

    let line = resolve_flex_line_items(
        &[
            FlexLineItemInput {
                base_size: 100.0,
                min_size: 50.0,
                max_size: None,
                grow: 1.0,
                shrink: 1.0,
                border_padding: 10.0,
                margin_start: Some(0.0),
                margin_end: Some(0.0),
            },
            FlexLineItemInput {
                base_size: 100.0,
                min_size: 50.0,
                max_size: None,
                grow: 3.0,
                shrink: 1.0,
                border_padding: 10.0,
                margin_start: Some(0.0),
                margin_end: Some(0.0),
            },
        ],
        420.0,
        20.0,
        FlexJustification::FlexStart,
    )
    .unwrap();

    assert_eq!(line.mode, "grow");
    assert_eq!(line.items[0].content_size, 145.0);
    assert_eq!(line.items[1].content_size, 235.0);
    assert_eq!(line.items[1].main_offset, 175.0);
}

#[test]
fn float_layout_context_places_left_right_and_clears_floats() {
    use agent_browser_layout::{
        FloatClear, FloatContainingBlock, FloatLayoutContext, FloatPlacementRequest, FloatSide,
        validate_flex_reflow_work_limit,
    };

    assert_eq!(validate_flex_reflow_work_limit(None).unwrap(), 12_000_000);

    let cb = FloatContainingBlock {
        left: 0.0,
        right: 300.0,
        top: 0.0,
    };
    let mut ctx = FloatLayoutContext::new();
    let f1 = ctx
        .place(FloatPlacementRequest {
            id: 1,
            side: FloatSide::Left,
            clear: FloatClear::None,
            containing_block: cb,
            minimum_top: 0.0,
            width: 100.0,
            height: 60.0,
        })
        .unwrap();
    assert_eq!(f1.left, 0.0);
    assert_eq!(f1.right, 100.0);

    let f2 = ctx
        .place(FloatPlacementRequest {
            id: 2,
            side: FloatSide::Right,
            clear: FloatClear::Left,
            containing_block: cb,
            minimum_top: 0.0,
            width: 80.0,
            height: 40.0,
        })
        .unwrap();
    assert_eq!(f2.top, 60.0);
    assert_eq!(f2.left, 220.0);
}

#[test]
fn grid_tracks_atomic_inline_and_gif_header_inspection_work() {
    use agent_browser_layout::{
        AtomicInlineMetrics, GridTrackDefinition, inspect_gif_header,
        resolve_atomic_inline_baseline, resolve_grid_tracks,
    };
    let tracks = resolve_grid_tracks(
        &[
            GridTrackDefinition::Fixed(100.0),
            GridTrackDefinition::Flex(1.0),
            GridTrackDefinition::Flex(2.0),
        ],
        420.0,
        10.0,
    )
    .unwrap();
    assert_eq!(tracks.len(), 3);
    assert_eq!(tracks[0].size, 100.0);
    assert_eq!(tracks[1].offset, 110.0);
    assert_eq!(tracks[1].size, 100.0);
    assert_eq!(tracks[2].offset, 220.0);
    assert_eq!(tracks[2].size, 200.0);

    let metrics = AtomicInlineMetrics {
        id: 1,
        border_box_width: 80.0,
        border_box_height: 24.0,
        margin_left: 0.0,
        margin_right: 0.0,
        margin_top: 2.0,
        margin_bottom: 4.0,
        baseline: None,
    };
    assert_eq!(resolve_atomic_inline_baseline(&metrics).unwrap(), 28.0);

    let gif = [b'G', b'I', b'F', b'8', b'9', b'a', 16, 0, 8, 0, 0x83, 0, 0];
    let header = inspect_gif_header(&gif).unwrap();
    assert_eq!(header.version, "89a");
    assert_eq!(header.width, 16);
    assert_eq!(header.height, 8);
    assert!(header.has_global_color_table);
    assert_eq!(header.global_color_table_entries, 16);
}

#[test]
fn inline_edge_extents_and_inline_middle_baseline_compute_correctly() {
    use agent_browser_layout::{
        GridTrackDefinition, InlineMiddleBox, grid_automatic_minimum, inline_edge_extents,
        inline_middle_baseline,
    };

    let extents = inline_edge_extents(12.0, 4.0, 20.0, 18.0);
    assert_eq!(extents.above, 14.0);
    assert_eq!(extents.below, 6.0);
    assert_eq!(extents.height, 20.0);

    let mid = inline_middle_baseline(
        16.0,
        400,
        "sans-serif",
        InlineMiddleBox {
            border_box_height: 20.0,
            margin_top: 2.0,
            margin_bottom: 2.0,
        },
    )
    .unwrap();
    assert!(mid > 12.0);

    let auto_min = grid_automatic_minimum(
        &[
            GridTrackDefinition::Auto(0.0),
            GridTrackDefinition::Fixed(100.0),
        ],
        0,
        2,
        180.0,
        12.0,
        8.0,
        false,
    )
    .unwrap();
    assert_eq!(auto_min, 180.0);
}

#[test]
fn jpeg_sampling_and_stacking_context_order_work() {
    use agent_browser_layout::{
        StackingContextItem, jpeg_sampling_working_bytes, resample_jpeg_row,
        sort_stacking_context_items,
    };

    assert_eq!(jpeg_sampling_working_bytes(64, 2, 2, 2, 2), 0);
    assert_eq!(jpeg_sampling_working_bytes(64, 1, 2, 2, 2), 64 * 33);
    let row = resample_jpeg_row(&[10, 110], 2, 4, 1, 2).unwrap();
    assert_eq!(row.len(), 4);
    assert!(row[0] <= row[1] && row[1] <= row[2] && row[2] <= row[3]);

    let sorted = sort_stacking_context_items(&[
        StackingContextItem {
            id: 1,
            z_index: 10,
            tree_order: 0,
            is_positioned_or_context: true,
        },
        StackingContextItem {
            id: 2,
            z_index: 0,
            tree_order: 1,
            is_positioned_or_context: false,
        },
        StackingContextItem {
            id: 3,
            z_index: -5,
            tree_order: 2,
            is_positioned_or_context: true,
        },
    ]);
    assert_eq!(
        sorted.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![3, 2, 1]
    );
}

#[test]
fn editable_selection_protection_and_flex_main_work_limit_work() {
    use agent_browser_layout::{
        EDITABLE_SELECTION_BACKGROUND_RGBA, FlexMainConstraints, is_protected_selection_tag,
        validate_flex_main_work_limit,
    };
    assert_eq!(EDITABLE_SELECTION_BACKGROUND_RGBA, [179, 215, 255, 255]);
    assert!(is_protected_selection_tag("textarea"));
    assert!(!is_protected_selection_tag("span"));

    let limit = validate_flex_main_work_limit(
        FlexMainConstraints {
            content_width: 640.0,
            content_height: Some(480.0),
        },
        Some(500_000),
    )
    .unwrap();
    assert_eq!(limit, 500_000);
}

#[test]
fn scroll_into_view_options_and_axis_projection_work() {
    use agent_browser_layout::{
        ScrollAlignment, normalize_scroll_into_view_options, resolve_scroll_into_view_axis,
    };
    let opts = normalize_scroll_into_view_options(Some(false));
    assert_eq!(opts.block, ScrollAlignment::End);
    assert_eq!(opts.inline, ScrollAlignment::Nearest);

    let next_y =
        resolve_scroll_into_view_axis(ScrollAlignment::Nearest, 100.0, 400.0, 600.0, 50.0, 2000.0);
    assert_eq!(next_y, 250.0);
}

#[test]
fn style_selector_cache_stores_and_enforces_limits() {
    use agent_browser_dom::NodeId;
    use agent_browser_layout::StyleSelectorCache;

    let mut cache = StyleSelectorCache::new();
    assert!(cache.is_empty());
    cache.set("button.zm-btn", vec![NodeId(1), NodeId(4), NodeId(9)]);
    assert_eq!(
        cache.get("button.zm-btn"),
        Some(&[NodeId(1), NodeId(4), NodeId(9)][..])
    );
    assert_eq!(cache.len(), 1);
}

#[test]
fn table_column_and_row_sizing_distribute_space() {
    use agent_browser_layout::{
        TableColumnContribution, TableRowContribution, TableVerticalAlign,
        compute_table_column_sizing, compute_table_row_sizing,
    };

    let cols = compute_table_column_sizing(
        2,
        &[
            TableColumnContribution {
                column: 0,
                span: 1,
                min_content: 50.0,
                max_content: 100.0,
            },
            TableColumnContribution {
                column: 1,
                span: 1,
                min_content: 50.0,
                max_content: 100.0,
            },
        ],
        330.0,
        10.0,
    );
    assert_eq!(cols.sizes, vec![150.0, 150.0]);
    assert_eq!(cols.offsets, vec![10.0, 170.0]);
    assert_eq!(cols.used_width, 330.0);

    let rows = compute_table_row_sizing(
        2,
        &[
            TableRowContribution {
                id: 1,
                row: 0,
                span: 1,
                height: 24.0,
                baseline: None,
                vertical_align: TableVerticalAlign::Top,
            },
            TableRowContribution {
                id: 2,
                row: 0,
                span: 2,
                height: 60.0,
                baseline: None,
                vertical_align: TableVerticalAlign::Top,
            },
        ],
        4.0,
        None,
    );
    assert_eq!(rows.sizes, vec![40.0, 16.0]);
    assert_eq!(rows.used_height, 68.0);
}

#[test]
fn validate_snapshot_search_limits_enforces_bounds() {
    use agent_browser_layout::validate_snapshot_search_limits;

    let limits =
        validate_snapshot_search_limits("Join Meeting", Some(50), Some(2), Some(8192)).unwrap();
    assert_eq!(limits.max_results, 50);
    assert_eq!(limits.context, 2);
    assert_eq!(limits.max_bytes, 8192);
    assert!(validate_snapshot_search_limits("", None, None, None).is_err());
}

#[test]
fn css_diagnostics_import_limits_and_property_aliases_work() {
    use agent_browser_layout::{
        canonical_css_property, css_property_accessors, is_instrumented_css_diagnostic_code,
        validate_css_import_limits,
    };

    assert!(is_instrumented_css_diagnostic_code(
        "unimplemented-css-property"
    ));
    assert!(!is_instrumented_css_diagnostic_code("other-code"));
    assert_eq!(
        validate_css_import_limits(None, None, None).unwrap(),
        (524_288, 64, 4_000_000)
    );
    assert!(validate_css_import_limits(Some(0), None, None).is_err());
    assert_eq!(canonical_css_property("-webkit-box-sizing"), "box-sizing");
    assert_eq!(canonical_css_property("word-wrap"), "overflow-wrap");
    assert_eq!(
        css_property_accessors("-webkit-box-sizing"),
        vec!["-webkit-box-sizing", "WebkitBoxSizing", "webkitBoxSizing"]
    );
}

#[test]
fn table_cell_percentage_resolves_per_spec() {
    use agent_browser_layout::resolve_table_cell_percentage;

    assert_eq!(resolve_table_cell_percentage("25%"), Some(0.25));
    assert_eq!(resolve_table_cell_percentage("120px"), None);
    assert_eq!(resolve_table_cell_percentage("-10%"), None);
}

#[test]
fn text_decoration_thickness_and_overflow_work_limits_resolve() {
    use agent_browser_layout::{
        resolve_text_decoration_thickness, validate_layout_overflow_work_limit,
    };

    assert_eq!(resolve_text_decoration_thickness("auto", 32.0), 2.0);
    assert_eq!(resolve_text_decoration_thickness("thin", 16.0), 1.0);
    assert_eq!(resolve_text_decoration_thickness("medium", 16.0), 3.0);
    assert_eq!(resolve_text_decoration_thickness("thick", 16.0), 5.0);
    assert_eq!(resolve_text_decoration_thickness("4px", 16.0), 4.0);
    assert_eq!(
        validate_layout_overflow_work_limit(None).unwrap(),
        2_000_000
    );
    assert!(validate_layout_overflow_work_limit(Some(0)).is_err());
}

#[test]
fn group_opacity_validates_range_zero_to_below_one() {
    use agent_browser_layout::validate_group_opacity;

    assert_eq!(validate_group_opacity(0.5).unwrap(), 0.5);
    assert_eq!(validate_group_opacity(0.0).unwrap(), 0.0);
    assert!(validate_group_opacity(1.0).is_err());
    assert!(validate_group_opacity(-0.1).is_err());
}

#[test]
fn range_geometry_limits_validate_per_spec() {
    use agent_browser_layout::validate_range_geometry_limits;

    assert_eq!(
        validate_range_geometry_limits(None, None, None, None).unwrap(),
        (2_000_000, 50_000, 4_096, 256)
    );
    assert!(validate_range_geometry_limits(Some(0), None, None, None).is_err());
}

#[test]
fn rounded_owner_key_and_fieldset_min_width_resolve() {
    use agent_browser_layout::{resolve_fieldset_min_width_px, rounded_owner_key};

    assert_eq!(
        rounded_owner_key(Some((12, "before")), Some("e12")),
        Some("generated:12:before".to_owned())
    );
    assert_eq!(rounded_owner_key(None, Some("e12")), Some("e12".to_owned()));
    assert_eq!(
        resolve_fieldset_min_width_px(120.0, true, 16.0).unwrap(),
        136.0
    );
    assert_eq!(
        resolve_fieldset_min_width_px(120.0, false, 16.0).unwrap(),
        120.0
    );
}

#[test]
fn flex_column_container_level_and_work_budget_validate() {
    use agent_browser_layout::{
        FLEX_COLUMN_DEFAULT_MAX_WORK, validate_flex_column_container_level,
    };

    assert_eq!(
        validate_flex_column_container_level("block", false, None).unwrap(),
        FLEX_COLUMN_DEFAULT_MAX_WORK
    );
    assert!(validate_flex_column_container_level("inline", false, None).is_err());
    assert_eq!(
        validate_flex_column_container_level("inline", true, Some(100_000)).unwrap(),
        100_000
    );
}

#[test]
fn geometry_limits_and_overflow_scroll_offset_clamp_work() {
    use agent_browser_layout::{clamp_overflow_scroll_offset, validate_geometry_limits};

    assert_eq!(
        validate_geometry_limits(1000, 50_000).unwrap(),
        (1000, 50_000)
    );
    assert!(validate_geometry_limits(300_000, 50_000).is_err());
    assert_eq!(
        clamp_overflow_scroll_offset(true, 150.0, 500.0, 400.0),
        100.0
    );
    assert_eq!(clamp_overflow_scroll_offset(false, 50.0, 500.0, 400.0), 0.0);
}

#[test]
fn flex_placement_and_baseline_offset_compute() {
    use agent_browser_layout::{FlexPlacement, offset_flex_baseline};

    let p = FlexPlacement {
        id: 1,
        index: 0,
        line: 0,
        x: 12.0,
        y: 24.0,
        margin_top: 4.0,
        margin_bottom: 4.0,
        first_baseline: offset_flex_baseline(24.0, Some(14.0)),
        last_baseline: offset_flex_baseline(24.0, None),
    };
    assert_eq!(p.first_baseline, Some(38.0));
    assert_eq!(p.last_baseline, None);
}

#[test]
fn button_ua_defaults_and_inline_horizontal_margins_resolve() {
    use agent_browser_layout::{
        button_box_sizing_default, button_text_align_default, resolve_inline_horizontal_margins,
    };

    assert_eq!(button_box_sizing_default("button"), Some("border-box"));
    assert_eq!(button_text_align_default("button"), Some("center"));
    assert_eq!(button_box_sizing_default("div"), None);
    assert_eq!(
        resolve_inline_horizontal_margins(None, Some(12.0)),
        (0.0, 12.0)
    );
}

#[test]
fn grid_placement_limits_and_placed_item_validate() {
    use agent_browser_layout::{
        GRID_PLACEMENT_MAX_WORK, GridPlacedItem, validate_grid_placement_limits,
    };

    let item = GridPlacedItem {
        id: 7,
        row_start: 1,
        row_end: 3,
        column_start: 2,
        column_end: 4,
    };
    assert_eq!(item.row_end - item.row_start, 2);
    assert_eq!(
        validate_grid_placement_limits(16, 32, GRID_PLACEMENT_MAX_WORK).unwrap(),
        (16, 32, GRID_PLACEMENT_MAX_WORK)
    );
    assert!(validate_grid_placement_limits(5000, 32, 1000).is_err());
}

#[test]
fn generated_control_list_style_type_resolves_open_state() {
    use agent_browser_layout::generated_control_list_style_type;

    assert_eq!(generated_control_list_style_type(true), "disclosure-open");
    assert_eq!(
        generated_control_list_style_type(false),
        "disclosure-closed"
    );
}

#[test]
fn content_and_border_box_sizes_place_flex_siblings_at_the_outer_edge() {
    let tree = parse_html_document(
        "<style>body{display:flex} .item{width:100px;height:40px;padding:5px;border:1px solid} #border{box-sizing:border-box}</style><body><div class=item id=content></div><div class=item id=border></div>",
        "about:blank",
        None,
    ).unwrap();
    let layout = LayoutTree::compute(&tree, 400.0, 200.0);
    let rect = |id| {
        layout.rect_of(
            DocumentQueries::get_element_by_id(&tree, tree.root(), id)
                .unwrap()
                .unwrap(),
        )
    };
    let content = rect("content");
    let border = rect("border");
    assert_eq!((content.width, content.height), (112.0, 52.0));
    assert_eq!((border.width, border.height), (100.0, 40.0));
    assert_eq!(content.right(), border.x);
}

#[test]
fn text_decoration_longhands_follow_the_cascade_and_current_color() {
    let tree = parse_html_document(
        r#"<style>#a {text-decoration-line:overline!important} #b {text-decoration:wavy underline!important}</style>
        <div id=a style="--decor: underline dotted rgb(10, 11, 12);text-decoration:var(--decor)"></div>
        <div id=b style="color:red;text-decoration:line-through blue"><span id=c style="text-decoration:inherit"></span></div>
        <div id=d style="text-decoration:wavy blue underline;text-decoration:overline"></div>"#,
        "about:blank", None,
    ).unwrap();
    let layout = LayoutTree::compute(&tree, 800., 600.);
    let prop = |id, name| {
        let node = DocumentQueries::get_element_by_id(&tree, tree.root(), id)
            .unwrap()
            .unwrap();
        layout.style_of(node).unwrap().get_property_value(name)
    };
    assert_eq!(
        prop("a", "text-decoration"),
        "overline dotted rgb(10, 11, 12)"
    );
    assert_eq!(prop("a", "text-decoration-line"), "overline");
    assert_eq!(prop("a", "text-decoration-style"), "dotted");
    assert_eq!(prop("a", "text-decoration-color"), "rgb(10, 11, 12)");
    assert_eq!(prop("d", "text-decoration"), "overline");
    for id in ["b", "c"] {
        assert_eq!(prop(id, "text-decoration-line"), "underline");
        assert_eq!(prop(id, "text-decoration-style"), "wavy");
        assert_eq!(prop(id, "text-decoration-color"), "rgb(255, 0, 0)");
    }
}

#[test]
fn text_banner_detection_preserves_sibling_content_and_split_messages() {
    use agent_browser_dom::{DocumentQueries, parse_html_document};
    use agent_browser_layout::LayoutTree;
    let tree = parse_html_document(
        "<div>Intro <div><span><b>Participant</b></span></div><div><p>Your Docusaurus <span>site did not load properly.</span></p></div><div id=visible><b>More text</b></div></div>",
        "about:blank",
        None,
    ).unwrap();
    let layout = LayoutTree::compute(&tree, 200., 200.);
    let id = |selector| DocumentQueries::query_selector(&tree, tree.root(), selector).unwrap().unwrap();
    assert_eq!(layout.style_of(id("p")).unwrap().get_property_value("display"), "none");
    assert!(layout.rect_of(id("#visible")).height > 0.);
}

#[test]
fn transparent_stacking_context_receives_hits_without_covering_the_background() {
    use agent_browser_dom::{DocumentQueries, parse_html_document};
    use agent_browser_layout::{LayoutTree, render_page_to_framebuffer};

    let tree = parse_html_document(
        r#"<body style="background-color:blue"><div style="opacity:0%">
        <button id="mute" style="background-color:red">Mute</button></div></body>"#,
        "about:blank",
        None,
    )
    .unwrap();
    let button = DocumentQueries::get_element_by_id(&tree, tree.root(), "mute")
        .unwrap()
        .unwrap();
    let layout = LayoutTree::compute(&tree, 320., 200.);
    let (x, y) = layout.rect_of(button).center();
    assert_eq!(layout.element_from_point(x, y), Some(button));
    assert_eq!(
        render_page_to_framebuffer(&tree, &layout).get_pixel(x as u32, y as u32),
        Some([0, 0, 255, 255])
    );
}

#[test]
fn descendant_can_restore_visibility_inside_a_hidden_stacking_context() {
    use agent_browser_dom::{DocumentQueries, parse_html_document};
    use agent_browser_layout::{LayoutTree, render_page_to_framebuffer};

    let tree = parse_html_document(
        r#"<body style="background-color:blue"><div style="visibility:hidden;position:relative;z-index:1;background-color:red">
        <div id="tile" style="visibility:visible;background-color:lime;width:30px;height:20px"></div></div></body>"#,
        "about:blank", None,
    ).unwrap();
    let tile = DocumentQueries::get_element_by_id(&tree, tree.root(), "tile")
        .unwrap()
        .unwrap();
    let layout = LayoutTree::compute(&tree, 320., 200.);
    let (x, y) = layout.rect_of(tile).center();
    let frame = render_page_to_framebuffer(&tree, &layout);
    assert_eq!(layout.element_from_point(x, y), Some(tile));
    assert_eq!(frame.get_pixel(x as u32, y as u32), Some([0, 255, 0, 255]));
    assert_eq!(
        frame.get_pixel(x as u32 + 40, y as u32),
        Some([0, 0, 255, 255])
    );
}

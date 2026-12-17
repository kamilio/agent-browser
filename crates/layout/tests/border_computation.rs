use agent_browser_dom::{DocumentQueries, parse_html_document};
use agent_browser_layout::{LayoutTree, parse_border_shorthand, render_page_to_framebuffer};

#[test]
fn border_widths_use_final_styles_fonts_and_cascade_winners() {
    for (css, expected) in [
        ("", [0., 0., 0., 0.]),
        ("border-width:7px", [0., 0., 0., 0.]),
        ("border:solid;border-top-width:2PX", [2., 3., 3., 3.]),
        ("border:solid;border-top-width:1 px", [3., 3., 3., 3.]),
        ("border:solid", [3., 3., 3., 3.]),
        ("border:7px solid;border-style:none", [0., 0., 0., 0.]),
        ("border:7px solid;border-top-style:hidden", [0., 7., 7., 7.]),
        ("border:.5em solid;font-size:20px", [10., 10., 10., 10.]),
        ("font-size:20px;border:.5em solid", [10., 10., 10., 10.]),
        (
            "border:solid;border-width:thin medium thick 2px",
            [1., 3., 5., 2.],
        ),
        (
            "border:7px solid;border-width:var(--missing)",
            [3., 3., 3., 3.],
        ),
        ("border:7px solid;border:var(--missing)", [0., 0., 0., 0.]),
        (
            "border:7px solid;border-top:var(--bad, nonsense)",
            [0., 7., 7., 7.],
        ),
        ("border:7px solid;border-top-width:-2px", [7., 7., 7., 7.]),
        ("border:7px solid;border-top-style:bogus", [7., 7., 7., 7.]),
        (
            "border:7px solid;border-top-width:var(--bad, -2px)",
            [3., 7., 7., 7.],
        ),
        (
            "border:3px solid!important;border-top-width:8px",
            [3., 3., 3., 3.],
        ),
        (
            "border-top-width:8px!important;border:3px solid",
            [8., 3., 3., 3.],
        ),
        (
            "border:3px solid;border-top-width:1.8px;border-left-width:.2px",
            [1., 3., 3., 1.],
        ),
        (
            "border:3px solid;border-top-width:calc(1px + 2px)",
            [3., 3., 3., 3.],
        ),
        ("border:3px solid;border-top-width:25%", [3., 3., 3., 3.]),
        ("border:calc(1px + 2px) solid", [3., 3., 3., 3.]),
        (
            "border-top-width:-2px!important;border:3px solid",
            [3., 3., 3., 3.],
        ),
        (
            "border-top-style:bogus!important;border:3px solid",
            [3., 3., 3., 3.],
        ),
        ("border:3px solid;border-top:initial", [0., 3., 3., 3.]),
        (
            "border:3px solid;border-top-width:inherit",
            [5., 3., 3., 3.],
        ),
        ("border:3px solid;border-top-width:1pt", [1., 3., 3., 3.]),
    ] {
        for inline in [false, true] {
            let (rules, attr) = if inline {
                (String::new(), css)
            } else {
                (format!("#c{{{css}}}"), "")
            };
            let tree = parse_html_document(&format!("<!doctype html><style>#p{{border:5px solid}}{rules}</style><div id='p'><div id='c' style='{attr}'></div></div>"), "https://border.test/", None).unwrap();
            let id = DocumentQueries::query_selector(&tree, tree.root(), "#c")
                .unwrap()
                .unwrap();
            let layout = LayoutTree::compute(&tree, 200., 100.);
            let style = layout.style_of(id).unwrap();
            assert_eq!(
                [
                    style.border.top,
                    style.border.right,
                    style.border.bottom,
                    style.border.left
                ],
                expected,
                "inline={inline}: {css}"
            );
            for (side, width) in ["top", "right", "bottom", "left"].into_iter().zip(expected) {
                assert_eq!(
                    style.get_property_value(&format!("border-{side}-width")),
                    format!("{width}px"),
                    "{css}"
                );
            }
        }
    }
}

#[test]
fn border_style_and_color_changes_control_edge_pixels_and_child_position() {
    let tree = parse_html_document("<!doctype html><style>body{margin:0;background:white}#c{box-sizing:border-box;width:40px;height:30px;border:5px solid blue;border-top:3px solid rgb(255, 0, 0);border-left-style:none;background:green}#child{width:4px;height:4px;background:black}</style><div id='c'><div id='child'></div></div>", "https://border.test/", None).unwrap();
    let layout = LayoutTree::compute(&tree, 80., 60.);
    let id = DocumentQueries::query_selector(&tree, tree.root(), "#child")
        .unwrap()
        .unwrap();
    let rect = layout.boxes[&id];
    assert_eq!((rect.x, rect.y), (0., 3.));
    let pixels = render_page_to_framebuffer(&tree, &layout);
    for (x, y, color) in [
        (10, 1, [255, 0, 0, 255]),
        (37, 10, [0, 0, 255, 255]),
        (10, 27, [0, 0, 255, 255]),
        (0, 10, [0, 128, 0, 255]),
        (1, 4, [0, 0, 0, 255]),
        (40, 10, [255, 255, 255, 255]),
    ] {
        assert_eq!(pixels.get_pixel(x, y), Some(color), "pixel {x},{y}");
    }
}

#[test]
fn border_shorthands_accept_style_keywords_and_reject_mixed_wide_keywords() {
    for style in [
        "none", "hidden", "solid", "dotted", "dashed", "double", "groove", "ridge", "inset",
        "outset",
    ] {
        assert!(parse_border_shorthand("border", style).is_some(), "{style}");
    }
    for property in [
        "border",
        "border-top",
        "border-width",
        "border-style",
        "border-color",
    ] {
        let values = parse_border_shorthand(property, "inherit").unwrap();
        assert!(values.iter().all(|(_, v)| v == "inherit"));
        assert!(parse_border_shorthand(property, "initial solid").is_none());
    }
}

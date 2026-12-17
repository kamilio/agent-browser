use agent_browser_dom::{DocumentQueries, parse_html_document};
use agent_browser_layout::{LayoutTree, render_page_to_framebuffer};

#[test]
fn invalid_substituted_color_paints_inherited_color_and_updates() {
    let html = |color: &str| {
        format!(
            "<!doctype html><style>body {{ margin:0; color:orange; background:white }} #text {{ color:green }}</style><body><div id='text' style='color:{color}'>Zoom</div></body>"
        )
    };
    let mut tree =
        parse_html_document(&html("var(--missing)"), "https://styles.test/", None).unwrap();
    let reference = parse_html_document(&html("orange"), "https://styles.test/", None).unwrap();
    let layout = LayoutTree::compute(&tree, 200., 60.);
    let actual = render_page_to_framebuffer(&tree, &layout);
    let expected =
        render_page_to_framebuffer(&reference, &LayoutTree::compute(&reference, 200., 60.));
    assert_eq!(actual, expected);
    assert!(actual.pixels.contains(&[255, 165, 0, 255]));
    let id = DocumentQueries::get_element_by_id(&tree, tree.root(), "text")
        .unwrap()
        .unwrap();
    tree.set_attribute(id, "style", "--missing:rebeccapurple;color:var(--missing)")
        .unwrap();
    let changed = render_page_to_framebuffer(&tree, &LayoutTree::compute(&tree, 200., 60.));
    assert!(changed.pixels.contains(&[102, 51, 153, 255]));
    assert!(!changed.pixels.contains(&[255, 165, 0, 255]));
}

#[test]
fn text_indent_moves_inline_content_and_its_painted_pixels() {
    for (indent, expected_x) in [
        ("30px", 30.),
        ("10%", 20.),
        ("calc(10% + 2em)", 60.),
        ("min(10%, 30px)", 20.),
        ("-10px", -10.),
    ] {
        let tree = parse_html_document(&format!("<!doctype html><style>body{{margin:0;background:white}}#c{{width:200px;height:20px;font-size:20px;line-height:0;text-indent:{indent}}}#mark{{display:inline-block;vertical-align:top;width:40px;height:20px;background:green}}</style><body><div id=c><span><span id=mark></span></span></div>"), "https://spacing.test/", None).unwrap();
        let marker = DocumentQueries::get_element_by_id(&tree, tree.root(), "mark")
            .unwrap()
            .unwrap();
        let layout = LayoutTree::compute(&tree, 240., 60.);
        let rect = layout.rect_of(marker);
        assert_eq!(
            (rect.x, rect.y, rect.width, rect.height),
            (expected_x, 0., 40., 20.),
            "{indent}"
        );
        let pixels = render_page_to_framebuffer(&tree, &layout);
        for y in 0..60 {
            for x in 0..240 {
                let expected =
                    if y < 20 && (x as f32) >= expected_x && (x as f32) < expected_x + 40. {
                        [0, 128, 0, 255]
                    } else {
                        [255; 4]
                    };
                assert_eq!(
                    pixels.get_pixel(x, y),
                    Some(expected),
                    "{indent} at {x},{y}"
                );
            }
        }
    }
}

#[test]
fn separate_table_spacing_positions_rows_cells_and_table_edges() {
    let mut tree = parse_html_document("<!doctype html><style>body{margin:0;background:white}table{border-spacing:10px 7px;border-collapse:separate;padding:0}td{padding:0;width:40px;height:20px;background:green}</style><body><table id=c><!-- table metadata --><tr><td id=a></td><td id=b></td></tr><tr><td id=d></td><td id=e></td></tr></table>", "https://spacing.test/", None).unwrap();
    let table = DocumentQueries::get_element_by_id(&tree, tree.root(), "c")
        .unwrap()
        .unwrap();
    for (spacing, expected_width, expected_height, expected) in [
        (
            "10px 7px",
            110.,
            61.,
            [(10., 7.), (60., 7.), (10., 34.), (60., 34.)],
        ),
        (
            "4px 3px",
            92.,
            49.,
            [(4., 3.), (48., 3.), (4., 26.), (48., 26.)],
        ),
    ] {
        tree.set_attribute(table, "style", &format!("border-spacing:{spacing}"))
            .unwrap();
        let layout = LayoutTree::compute(&tree, 160., 100.);
        let rect = layout.rect_of(table);
        assert_eq!(
            (rect.x, rect.y, rect.width, rect.height),
            (0., 0., expected_width, expected_height),
            "{spacing}"
        );
        for (id, (x, y)) in ["a", "b", "d", "e"].into_iter().zip(expected) {
            let node = DocumentQueries::get_element_by_id(&tree, tree.root(), id)
                .unwrap()
                .unwrap();
            let rect = layout.rect_of(node);
            assert_eq!(
                (rect.x, rect.y, rect.width, rect.height),
                (x, y, 40., 20.),
                "{spacing} {id}"
            );
        }
        let pixels = render_page_to_framebuffer(&tree, &layout);
        for y in 0..100 {
            for x in 0..160 {
                let green = expected.iter().any(|(cx, cy)| {
                    (x as f32) >= *cx
                        && (x as f32) < cx + 40.
                        && (y as f32) >= *cy
                        && (y as f32) < cy + 20.
                });
                assert_eq!(
                    pixels.get_pixel(x, y),
                    Some(if green { [0, 128, 0, 255] } else { [255; 4] }),
                    "{spacing} pixel {x},{y}"
                );
            }
        }
    }
}

#[test]
fn adjacent_inline_boxes_indent_wrap_and_flow_from_the_right() {
    for (indent, extra, expected) in [
        ("calc(10% + 2em)", "", [(60., 0.), (100., 0.)]),
        ("-10px", "", [(-10., 0.), (30., 0.)]),
        ("30px", "direction:rtl", [(130., 0.), (90., 0.)]),
        ("30px", "width:100px", [(30., 0.), (0., 20.)]),
    ] {
        let tree = parse_html_document(&format!("<!doctype html><style>body{{margin:0;background:white}}#c{{width:200px;height:60px;line-height:0;font-size:20px;text-indent:{indent};{extra}}}.m{{display:inline-block;vertical-align:top;width:40px;height:20px;background:green}}</style><body><div id=c><span><span id=a class=m></span></span><span id=b class=m></span></div>"), "https://spacing.test/", None).unwrap();
        let layout = LayoutTree::compute(&tree, 240., 80.);
        for (id, (x, y)) in ["a", "b"].into_iter().zip(expected) {
            let node = DocumentQueries::get_element_by_id(&tree, tree.root(), id)
                .unwrap()
                .unwrap();
            let rect = layout.rect_of(node);
            assert_eq!(
                (rect.x, rect.y, rect.width, rect.height),
                (x, y, 40., 20.),
                "{indent} {extra} {id}"
            );
        }
        let pixels = render_page_to_framebuffer(&tree, &layout);
        for y in 0..80 {
            for x in 0..240 {
                let green = expected.iter().any(|(cx, cy)| {
                    (x as f32) >= *cx
                        && (x as f32) < cx + 40.
                        && (y as f32) >= *cy
                        && (y as f32) < cy + 20.
                });
                assert_eq!(
                    pixels.get_pixel(x, y),
                    Some(if green { [0, 128, 0, 255] } else { [255; 4] }),
                    "{indent} {extra} pixel {x},{y}"
                );
            }
        }
    }
}

#[test]
fn table_spans_groups_direction_and_padding_match_reference_geometry_and_pixels() {
    for (name, style, rows, table_rect, cells) in [
        (
            "colspan",
            "",
            r#"<tr><td id=a colspan=2></td></tr><tr><td id=b></td><td id=d></td></tr>"#,
            (0., 0., 110., 61.),
            &[
                ("a", (10., 7., 90., 20.)),
                ("b", (10., 34., 40., 20.)),
                ("d", (60., 34., 40., 20.)),
            ][..],
        ),
        (
            "rowspan",
            "",
            r#"<tr><td id=a rowspan=2></td><td id=b></td></tr><tr><td id=d></td></tr>"#,
            (0., 0., 110., 61.),
            &[
                ("a", (10., 7., 40., 47.)),
                ("b", (60., 7., 40., 20.)),
                ("d", (60., 34., 40., 20.)),
            ][..],
        ),
        (
            "rowspan-zero",
            "",
            r#"<tbody><tr><td id=a rowspan=0></td><td id=b></td></tr><tr><td id=d></td></tr></tbody>"#,
            (0., 0., 110., 61.),
            &[
                ("a", (10., 7., 40., 47.)),
                ("b", (60., 7., 40., 20.)),
                ("d", (60., 34., 40., 20.)),
            ][..],
        ),
        (
            "row-groups",
            "",
            r#"<tfoot><tr><td id=d></td></tr></tfoot><tbody><tr><td id=b></td></tr></tbody><thead><tr><td id=a></td></tr></thead>"#,
            (0., 0., 60., 88.),
            &[
                ("d", (10., 61., 40., 20.)),
                ("b", (10., 34., 40., 20.)),
                ("a", (10., 7., 40., 20.)),
            ][..],
        ),
        (
            "rtl",
            "direction:RTL;",
            r#"<tr><td id=a></td><td id=b></td></tr>"#,
            (0., 0., 110., 34.),
            &[("a", (60., 7., 40., 20.)), ("b", (10., 7., 40., 20.))][..],
        ),
        (
            "wide",
            "width:200px;",
            r#"<tr><td id=a></td><td id=b></td></tr>"#,
            (0., 0., 200., 34.),
            &[("a", (10., 7., 85., 20.)), ("b", (105., 7., 85., 20.))][..],
        ),
        (
            "cell-padding",
            "",
            r#"<tr><td id=a style="padding:3px"></td><td id=b style="padding:3px"></td></tr>"#,
            (0., 0., 122., 40.),
            &[("a", (10., 7., 46., 26.)), ("b", (66., 7., 46., 26.))][..],
        ),
        (
            "collapse",
            "border-collapse:COLLAPSE;",
            r#"<tr><td id=a></td><td id=b></td></tr>"#,
            (0., 0., 80., 20.),
            &[("a", (0., 0., 40., 20.)), ("b", (40., 0., 40., 20.))][..],
        ),
        ("empty", "", r#""#, (0., 0., 0., 0.), &[][..]),
    ] {
        let tree = parse_html_document(&format!("<!doctype html><style>body{{margin:0;background:white}}table{{border-spacing:10px 7px;border-collapse:separate;padding:0;{style}}}td{{padding:0;width:40px;height:20px;background:green}}</style><body><table id=c>{rows}</table>"), "https://spacing.test/", None).unwrap();
        let layout = LayoutTree::compute(&tree, 320., 120.);
        for &(id, expected) in std::iter::once(&("c", table_rect)).chain(cells) {
            let node = DocumentQueries::get_element_by_id(&tree, tree.root(), id)
                .unwrap()
                .unwrap();
            let r = layout.rect_of(node);
            assert_eq!((r.x, r.y, r.width, r.height), expected, "{name} {id}");
        }
        let pixels = render_page_to_framebuffer(&tree, &layout);
        for y in 0..120 {
            for x in 0..320 {
                let green = cells.iter().any(|(_, (cx, cy, cw, ch))| {
                    (x as f32) >= *cx
                        && (x as f32) < cx + cw
                        && (y as f32) >= *cy
                        && (y as f32) < cy + ch
                });
                assert_eq!(
                    pixels.get_pixel(x, y),
                    Some(if green { [0, 128, 0, 255] } else { [255; 4] }),
                    "{name} pixel {x},{y}"
                );
            }
        }
    }
}

use agent_browser_dom::{DocumentQueries, parse_html_document};
use agent_browser_layout::{LayoutTree, Rect, render_page_to_framebuffer};

// Expected geometry comes from independent Chromium runs of these documents.
#[test]
fn caption_wrappers_keep_grid_geometry_and_backgrounds_separate() {
    for (name, table_style, caption_style, top, bottom, expected) in [
        (
            "top",
            "",
            "height:10px;",
            10.0,
            0.0,
            [
                [0., 0., 110., 44.],
                [0., 0., 110., 10.],
                [10., 17., 40., 20.],
                [60., 17., 40., 20.],
                [0., 44., 20., 5.],
            ],
        ),
        (
            "bottom",
            "",
            "height:10px;caption-side:bottom;",
            0.0,
            10.0,
            [
                [0., 0., 110., 44.],
                [0., 34., 110., 10.],
                [10., 7., 40., 20.],
                [60., 7., 40., 20.],
                [0., 44., 20., 5.],
            ],
        ),
        (
            "borders",
            "border:3px solid blue;padding:4px;",
            "height:10px;background:red;",
            10.0,
            0.0,
            [
                [0., 0., 124., 58.],
                [0., 0., 124., 10.],
                [17., 24., 40., 20.],
                [67., 24., 40., 20.],
                [0., 58., 20., 5.],
            ],
        ),
        (
            "bottom-borders",
            "border:3px solid blue;padding:4px;",
            "height:10px;background:red;caption-side:bottom;",
            0.0,
            10.0,
            [
                [0., 0., 124., 58.],
                [0., 48., 124., 10.],
                [17., 14., 40., 20.],
                [67., 14., 40., 20.],
                [0., 58., 20., 5.],
            ],
        ),
        (
            "margins",
            "margin:8px 12px;",
            "height:10px;margin:3px 5px 6px 7px;",
            19.0,
            0.0,
            [
                [12., 8., 110., 53.],
                [19., 11., 98., 10.],
                [22., 34., 40., 20.],
                [72., 34., 40., 20.],
                [0., 69., 20., 5.],
            ],
        ),
        (
            "wide-caption",
            "",
            "height:10px;width:180px;",
            10.0,
            0.0,
            [
                [0., 0., 180., 44.],
                [0., 0., 180., 10.],
                [10., 17., 75., 20.],
                [95., 17., 75., 20.],
                [0., 44., 20., 5.],
            ],
        ),
        (
            "caption-min",
            "",
            "height:10px;min-width:180px;",
            10.0,
            0.0,
            [
                [0., 0., 180., 44.],
                [0., 0., 180., 10.],
                [10., 17., 75., 20.],
                [95., 17., 75., 20.],
                [0., 44., 20., 5.],
            ],
        ),
        (
            "width",
            "width:200px;",
            "height:10px;",
            10.0,
            0.0,
            [
                [0., 0., 200., 44.],
                [0., 0., 200., 10.],
                [10., 17., 85., 20.],
                [105., 17., 85., 20.],
                [0., 44., 20., 5.],
            ],
        ),
        (
            "content-box",
            "width:200px;box-sizing:content-box;border:3px solid blue;padding:4px;",
            "height:10px;",
            10.0,
            0.0,
            [
                [0., 0., 214., 58.],
                [0., 0., 214., 10.],
                [17., 24., 85., 20.],
                [112., 24., 85., 20.],
                [0., 58., 20., 5.],
            ],
        ),
        (
            "center",
            "margin-left:auto;margin-right:auto;",
            "height:10px;",
            10.0,
            0.0,
            [
                [105., 0., 110., 44.],
                [105., 0., 110., 10.],
                [115., 17., 40., 20.],
                [165., 17., 40., 20.],
                [0., 44., 20., 5.],
            ],
        ),
        (
            "caption-padding",
            "",
            "height:10px;border:2px solid red;padding:3px;",
            20.0,
            0.0,
            [
                [0., 0., 110., 54.],
                [0., 0., 110., 20.],
                [10., 27., 40., 20.],
                [60., 27., 40., 20.],
                [0., 54., 20., 5.],
            ],
        ),
        (
            "fixed-height",
            "height:80px;",
            "height:10px;",
            10.0,
            0.0,
            [
                [0., 0., 110., 90.],
                [0., 0., 110., 10.],
                [10., 17., 40., 66.],
                [60., 17., 40., 66.],
                [0., 90., 20., 5.],
            ],
        ),
        (
            "rtl",
            "direction:rtl;",
            "height:10px;",
            10.0,
            0.0,
            [
                [0., 0., 110., 44.],
                [0., 0., 110., 10.],
                [60., 17., 40., 20.],
                [10., 17., 40., 20.],
                [0., 44., 20., 5.],
            ],
        ),
        (
            "percentage-caption",
            "",
            "height:10px;width:50%;",
            10.0,
            0.0,
            [
                [0., 0., 110., 44.],
                [0., 0., 55., 10.],
                [10., 17., 40., 20.],
                [60., 17., 40., 20.],
                [0., 44., 20., 5.],
            ],
        ),
        (
            "caption-hidden",
            "",
            "display:none;height:10px;",
            0.0,
            0.0,
            [
                [0., 0., 110., 34.],
                [0., 0., 0., 0.],
                [10., 7., 40., 20.],
                [60., 7., 40., 20.],
                [0., 34., 20., 5.],
            ],
        ),
        (
            "caption-max",
            "",
            "height:10px;width:200px;max-width:80px;",
            10.0,
            0.,
            [
                [0., 0., 110., 44.],
                [0., 0., 80., 10.],
                [10., 17., 40., 20.],
                [60., 17., 40., 20.],
                [0., 44., 20., 5.],
            ],
        ),
        (
            "caption-min-padding",
            "",
            "height:10px;width:30px;min-width:180px;padding:3px;border:2px solid red;",
            20.0,
            0.,
            [
                [0., 0., 190., 54.],
                [0., 0., 190., 20.],
                [10., 27., 80., 20.],
                [100., 27., 80., 20.],
                [0., 54., 20., 5.],
            ],
        ),
        (
            "caption-min-height",
            "",
            "height:10px;min-height:30px;padding:3px;border:2px solid red;",
            40.0,
            0.,
            [
                [0., 0., 110., 74.],
                [0., 0., 110., 40.],
                [10., 47., 40., 20.],
                [60., 47., 40., 20.],
                [0., 74., 20., 5.],
            ],
        ),
        (
            "caption-max-height",
            "",
            "height:30px;max-height:10px;padding:3px;border:2px solid red;",
            20.0,
            0.,
            [
                [0., 0., 110., 54.],
                [0., 0., 110., 20.],
                [10., 27., 40., 20.],
                [60., 27., 40., 20.],
                [0., 54., 20., 5.],
            ],
        ),
        (
            "caption-negative-margin",
            "",
            "height:10px;margin-top:-3px;margin-bottom:-2px;",
            5.0,
            0.,
            [
                [0., 0., 110., 39.],
                [0., -3., 110., 10.],
                [10., 12., 40., 20.],
                [60., 12., 40., 20.],
                [0., 39., 20., 5.],
            ],
        ),
    ] {
        let tree = parse_html_document(&format!("<!doctype html><style>body{{margin:0;background:white}}table{{border-spacing:10px 7px;border-collapse:separate;padding:0;background:#ff0;{table_style}}}caption{{background:#0ff;{caption_style}}}td{{width:40px;height:20px;padding:0;background:green}}#after{{width:20px;height:5px;background:black}}</style><body><table id=c><caption id=cap></caption><tr><td id=a></td><td id=b></td></tr></table><div id=after></div>"), "https://captions.test/", None).unwrap();
        let layout = LayoutTree::compute(&tree, 320., 240.);
        let ids = ["c", "cap", "a", "b", "after"].map(|id| {
            DocumentQueries::get_element_by_id(&tree, tree.root(), id)
                .unwrap()
                .unwrap()
        });
        for (&id, expected) in ids.iter().zip(expected) {
            let rect = layout.rect_of(id);
            assert_eq!(
                [rect.x, rect.y, rect.width, rect.height],
                expected,
                "{name} {id:?}"
            );
        }
        let r = layout.rect_of(ids[0]);
        let grid = layout.paint_rect_of(ids[0]);
        assert_eq!(
            grid,
            Rect {
                x: r.x,
                y: r.y + top,
                width: r.width,
                height: r.height - top - bottom
            },
            "{name} grid"
        );
        let pixels = render_page_to_framebuffer(&tree, &layout);
        let cap = layout.rect_of(ids[1]);
        if grid.width > 0. && grid.height > 0. {
            let x = grid.x as u32 + 1;
            let y = grid.y as u32 + 1;
            assert_eq!(
                pixels.get_pixel(x, y),
                Some(if cap.contains(x as f32, y as f32) {
                    // Negative caption margins overlap the grid background.
                    [0, 255, 255, 255]
                } else if table_style.contains("border:") {
                    [0, 0, 255, 255]
                } else {
                    [255, 255, 0, 255]
                }),
                "{name} table paint"
            );
        }
        if cap.width > 0. && cap.height > 0. {
            assert_eq!(
                layout.element_from_point(cap.x + 1., cap.y.max(0.) + 1.),
                Some(ids[1]),
                "{name} caption hit"
            );
            assert_eq!(
                pixels.get_pixel(cap.x as u32 + 1, cap.y as u32 + 1),
                Some(if caption_style.contains("red") {
                    [255, 0, 0, 255]
                } else {
                    [0, 255, 255, 255]
                }),
                "{name} caption paint"
            );
        }
    }
}

#[test]
fn caption_grid_offsets_follow_positioning_and_viewport_transforms() {
    let tree = parse_html_document("<!doctype html><style>body{margin:0;background:white}table{position:relative;left:30px;top:40px;border-spacing:10px 7px;background:yellow}caption{height:10px;background:cyan}td{width:40px;height:20px;padding:0;background:green}</style><table id=c><caption id=cap></caption><tr><td></td><td></td></tr></table>", "https://captions.test/", None).unwrap();
    let table = DocumentQueries::get_element_by_id(&tree, tree.root(), "c")
        .unwrap()
        .unwrap();
    let caption = DocumentQueries::get_element_by_id(&tree, tree.root(), "cap")
        .unwrap()
        .unwrap();
    let mut layout = LayoutTree::compute(&tree, 320., 240.);
    assert_eq!(
        layout.rect_of(table),
        Rect {
            x: 30.,
            y: 40.,
            width: 110.,
            height: 44.
        }
    );
    assert_eq!(
        layout.paint_rect_of(table),
        Rect {
            x: 30.,
            y: 50.,
            width: 110.,
            height: 34.
        }
    );
    layout.transform_for_viewport(&tree, 10., 20., 0., 0., 2., 320., 240.);
    assert_eq!(
        layout.rect_of(table),
        Rect {
            x: 40.,
            y: 40.,
            width: 220.,
            height: 88.
        }
    );
    assert_eq!(
        layout.paint_rect_of(table),
        Rect {
            x: 40.,
            y: 60.,
            width: 220.,
            height: 68.
        }
    );
    assert_eq!(layout.element_from_point(42., 42.), Some(caption));
    assert_eq!(layout.element_from_point(42., 62.), Some(table));
    let pixels = render_page_to_framebuffer(&tree, &layout);
    assert_eq!(pixels.get_pixel(42, 42), Some([0, 255, 255, 255]));
    assert_eq!(pixels.get_pixel(42, 62), Some([255, 255, 0, 255]));
}

#[test]
fn caption_content_sets_minimum_width_and_empty_tables_keep_caption_height() {
    for (caption, rows, width, height) in [
        (
            "<caption style='height:10px'><span style='display:inline-block;width:160px;height:6px'></span></caption>",
            "<tr><td></td><td></td></tr>",
            160.,
            44.,
        ),
        (
            "<caption style='height:10px'><div style='width:160px;max-width:80px;height:6px'></div></caption>",
            "<tr><td></td><td></td></tr>",
            110.,
            44.,
        ),
        (
            "<caption style='height:10px'><div style='width:60px;min-width:180px;height:6px'></div></caption>",
            "<tr><td></td><td></td></tr>",
            180.,
            44.,
        ),
        ("<caption style='height:10px'></caption>", "", 0., 10.),
        (
            "<caption style='height:10px'></caption><caption style='height:12px;caption-side:bottom'></caption>",
            "<tr><td></td><td></td></tr>",
            110.,
            56.,
        ),
    ] {
        let tree = parse_html_document(&format!("<!doctype html><style>body{{margin:0}}table{{border-spacing:10px 7px}}td{{width:40px;height:20px;padding:0}}</style><table id=c>{caption}{rows}</table>"), "https://captions.test/", None).unwrap();
        let table = DocumentQueries::get_element_by_id(&tree, tree.root(), "c")
            .unwrap()
            .unwrap();
        let layout = LayoutTree::compute(&tree, 320., 240.);
        assert_eq!(
            layout.rect_of(table),
            Rect {
                x: 0.,
                y: 0.,
                width,
                height
            }
        );
    }
}

#[test]
fn caption_block_alignment_respects_margins_and_author_alignment() {
    for (align, margins, x) in [
        ("", "", 35.),
        ("", "margin:0", 35.),
        ("", "margin-left:10px", 40.),
        ("", "margin-right:10px", 30.),
        ("", "margin:0 10px", 35.),
        ("", "margin-left:auto", 70.),
        ("text-align:left", "", 0.),
        ("text-align:center", "", 0.),
    ] {
        let tree = parse_html_document(&format!("<!doctype html><style>body{{margin:0;background:white}}table{{border-spacing:10px 7px}}td{{width:40px;height:20px;padding:0}}caption{{height:30px;background:cyan;{align}}}#child{{width:40px;height:6px;background:purple;{margins}}}</style><table><caption id=cap><div id=child><div id=nested style='width:4px;height:2px;background:red'></div></div></caption><tr><td></td><td></td></tr></table>"), "https://captions.test/", None).unwrap();
        let id = |name| {
            DocumentQueries::get_element_by_id(&tree, tree.root(), name)
                .unwrap()
                .unwrap()
        };
        let layout = LayoutTree::compute(&tree, 320., 240.);
        let child = layout.rect_of(id("child"));
        assert_eq!(
            child,
            Rect {
                x,
                y: 0.,
                width: 40.,
                height: 6.
            },
            "{align} {margins}"
        );
        assert_eq!(
            layout.rect_of(id("nested")).x,
            x + if align.is_empty() { 18. } else { 0. }
        );
        assert_eq!(layout.element_from_point(x + 1., 4.), Some(id("child")));
        let pixels = render_page_to_framebuffer(&tree, &layout);
        assert_eq!(pixels.get_pixel(x as u32 + 1, 4), Some([128, 0, 128, 255]));
        if x > 0. {
            assert_eq!(pixels.get_pixel(1, 4), Some([0, 255, 255, 255]));
        }
    }
}

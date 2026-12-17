use agent_browser_dom::{DocumentQueries, parse_html_document};
use agent_browser_layout::{LayoutTree, Rect, render_page_to_framebuffer};

#[test]
fn declared_sizes_constraints_and_flex_bases_include_only_their_own_edges() {
    // Geometry checked independently in Chromium at 240 x 160. Each box also
    // checks paint and hit testing on the newly included right/bottom edges.
    for (css, parent, expected, child_y) in [
        ("", "", [46., 26.], 3.),
        ("box-sizing:content-box", "", [46., 26.], 3.),
        ("box-sizing:border-box", "", [40., 20.], 3.),
        ("padding:4px", "", [54., 34.], 7.),
        ("box-sizing:border-box;padding:4px", "", [40., 20.], 7.),
        (
            "width:1px;height:2px;min-width:40px;min-height:20px;padding:4px",
            "",
            [54., 34.],
            7.,
        ),
        (
            "box-sizing:border-box;width:1px;height:2px;min-width:40px;min-height:20px;padding:4px",
            "",
            [40., 20.],
            7.,
        ),
        (
            "width:100px;height:100px;max-width:40px;max-height:20px;padding:4px",
            "",
            [54., 34.],
            7.,
        ),
        (
            "box-sizing:border-box;width:100px;height:100px;max-width:40px;max-height:20px;padding:4px",
            "",
            [40., 20.],
            7.,
        ),
        (
            "box-sizing:border-box;width:1px;height:2px;padding:4px",
            "",
            [14., 14.],
            7.,
        ),
        ("width:50%;padding:4px", "", [114., 34.], 7.),
        (
            "box-sizing:border-box;width:50%;padding:4px",
            "",
            [100., 20.],
            7.,
        ),
        ("flex:none;padding:4px", "display:flex", [54., 34.], 7.),
        ("flex:0 0 40px;padding:4px", "display:flex", [54., 34.], 7.),
        (
            "box-sizing:border-box;flex:0 0 40px;padding:4px",
            "display:flex",
            [40., 20.],
            7.,
        ),
        (
            "display:flex;align-items:center;padding:4px",
            "",
            [54., 34.],
            15.,
        ),
        ("display:grid;padding:4px", "", [54., 34.], 7.),
        ("width:auto;padding:4px", "", [200., 34.], 7.),
    ] {
        let tree = parse_html_document(&format!(
            "<!doctype html><style>html,body{{margin:0;padding:0;background:white}}#p{{width:200px;{parent}}}#c{{width:40px;height:20px;border:3px solid red;background:green;{css}}}#child{{width:4px;height:4px;background:black}}#after{{width:8px;height:5px;background:blue}}</style><div id=p><div id=c><div id=child></div></div><div id=after></div></div>"
        ), "https://box.test/", None).unwrap();
        let id = |name| {
            DocumentQueries::get_element_by_id(&tree, tree.root(), name)
                .unwrap()
                .unwrap()
        };
        let layout = LayoutTree::compute(&tree, 240., 160.);
        let rect = layout.rect_of(id("c"));
        assert_eq!(
            rect,
            Rect {
                x: 0.,
                y: 0.,
                width: expected[0],
                height: expected[1]
            },
            "{css}; {parent}"
        );
        let child = layout.rect_of(id("child"));
        assert_eq!(
            (child.y, child.width, child.height),
            (child_y, 4., 4.),
            "{css}; {parent}"
        );
        let after = layout.rect_of(id("after"));
        assert_eq!(
            (after.x, after.y),
            if parent.is_empty() {
                (0., rect.height)
            } else {
                (rect.width, 0.)
            },
            "{css}; {parent}"
        );
        let image = render_page_to_framebuffer(&tree, &layout);
        for (x, y) in [(rect.width as u32 - 1, 1), (1, rect.height as u32 - 1)] {
            assert_eq!(
                image.get_pixel(x, y),
                Some([255, 0, 0, 255]),
                "{css}; {parent}"
            );
            assert_eq!(
                layout.element_from_point(x as f32, y as f32),
                Some(id("c")),
                "{css}; {parent}"
            );
        }
        assert_eq!(
            image.get_pixel(rect.width as u32 + 1, 10),
            Some([255, 255, 255, 255]),
            "{css}; {parent}"
        );
    }
}

#[test]
fn form_controls_keep_default_box_sizing_and_accept_content_box_overrides() {
    // The same controls were checked in the independent image/geometry corpus.
    for (tag, attributes, border_box) in [
        ("button", "", true),
        ("select", "", true),
        ("input", "type=search", true),
        ("input", "type=text", false),
        ("textarea", "", false),
    ] {
        for authored in ["", "box-sizing:content-box"] {
            let tree = parse_html_document(
                &format!(
                    "<!doctype html><body style='margin:0'><{tag} id=c {attributes} style='display:block;appearance:none;min-width:0;min-height:0;margin:0;width:40px;height:20px;padding:4px;border:3px solid red;{authored}'></{tag}>"
                ),
                "https://box.test/",
                None,
            )
            .unwrap();
            let id = DocumentQueries::get_element_by_id(&tree, tree.root(), "c")
                .unwrap()
                .unwrap();
            let layout = LayoutTree::compute(&tree, 240., 160.);
            let rect = layout.rect_of(id);
            let border_box = border_box && authored.is_empty();
            assert_eq!(
                (rect.width, rect.height),
                if border_box { (40., 20.) } else { (54., 34.) },
                "{tag} {attributes}; {authored}"
            );
            assert_eq!(
                layout
                    .style_of(id)
                    .unwrap()
                    .get_property_value("box-sizing"),
                if border_box {
                    "border-box"
                } else {
                    "content-box"
                },
                "{tag} {attributes}; {authored}"
            );
        }
    }
}

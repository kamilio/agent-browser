use agent_browser_dom::{DocumentQueries, parse_html_document};
use agent_browser_layout::{LayoutTree, render_page_to_framebuffer};

fn assert_top(html: &str, selector: &str, point: (u32, u32), color: [u8; 4]) {
    let tree = parse_html_document(html, "https://stacking.example/", None).unwrap();
    let layout = LayoutTree::compute(&tree, 300.0, 200.0);
    let expected = DocumentQueries::query_selector(&tree, tree.root(), selector)
        .unwrap()
        .unwrap();
    assert_eq!(
        layout.element_from_point(point.0 as f32, point.1 as f32),
        Some(expected)
    );
    let pixels = render_page_to_framebuffer(&tree, &layout);
    assert_eq!(pixels.get_pixel(point.0, point.1), Some(color));
}

#[test]
fn nested_sticky_context_is_above_its_own_parent_background() {
    assert_top(
        "<body style='margin:0'><header style='position:sticky;z-index:1004;width:200px;height:100px;background:red'><nav style='position:sticky;z-index:1002;width:200px;height:80px;background:blue'><a id='link' href='/next' style='display:block;width:100px;height:40px;background:green'>Link</a></nav></header></body>",
        "#link",
        (80, 30),
        [0, 128, 0, 255],
    );
}

#[test]
fn descendant_z_index_cannot_escape_a_lower_sibling_context() {
    for lower in [0, 1] {
        assert_top(
            &format!(
                "<body style='margin:0'><div id='front' style='position:absolute;left:0;top:0;width:100px;height:100px;background:red;z-index:2'></div><div style='position:absolute;left:0;top:0;width:100px;height:100px;background:blue;z-index:{lower}'><div style='position:absolute;left:0;top:0;width:100px;height:100px;background:green;z-index:999'></div></div></body>"
            ),
            "#front",
            (50, 50),
            [255, 0, 0, 255],
        );
    }
}

#[test]
fn negative_child_context_is_above_its_context_background() {
    assert_top(
        "<body style='margin:0'><div style='position:absolute;z-index:2;width:100px;height:100px;background:red'><div id='child' style='position:absolute;z-index:-1;width:100px;height:100px;background:blue'></div></div></body>",
        "#child",
        (50, 50),
        [0, 0, 255, 255],
    );
}

#[test]
fn z_index_on_an_ordinary_static_block_does_not_create_a_context() {
    assert_top(
        "<body style='margin:0'><div id='front' style='position:absolute;left:0;top:0;width:100px;height:100px;background:red;z-index:1'></div><div style='width:100px;height:100px;background:blue;z-index:999'></div></body>",
        "#front",
        (50, 50),
        [255, 0, 0, 255],
    );
}

#[test]
fn ordinary_paint_order_recovers_after_adding_and_removing_a_stacking_context() {
    let mut tree = parse_html_document(
        "<body style='margin:0'><div id='first' style='position:absolute;width:100px;height:100px;background:red'></div><div id='last' style='position:absolute;width:100px;height:100px;background:blue'></div></body>",
        "https://stacking.example/", None,
    ).unwrap();
    let first = DocumentQueries::query_selector(&tree, tree.root(), "#first")
        .unwrap()
        .unwrap();
    let last = DocumentQueries::query_selector(&tree, tree.root(), "#last")
        .unwrap()
        .unwrap();
    for (extra, expected, color) in [
        ("", last, [0, 0, 255, 255]),
        ("z-index:1", first, [255, 0, 0, 255]),
        ("", last, [0, 0, 255, 255]),
    ] {
        tree.set_attribute(
            first,
            "style",
            &format!("position:absolute;width:100px;height:100px;background:red;{extra}"),
        )
        .unwrap();
        let layout = LayoutTree::compute(&tree, 300., 200.);
        assert_eq!(layout.element_from_point(50., 50.), Some(expected));
        assert_eq!(
            render_page_to_framebuffer(&tree, &layout).get_pixel(50, 50),
            Some(color)
        );
    }
}

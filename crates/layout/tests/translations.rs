use agent_browser_dom::{DocumentQueries, parse_html_document};
use agent_browser_layout::{LayoutTree, render_page_to_framebuffer};

#[test]
fn offscreen_skip_links_do_not_cover_visible_targets_or_change_normal_flow() {
    let tree = parse_html_document(r#"<style>
        body { margin: 0; }
        #skip { position: absolute; left: 0; top: 0; width: 180px; height: 26px; transform: translateX(-10000%); background: red; z-index: 10; }
        #target { display: block; width: 180px; height: 30px; background: rgb(20,180,80); }
        #next { width: 50px; height: 10px; }
        </style><a id="skip">Accessibility</a><a id="target">Find a Store</a><div id="next"></div>"#,
        "https://example.test", None).unwrap();
    let id = |name| {
        DocumentQueries::get_element_by_id(&tree, tree.root(), name)
            .unwrap()
            .unwrap()
    };
    let layout = LayoutTree::compute(&tree, 800.0, 600.0);
    assert_eq!(layout.rect_of(id("skip")).x, -18000.0);
    assert_eq!(layout.untranslated_rect_of(id("skip")).x, 0.0);
    assert_eq!(layout.rect_of(id("next")).y, 30.0);
    assert_eq!(layout.element_from_point(90.0, 20.0), Some(id("target")));
    let pixels = render_page_to_framebuffer(&tree, &layout);
    assert_eq!(pixels.get_pixel(90, 20), Some([20, 180, 80, 255]));
}

#[test]
fn nested_percentage_and_matrix_translations_move_subtrees_once() {
    let tree = parse_html_document(r#"<style>
        body { margin: 0; } #parent { width: 200px; height: 80px; transform: translate(50%,25%); }
        #child { width: 100px; height: 20px; transform: translateX(-50%) matrix(1,0,0,1,5,7); background: rgb(20,180,80); }
        #next { width: 50px; height: 10px; }
        #inline { transform: translateX(100px); }
        </style><div id="parent"><div id="child"><span id="inline">Text</span></div></div><div id="next"></div>"#,
        "https://example.test", None).unwrap();
    let id = |name| {
        DocumentQueries::get_element_by_id(&tree, tree.root(), name)
            .unwrap()
            .unwrap()
    };
    let mut layout = LayoutTree::compute(&tree, 800.0, 600.0);
    assert_eq!(layout.rect_of(id("parent")).x, 100.0);
    assert_eq!(layout.rect_of(id("parent")).y, 20.0);
    assert_eq!(layout.rect_of(id("child")).x, 55.0);
    assert_eq!(layout.rect_of(id("child")).y, 27.0);
    assert_eq!(layout.rect_of(id("inline")).x, 55.0); // Ordinary inline boxes do not transform.
    assert_eq!(layout.untranslated_rect_of(id("child")).x, 0.0);
    assert_eq!(layout.rect_of(id("next")).y, 80.0);
    assert_eq!(layout.element_from_point(140.0, 44.0), Some(id("child")));
    assert_eq!(
        render_page_to_framebuffer(&tree, &layout).get_pixel(140, 44),
        Some([20, 180, 80, 255])
    );
    layout.transform_for_viewport(&tree, 10.0, 5.0, 0.0, 0.0, 2.0, 800.0, 600.0);
    assert_eq!(layout.rect_of(id("child")).x, 90.0);
    assert_eq!(layout.rect_of(id("child")).y, 44.0);
}

#[test]
fn unsupported_transform_lists_are_not_applied_as_partial_translations() {
    let tree = parse_html_document(
        r#"<style>
        body { margin: 0; } div { width: 100px; height: 10px; }
        #mixed { transform: translateX(20px) rotate(45deg); }
        #planar { transform: translate3d(2em,10vh,0); }
        </style><div id="mixed"></div><div id="planar"></div>"#,
        "https://example.test",
        None,
    )
    .unwrap();
    let id = |name| {
        DocumentQueries::get_element_by_id(&tree, tree.root(), name)
            .unwrap()
            .unwrap()
    };
    let layout = LayoutTree::compute(&tree, 800.0, 600.0);
    assert_eq!(layout.rect_of(id("mixed")).x, 0.0);
    assert_eq!(layout.rect_of(id("planar")).x, 32.0);
    assert_eq!(layout.rect_of(id("planar")).y, 70.0);
}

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

use agent_browser_dom::{DocumentQueries, parse_html_document};
use agent_browser_layout::LayoutTree;

fn property(css: &str, property: &str) -> String {
    let tree = parse_html_document(
        &format!("<style>{css}</style><a id='target' class='link' href='/next'>Next page</a>"),
        "https://layers.example/",
        None,
    )
    .unwrap();
    let target = DocumentQueries::query_selector(&tree, tree.root(), "#target")
        .unwrap()
        .unwrap();
    LayoutTree::compute(&tree, 1280.0, 720.0)
        .style_of(target)
        .unwrap()
        .get_property_value(property)
}

#[test]
fn layer_blocks_apply_and_order_precedes_specificity() {
    assert_eq!(
        property("@LAYER\n garden {.link {display:flex}}", "display"),
        "flex"
    );
    assert_eq!(
        property("@layer garden {.link {display:flex}}", "display"),
        "flex"
    );
    assert_eq!(
        property(
            "@layer base, theme; @layer theme {.link {display:grid}} @layer base {#target {display:flex}}",
            "display"
        ),
        "grid"
    );
    assert_eq!(
        property(
            ".link {display:block} @layer theme {#target {display:flex}}",
            "display"
        ),
        "block"
    );
    assert_eq!(
        property(
            "@layer {.link {display:flex}} @layer {.link {display:grid}}",
            "display"
        ),
        "grid"
    );
}

#[test]
fn important_layer_priority_is_reversed_including_nested_layers() {
    assert_eq!(
        property(
            "@layer base, theme; @layer base {.link {display:flex!important}} @layer theme {#target {display:grid!important}} .link {display:block!important}",
            "display"
        ),
        "flex"
    );
    assert_eq!(
        property(
            "@layer theme {.link {display:block} @layer components {.link {display:grid}}}",
            "display"
        ),
        "block"
    );
    assert_eq!(
        property(
            "@layer theme {.link {display:block!important} @layer components {.link {display:grid!important}}}",
            "display"
        ),
        "grid"
    );
    assert_eq!(
        property(
            "@layer theme.first, theme.second; @layer theme.second {.link {display:grid}} @layer theme { @layer first {.link {display:flex}}}",
            "display"
        ),
        "grid"
    );
}

#[test]
fn layer_order_spans_stylesheets_and_conditional_blocks() {
    assert_eq!(
        property(
            "@layer base, theme;</style><style>@media(min-width:900px){@layer theme {.link {display:grid}}} @layer base {#target {display:flex}}",
            "display"
        ),
        "grid"
    );
    assert_eq!(
        property(
            "@layer base; @media(max-width:300px){@layer base {.link {display:grid}}} .link {display:flex}",
            "display"
        ),
        "flex"
    );
}

#[test]
fn rolled_back_custom_properties_control_native_layout_and_paint() {
    let document = |rules: &str| {
        parse_html_document(
            &format!("<!doctype html><style>body{{margin:0}} #target{{width:var(--width);height:20px;background:var(--color)}} {rules}</style><div id='target'></div>"),
            "https://layers.example/", None,
        ).unwrap()
    };
    let candidate = document(
        "#target{@layer base {--width:40px;--color:green} @layer theme {--empty:;--width:var(--empty) revert-layer;--color:revert-layer}}",
    );
    let reference = document("#target{--width:40px;--color:green}");
    let layout = LayoutTree::compute(&candidate, 100., 60.);
    let id = DocumentQueries::query_selector(&candidate, candidate.root(), "#target")
        .unwrap()
        .unwrap();
    assert_eq!(layout.style_of(id).unwrap().width, Some(40.));
    let actual = agent_browser_layout::render_page_to_framebuffer(&candidate, &layout);
    let expected = agent_browser_layout::render_page_to_framebuffer(
        &reference,
        &LayoutTree::compute(&reference, 100., 60.),
    );
    assert_eq!(actual, expected);
    assert!(actual.pixels.contains(&[0, 128, 0, 255]));
}

#[test]
fn ordinary_layer_rollback_preserves_box_geometry_and_side_colors() {
    let document = |rules: &str| {
        parse_html_document(
            &format!("<!doctype html><style>body{{margin:0;background:white}} {rules}</style><div id='target'></div>"),
            "https://layers.example/", None,
        ).unwrap()
    };
    let candidate = document(
        "@layer base {#target {width:40px;height:20px;padding:2px;background:green;border:3px solid blue}} @layer theme {#target {width:80px;padding:8px;background:red;border:6px solid red;width:revert-layer;background:revert-layer;padding-left:revert-layer;border-top:revert-layer}}",
    );
    let reference = document(
        "#target {width:40px;height:20px;padding:8px;padding-left:2px;background:green;border-style:solid;border-top-width:3px;border-top-color:blue;border-right-width:6px;border-right-color:red;border-bottom-width:6px;border-bottom-color:red;border-left-width:6px;border-left-color:red}",
    );
    let layout = LayoutTree::compute(&candidate, 100., 80.);
    let id = DocumentQueries::query_selector(&candidate, candidate.root(), "#target")
        .unwrap()
        .unwrap();
    let style = layout.style_of(id).unwrap();
    assert_eq!(style.width, Some(40.));
    assert_eq!(style.padding.left, 2.);
    assert_eq!(style.border.top, 3.);
    let actual = agent_browser_layout::render_page_to_framebuffer(&candidate, &layout);
    let expected = agent_browser_layout::render_page_to_framebuffer(
        &reference,
        &LayoutTree::compute(&reference, 100., 80.),
    );
    assert_eq!(actual, expected);
    for color in [[0, 128, 0, 255], [0, 0, 255, 255], [255, 0, 0, 255]] {
        assert!(actual.pixels.contains(&color));
    }
}

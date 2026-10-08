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

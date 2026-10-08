use agent_browser_dom::{DocumentQueries, parse_html_document};
use agent_browser_layout::{LayoutTree, evaluate_media_query, render_page_to_framebuffer};

#[test]
fn negation_applies_to_the_whole_media_query_before_list_matching() {
    for (query, width, height, expected) in [
        ("not all and (min-width: 0px)", 1280.0, 900.0, false),
        ("not all and (min-width: 560px)", 400.0, 900.0, true),
        ("not all and (min-width: 560px)", 1280.0, 900.0, false),
        (
            "not all and (min-width: 0px) and (max-width: 559.98px)",
            1280.0,
            900.0,
            true,
        ),
        ("not all and (max-width: -0.02px)", 1280.0, 900.0, true),
        ("NOT\tSCREEN and (min-height: 1000px)", 1280.0, 900.0, true),
        ("not print", 1280.0, 900.0, true),
        ("only screen and (min-width: 1000px)", 1280.0, 900.0, true),
        ("not all, (max-width: 500px)", 400.0, 900.0, true),
        ("not all, (max-width: 500px)", 1280.0, 900.0, false),
    ] {
        assert_eq!(
            evaluate_media_query(query, width, height),
            expected,
            "{query}"
        );
    }
}

#[test]
fn responsive_negated_queries_preserve_visible_paint_and_hit_targets() {
    let tree = parse_html_document(
        r#"<style>
          body {margin:0} a {display:block;width:120px;height:40px;background:#12ab34}
          @media not all and (min-width:0px) { .always {display:none!important} }
          @media not all and (max-width:559.98px) { .small {display:none!important} }
          @media not all and (min-width:560px) { .large {display:none!important} }
        </style><a class='always' id='always'>Always</a><a class='small' id='small'>Mobile</a><a class='large' id='large'>Desktop</a>"#,
        "https://media.example/", None,
    ).unwrap();
    let id = |name| {
        DocumentQueries::get_element_by_id(&tree, tree.root(), name)
            .unwrap()
            .unwrap()
    };
    for (width, visible, hidden) in [(400.0, "small", "large"), (1280.0, "large", "small")] {
        let layout = LayoutTree::compute(&tree, width, 900.0);
        assert_eq!(layout.element_from_point(20.0, 20.0), Some(id("always")));
        assert_eq!(layout.element_from_point(20.0, 60.0), Some(id(visible)));
        assert_eq!(layout.rect_of(id(hidden)).height, 0.0);
        let frame = render_page_to_framebuffer(&tree, &layout);
        assert_eq!(frame.get_pixel(110, 70), Some([18, 171, 52, 255]));
    }
}

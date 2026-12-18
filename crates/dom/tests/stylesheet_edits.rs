use agent_browser_dom::{DocumentLimits, DocumentTree};

#[test]
fn cssom_text_is_accounted_separately_and_released_when_dom_source_changes() {
    let mut tree = DocumentTree::new(
        "https://cssom.test/",
        Some(DocumentLimits {
            max_text_code_units: 100,
            ..DocumentLimits::default()
        }),
    )
    .unwrap();
    let style = tree.create_element("style").unwrap();
    tree.append(tree.root(), style).unwrap();
    tree.set_text_content(style, "div{color:red}").unwrap();
    let baseline = tree.text_code_units();
    let (generation, _) = tree.stylesheet_state(style, None).unwrap();
    tree.set_stylesheet_text(style, generation, "div{color:blue}".into())
        .unwrap();
    assert_eq!(tree.stylesheet_state(style, Some(generation)), Some((generation, None)));
    assert_eq!(tree.text_content(style).unwrap(), "div{color:red}");
    assert_eq!(tree.text_code_units(), baseline + "div{color:blue}".len());
    assert!(
        tree.set_stylesheet_text(style, generation, "x".repeat(100))
            .is_err()
    );
    assert_eq!(tree.stylesheet_override(style), Some("div{color:blue}"));
    let text = tree.first_child(style).unwrap().unwrap();
    tree.set_data(text, "div{color:red}").unwrap();
    assert_eq!(tree.text_code_units(), baseline);
    assert!(tree.stylesheet_override(style).is_none());
    let (replacement, _) = tree.stylesheet_state(style, None).unwrap();
    assert_ne!(generation, replacement);
    tree.set_stylesheet_text(style, generation, "div{color:purple}".into())
        .unwrap();
    assert!(tree.stylesheet_override(style).is_none());
    tree.set_stylesheet_text(style, replacement, "div{color:orange}".into())
        .unwrap();
    tree.remove(style).unwrap();
    assert_eq!(tree.text_code_units(), baseline);
    assert!(tree.stylesheet_state(style, None).is_none());
}

use agent_browser_dom::{DocumentLimits, DocumentTree};

#[test]
fn namespace_attribute_updates_respect_quota_and_keep_duplicate_names_distinct() {
    let mut tree = DocumentTree::new(
        "https://attributes.example/",
        Some(DocumentLimits {
            max_text_code_units: 32,
            ..DocumentLimits::default()
        }),
    )
    .unwrap();
    let element = tree.create_element("use").unwrap();
    tree.set_attribute_ns(element, Some("urn:one"), "a:value", "abc")
        .unwrap();
    tree.set_attribute_ns(element, Some("urn:two"), "a:value", "z")
        .unwrap();
    assert_eq!(tree.text_code_units(), 32);
    assert!(
        tree.set_attribute_ns(element, Some("urn:one"), "b:value", "too large")
            .is_err()
    );
    assert_eq!(tree.text_code_units(), 32);
    assert_eq!(
        tree.get_attribute_ns(element, Some("urn:one"), "value")
            .unwrap()
            .as_deref(),
        Some("abc")
    );
    assert!(
        tree.remove_attribute_ns(element, Some("urn:one"), "value")
            .unwrap()
    );
    assert_eq!(tree.text_code_units(), 15);
    assert_eq!(
        tree.get_attribute(element, "a:value").unwrap().as_deref(),
        Some("z")
    );
    assert_eq!(
        tree.get(element).unwrap().attribute_namespace(0),
        Some("urn:two")
    );
    tree.remove_attribute(element, "a:value").unwrap();
    assert_eq!(tree.text_code_units(), 0);
    assert!(tree.get(element).unwrap().attribute_namespaces.is_empty());
}

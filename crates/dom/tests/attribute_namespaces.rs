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

#[test]
fn utf16_attributes_preserve_quota_and_namespace_indices_across_copy() {
    let url = "https://attributes.example/";
    let mut src = DocumentTree::new(url, None).unwrap();
    let node = src.create_element("div").unwrap();
    let lone = [0xd800];
    src.set_attribute_ns_utf16(node, Some("u"), "p:a", &lone)
        .unwrap();

    let mut dst = DocumentTree::new(
        url,
        Some(DocumentLimits {
            max_text_code_units: 7,
            ..DocumentLimits::default()
        }),
    )
    .unwrap();
    let dest = dst.create_element("div").unwrap();
    dst.set_attribute(dest, "x", "1").unwrap();
    dst.copy_attributes_from(dest, &src, node).unwrap();
    assert_eq!(dst.text_code_units(), 7);
    assert_eq!(dst.attribute_unpaired_units(dest, 1), Some(lone.as_slice()));
    assert!(
        dst.set_attribute_ns(dest, Some("u"), "q:a", "too long")
            .is_err()
    );
    assert_eq!(dst.attribute_unpaired_units(dest, 1), Some(lone.as_slice()));
    // A replacement node can change the prefix, but its longer name must fit.
    assert!(
        dst.set_attribute_node(dest, Some("u"), "long:a", &lone)
            .is_err()
    );
    assert_eq!(dst.get(dest).unwrap().attributes[1].0, "p:a");
    assert_eq!(dst.attribute_unpaired_units(dest, 1), Some(lone.as_slice()));
    dst.remove_attribute(dest, "x").unwrap();
    assert_eq!(dst.attribute_unpaired_units(dest, 0), Some(lone.as_slice()));
    dst.set_attribute_ns(dest, Some("u"), "q:a", "�").unwrap();
    assert_eq!(dst.attribute_unpaired_units(dest, 0), None);
    assert_eq!(dst.text_code_units(), 5);
}

use agent_browser_dom::DocumentTree;

#[test]
fn color_attributes_resanitize_the_right_value_across_edits_and_reset() {
    let mut tree = DocumentTree::new("https://forms.test/", None).unwrap();
    let id = tree
        .create_element_with_attributes("input", [("value", "#1234"), ("type", "color")])
        .unwrap();
    assert_eq!(tree.control_value(id).unwrap(), "#112233");
    tree.set_attribute(id, "alpha", "").unwrap();
    let original = tree.control_value(id).unwrap();
    assert!(original.contains(" / "));
    tree.set_control_value(id, "#fedc").unwrap();
    tree.remove_attribute(id, "alpha").unwrap();
    tree.set_attribute(id, "alpha", "").unwrap();
    assert!(!tree.control_value(id).unwrap().contains(" / "));
    tree.reset_input_value(id).unwrap();
    assert_eq!(tree.control_value(id).unwrap(), original);
    tree.remove_attribute(id, "type").unwrap();
    assert_eq!(tree.control_value(id).unwrap(), "#1234");
    tree.set_attribute(id, "value", "changed").unwrap();
    assert_eq!(tree.control_value(id).unwrap(), "changed");
}

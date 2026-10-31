use agent_browser_dom::DocumentTree;

#[test]
fn text_value_sanitization_preserves_defaults_across_edit_and_reset() {
    let mut tree = DocumentTree::new("https://forms.test/", None).unwrap();
    let id = tree
        .create_element_with_attributes("input", [("value", " a\nb ,  c "), ("type", "email")])
        .unwrap();
    assert_eq!(tree.control_value(id).unwrap(), "ab ,  c");
    tree.set_attribute(id, "multiple", "").unwrap();
    assert_eq!(tree.control_value(id).unwrap(), "ab,c");
    tree.set_control_value(id, " x , y ").unwrap();
    tree.set_attribute(id, "value", " new\rdefault ").unwrap();
    assert_eq!(tree.control_value(id).unwrap(), "x,y");
    tree.remove_attribute(id, "multiple").unwrap();
    tree.reset_input_value(id).unwrap();
    assert_eq!(tree.control_value(id).unwrap(), "newdefault");
    tree.set_control_value(id, " updated ").unwrap();
    tree.remove_attribute(id, "type").unwrap();
    assert_eq!(tree.control_value(id).unwrap(), "updated");
    tree.reset_input_value(id).unwrap();
    assert_eq!(
        tree.get_attribute(id, "value").unwrap().unwrap(),
        " new\rdefault "
    );
    tree.remove_attribute(id, "value").unwrap();
    assert_eq!(tree.control_value(id).unwrap(), "");
}

#[test]
fn parsed_email_uses_all_initial_attributes_before_sanitizing() {
    use agent_browser_dom::{DocumentQueries, parse_html_document};

    let tree = parse_html_document(
        "<input value=' a\nb , c ' type='email' multiple><input multiple type='email' value=' a\nb , c '>",
        "https://forms.test/",
        None,
    )
    .unwrap();
    let inputs = DocumentQueries::query_selector_all(&tree, tree.root(), "input").unwrap();
    assert_eq!(inputs.len(), 2);
    for id in inputs {
        assert_eq!(tree.control_value(id).unwrap(), "a\nb,c");
    }
}

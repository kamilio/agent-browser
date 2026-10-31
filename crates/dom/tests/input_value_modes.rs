use agent_browser_dom::{DocumentLimits, DocumentTree};

#[test]
fn reflected_values_distinguish_absent_empty_and_edited_attributes() {
    let mut tree = DocumentTree::new("about:blank", None).unwrap();
    let id = tree.create_element("input").unwrap();
    tree.set_attribute(id, "type", "checkbox").unwrap();
    assert_eq!(tree.control_value(id).unwrap(), "on");
    tree.set_control_value(id, "").unwrap();
    assert_eq!(
        tree.get_attribute(id, "value").unwrap().as_deref(),
        Some("")
    );
    assert_eq!(tree.control_value(id).unwrap(), "");
    tree.remove_attribute(id, "value").unwrap();
    assert_eq!(tree.control_value(id).unwrap(), "on");
    tree.set_attribute(id, "type", "text").unwrap();
    assert_eq!(tree.control_value(id).unwrap(), "");
    tree.set_control_value(id, "new\nvalue").unwrap();
    tree.set_attribute(id, "type", "hidden").unwrap();
    assert_eq!(
        tree.get_attribute(id, "value").unwrap().as_deref(),
        Some("newvalue")
    );
    tree.set_attribute(id, "value", "changed").unwrap();
    assert_eq!(tree.control_value(id).unwrap(), "changed");
}

#[test]
fn reflecting_a_value_obeys_the_attribute_limit_atomically() {
    let mut tree = DocumentTree::new(
        "about:blank",
        Some(DocumentLimits {
            max_text_code_units: 12,
            ..DocumentLimits::default()
        }),
    )
    .unwrap();
    let id = tree.create_element("input").unwrap();
    tree.set_control_value(id, "test").unwrap();
    assert!(tree.set_attribute(id, "type", "radio").is_err());
    assert_eq!(tree.control_value(id).unwrap(), "test");
    assert!(!tree.has_attribute(id, "type").unwrap());
    assert!(!tree.has_attribute(id, "value").unwrap());
}

#[test]
fn week_and_local_datetime_accept_long_years_and_normalize_only_the_time() {
    use agent_browser_dom::sanitize_calendar_input;
    assert_eq!(
        sanitize_calendar_input("week", "100000000000000002015-W53").as_deref(),
        Some("100000000000000002015-W53")
    );
    assert_eq!(
        sanitize_calendar_input("week", "100000000000000002014-W53").as_deref(),
        Some("")
    );
    assert_eq!(
        sanitize_calendar_input("datetime-local", "12024-02-29 23:59:10.100").as_deref(),
        Some("12024-02-29T23:59:10.1")
    );
}

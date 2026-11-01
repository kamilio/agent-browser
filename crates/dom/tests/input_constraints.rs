use agent_browser_dom::{DocumentQueries, input_numeric_validity, parse_html_document};

#[test]
fn decimal_step_residues_keep_the_attribute_base_and_small_nonzero_remainders() {
    let mismatch = |v, step, base| {
        input_numeric_validity("number", v, None, None, Some(step), Some(base)).step_mismatch
    };
    assert!(!mismatch("17", "3e-15", "2"));
    assert!(mismatch("17", "3e-15", "0"));
    assert!(!mismatch("-12345678.9", "1e-12", "0"));
    assert!(!mismatch("0.035", "0.01", "0.005"));
    assert!(mismatch("0.035", "0.01", "0.0051"));
}

#[test]
fn validation_and_checkedness_use_the_same_tree_and_form_owner_for_radios() {
    let mut tree = parse_html_document(
        "<form id=a><input type=radio name=n id=r required></form><form id=b><input type=radio name=n id=s checked></form><input type=radio name=n form=a id=t>",
        "https://forms.test/", None,
    ).unwrap();
    let find = |name| {
        DocumentQueries::get_element_by_id(&tree, tree.root(), name)
            .unwrap()
            .unwrap()
    };
    let (r, s, t) = (find("r"), find("s"), find("t"));
    assert!(tree.radio_value_missing(t).unwrap());
    assert!(DocumentQueries::matches(&tree, r, ":invalid").unwrap());
    tree.set_control_checked(t, true).unwrap();
    assert!(tree.control_checked(s).unwrap());
    assert!(!tree.radio_value_missing(r).unwrap());
    assert!(DocumentQueries::matches(&tree, r, ":valid").unwrap());
    tree.remove(t).unwrap();
    assert!(tree.radio_value_missing(r).unwrap());
}

#[test]
fn parser_owned_radios_reassociate_without_reviving_old_links() {
    let mut tree = parse_html_document(
        "<input type=radio name=g checked id=outer><table><form><tr><td><input type=radio name=g checked id=inner></table>",
        "https://forms.test/", None,
    ).unwrap();
    let find = |selector| {
        DocumentQueries::query_selector(&tree, tree.root(), selector)
            .unwrap()
            .unwrap()
    };
    let (form, outer, inner, table) = (find("form"), find("#outer"), find("#inner"), find("table"));
    assert!(tree.control_checked(outer).unwrap() && tree.control_checked(inner).unwrap());
    assert_eq!(tree.listed_controls(form).unwrap(), [inner]);
    tree.set_attribute(inner, "form", "missing").unwrap();
    tree.remove_attribute(inner, "form").unwrap();
    assert_eq!(tree.form_owner(inner).unwrap(), None);
    assert!(tree.listed_controls(form).unwrap().is_empty());
    assert!(tree.control_checked(inner).unwrap() && !tree.control_checked(outer).unwrap());
    tree.append(table, form).unwrap();
    assert_eq!(tree.form_owner(inner).unwrap(), None);
}

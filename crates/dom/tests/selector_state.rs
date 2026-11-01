use agent_browser_dom::{DocumentQueries, parse_html_document};

#[test]
fn repeated_selector_matches_follow_mutations_and_document_identity() {
    let mut tree = parse_html_document(
        "<div class='parent'><a id='item' class='link'>First</a></div>",
        "https://selectors.example/",
        None,
    )
    .unwrap();
    let item = DocumentQueries::query_selector(&tree, tree.root(), "#item")
        .unwrap()
        .unwrap();
    let selector = ".parent > a.link:not([hidden])";
    assert!(DocumentQueries::matches(&tree, item, selector).unwrap());
    tree.set_attribute(item, "hidden", "").unwrap();
    assert!(!DocumentQueries::matches(&tree, item, selector).unwrap());
    tree.remove_attribute(item, "hidden").unwrap();
    assert!(DocumentQueries::matches(&tree, item, selector).unwrap());
    tree.set_attribute(item, "class", "other").unwrap();
    assert!(!DocumentQueries::matches(&tree, item, selector).unwrap());
    let other = parse_html_document(
        "<a id='item' class='link'>Second</a>",
        "https://other.example/",
        None,
    )
    .unwrap();
    let item = DocumentQueries::query_selector(&other, other.root(), "#item")
        .unwrap()
        .unwrap();
    assert!(!DocumentQueries::matches(&other, item, selector).unwrap());
    for _ in 0..2 {
        assert!(DocumentQueries::matches(&other, item, "a[").is_err());
        assert!(DocumentQueries::matches(&other, item, ":scope.link").unwrap());
    }
}

#[test]
fn dash_match_compares_whole_utf8_prefixes() {
    let tree = parse_html_document("<p lang='é-fr'>", "about:blank", None).unwrap();
    let p = DocumentQueries::query_selector(&tree, tree.root(), "p").unwrap().unwrap();
    for (selector, expected) in [("[lang|=a]", false), ("[lang|=é]", true), ("[lang|=é-fr]", true)] {
        assert_eq!(DocumentQueries::matches(&tree, p, selector).unwrap(), expected);
    }
}

#[test]
fn forgiving_lists_recover_at_component_boundaries_without_ignoring_limits() {
    use agent_browser_dom::selectors::{MAX_SELECTOR_COMPONENTS, supports_selector};
    use agent_browser_dom::{DomError, selector_specificity};
    let tree = parse_html_document(
        "<main><p id='hit' title='x,y'></p></main>",
        "about:blank",
        None,
    )
    .unwrap();
    let root = tree.root();
    let hit = DocumentQueries::get_element_by_id(&tree, root, "hit").unwrap();
    for selector in [
        r#":is(:bad("),,", [a=',']), [title='x,y'])"#,
        r":where(.broken!/**/, #hit/*,)*/,)",
        r":is(:not(), :is(:unknown, #hit))",
        r":is(:bad\,escaped, #hit)",
    ] {
        assert_eq!(
            DocumentQueries::query_selector(&tree, root, selector).unwrap(),
            hit
        );
        assert!(!supports_selector(selector));
    }
    for selector in [
        ":not(#hit,)",
        ":has(:has(p))",
        ":not(a || b)",
        ":is([oops))",
        ":nth-child(2n 🌱)",
        ":nth-child(2n 4)",
        ":nth-child(2 n+1)",
        ":nth-last-child(n + 1 2)",
    ] {
        assert!(
            DocumentQueries::query_selector(&tree, root, selector).is_err(),
            "{selector}"
        );
    }
    assert!(supports_selector(":nth-child(-2n + 3 of p)"));
    assert!(supports_selector(":has(:is(p, #hit))"));
    assert!(!supports_selector("main, p"));
    assert_eq!(
        selector_specificity(":is(#discarded:bad, .ok)").unwrap(),
        [0, 1, 0]
    );
    assert!(matches!(
        selector_specificity(&format!(
            ":is({}, p)",
            ".a".repeat(MAX_SELECTOR_COMPONENTS + 1)
        )),
        Err(DomError::ResourceLimit(_))
    ));
}

#[test]
fn pseudo_elements_can_share_rules_with_elements_but_never_match_dom_nodes() {
    use agent_browser_dom::selectors::supports_selector;
    let tree = parse_html_document("<p class='target'>", "about:blank", None).unwrap();
    let p = DocumentQueries::query_selector(&tree, tree.root(), "p")
        .unwrap()
        .unwrap();
    for selector in [
        ":before",
        "p::after::marker",
        "p::-webkit-unknown:hover",
        ":is(::first-line)",
    ] {
        assert!(!DocumentQueries::matches(&tree, p, selector).unwrap());
    }
    assert!(DocumentQueries::matches(&tree, p, "::before, .target").unwrap());
    for invalid in [
        "::before .target",
        "::before.target",
        "::-webkit-unknown::before",
        "p::unknown",
        ":not(::after)",
    ] {
        assert!(
            DocumentQueries::matches(&tree, p, invalid).is_err(),
            "{invalid}"
        );
    }
    assert!(!supports_selector("p::-webkit-unknown"));
    assert!(supports_selector("p::before"));
}

use agent_browser_dom::{
    BrowserEvent, DocumentEvents, DocumentLimits, DocumentQueries, DocumentTree, DomError,
    EventPhase, EventTargetId, HTML_NAMESPACE, ListenerOptions, SVG_NAMESPACE,
    insert_adjacent_html, parse_html_document, selector_specificity, serialize_html,
    set_inner_html, set_outer_html,
};

#[test]
fn replacing_and_reinserting_children_updates_native_iterators_in_removal_order() {
    let mut tree =
        parse_html_document("<p><i></i><b></b><em></em></p>", "about:blank", None).unwrap();
    let parent = tree
        .first_child(tree.body().unwrap().unwrap())
        .unwrap()
        .unwrap();
    let first = tree.first_child(parent).unwrap().unwrap();
    let last = tree.last_child(parent).unwrap().unwrap();
    let it = tree.create_node_iterator(parent).unwrap();
    for expected in [parent, first] {
        it.begin();
        assert_eq!(it.advance(&tree, true, u32::MAX), Some(expected));
        it.accept();
    }
    tree.replace_child(parent, last, first).unwrap();
    assert_eq!(it.reference(), parent);
    it.begin();
    assert_eq!(it.advance(&tree, true, u32::MAX), Some(last));
    it.accept();
    tree.insert(parent, last, Some(last)).unwrap();
    assert_eq!(it.reference(), parent);
    assert_eq!(tree.first_child(parent).unwrap(), Some(last));
    it.begin();
    assert_eq!(it.advance(&tree, true, u32::MAX), Some(last));
    it.accept();
    tree.replace_child(parent, last, last).unwrap();
    assert_eq!(it.reference(), parent);
}

#[test]
fn trailing_html_text_keeps_the_open_element_but_comments_follow_the_insertion_mode() {
    let tree = parse_html_document(
        "<body><p>x</body> <!--one--></html> <!--two-->!",
        "about:blank",
        None,
    )
    .unwrap();
    assert_eq!(
        serialize_html(&tree, tree.root(), false, None).unwrap(),
        "<html><head></head><body><p>x  !</p></body><!--one--></html><!--two-->"
    );
}

#[test]
fn null_handling_preserves_reference_boundaries_and_first_attribute_values() {
    let tree = parse_html_document(
        "<!doctype html><p A\0='x\0y' a�='ignored'>&am\0p;&#0;\0<!--a\0b--><textarea>\0&amp;</textarea>",
        "about:blank",
        None,
    )
    .unwrap();
    let p = tree
        .first_child(tree.body().unwrap().unwrap())
        .unwrap()
        .unwrap();
    let node = tree.get(p).unwrap();
    assert_eq!(node.get_attribute("a�"), Some("x�y"));
    assert_eq!(node.attributes.len(), 1);
    assert_eq!(tree.get(node.children[0]).unwrap().data, "&amp;�");
    assert_eq!(tree.get(node.children[1]).unwrap().data, "a�b");
    assert_eq!(tree.text_content(node.children[2]).unwrap(), "�&");
}

#[test]
fn frameset_replacement_keeps_head_scripts_and_discards_detached_body_scripts() {
    let (tree, scripts) = agent_browser_dom::html::parse_html_document_with_scripts(
        "<!doctype html><title>head</title><script>a</script><div><script>b</script><frameset cols='*'><frame><noframes><b>fallback</b></noframes></frameset></html><!--end-->",
        "about:blank",
        None,
    )
    .unwrap();
    assert_eq!(scripts.len(), 1);
    assert_eq!(tree.child_text_content(scripts[0]).unwrap(), "a");
    let frameset = tree.body().unwrap().unwrap();
    assert_eq!(tree.get(frameset).unwrap().tag_name, "frameset");
    assert_eq!(tree.get(frameset).unwrap().get_attribute("cols"), Some("*"));
    assert_eq!(tree.text_content(frameset).unwrap(), "<b>fallback</b>");
    let last = tree.last_child(tree.root()).unwrap().unwrap();
    assert_eq!(tree.get(last).unwrap().data, "end");
}

#[test]
fn frameset_fragment_rejects_over_budget_replacement_before_removing_children() {
    let mut tree = parse_html_document(
        "<frameset><frame>",
        "about:blank",
        Some(DocumentLimits {
            max_nodes: 12,
            ..Default::default()
        }),
    )
    .unwrap();
    let frameset = tree.body().unwrap().unwrap();
    let original = tree.first_child(frameset).unwrap();
    assert!(matches!(
        set_inner_html(&mut tree, frameset, &"<frame>".repeat(12)),
        Err(DomError::ResourceLimit(_))
    ));
    assert_eq!(tree.first_child(frameset).unwrap(), original);
}

#[test]
fn foreign_end_tags_use_the_fragment_context_and_paragraph_scope() {
    let mut tree = DocumentTree::new("about:blank", None).unwrap();
    let context = tree.create_element("div").unwrap();
    for (markup, expected) in [
        (
            "<p><math><annotation-xml></p>x",
            "<p><math><annotation-xml></annotation-xml></math></p>x",
        ),
        (
            "<p><math><annotation-xml encoding=text/html></p>x",
            "<p><math><annotation-xml encoding=\"text/html\"><p></p>x</annotation-xml></math></p>",
        ),
        (
            "<svg><g></br><span>x",
            "<svg><g></g></svg><br><span>x</span>",
        ),
    ] {
        set_inner_html(&mut tree, context, markup).unwrap();
        assert_eq!(
            serialize_html(&tree, context, false, None).unwrap(),
            expected
        );
    }
}

#[test]
fn implied_end_tags_respect_nested_scopes() {
    let mut tree = DocumentTree::new("about:blank", None).unwrap();
    let context = tree.create_element("div").unwrap();
    for (markup, expected) in [
        (
            "<p><svg><foreignObject><p>x</p></foreignObject></svg><h1>y",
            "<p><svg><foreignObject><p>x</p></foreignObject></svg></p><h1>y</h1>",
        ),
        (
            "<ruby><rtc>a<rt>b<rp>c<rb>d",
            "<ruby><rtc>a<rt>b</rt><rp>c</rp></rtc><rb>d</rb></ruby>",
        ),
        (
            "<ul><li>a<search><li>b",
            "<ul><li>a<search><li>b</li></search></li></ul>",
        ),
    ] {
        set_inner_html(&mut tree, context, markup).unwrap();
        assert_eq!(
            serialize_html(&tree, context, false, None).unwrap(),
            expected
        );
    }
}

#[test]
fn frame_target_names_share_the_text_budget_and_release_it_on_attribute_changes() {
    let mut tree = DocumentTree::new(
        "about:blank",
        Some(DocumentLimits {
            max_text_code_units: 20,
            ..Default::default()
        }),
    )
    .unwrap();
    let f = tree.create_element("iframe").unwrap();
    tree.set_attribute(f, "name", "attr").unwrap();
    tree.set_frame_name(f, Some(("a".repeat(12), None))).unwrap();
    assert!(matches!(
        tree.set_frame_name(f, Some(("b".repeat(13), None))),
        Err(DomError::ResourceLimit(_))
    ));
    assert_eq!(tree.frame_name(f).0, "aaaaaaaaaaaa");
    tree.set_attribute(f, "name", "bbbbbbbbbbbbbbbb").unwrap();
    assert_eq!(tree.text_code_units(), 20);
    tree.set_frame_name(f, Some((String::new(), None))).unwrap();
    tree.remove_attribute(f, "name").unwrap();
    assert_eq!(tree.text_code_units(), 0);
}

#[test]
fn secondary_doctype_identifiers_respect_the_shared_text_budget() {
    let mut tree = DocumentTree::new(
        "about:blank",
        Some(DocumentLimits {
            max_text_code_units: 64,
            ..Default::default()
        }),
    )
    .unwrap();
    tree.create_text(&"x".repeat(50)).unwrap();
    let before = (tree.node_count(), tree.text_code_units());
    assert!(matches!(
        tree.parse_secondary_html_document(
            "<!doctype html PUBLIC '1234567890' '1234567890'>",
            "about:blank",
            false,
        ),
        Err(DomError::ResourceLimit(_))
    ));
    assert_eq!((tree.node_count(), tree.text_code_units()), before);
}

#[test]
fn doctype_mode_belongs_to_the_context_document() {
    use agent_browser_dom::DocumentMode;
    let mut tree =
        parse_html_document("<!doctype html><p>", "https://example.test/", None).unwrap();
    for (declaration, mode, in_paragraph) in [
        ("<!doctype html PUBLIC 'HTML'>", DocumentMode::Quirks, true),
        (
            "<!doctype html PUBLIC '-//IETF//DTD HTML custom//EN'>",
            DocumentMode::NoQuirks,
            false,
        ),
        (
            "<!doctype html PUBLIC '-//W3C//DTD HTML 4.01 Transitional//EN' ''>",
            DocumentMode::Quirks,
            true,
        ),
        (
            "<!doctype html PUBLIC '-//W3C//DTD HTML 4.01 Transitional//EN' 'x'>",
            DocumentMode::LimitedQuirks,
            false,
        ),
        ("</ignored><!doctype html>", DocumentMode::Quirks, true),
    ] {
        let doc = tree
            .parse_secondary_html_document(declaration, "about:blank", false)
            .unwrap();
        assert_eq!(tree.parsed_document_mode(doc), mode, "{declaration}");
        let body = tree.document_body(doc).unwrap().unwrap();
        set_inner_html(&mut tree, body, "<p><table>").unwrap();
        let p = tree.first_child(body).unwrap().unwrap();
        assert_eq!(
            tree.first_child(p).unwrap().is_some(),
            in_paragraph,
            "{declaration}"
        );
        assert_eq!(tree.mode(), DocumentMode::NoQuirks);
    }
}

#[test]
fn character_references_use_the_longest_match_and_respect_attribute_context() {
    let tree = parse_html_document(
        "<p title='&notit;|&not=|&not!|&notin;|&acE;' data-next=&ampx>&notit;|&not=|&not!|&notin;|&acE;|&#x80;|&amp;lt;",
        "https://example.test/",
        None,
    )
    .unwrap();
    let p = tree
        .first_child(tree.body().unwrap().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        tree.get(p).unwrap().get_attribute("title"),
        Some("&notit;|&not=|¬!|∉|∾\u{333}")
    );
    assert_eq!(
        tree.get(p).unwrap().get_attribute("data-next"),
        Some("&ampx")
    );
    assert_eq!(
        tree.child_text_content(p).unwrap(),
        "¬it;|¬=|¬!|∉|∾\u{333}|€|&lt;"
    );
}

#[test]
fn html_parser_keeps_tokenized_attribute_names_and_rejects_over_budget_values() {
    let mut tree = parse_html_document(
        "<html =h><body =b><p =a v:first=x =a=ignored>old",
        "https://example.test/",
        Some(DocumentLimits {
            max_text_code_units: 80,
            ..Default::default()
        }),
    )
    .unwrap();
    let root = tree.document_element().unwrap().unwrap();
    let body = tree.body().unwrap().unwrap();
    let p = tree.first_child(body).unwrap().unwrap();
    assert_eq!(tree.get(root).unwrap().get_attribute("=h"), Some(""));
    assert_eq!(tree.get(body).unwrap().get_attribute("=b"), Some(""));
    assert_eq!(tree.get(p).unwrap().get_attribute("=a"), Some(""));
    assert_eq!(tree.get(p).unwrap().get_attribute("v:first"), Some("x"));
    tree.create_text(&"x".repeat(80 - tree.text_code_units() - 2))
        .unwrap();
    assert!(matches!(
        set_inner_html(&mut tree, body, "<i title='too long'>"),
        Err(DomError::ResourceLimit(_))
    ));
    assert_eq!(tree.first_child(body).unwrap(), Some(p));
}

#[test]
fn fragment_cdata_uses_the_context_namespace_and_charges_merged_text() {
    use agent_browser_dom::NodeKind;
    let mut tree = DocumentTree::new(
        "https://example.test/",
        Some(DocumentLimits {
            max_text_code_units: 64,
            ..Default::default()
        }),
    )
    .unwrap();
    let el = tree
        .create_element_ns(Some("urn:custom"), "example")
        .unwrap();
    set_inner_html(&mut tree, el, "x<![CDATA[<&😀]]>y").unwrap();
    let children = &tree.get(el).unwrap().children;
    assert_eq!(children.len(), 1);
    assert_eq!(tree.get(children[0]).unwrap().kind, NodeKind::Text);
    assert_eq!(tree.child_text_content(el).unwrap(), "x<&😀y");
    assert_eq!(tree.text_code_units(), 6);
    tree.create_text(&"a".repeat(56)).unwrap();
    assert!(matches!(
        set_inner_html(&mut tree, el, "1<![CDATA[😀]]>"),
        Err(DomError::ResourceLimit(_))
    ));
    assert_eq!(tree.child_text_content(el).unwrap(), "x<&😀y");
}

#[test]
fn script_boundaries_follow_html_text_state_and_namespace() {
    let markup = concat!(
        "<body><script/>let s='<!--<ScRiPt></script>'; // -->\n</script foo='>'>",
        "<svg><script/><title><b>x</b></title></svg><plaintext><i>literal</i>"
    );
    let tree = parse_html_document(markup, "https://example.test/", None).unwrap();
    let body = tree.body().unwrap().unwrap();
    let nodes = &tree.get(body).unwrap().children;
    assert_eq!(nodes.len(), 3);
    assert_eq!(
        tree.child_text_content(nodes[0]).unwrap(),
        "let s='<!--<ScRiPt></script>'; // -->\n"
    );
    let svg = &tree.get(nodes[1]).unwrap().children;
    assert_eq!(svg.len(), 2);
    assert!(tree.get(svg[0]).unwrap().children.is_empty());
    let child = tree.first_child(svg[1]).unwrap().unwrap();
    assert_eq!(tree.get(child).unwrap().tag_name, "b");
    assert_eq!(tree.child_text_content(nodes[2]).unwrap(), "<i>literal</i>");
}

#[test]
fn fragment_foreign_start_tags_use_the_context_and_return_to_html_at_breakout_tags() {
    let mut tree = DocumentTree::new("https://example.test/", None).unwrap();
    let svg = tree
        .create_element_ns(Some(SVG_NAMESPACE), "svg:path")
        .unwrap();
    set_inner_html(
        &mut tree,
        svg,
        "<g><font/></g><g><font face=x>text</font></g>",
    )
    .unwrap();
    let children = &tree.get(svg).unwrap().children;
    assert_eq!(children.len(), 3);
    let font = tree
        .get(tree.get(children[0]).unwrap().children[0])
        .unwrap();
    assert_eq!(font.namespace_uri.as_deref(), Some(SVG_NAMESPACE));
    let font = tree.get(children[2]).unwrap();
    assert_eq!(
        (&*font.tag_name, font.namespace_uri.as_deref()),
        ("font", Some(HTML_NAMESPACE))
    );

    let annotation = tree
        .create_element_ns(Some(agent_browser_dom::MATHML_NAMESPACE), "annotation-xml")
        .unwrap();
    tree.set_attribute(annotation, "encoding", "TEXT/HTML")
        .unwrap();
    set_inner_html(&mut tree, annotation, "<x-example></x-example>").unwrap();
    let child = tree.first_child(annotation).unwrap().unwrap();
    assert_eq!(
        tree.get(child).unwrap().namespace_uri.as_deref(),
        Some(HTML_NAMESPACE)
    );
}

#[test]
fn html_start_tags_ignore_only_the_immediately_following_line_feed() {
    let markup = "<pre>\r\n\nA</pre><listing>&#10;B</listing><textarea>\n</textarea>\n<pre><!--keep-->\nC</pre><pre> \nD</pre>";
    let expected = "<pre>\nA</pre><listing>B</listing><textarea></textarea>\n<pre><!--keep-->\nC</pre><pre> \nD</pre>";
    let mut tree = parse_html_document(markup, "https://example.test/", None).unwrap();
    let body = DocumentQueries::query_selector(&tree, tree.root(), "body")
        .unwrap()
        .unwrap();
    assert_eq!(serialize_html(&tree, body, false, None).unwrap(), expected);
    set_inner_html(&mut tree, body, markup).unwrap();
    assert_eq!(serialize_html(&tree, body, false, None).unwrap(), expected);
    let textarea = DocumentQueries::query_selector(&tree, body, "textarea")
        .unwrap()
        .unwrap();
    assert!(tree.get(textarea).unwrap().children.is_empty());
}

#[test]
fn fragment_text_depends_on_context_namespace_and_tokenizer_state() {
    let mut tree = DocumentTree::new("https://example.test/", None).unwrap();
    for tag in [
        "textarea",
        "title",
        "script",
        "style",
        "xmp",
        "iframe",
        "noembed",
        "noframes",
        "noscript",
        "plaintext",
    ] {
        let el = tree.create_element(tag).unwrap();
        let markup = format!("\r\n&amp;<i><!--</{tag}>");
        set_inner_html(&mut tree, el, &markup).unwrap();
        let expected = if matches!(tag, "title" | "textarea") {
            "&"
        } else {
            "&amp;"
        };
        let children = &tree.get(el).unwrap().children;
        assert_eq!(children.len(), 1, "{tag}");
        assert_eq!(
            tree.child_text_content(el).unwrap(),
            format!("\n{expected}<i><!--</{tag}>")
        );
        set_inner_html(&mut tree, el, "").unwrap();
        assert!(tree.get(el).unwrap().children.is_empty());
    }
    let pre = tree.create_element("pre").unwrap();
    set_inner_html(&mut tree, pre, "\n<b>B</b>").unwrap();
    assert_eq!(
        serialize_html(&tree, pre, false, None).unwrap(),
        "\n<b>B</b>"
    );
    let svg = tree
        .create_element_ns(Some(SVG_NAMESPACE), "title")
        .unwrap();
    set_inner_html(&mut tree, svg, "<g>\n</g>").unwrap();
    assert_eq!(
        serialize_html(&tree, svg, false, None).unwrap(),
        "<g>\n</g>"
    );
}

#[test]
fn html_serialization_limits_count_escaped_utf16_units() {
    let mut tree = DocumentTree::new("https://example.test/", None).unwrap();
    let text = tree.create_text("").unwrap();
    assert_eq!(serialize_html(&tree, text, true, Some(0)).unwrap(), "");
    for units in [vec![0xd800, 38, 0xdfff], vec![0xd83d, 0xde00, 38]] {
        tree.set_data_utf16(text, units.clone()).unwrap();
        let expected = String::from_utf16_lossy(&units).replace('&', "&amp;");
        assert_eq!(
            serialize_html(&tree, text, true, Some(7)).unwrap(),
            expected
        );
        assert!(matches!(
            serialize_html(&tree, text, true, Some(6)),
            Err(DomError::ResourceLimit(_))
        ));
    }
    let el = tree.create_element("p").unwrap();
    tree.set_attribute(el, "x", "¢😀\u{a0}<&>\"").unwrap();
    let expected = "<p x=\"¢😀&nbsp;&lt;&amp;&gt;&quot;\"></p>";
    let limit = expected.encode_utf16().count();
    assert_eq!(
        serialize_html(&tree, el, true, Some(limit)).unwrap(),
        expected
    );
    assert!(serialize_html(&tree, el, true, Some(limit - 1)).is_err());
}

#[test]
fn splitting_text_at_full_capacity_transfers_units_without_losing_data() {
    let mut tree = DocumentTree::new(
        "about:blank",
        Some(DocumentLimits {
            max_nodes: 3,
            max_text_code_units: 4,
            ..DocumentLimits::default()
        }),
    )
    .unwrap();
    let text = tree.create_text("A😀B").unwrap();
    let tail = tree.split_text(text, 2).unwrap();
    assert_eq!(tree.unpaired_data(text), Some([65, 0xd83d].as_slice()));
    assert_eq!(tree.unpaired_data(tail), Some([0xde00, 66].as_slice()));
    assert_eq!(tree.text_code_units(), 4);
    let revision = tree.revision();
    assert!(matches!(
        tree.split_text(tail, 1),
        Err(DomError::ResourceLimit(_))
    ));
    assert_eq!(tree.revision(), revision);
    assert_eq!(tree.unpaired_data(tail), Some([0xde00, 66].as_slice()));
}

#[test]
fn character_data_limit_counts_utf16_and_failed_writes_preserve_unpaired_units() {
    let limits = DocumentLimits {
        max_text_code_units: 4,
        ..DocumentLimits::default()
    };
    let mut tree = DocumentTree::new("https://example.test/", Some(limits)).unwrap();
    let text = tree.create_text("").unwrap();
    tree.set_data_utf16(text, vec![0xd800, 0x61]).unwrap();
    let copy = tree.clone_node(text, false).unwrap();
    let revision = tree.revision();
    assert!(matches!(
        tree.set_data_utf16(text, vec![0xdfff; 3]),
        Err(DomError::ResourceLimit(_))
    ));
    assert_eq!(tree.revision(), revision);
    assert_eq!(tree.text_code_units(), 4);
    assert_eq!(tree.unpaired_data(text), Some([0xd800, 0x61].as_slice()));
    tree.set_data(text, "�a").unwrap();
    assert_eq!(tree.unpaired_data(text), None);
    assert_eq!(tree.unpaired_data(copy), Some([0xd800, 0x61].as_slice()));
}

#[test]
fn html_processing_instructions_preserve_position_and_leave_invalid_targets_as_comments() {
    let tree = parse_html_document(
        "<?xml version='1.0'?><html><?before><head></head><body><?script   value?><?a:b?><textarea><?raw?></textarea></body></html><?after>",
        "https://example.test/",
        None,
    )
    .unwrap();
    assert_eq!(
        serialize_html(&tree, tree.root(), false, None).unwrap(),
        "<!--?xml version='1.0'?--><html><?before ?><head></head><body><?script value?><!--?a:b?--><textarea>&lt;?raw?&gt;</textarea></body></html><?after ?>"
    );
    assert!(
        DocumentQueries::get_elements_by_tag_name(&tree, tree.root(), "script")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn owns_document_tree_and_preserves_references_across_moves() {
    let mut tree = DocumentTree::new("https://example.com", None).unwrap();
    let body = tree.create_element("BODY").unwrap();
    let button = tree
        .create_element_with_attributes("button", [("id", "save")])
        .unwrap();
    let label = tree.create_text("Save").unwrap();
    tree.append(tree.root(), body).unwrap();
    tree.append(body, button).unwrap();
    tree.append(button, label).unwrap();

    let reference = tree.reference(button).unwrap();
    let sibling = tree.create_element("div").unwrap();
    tree.append(body, sibling).unwrap();
    tree.append(sibling, button).unwrap();
    tree.set_attribute(button, "aria-label", "Save changes")
        .unwrap();

    let resolved = tree.resolve(reference).unwrap();
    assert_eq!(resolved.tag_name, "button");
    assert_eq!(resolved.parent, Some(sibling));
    assert_eq!(tree.text_content(body).unwrap(), "Save");
    assert_eq!(tree.children_of(body).unwrap(), &[sibling]);
    assert_eq!(tree.get(body).unwrap().tag_name, "body");
}

#[test]
fn rejects_disconnected_foreign_and_closed_references() {
    let mut first = DocumentTree::new("https://example.com", None).unwrap();
    let second = DocumentTree::new("https://example.org", None).unwrap();
    let button = first.create_element("button").unwrap();
    first.append(first.root(), button).unwrap();
    let reference = first.reference(button).unwrap();

    assert!(matches!(
        second.resolve(reference),
        Err(DomError::NotFound(ref msg)) if msg.contains("no longer")
    ));

    first.remove(button).unwrap();
    assert!(matches!(
        first.resolve(reference),
        Err(DomError::NotFound(ref msg)) if msg.contains("no longer")
    ));

    first.append(first.root(), button).unwrap();
    assert_eq!(first.resolve(reference).unwrap().id, button);

    first.close();
    assert_eq!(first.node_count(), 0);
    assert_eq!(first.resolve(reference), Err(DomError::Closed));
    first.close();
}

#[test]
fn rejects_tree_cycles_and_bad_insertion_references_atomically() {
    let mut tree = DocumentTree::new("about:blank", None).unwrap();
    let parent = tree.create_element("div").unwrap();
    let child = tree.create_element("button").unwrap();
    let other = tree.create_element("aside").unwrap();
    tree.append(tree.root(), parent).unwrap();
    tree.append(parent, child).unwrap();

    assert!(matches!(
        tree.append(child, parent),
        Err(DomError::HierarchyRequest(ref msg)) if msg.contains("cycles")
    ));
    assert!(matches!(
        tree.insert(parent, child, Some(other)),
        Err(DomError::NotFound(ref msg)) if msg.contains("not a child")
    ));
    assert_eq!(tree.parent_of(child).unwrap(), Some(parent));
    assert_eq!(tree.children_of(parent).unwrap(), &[child]);

    tree.insert(parent, child, Some(child)).unwrap();
    assert_eq!(tree.children_of(parent).unwrap(), &[child]);
}

#[test]
fn bounds_nodes_text_and_subtree_depth_with_atomic_failures() {
    let mut small = DocumentTree::new(
        "about:blank",
        Some(DocumentLimits {
            max_nodes: 3,
            max_depth: 2,
            max_text_code_units: 5,
            max_changes: 16,
        }),
    )
    .unwrap();
    let div = small.create_element("div").unwrap();
    small.append(small.root(), div).unwrap();
    let text = small.create_text("12345").unwrap();
    small.append(div, text).unwrap();

    // Node limit (root + div + text = 3)
    assert!(matches!(
        small.create_element("span"),
        Err(DomError::ResourceLimit(_))
    ));
    assert_eq!(small.node_count(), 3);

    // Text code unit limit (5 code units already used)
    assert!(matches!(
        small.set_data(text, "123456"),
        Err(DomError::ResourceLimit(_))
    ));
    assert_eq!(small.text_content(div).unwrap(), "12345");

    // Depth limit: root (0) -> a (1) -> b (2); inserting c under b would be depth 3 > max_depth 2
    let mut depth_tree = DocumentTree::new(
        "about:blank",
        Some(DocumentLimits {
            max_nodes: 16,
            max_depth: 2,
            max_text_code_units: 1024,
            max_changes: 16,
        }),
    )
    .unwrap();
    let a = depth_tree.create_element("div").unwrap();
    let b = depth_tree.create_element("div").unwrap();
    let c = depth_tree.create_element("div").unwrap();
    depth_tree.append(depth_tree.root(), a).unwrap();
    depth_tree.append(a, b).unwrap();
    assert!(matches!(
        depth_tree.append(b, c),
        Err(DomError::ResourceLimit(ref msg)) if msg.contains("depth")
    ));
    assert_eq!(depth_tree.parent_of(c).unwrap(), None);
}

#[test]
fn parses_html_scaffold_merges_attributes_and_handles_implicit_tags() {
    let tree = parse_html_document(
        "<!doctype html><html lang=en><title>Title &amp; More</title><body id=main><h1>Heading</h1><p>First<p>Second<ul><li>One<li>Two</ul><table><tr><td>Cell</table>",
        "https://example.com/page",
        None,
    )
    .unwrap();

    let title = DocumentQueries::query_selector(&tree, tree.root(), "html > head > title")
        .unwrap()
        .unwrap();
    assert_eq!(tree.text_content(title).unwrap(), "Title & More");
    assert_eq!(tree.title().unwrap(), "Title & More");

    let html = tree.document_element().unwrap().unwrap();
    assert_eq!(
        tree.get_attribute(html, "lang").unwrap().as_deref(),
        Some("en")
    );

    let body = tree.body().unwrap().unwrap();
    assert_eq!(
        tree.get_attribute(body, "id").unwrap().as_deref(),
        Some("main")
    );

    let paragraphs = DocumentQueries::query_selector_all(&tree, tree.root(), "body > p").unwrap();
    assert_eq!(paragraphs.len(), 2);
    assert_eq!(tree.text_content(paragraphs[0]).unwrap(), "First");
    assert_eq!(tree.text_content(paragraphs[1]).unwrap(), "Second");

    let items = DocumentQueries::query_selector_all(&tree, tree.root(), "ul > li").unwrap();
    assert_eq!(items.len(), 2);

    let cell = DocumentQueries::query_selector(&tree, tree.root(), "table > tbody > tr > td")
        .unwrap()
        .unwrap();
    assert_eq!(tree.text_content(cell).unwrap(), "Cell");
}

#[test]
fn supports_templates_svg_foreign_elements_and_html_fragments() {
    let mut tree = parse_html_document(
        "<!doctype html><body><template id=tpl><span class=inside>Inert</span></template><svg viewBox='0 0 10 10'><linearGradient id=grad /></svg><div id=host></div></body>",
        "https://example.com/",
        None,
    )
    .unwrap();

    // Template content is inert (not matched by document querySelector)
    assert_eq!(
        DocumentQueries::query_selector(&tree, tree.root(), ".inside").unwrap(),
        None
    );
    let tpl = DocumentQueries::get_element_by_id(&tree, tree.root(), "tpl")
        .unwrap()
        .unwrap();
    let tpl_frag = tree.template_content(tpl).unwrap().unwrap();
    let inside = DocumentQueries::query_selector(&tree, tpl_frag, ".inside")
        .unwrap()
        .unwrap();
    assert_eq!(tree.text_content(inside).unwrap(), "Inert");

    // SVG namespace and case adjustments
    let svg = DocumentQueries::query_selector(&tree, tree.root(), "svg")
        .unwrap()
        .unwrap();
    assert_eq!(
        tree.get(svg).unwrap().namespace_uri.as_deref(),
        Some(SVG_NAMESPACE)
    );
    assert_eq!(
        tree.get_attribute(svg, "viewBox").unwrap().as_deref(),
        Some("0 0 10 10")
    );
    let grad = DocumentQueries::get_element_by_id(&tree, tree.root(), "grad")
        .unwrap()
        .unwrap();
    assert_eq!(tree.get(grad).unwrap().tag_name, "linearGradient");
    assert_eq!(
        tree.get(grad).unwrap().namespace_uri.as_deref(),
        Some(SVG_NAMESPACE)
    );

    // innerHTML, outerHTML, insertAdjacentHTML
    let host = DocumentQueries::get_element_by_id(&tree, tree.root(), "host")
        .unwrap()
        .unwrap();
    set_inner_html(
        &mut tree,
        host,
        "<input id='input-for-name' value='Alice'><button disabled>Join</button>",
    )
    .unwrap();
    insert_adjacent_html(
        &mut tree,
        host,
        "beforeend",
        "<span class='tail'>Ready</span>",
    )
    .unwrap();
    let serialized = serialize_html(&tree, host, false, None).unwrap();
    assert_eq!(
        serialized,
        "<input id=\"input-for-name\" value=\"Alice\"><button disabled=\"\">Join</button><span class=\"tail\">Ready</span>"
    );

    let tail = DocumentQueries::query_selector(&tree, host, ".tail")
        .unwrap()
        .unwrap();
    set_outer_html(&mut tree, tail, "<em class='replaced'>Done</em>").unwrap();
    assert!(
        DocumentQueries::query_selector(&tree, host, "em.replaced")
            .unwrap()
            .is_some()
    );
    assert_eq!(
        tree.get(host).unwrap().namespace_uri.as_deref(),
        Some(HTML_NAMESPACE)
    );
}

#[test]
fn evaluates_complex_selectors_pseudo_classes_and_target_fragments() {
    let mut tree = parse_html_document(
        r#"<!doctype html>
        <body id="body">
            <main id="main" lang="en-US">
                <ul id="list">
                    <li id="first" class="item active" data-state="Ready"><a id="link" href="/first"><span id="inner">Link</span></a></li>
                    <li id="second" class="item" data-index="2"><input id="input-for-name" type="checkbox" checked></li>
                    <li id="third" class="item last" data-state="ready"><button id="join-btn" disabled>Join</button></li>
                </ul>
                <a id="legacy" name="named">Named</a>
                <div id="a+b&c=日">Compound</div>
            </main>
        </body>"#,
        "https://example.com/start",
        None,
    )
    .unwrap();

    let first = DocumentQueries::get_element_by_id(&tree, tree.root(), "first")
        .unwrap()
        .unwrap();
    let second = DocumentQueries::get_element_by_id(&tree, tree.root(), "second")
        .unwrap()
        .unwrap();
    let third = DocumentQueries::get_element_by_id(&tree, tree.root(), "third")
        .unwrap()
        .unwrap();
    let checkbox = DocumentQueries::get_element_by_id(&tree, tree.root(), "input-for-name")
        .unwrap()
        .unwrap();
    let button = DocumentQueries::get_element_by_id(&tree, tree.root(), "join-btn")
        .unwrap()
        .unwrap();

    assert_eq!(
        DocumentQueries::query_selector_all(
            &tree,
            tree.root(),
            "ul > li.item:not(.last)[data-state='ready' i]"
        )
        .unwrap(),
        vec![first]
    );
    assert_eq!(
        DocumentQueries::query_selector_all(&tree, tree.root(), "li:has(> input:checked)").unwrap(),
        vec![second]
    );
    assert_eq!(
        DocumentQueries::query_selector_all(&tree, tree.root(), "li:has(+ li > button:disabled)")
            .unwrap(),
        vec![second]
    );
    assert_eq!(
        DocumentQueries::query_selector_all(&tree, tree.root(), "li:nth-child(odd of .item)")
            .unwrap(),
        vec![first, third]
    );
    assert!(DocumentQueries::matches(&tree, checkbox, ":checked:enabled").unwrap());
    assert!(DocumentQueries::matches(&tree, button, ":disabled").unwrap());
    assert!(DocumentQueries::matches(&tree, first, ":lang(en)").unwrap());
    assert_eq!(
        DocumentQueries::closest(&tree, checkbox, "ul#list").unwrap(),
        DocumentQueries::get_element_by_id(&tree, tree.root(), "list").unwrap()
    );

    // Specificity checks
    assert_eq!(
        selector_specificity("#main > .item:where(.active)").unwrap(),
        [1, 1, 0]
    );
    assert_eq!(
        selector_specificity("ul li:is(.active, #first)").unwrap(),
        [1, 0, 2]
    );

    // Fragment target selection
    tree.set_url("https://example.com/start#a+b&c=%E6%97%A5")
        .unwrap();
    let target = tree.select_fragment_target().unwrap();
    tree.set_target_element(target).unwrap();
    let compound = DocumentQueries::get_element_by_id(&tree, tree.root(), "a+b&c=日")
        .unwrap()
        .unwrap();
    assert_eq!(
        DocumentQueries::query_selector(&tree, tree.root(), ":target").unwrap(),
        Some(compound)
    );
}

#[test]
fn dispatches_events_across_window_and_dom_phases_and_cleans_up_on_close() {
    let mut tree = DocumentTree::new("https://example.com", None).unwrap();
    let child = tree.create_element("button").unwrap();
    tree.append(tree.root(), child).unwrap();
    let mut events = DocumentEvents::new(true, 64);

    for (idx, (target, capture)) in (1u64..).zip([
        (EventTargetId::Window, true),
        (EventTargetId::Node(tree.root()), true),
        (EventTargetId::Node(child), false),
        (EventTargetId::Node(tree.root()), false),
        (EventTargetId::Window, false),
        (EventTargetId::Node(child), true),
    ]) {
        events
            .add_event_listener(
                &tree,
                target,
                "click",
                idx,
                ListenerOptions {
                    capture,
                    once: false,
                    passive: false,
                },
            )
            .unwrap();
    }

    let mut calls = Vec::new();
    let mut click = BrowserEvent::new("click", true, true, false).unwrap();
    events
        .dispatch_with(
            &tree,
            EventTargetId::Node(child),
            &mut click,
            |listener, ev| -> Result<(), DomError> {
                calls.push((
                    listener.callback_key,
                    ev.current_target.unwrap(),
                    ev.event_phase,
                    ev.composed_path().to_vec(),
                ));
                Ok(())
            },
        )
        .unwrap();

    let expected_path = vec![
        EventTargetId::Node(child),
        EventTargetId::Node(tree.root()),
        EventTargetId::Window,
    ];
    assert_eq!(
        calls,
        vec![
            (
                1,
                EventTargetId::Window,
                EventPhase::Capturing,
                expected_path.clone()
            ),
            (
                2,
                EventTargetId::Node(tree.root()),
                EventPhase::Capturing,
                expected_path.clone()
            ),
            (
                6,
                EventTargetId::Node(child),
                EventPhase::AtTarget,
                expected_path.clone()
            ),
            (
                3,
                EventTargetId::Node(child),
                EventPhase::AtTarget,
                expected_path.clone()
            ),
            (
                4,
                EventTargetId::Node(tree.root()),
                EventPhase::Bubbling,
                expected_path.clone()
            ),
            (
                5,
                EventTargetId::Window,
                EventPhase::Bubbling,
                expected_path
            ),
        ]
    );

    // Document `load` does not propagate to Window
    let mut load_calls = Vec::new();
    for (target, key) in [
        (EventTargetId::Node(tree.root()), 10u64),
        (EventTargetId::Window, 11u64),
    ] {
        events
            .add_event_listener(
                &tree,
                target,
                "load",
                key,
                ListenerOptions {
                    capture: true,
                    once: false,
                    passive: false,
                },
            )
            .unwrap();
    }
    let mut load_ev = BrowserEvent::new("load", true, false, false).unwrap();
    events
        .dispatch_with(
            &tree,
            EventTargetId::Node(tree.root()),
            &mut load_ev,
            |listener, ev| -> Result<(), DomError> {
                load_calls.push((listener.callback_key, ev.composed_path().to_vec()));
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(
        load_calls,
        vec![(10, vec![EventTargetId::Node(tree.root())])]
    );

    events.close();
    tree.close();
    assert_eq!(events.listener_count(), 0);
    assert!(events.is_closed());
}

#[test]
fn reconstructs_react_streaming_suspense_boundaries_and_validates_calendar_inputs() {
    use agent_browser_dom::{
        evaluate_calendar_validity, parse_html_document, reconstruct_react_streams, serialize_html,
    };

    let mut tree = parse_html_document(
        r#"<!doctype html><html><body>
            <main><template id="B:0"></template></main>
            <div hidden id="S:0"><section><h2>Streamed Content Ready</h2></section></div>
            <script>$RC("B:0","S:0");</script>
        </body></html>"#,
        "https://example.com",
        None,
    )
    .expect("parse streamed html");

    let report = reconstruct_react_streams(&mut tree);
    assert_eq!(report.boundaries, 1);
    assert_eq!(report.segments, 1);
    let html = serialize_html(&tree, tree.root(), true, None).expect("serialize");
    assert!(html.contains("<h2>Streamed Content Ready</h2>"));
    assert!(!html.contains("id=\"B:0\""));

    let valid = evaluate_calendar_validity(
        "date",
        "2026-09-25",
        Some("2026-09-01"),
        Some("2026-09-30"),
        None,
    );
    assert!(!valid.range_underflow && !valid.range_overflow);
    let underflow = evaluate_calendar_validity(
        "date",
        "2026-08-15",
        Some("2026-09-01"),
        Some("2026-09-30"),
        None,
    );
    assert!(underflow.range_underflow);
}

#[test]
fn evaluates_inherited_aria_disabled_button_types_and_control_length_validity() {
    use agent_browser_dom::{
        DocumentQueries, effective_button_type, evaluate_control_length_validity,
        inherited_aria_disabled, is_submit_button, parse_html_document,
    };

    let tree = parse_html_document(
        r#"<!doctype html><html><body>
            <div aria-disabled="true">
                <button id="b1">Default Submit</button>
                <button id="b2" command="show-modal">Command Button</button>
                <div aria-disabled="false">
                    <input id="inp" type="text" minlength="4" maxlength="8">
                </div>
            </div>
        </body></html>"#,
        "https://example.com",
        None,
    )
    .expect("parse html");

    let b1 = DocumentQueries::query_selector(&tree, tree.root(), "#b1")
        .unwrap()
        .unwrap();
    let b2 = DocumentQueries::query_selector(&tree, tree.root(), "#b2")
        .unwrap()
        .unwrap();
    let inp = DocumentQueries::query_selector(&tree, tree.root(), "#inp")
        .unwrap()
        .unwrap();

    assert!(inherited_aria_disabled(&tree, b1));
    assert!(!inherited_aria_disabled(&tree, inp)); // overridden by inner aria-disabled="false"

    assert_eq!(effective_button_type(&tree, b1), "submit");
    assert!(is_submit_button(&tree, b1));
    assert_eq!(effective_button_type(&tree, b2), "button");
    assert!(!is_submit_button(&tree, b2));

    let short = evaluate_control_length_validity(&tree, inp, "abc", true);
    assert!(short.too_short && !short.too_long);
    let long = evaluate_control_length_validity(&tree, inp, "123456789", true);
    assert!(long.too_long && !long.too_short);
    let unedited = evaluate_control_length_validity(&tree, inp, "abc", false);
    assert!(!unedited.too_short && !unedited.too_long);
}

#[test]
fn foreign_attribute_namespaces_resolve_xml_xmlns_and_xlink() {
    use agent_browser_dom::{
        XLINK_NAMESPACE, XML_NAMESPACE, XMLNS_NAMESPACE, foreign_attribute_namespace,
    };

    let xmlns = foreign_attribute_namespace("xmlns").unwrap();
    assert_eq!(xmlns.namespace_uri, XMLNS_NAMESPACE);
    assert_eq!(xmlns.prefix, None);

    let xlink_href = foreign_attribute_namespace("xlink:href").unwrap();
    assert_eq!(xlink_href.namespace_uri, XLINK_NAMESPACE);
    assert_eq!(xlink_href.prefix.as_deref(), Some("xlink"));
    assert_eq!(xlink_href.local_name, "href");

    let xml_lang = foreign_attribute_namespace("xml:lang").unwrap();
    assert_eq!(xml_lang.namespace_uri, XML_NAMESPACE);
    assert!(foreign_attribute_namespace("data:custom").is_none());
}

#[test]
fn doctype_mode_and_exclusive_details_accordion_groups_work() {
    use agent_browser_dom::{
        DocumentMode, DocumentQueries, parse_html_document, resolve_doctype_mode,
        sync_exclusive_details_group,
    };

    assert_eq!(
        resolve_doctype_mode("html", None, None, false),
        DocumentMode::NoQuirks
    );
    assert_eq!(
        resolve_doctype_mode(
            "html",
            Some("-//W3C//DTD HTML 4.01 Transitional//EN"),
            None,
            false
        ),
        DocumentMode::Quirks
    );
    assert_eq!(
        resolve_doctype_mode(
            "html",
            Some("-//W3C//DTD HTML 4.01 Transitional//EN"),
            Some("http://www.w3.org/TR/html4/loose.dtd"),
            false
        ),
        DocumentMode::LimitedQuirks
    );

    let mut tree = parse_html_document(
        r#"<div>
            <details id="d1" name="faq" open><summary>Q1</summary>A1</details>
            <details id="d2" name="faq" open><summary>Q2</summary>A2</details>
        </div>"#,
        "https://example.com",
        None,
    )
    .unwrap();
    let d1 = DocumentQueries::query_selector(&tree, tree.root(), "#d1")
        .unwrap()
        .unwrap();
    let d2 = DocumentQueries::query_selector(&tree, tree.root(), "#d2")
        .unwrap()
        .unwrap();
    let closed = sync_exclusive_details_group(&mut tree, d2);
    assert_eq!(closed, vec![d1]);
    assert!(
        !tree
            .get(d1)
            .unwrap()
            .attributes
            .iter()
            .any(|(k, _)| k == "open")
    );
    assert!(
        tree.get(d2)
            .unwrap()
            .attributes
            .iter()
            .any(|(k, _)| k == "open")
    );
}

#[test]
fn focus_keyboard_input_html_pixel_lengths_and_legacy_colors_work() {
    use agent_browser_dom::{
        DocumentQueries, find_table_cell_padding_owner, parse_html_document,
        parse_html_image_border_width, parse_html_pixel_length, parse_legacy_html_color,
        supports_focus_keyboard_input,
    };

    let tree = parse_html_document(
        r#"<table id="t1" cellpadding="6">
            <tbody><tr><td id="c1"><input id="i1" type="email"><input id="i2" type="text" readonly></td></tr></tbody>
        </table>"#,
        "https://example.com",
        None,
    )
    .unwrap();
    let t1 = DocumentQueries::query_selector(&tree, tree.root(), "#t1")
        .unwrap()
        .unwrap();
    let c1 = DocumentQueries::query_selector(&tree, tree.root(), "#c1")
        .unwrap()
        .unwrap();
    let i1 = DocumentQueries::query_selector(&tree, tree.root(), "#i1")
        .unwrap()
        .unwrap();
    let i2 = DocumentQueries::query_selector(&tree, tree.root(), "#i2")
        .unwrap()
        .unwrap();

    assert_eq!(find_table_cell_padding_owner(&tree, c1), Some(t1));
    assert!(supports_focus_keyboard_input(&tree, i1));
    assert!(!supports_focus_keyboard_input(&tree, i2));

    assert_eq!(parse_html_pixel_length(" +12px "), Some("12px".to_owned()));
    assert_eq!(parse_html_pixel_length("-0"), Some("0px".to_owned()));
    assert_eq!(parse_html_pixel_length("-5"), None);
    assert_eq!(parse_legacy_html_color("#f0a"), Some("#ff00aa".to_owned()));
    assert_eq!(
        parse_legacy_html_color("chucknorris"),
        Some("#c00000".to_owned())
    );
    assert_eq!(parse_html_image_border_width(" 3 "), Some("3px".to_owned()));
    assert_eq!(parse_html_image_border_width("0"), None);
}

#[test]
fn image_source_inertness_email_number_range_and_list_ordinals_work() {
    use agent_browser_dom::{
        NumberConstraintFailure, extract_image_source, html_list_style_type, image_source_text,
        is_inert_root, is_inert_subtree, number_constraint_failure, parse_list_integer,
        sanitize_email_value, sanitize_range_input, valid_email_value,
    };
    use std::collections::BTreeMap;

    let mut attrs = BTreeMap::new();
    attrs.insert("role".to_owned(), " img ".to_owned());
    attrs.insert("aria-label".to_owned(), "Zoom Chart".to_owned());
    let meta = extract_image_source(&attrs).unwrap().unwrap();
    assert_eq!(
        image_source_text(&meta),
        "[Image source: aria-label=\"Zoom Chart\"]"
    );

    let tree = parse_html_document(
        r#"<div id="w" inert><button id="b1">Skip</button></div><select id="s"><button id="b2">Trigger</button><option id="o1">A</option></select>"#,
        "https://example.com",
        None,
    )
    .unwrap();
    let b1 = DocumentQueries::query_selector(&tree, tree.root(), "#b1")
        .unwrap()
        .unwrap();
    let b2 = DocumentQueries::query_selector(&tree, tree.root(), "#b2")
        .unwrap()
        .unwrap();
    let o1 = DocumentQueries::query_selector(&tree, tree.root(), "#o1")
        .unwrap()
        .unwrap();
    assert!(is_inert_subtree(&tree, b1));
    assert!(is_inert_root(&tree, b2));
    assert!(!is_inert_subtree(&tree, o1));

    assert_eq!(
        sanitize_email_value(" a@example.com , b@quora.com ", true),
        "a@example.com,b@quora.com"
    );
    assert!(valid_email_value("a@example.com,b@quora.com", true));
    assert!(!valid_email_value("bad@-domain.com", false));

    let mut num_attrs = BTreeMap::new();
    num_attrs.insert("min".to_owned(), "0".to_owned());
    num_attrs.insert("max".to_owned(), "10".to_owned());
    num_attrs.insert("step".to_owned(), "2".to_owned());
    assert_eq!(
        number_constraint_failure("3", &num_attrs),
        Some(NumberConstraintFailure::StepMismatch)
    );
    assert_eq!(sanitize_range_input("3", &num_attrs), "4");

    assert_eq!(html_list_style_type("ol", Some("I")), Some("upper-roman"));
    assert_eq!(parse_list_integer(Some(" +42items")).unwrap(), Some(42));
}

#[test]
fn option_disabled_and_node_relations_work() {
    use agent_browser_dom::{
        DOCUMENT_POSITION_CONTAINED_BY, DOCUMENT_POSITION_FOLLOWING, DOCUMENT_POSITION_PRECEDING,
        compare_document_position, is_equal_node, is_option_disabled, node_contains,
    };

    let tree = parse_html_document(
        r#"<select id="sel"><optgroup disabled><option id="opt1">A</option></optgroup><option id="opt2">A</option></select>"#,
        "https://example.com",
        None,
    )
    .unwrap();
    let sel = DocumentQueries::query_selector(&tree, tree.root(), "#sel")
        .unwrap()
        .unwrap();
    let opt1 = DocumentQueries::query_selector(&tree, tree.root(), "#opt1")
        .unwrap()
        .unwrap();
    let opt2 = DocumentQueries::query_selector(&tree, tree.root(), "#opt2")
        .unwrap()
        .unwrap();

    assert!(is_option_disabled(&tree, opt1));
    assert!(!is_option_disabled(&tree, opt2));
    assert!(node_contains(&tree, sel, opt1));
    assert_eq!(
        compare_document_position(&tree, sel, opt1),
        DOCUMENT_POSITION_CONTAINED_BY | DOCUMENT_POSITION_FOLLOWING
    );
    assert_eq!(
        compare_document_position(&tree, opt1, opt2),
        DOCUMENT_POSITION_FOLLOWING
    );
    assert_eq!(
        compare_document_position(&tree, opt2, opt1),
        DOCUMENT_POSITION_PRECEDING
    );
    assert!(!is_equal_node(&tree, opt1, opt2));
    assert!(is_equal_node(
        &tree,
        tree.get(opt1).unwrap().children[0],
        tree.get(opt2).unwrap().children[0]
    ));
}

#[test]
fn rustdoc_line_number_anchor_detection_works() {
    use agent_browser_dom::is_rustdoc_line_number_anchor;

    let tree = parse_html_document(
        r##"<pre class="rust"><code><a data-nosnippet="" id="12" href="#12">12</a><a id="other" href="#other">other</a></code></pre>"##,
        "https://docs.rs/agent-browser",
        None,
    )
    .unwrap();
    let a12 = DocumentQueries::get_element_by_id(&tree, tree.root(), "12")
        .unwrap()
        .unwrap();
    let other = DocumentQueries::query_selector(&tree, tree.root(), "#other")
        .unwrap()
        .unwrap();
    assert!(is_rustdoc_line_number_anchor(&tree, a12, true));
    assert!(!is_rustdoc_line_number_anchor(&tree, a12, false));
    assert!(!is_rustdoc_line_number_anchor(&tree, other, true));
}

#[test]
fn nearest_select_owner_allows_single_optgroup_and_rejects_nested() {
    use agent_browser_dom::nearest_select_owner;

    let tree = parse_html_document(
        r#"<select id="s1"><optgroup><option id="o1">Valid</option></optgroup><datalist><option id="o2">Invalid</option></datalist></select>"#,
        "https://example.com",
        None,
    )
    .unwrap();
    let s1 = DocumentQueries::query_selector(&tree, tree.root(), "#s1")
        .unwrap()
        .unwrap();
    let o1 = DocumentQueries::query_selector(&tree, tree.root(), "#o1")
        .unwrap()
        .unwrap();
    let o2 = DocumentQueries::query_selector(&tree, tree.root(), "#o2")
        .unwrap()
        .unwrap();
    assert_eq!(nearest_select_owner(&tree, o1), Some(s1));
    assert_eq!(nearest_select_owner(&tree, o2), None);
}

#[test]
fn document_alternates_feeds_descriptions_and_datetime_source_work() {
    use agent_browser_dom::{
        extract_date_time_source, extract_description_meta, source_alternate_markdown_link,
        source_feed_link,
    };
    use std::collections::BTreeMap;

    let mut md_link = BTreeMap::new();
    md_link.insert("rel".to_owned(), "stylesheet alternate".to_owned());
    md_link.insert("type".to_owned(), " text/markdown ".to_owned());
    md_link.insert("href".to_owned(), "/index.md".to_owned());
    assert_eq!(
        source_alternate_markdown_link(&md_link),
        Some(("text/markdown", "/index.md".to_owned()))
    );

    let mut rss_link = BTreeMap::new();
    rss_link.insert("rel".to_owned(), "alternate".to_owned());
    rss_link.insert("type".to_owned(), "application/rss+xml".to_owned());
    rss_link.insert("href".to_owned(), "/feed.xml".to_owned());
    assert_eq!(
        source_feed_link(&rss_link),
        Some(("application/rss+xml", "/feed.xml".to_owned()))
    );

    let mut meta = BTreeMap::new();
    meta.insert("property".to_owned(), "og:description".to_owned());
    meta.insert("content".to_owned(), "Zoom meeting notes".to_owned());
    let desc = extract_description_meta(&meta).unwrap();
    assert_eq!(desc.attribute, "property");
    assert_eq!(desc.name, "og:description");
    assert_eq!(desc.content, "Zoom meeting notes");

    let mut dt_attrs = BTreeMap::new();
    dt_attrs.insert("datetime".to_owned(), "2026-09-25T14:00:00Z".to_owned());
    let dt = extract_date_time_source("time", &dt_attrs)
        .unwrap()
        .unwrap();
    assert_eq!(dt.tag, "time");
    assert_eq!(dt.value, "2026-09-25T14:00:00Z");
}

#[test]
fn document_title_fragment_target_alignment_form_tags_and_github_source_work() {
    use agent_browser_dom::{
        document_title_normalized, extract_github_source_block, html_text_alignment,
        is_form_associated_tag, select_document_fragment_target,
    };

    let tree = parse_html_document(
        r##"<head><title>  Zoom   Meeting   Room </title></head><body><a name="anchor1">Jump</a><div id="file" class="react-code-file-contents"><div id="g" class="react-line-numbers"><div>1</div></div><div class="react-code-lines"><div class="react-code-text react-code-line-contents"><div class="react-file-line" id="LC1">fn main() {}</div></div></div></div></body>"##,
        "https://github.com/example/repo",
        None,
    )
    .unwrap();

    assert_eq!(document_title_normalized(&tree), "Zoom Meeting Room");
    let anchor = DocumentQueries::query_selector(&tree, tree.root(), "a")
        .unwrap()
        .unwrap();
    assert_eq!(
        select_document_fragment_target(&tree, "#anchor1"),
        Some(anchor)
    );
    assert_eq!(
        html_text_alignment("h2", Some("CENTER")).unwrap(),
        Some("center")
    );
    assert!(is_form_associated_tag("output"));
    assert!(!is_form_associated_tag("div"));

    let file = DocumentQueries::query_selector(&tree, tree.root(), "#file")
        .unwrap()
        .unwrap();
    let g = DocumentQueries::query_selector(&tree, tree.root(), "#g")
        .unwrap()
        .unwrap();
    let gh = extract_github_source_block(&tree, file).unwrap();
    assert_eq!(gh.gutter, Some(g));
    assert_eq!(gh.lines.len(), 1);
    assert_eq!(gh.lines[0].1, "fn main() {}");
}

#[test]
fn source_headings_and_source_link_aria_labels_work() {
    use agent_browser_dom::{
        document_heading_level, extract_source_heading, format_source_link_aria_label,
    };
    use std::collections::BTreeMap;

    let mut attrs = BTreeMap::new();
    attrs.insert("role".to_owned(), " heading ".to_owned());
    let meta = extract_source_heading("div", &attrs).unwrap();
    assert_eq!(meta.level, 2);
    assert_eq!(meta.level_basis, "missing-level-default");

    attrs.insert("aria-level".to_owned(), "4".to_owned());
    assert_eq!(document_heading_level("div", &attrs, true).unwrap().0, 4);
    assert_eq!(
        document_heading_level("h3", &BTreeMap::new(), false)
            .unwrap()
            .0,
        3
    );

    assert_eq!(
        format_source_link_aria_label("  Download   Transcript  ", 64),
        Some("Source aria-label: Download Transcript".to_owned())
    );
    assert_eq!(
        format_source_link_aria_label("Download Transcript", 8),
        Some("Source aria-label (truncated): Download".to_owned())
    );
}

#[test]
fn source_literals_cbor_utf8_and_search_matches_work() {
    use agent_browser_dom::{
        SourceCborValue, SourceLiteralValue, decode_source_cbor, find_search_matches,
        parse_source_literal, utf8_byte_length,
    };

    assert_eq!(utf8_byte_length("Zoom 🎧"), 9);

    let parsed =
        parse_source_literal("{ meetingId: '7982110526', active: true, count: 3, }").unwrap();
    assert_eq!(
        parsed,
        SourceLiteralValue::Object(vec![
            (
                "meetingId".to_owned(),
                SourceLiteralValue::String("7982110526".to_owned())
            ),
            ("active".to_owned(), SourceLiteralValue::Bool(true)),
            ("count".to_owned(), SourceLiteralValue::Number(3.0)),
        ])
    );
    assert!(parse_source_literal("{ __proto__: 1 }").is_err());

    // CBOR array [23, "ok", true] -> 0x83, 0x17, 0x62, 'o', 'k', 0xf5
    let cbor = [0x83, 0x17, 0x62, b'o', b'k', 0xf5];
    let decoded = decode_source_cbor(&cbor).unwrap();
    assert_eq!(
        decoded,
        SourceCborValue::Array {
            items: vec![
                SourceCborValue::Unsigned {
                    value: 23,
                    start: 1,
                    end: 2
                },
                SourceCborValue::Text {
                    value: "ok".to_owned(),
                    start: 2,
                    end: 5
                },
                SourceCborValue::Boolean {
                    value: true,
                    start: 5,
                    end: 6
                },
            ],
            start: 0,
            end: 6,
        }
    );

    let matches = find_search_matches("Join Zoom Audio or Leave Zoom", "zoom", true, 10).unwrap();
    assert_eq!(matches.len(), 2);
    assert_eq!(matches[0].text, "Zoom");
    assert_eq!(matches[0].start, 5);
}

#[test]
fn aria_table_source_and_ctap_get_info_decoding_work() {
    use agent_browser_dom::{
        CtapConfiguredCapability, CtapGetInfoResult, decode_ctap_get_info_response,
        encode_ctap_get_info_request, extract_aria_table_source, is_aria_table_source_attribute,
    };
    use std::collections::BTreeMap;

    let mut attrs = BTreeMap::new();
    attrs.insert("role".to_owned(), "columnheader".to_owned());
    attrs.insert("aria-colspan".to_owned(), "2".to_owned());
    attrs.insert("data-extra".to_owned(), "ignored".to_owned());

    let meta = extract_aria_table_source("div", &attrs).unwrap().unwrap();
    assert_eq!(meta.kind, "native-aria-table-source-v1");
    assert_eq!(meta.role, "columnheader");
    assert_eq!(
        meta.attributes.get("aria-colspan").map(String::as_str),
        Some("2")
    );
    assert!(!meta.attributes.contains_key("data-extra"));
    assert!(is_aria_table_source_attribute("table", "aria-rowcount"));

    assert_eq!(encode_ctap_get_info_request(), [0x04]);
    // Status 0x00 followed by CBOR map { 1: ["FIDO_2_0"], 3: h'00..00' (16 bytes), 4: {"rk": true, "clientPin": false} }
    let mut cbor_resp = vec![
        0x00, // status = OK
        0xa3, // map(3)
        0x01, 0x81, 0x68, b'F', b'I', b'D', b'O', b'_', b'2', b'_', b'0', // 1: ["FIDO_2_0"]
        0x03, 0x50, // 3: bytes(16)
    ];
    cbor_resp.extend_from_slice(&[0x11; 16]);
    cbor_resp.extend_from_slice(&[
        0x04, 0xa2, // 4: map(2)
        0x62, b'r', b'k', 0xf5, // "rk": true
        0x69, b'c', b'l', b'i', b'e', b'n', b't', b'P', b'i', b'n',
        0xf4, // "clientPin": false
    ]);
    let info_res = decode_ctap_get_info_response(&cbor_resp).unwrap();
    let CtapGetInfoResult::Info(info) = info_res else {
        panic!("expected Info");
    };
    assert_eq!(info.versions, vec!["FIDO_2_0"]);
    assert_eq!(info.aaguid, [0x11; 16]);
    assert!(info.options.resident_key);
    assert_eq!(
        info.options.client_pin,
        CtapConfiguredCapability::Unconfigured
    );
}

#[test]
fn details_summary_visibility_and_document_nonce_work() {
    use agent_browser_dom::{
        DocumentQueries, closed_details_child, document_nonce, first_details_summary,
        parse_html_document, set_document_nonce, summary_details,
    };

    let mut tree = parse_html_document(
        r#"<!doctype html><html><body><details id="d"><summary id="s1">More</summary><p id="p1">Hidden</p></details></body></html>"#,
        "https://quora.zoom.us/j/7982110526",
        None,
    )
    .unwrap();
    let details_id = DocumentQueries::query_selector(&tree, tree.root(), "#d")
        .unwrap()
        .unwrap();
    let summary_id = DocumentQueries::query_selector(&tree, tree.root(), "#s1")
        .unwrap()
        .unwrap();
    let p_id = DocumentQueries::query_selector(&tree, tree.root(), "#p1")
        .unwrap()
        .unwrap();

    assert_eq!(first_details_summary(&tree, details_id), Some(summary_id));
    assert_eq!(summary_details(&tree, summary_id), Some(details_id));
    assert!(!closed_details_child(&tree, summary_id));
    assert!(closed_details_child(&tree, p_id));

    tree.set_attribute(details_id, "open", "").unwrap();
    assert!(!closed_details_child(&tree, p_id));

    set_document_nonce(&mut tree, details_id, "zoom-nonce-123").unwrap();
    assert_eq!(document_nonce(&tree, details_id), "zoom-nonce-123");
}

#[test]
fn element_traversal_fido_hid_packets_and_heading_discovery_work() {
    use agent_browser_dom::{
        DocumentQueries, ElementTraversal, FidoHidPacket, collect_heading_targets,
        decode_fido_hid_packet, encode_fido_hid_message, fido_hid_maximum_payload,
        html_attribute_name, parse_html_document,
    };

    assert_eq!(html_attribute_name("ARIA-LabelledBy"), "aria-labelledby");

    let tree = parse_html_document(
        r#"<!doctype html><html><body><div id="wrap"><!--c--><span>One</span>text<div id="sub" role="heading" aria-level="3">Sub Heading</div></div><h1>Main Title</h1></body></html>"#,
        "https://quora.zoom.us/j/7982110526",
        None,
    )
    .unwrap();
    let wrap = DocumentQueries::query_selector(&tree, tree.root(), "#wrap")
        .unwrap()
        .unwrap();
    let span = DocumentQueries::query_selector(&tree, tree.root(), "span")
        .unwrap()
        .unwrap();
    let b = DocumentQueries::query_selector(&tree, tree.root(), "#sub")
        .unwrap()
        .unwrap();

    let trav = ElementTraversal::new(&tree);
    assert_eq!(trav.count(wrap), 2);
    assert_eq!(trav.first(wrap), Some(span));
    assert_eq!(trav.last(wrap), Some(b));
    assert_eq!(trav.next(span), Some(b));
    assert_eq!(trav.previous(b), Some(span));

    let headings = collect_heading_targets(&tree, true, 64);
    assert_eq!(headings.len(), 2);
    assert_eq!(headings[0].level, 3);
    assert_eq!(headings[0].title, "Sub Heading");
    assert_eq!(headings[1].level, 1);
    assert_eq!(headings[1].title, "Main Title");

    assert_eq!(fido_hid_maximum_payload(64).unwrap(), 7609);
    let reports = encode_fido_hid_message([1, 2, 3, 4], 0x10, &[0xaa; 10], 8).unwrap();
    assert_eq!(reports.len(), 4);
    let pkt0 = decode_fido_hid_packet(&reports[0], 8).unwrap();
    assert!(matches!(
        pkt0,
        FidoHidPacket::Initialization {
            command: 0x10,
            payload_length: 10,
            ..
        }
    ));
    let pkt1 = decode_fido_hid_packet(&reports[1], 8).unwrap();
    assert!(matches!(
        pkt1,
        FidoHidPacket::Continuation { sequence: 0, .. }
    ));
}

#[test]
fn html_encoding_sniffer_and_input_value_as_number_work() {
    use agent_browser_dom::{html_encoding, input_number_value, input_value_as_number};

    assert_eq!(
        html_encoding(b"<!doctype html><meta charset='utf-8'>", "windows-1252"),
        "utf-8"
    );
    assert_eq!(
        html_encoding(b"<meta charset=\"utf-16le\">", "windows-1252"),
        "utf-8"
    );
    assert_eq!(
        html_encoding(b"<html><body>No meta</body></html>", "windows-1252"),
        "windows-1252"
    );

    assert_eq!(input_value_as_number("number", "42.5"), 42.5);
    assert_eq!(input_value_as_number("month", "1971-03"), 14.0);
    assert_eq!(input_value_as_number("time", "01:02:03.500"), 3_723_500.0);
    assert_eq!(input_number_value("month", 14.0).unwrap(), "1971-03");
    assert_eq!(
        input_number_value("time", 3_723_500.0).unwrap(),
        "01:02:03.5"
    );
}

#[test]
fn script_loading_options_and_rustdoc_line_number_anchor_work() {
    use agent_browser_dom::{
        ScriptLoadingOptions, is_rustdoc_line_number_anchor, validate_script_loading_options,
    };

    let doc = parse_html_document(
        r##"<pre class="rust item-decl"><code><a href="#12" id="12" data-nosnippet="">12</a>fn main() {}</code></pre>"##,
        "https://docs.rs/test",
        None,
    )
    .unwrap();
    let anchor = DocumentQueries::query_selector(&doc, doc.root(), "a")
        .unwrap()
        .unwrap();
    assert!(is_rustdoc_line_number_anchor(&doc, anchor, true));
    assert!(!is_rustdoc_line_number_anchor(&doc, anchor, false));

    let valid = validate_script_loading_options(ScriptLoadingOptions {
        max_scripts: Some(64),
        max_external: Some(16),
        max_source_bytes: Some(1_048_576),
        navigation_timeout_ms: Some(30_000),
    })
    .unwrap();
    assert_eq!(valid.max_scripts, Some(64));
    assert!(
        validate_script_loading_options(ScriptLoadingOptions {
            max_scripts: Some(500),
            ..ScriptLoadingOptions::default()
        })
        .is_err()
    );
}

#[test]
fn select_typeahead_keyboard_and_ctap_registration_auth_data_work() {
    use agent_browser_dom::{
        NodeId, SelectTypeahead, decode_ctap_registration_auth_data_header,
        select_keyboard_next_option,
    };

    let mut typeahead = SelectTypeahead::new();
    let opts = vec![
        (NodeId(1), "Alpha".to_owned(), false),
        (NodeId(2), "Beta".to_owned(), true),
        (NodeId(3), "Bravo".to_owned(), false),
    ];
    let matched = typeahead
        .find_match(NodeId(10), "b", 100.0, &opts, Some(NodeId(1)))
        .unwrap();
    assert_eq!(matched, Some(NodeId(3)));

    let nav = select_keyboard_next_option(
        "ArrowDown",
        &[(NodeId(1), false), (NodeId(2), true), (NodeId(3), false)],
        Some(NodeId(1)),
    )
    .unwrap();
    assert_eq!(nav, Some(NodeId(3)));

    let mut raw = vec![0xAAu8; 32]; // rpIdHash
    raw.push(0x41); // flags: UP | AT
    raw.extend_from_slice(&5u32.to_be_bytes()); // signatureCounter
    raw.extend_from_slice(&[0x11u8; 16]); // aaguid
    raw.extend_from_slice(&4u16.to_be_bytes()); // cred len = 4
    raw.extend_from_slice(&[1, 2, 3, 4]); // cred id
    raw.push(0xA5); // COSE key start
    let parsed = decode_ctap_registration_auth_data_header(&raw).unwrap();
    assert_eq!(parsed.signature_counter, 5);
    assert_eq!(parsed.credential_id, vec![1, 2, 3, 4]);
    assert_eq!(parsed.public_key_and_extensions_offset, 59);
}

#[test]
fn hid_short_items_fido_hid_allocation_control_and_message_assembler_work() {
    use agent_browser_dom::{
        FidoHidMessageAssembler, FidoHidResponseControl, HidShortItemType,
        decode_fido_hid_allocation_response, decode_fido_hid_response_control,
        encode_fido_hid_allocation_request, encode_fido_hid_message, tokenize_hid_short_items,
    };

    let items = tokenize_hid_short_items(&[0x06, 0xd0, 0xf1, 0x09, 0x01], 64, 16).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].item_type, HidShortItemType::Global);
    assert_eq!(items[0].data, vec![0xd0, 0xf1]);
    assert_eq!(items[1].item_type, HidShortItemType::Local);

    let req = encode_fido_hid_allocation_request([1, 2, 3, 4, 5, 6, 7, 8], 64).unwrap();
    assert_eq!(req.len(), 1);

    let mut alloc_payload = vec![1, 2, 3, 4, 5, 6, 7, 8];
    alloc_payload.extend_from_slice(&[0x12, 0x34, 0x56, 0x78]);
    alloc_payload.extend_from_slice(&[2, 1, 0, 3, 0x05]);
    let alloc = decode_fido_hid_allocation_response(
        [0xff, 0xff, 0xff, 0xff],
        0x06,
        &alloc_payload,
        [1, 2, 3, 4, 5, 6, 7, 8],
    )
    .unwrap()
    .unwrap();
    assert_eq!(alloc.channel, [0x12, 0x34, 0x56, 0x78]);
    assert!(alloc.wink && alloc.cbor && alloc.msg);

    let ctrl = decode_fido_hid_response_control([1, 2, 3, 4], 0x3b, &[2]).unwrap();
    assert_eq!(
        ctrl,
        FidoHidResponseControl::Keepalive {
            channel: [1, 2, 3, 4],
            code: 2,
            status: "STATUS_UPNEEDED",
        }
    );

    let reports = encode_fido_hid_message([1, 2, 3, 4], 0x10, &[0xAA; 70], 64).unwrap();
    assert_eq!(reports.len(), 2);
    let mut assembler = FidoHidMessageAssembler::new([1, 2, 3, 4], 64).unwrap();
    assert!(assembler.accept(&reports[0]).unwrap().is_none());
    let assembled = assembler.accept(&reports[1]).unwrap().unwrap();
    assert_eq!(assembled.command, 0x10);
    assert_eq!(assembled.payload.len(), 70);
}

#[test]
fn linux_hidraw_reports_and_step_input_value_work() {
    use agent_browser_dom::{
        decode_linux_hidraw_input_report, encode_linux_hidraw_output_report, step_input_value,
    };

    let report = vec![0xAAu8; 64];
    let encoded = encode_linux_hidraw_output_report(&report, 64, 0).unwrap();
    assert_eq!(encoded.len(), 65);
    assert_eq!(encoded[0], 0);
    let decoded = decode_linux_hidraw_input_report(&report, 64, 0).unwrap();
    assert_eq!(decoded, report);

    let stepped = step_input_value("number", "10", Some("0"), Some("20"), Some("5"), None, 1, 1)
        .unwrap()
        .unwrap();
    assert_eq!(stepped, "15");
    let stepped_time = step_input_value("time", "00:01", None, None, Some("60"), None, 1, 1)
        .unwrap()
        .unwrap();
    assert_eq!(stepped_time, "00:02");
}

#[test]
fn range_keyboard_value_steps_and_clamps_correctly() {
    use agent_browser_dom::range_keyboard_value;

    assert_eq!(
        range_keyboard_value("50", Some("0"), Some("100"), Some("5"), "ArrowUp"),
        "55"
    );
    assert_eq!(
        range_keyboard_value("50", Some("0"), Some("100"), Some("5"), "PageDown"),
        "0"
    );
    assert_eq!(
        range_keyboard_value("50", Some("0"), Some("100"), Some("5"), "End"),
        "100"
    );
}

#[test]
fn search_pagefind_cbor_chunks_matches_postings_and_documents() {
    use agent_browser_dom::search_pagefind_cbor_chunks;

    // CBOR metadata: ["1.5.2", [["doc_a", 120]], [["a", "z", "chunk_1"]], [], [], []]
    let metadata: &[u8] = &[
        0x86, // array(6)
        0x65, b'1', b'.', b'5', b'.', b'2', // "1.5.2"
        0x81, // array(1) docs
        0x82, 0x65, b'd', b'o', b'c', b'_', b'a', 0x18, 120,  // ["doc_a", 120]
        0x81, // array(1) index ranges
        0x83, 0x61, b'a', 0x61, b'z', 0x67, b'c', b'h', b'u', b'n', b'k', b'_', b'1', 0x80, 0x80,
        0x80,
    ];
    // CBOR chunk: [[["zoom", [[0, [1], []]], []]]]
    let chunk: &[u8] = &[
        0x81, // array(1)
        0x81, // array(1) records
        0x83, // ["zoom", [[0, [1], []]], []]
        0x64, b'z', b'o', b'o', b'm', 0x81, 0x83, 0x00, 0x81, 0x01, 0x80, 0x80,
    ];
    let res = search_pagefind_cbor_chunks(metadata, &[("chunk_1", chunk)], &["zoom"], 10).unwrap();
    assert_eq!(res.version, "1.5.2");
    assert_eq!(res.total_matches, 1);
    assert_eq!(res.results[0].fragment_hash, "doc_a");
    assert_eq!(res.results[0].word_count, 120);
}

#[test]
fn state_transfer_buffer_validates_sequential_offsets_and_commits() {
    use agent_browser_dom::StateTransferBuffer;

    let mut transfer = StateTransferBuffer::begin_import("state-1", 11, 8).unwrap();
    transfer.append_chunk(0, br#"{"ok":"#).unwrap();
    transfer.append_chunk(6, b"true}").unwrap();
    let json = transfer.commit_utf8().unwrap();
    assert_eq!(json, r#"{"ok":true}"#);
}

#[test]
fn text_target_locator_normalizes_soft_hyphens_and_whitespace() {
    use agent_browser_dom::{TextTargetLocator, TextTargetLocatorKind, matches_text_locator};

    let loc = TextTargetLocator {
        kind: TextTargetLocatorKind::Text,
        value: "Join Meeting".to_owned(),
        exact: true,
    };
    assert!(matches_text_locator(
        &loc,
        "  Join\u{00ad}   Meeting\u{200b} "
    ));
    assert!(!matches_text_locator(&loc, "Join Meeting Now"));
}

#[test]
fn upload_client_progress_tracker_advances_across_files() {
    use agent_browser_dom::{UploadClientProgressTracker, UploadTransferFileSpec};

    let mut tracker = UploadClientProgressTracker::new(vec![
        UploadTransferFileSpec {
            name: "empty.txt".to_owned(),
            bytes: 0,
        },
        UploadTransferFileSpec {
            name: "notes.txt".to_owned(),
            bytes: 5,
        },
    ]);
    assert_eq!(tracker.progress(), (1, 0, 0, 5));
    tracker.write_chunk(1, 0, 5).unwrap();
    assert!(tracker.is_complete());
}

#[test]
fn secret_commands_secret_broker_upload_protocol_and_trace_review_work() {
    use agent_browser_dom::{
        SecretBinding, SecretBrokerConfig, TraceReviewEntry, TraceReviewSnapshot,
        allows_confidential_action, confidential_failure_message, secret_broker_allows,
        validate_secret_broker_config, validate_trace_review_snapshot, validate_upload_document_id,
        validate_upload_session_id, validate_upload_target, validate_upload_transfer_id,
    };

    assert!(allows_confidential_action("fill-secret"));
    assert!(allows_confidential_action("goto"));
    assert!(!allows_confidential_action("eval"));
    assert_eq!(
        confidential_failure_message(),
        "Confidential command did not complete; details withheld"
    );

    let config = SecretBrokerConfig {
        providers: vec!["vault".to_owned()],
        bindings: vec![SecretBinding {
            name: "zoom_passcode".to_owned(),
            provider: "vault".to_owned(),
            key: "meetings/7982110526".to_owned(),
            origins: vec!["https://quora.zoom.us".to_owned()],
        }],
    };
    validate_secret_broker_config(&config).unwrap();
    assert!(secret_broker_allows(
        &config,
        "secret:zoom_passcode",
        "https://quora.zoom.us"
    ));
    assert!(!secret_broker_allows(
        &config,
        "secret:zoom_passcode",
        "https://evil.example"
    ));

    validate_upload_session_id("zoom-session_1").unwrap();
    validate_upload_document_id("01234567-89ab-cdef-0123-456789abcdef").unwrap();
    validate_upload_transfer_id("upload-01234567-89ab-cdef-0123-456789abcdef").unwrap();
    let target = validate_upload_target("01234567-89ab-cdef-0123-456789abcdef", "e12", 3).unwrap();
    assert_eq!(target.reference, "e12");

    let snapshot = TraceReviewSnapshot {
        document: "doc-1".to_owned(),
        scope: "document".to_owned(),
        revision: 1,
        truncated: false,
        entries: vec![TraceReviewEntry {
            reference: "e1".to_owned(),
            role: "button".to_owned(),
            name: "Join Audio by Computer".to_owned(),
            depth: 1,
        }],
    };
    validate_trace_review_snapshot(&snapshot).unwrap();
}

#[test]
fn ctap_cbor_codec_and_credential_public_key_decoding_work() {
    use agent_browser_dom::{
        CtapCborValue, CtapCredentialPublicKey, decode_ctap_cbor,
        decode_ctap_credential_public_key, encode_ctap_cbor,
    };

    let cose_map = CtapCborValue::Map(vec![
        (CtapCborValue::Unsigned(1), CtapCborValue::Unsigned(2)),
        (CtapCborValue::Unsigned(3), CtapCborValue::Negative(-7)),
        (CtapCborValue::Negative(-1), CtapCborValue::Unsigned(1)),
        (
            CtapCborValue::Negative(-2),
            CtapCborValue::Bytes(vec![0x11; 32]),
        ),
        (
            CtapCborValue::Negative(-3),
            CtapCborValue::Bytes(vec![0x22; 32]),
        ),
    ]);
    let encoded = encode_ctap_cbor(&cose_map).unwrap();
    let decoded = decode_ctap_cbor(&encoded).unwrap();
    assert!(matches!(decoded, CtapCborValue::Map(_)));

    let pub_key = decode_ctap_credential_public_key(&encoded).unwrap();
    assert_eq!(
        pub_key,
        CtapCredentialPublicKey::Ec2 {
            algorithm: -7,
            curve: 1,
            x: vec![0x11; 32],
            y: vec![0x22; 32],
        }
    );
}

#[test]
fn ctap_assertion_make_credential_textarea_defaults_and_details_toggle_queue_work() {
    use agent_browser_dom::{
        CtapCborValue, CtapGetAssertionRequest, CtapGetAssertionResult, CtapMakeCredentialRequest,
        CtapMakeCredentialResult, DetailsToggleQueue, DocumentQueries, NodeId,
        decode_ctap_get_assertion_response, decode_ctap_make_credential_response, encode_ctap_cbor,
        encode_ctap_get_assertion_request, encode_ctap_make_credential_request,
        parse_html_document, textarea_default_value,
    };

    let get_req = CtapGetAssertionRequest {
        rp_id: "quora.zoom.us".to_owned(),
        client_data_hash: [0x42; 32],
        allow_list: vec![vec![0xAA, 0xBB]],
        user_verification: true,
    };
    let encoded_get = encode_ctap_get_assertion_request(&get_req, 1024).unwrap();
    assert_eq!(encoded_get[0], 0x02);

    let mut auth_data = vec![0u8; 37];
    auth_data[32] = 0x01 | 0x04; // UP | UV
    let mut get_resp_bytes = vec![0x00];
    get_resp_bytes.extend_from_slice(
        &encode_ctap_cbor(&CtapCborValue::Map(vec![
            (
                CtapCborValue::Unsigned(2),
                CtapCborValue::Bytes(auth_data.clone()),
            ),
            (
                CtapCborValue::Unsigned(3),
                CtapCborValue::Bytes(vec![0x99; 64]),
            ),
        ]))
        .unwrap(),
    );
    let decoded_get = decode_ctap_get_assertion_response(&get_resp_bytes).unwrap();
    assert!(matches!(decoded_get, CtapGetAssertionResult::Assertion(_)));

    let make_req = CtapMakeCredentialRequest {
        client_data_hash: [0x33; 32],
        rp_id: "quora.zoom.us".to_owned(),
        rp_name: Some("Zoom".to_owned()),
        user_id: vec![1, 2, 3, 4],
        user_name: "notetaker@quora.com".to_owned(),
        pub_key_cred_params: vec![-7, -257],
        resident_key: false,
        user_verification: true,
    };
    let encoded_make = encode_ctap_make_credential_request(&make_req, 1024).unwrap();
    assert_eq!(encoded_make[0], 0x01);

    let mut reg_auth_data = vec![0u8; 55];
    reg_auth_data[32] = 0x41; // UP | AT
    reg_auth_data[53] = 0x00;
    reg_auth_data[54] = 0x04;
    reg_auth_data.extend_from_slice(&[1, 2, 3, 4]);
    reg_auth_data.extend_from_slice(&[0xa1, 0x01, 0x02]); // trailing CBOR public key bytes
    let mut make_resp_bytes = vec![0x00];
    make_resp_bytes.extend_from_slice(
        &encode_ctap_cbor(&CtapCborValue::Map(vec![
            (
                CtapCborValue::Unsigned(1),
                CtapCborValue::Text("none".to_owned()),
            ),
            (
                CtapCborValue::Unsigned(2),
                CtapCborValue::Bytes(reg_auth_data),
            ),
            (CtapCborValue::Unsigned(3), CtapCborValue::Map(vec![])),
        ]))
        .unwrap(),
    );
    let decoded_make = decode_ctap_make_credential_response(&make_resp_bytes).unwrap();
    assert!(matches!(
        decoded_make,
        CtapMakeCredentialResult::Credential(_)
    ));

    let doc = parse_html_document(
        "<textarea id=\"notes\">Meeting Line 1\nLine 2</textarea>",
        "https://quora.zoom.us",
        None,
    )
    .unwrap();
    let ta = DocumentQueries::query_selector(&doc, doc.root(), "#notes")
        .unwrap()
        .unwrap();
    assert_eq!(
        textarea_default_value(&doc, ta).unwrap(),
        "Meeting Line 1\nLine 2"
    );

    let mut queue = DetailsToggleQueue::new();
    queue.record(NodeId(5), false, true).unwrap();
    queue.record(NodeId(5), true, false).unwrap();
    assert_eq!(queue.metrics(), (1, 2, 1));
    let next = queue.take_next().unwrap();
    assert_eq!(next.old_state, "closed");
    assert_eq!(next.new_state, "closed");
}

#[test]
fn radio_checkedness_inline_declarations_input_values_and_script_state_work() {
    use agent_browser_dom::{
        DocumentInlineDeclarations, DocumentScriptState, InlineDeclarationEntry, NodeId,
        RadioCheckednessGroup, ScriptLoadReport, prepare_input_attribute_value_change,
    };

    let mut radios = RadioCheckednessGroup::new();
    radios.register_radio(NodeId(1), "audio-mode", true);
    radios.register_radio(NodeId(2), "audio-mode", false);
    assert!(radios.is_checked(NodeId(1)));
    radios.select_radio(NodeId(2));
    assert!(!radios.is_checked(NodeId(1)));
    assert!(radios.is_checked(NodeId(2)));

    let mut decls = DocumentInlineDeclarations::new();
    decls
        .set(
            NodeId(10),
            "display: flex; gap: 8px;",
            vec![
                InlineDeclarationEntry {
                    name: "display".to_owned(),
                    value: "flex".to_owned(),
                    important: false,
                    pending: None,
                },
                InlineDeclarationEntry {
                    name: "gap".to_owned(),
                    value: "8px".to_owned(),
                    important: false,
                    pending: None,
                },
            ],
        )
        .unwrap();
    assert_eq!(decls.stats().0, 1);
    assert_eq!(decls.get(NodeId(10)).unwrap().len(), 2);

    let change =
        prepare_input_attribute_value_change("text", "Notetaker", true, "type", Some("checkbox"))
            .unwrap();
    assert_eq!(change.value, None);
    assert_eq!(change.default_value, Some("Notetaker".to_owned()));

    let state = DocumentScriptState {
        ready_state: "complete",
        current_script: None,
        report: Some(ScriptLoadReport {
            mode: "classic-and-module".to_owned(),
            discovered: 3,
            executed: 3,
            complete: true,
            ..ScriptLoadReport::default()
        }),
    };
    assert_eq!(state.ready_state, "complete");
    assert_eq!(state.report.unwrap().executed, 3);
}

#[test]
fn focus_keyboard_input_cell_padding_owner_and_fido_hid_report_layouts_work() {
    use agent_browser_dom::{
        DocumentQueries, cell_padding_owner, discover_fido_hid_report_layouts, parse_html_document,
        supports_focus_keyboard_input,
    };

    let doc = parse_html_document(
        "<div contenteditable=\"true\"><span id=\"editable-span\">text</span></div>\
         <input id=\"ro\" type=\"text\" readonly>\
         <table id=\"tbl\"><tbody><tr><td id=\"cell\">A</td></tr></tbody></table>",
        "https://quora.zoom.us",
        None,
    )
    .unwrap();
    let span = DocumentQueries::query_selector(&doc, doc.root(), "#editable-span")
        .unwrap()
        .unwrap();
    let ro = DocumentQueries::query_selector(&doc, doc.root(), "#ro")
        .unwrap()
        .unwrap();
    let tbl = DocumentQueries::query_selector(&doc, doc.root(), "#tbl")
        .unwrap()
        .unwrap();
    let cell = DocumentQueries::query_selector(&doc, doc.root(), "#cell")
        .unwrap()
        .unwrap();
    assert!(supports_focus_keyboard_input(&doc, span));
    assert!(!supports_focus_keyboard_input(&doc, ro));
    assert_eq!(cell_padding_owner(&doc, cell), Some(tbl));

    let fido_descriptor = [
        0x06, 0xd0, 0xf1, // Usage Page (0xF1D0)
        0x09, 0x01, // Usage (0x01)
        0xa1, 0x01, // Collection (Application)
        0x09, 0x20, // Usage (Input Report Data)
        0x75, 0x08, // Report Size (8)
        0x95, 0x40, // Report Count (64)
        0x81, 0x02, // Input (Data, Var, Abs)
        0x09, 0x21, // Usage (Output Report Data)
        0x75, 0x08, // Report Size (8)
        0x95, 0x40, // Report Count (64)
        0x91, 0x02, // Output (Data, Var, Abs)
        0xc0, // End Collection
    ];
    let layouts = discover_fido_hid_report_layouts(&fido_descriptor).unwrap();
    assert_eq!(layouts.len(), 1);
    assert_eq!(layouts[0].input_report_bytes, 64);
    assert_eq!(layouts[0].output_report_bytes, 64);
}

#[test]
fn html_parse_info_list_ordinals_and_locator_generation_work() {
    use agent_browser_dom::{
        DocumentMode, DocumentQueries, HtmlParseInfo, generate_element_locator,
        html_list_style_type, parse_html_document, parse_list_integer,
    };

    let info = HtmlParseInfo::new(true, Some("UTF-8".to_owned()), DocumentMode::NoQuirks);
    assert_eq!(info.parser, "independent-html-subset");
    assert!(info.partial);
    assert!(info.scripting);

    assert_eq!(parse_list_integer(Some("  -12items")).unwrap(), Some(-12));
    assert_eq!(parse_list_integer(Some("abc")).unwrap(), None);

    let doc = parse_html_document(
        "<ol id=\"roman\" type=\"I\"><li id=\"item\">First</li></ol>\
         <button data-testid=\"join-audio\">Join</button>",
        "https://quora.zoom.us",
        None,
    )
    .unwrap();
    let roman = DocumentQueries::query_selector(&doc, doc.root(), "#roman")
        .unwrap()
        .unwrap();
    let btn = DocumentQueries::query_selector(&doc, doc.root(), "[data-testid]")
        .unwrap()
        .unwrap();
    assert_eq!(html_list_style_type("ol", Some("I")), Some("upper-roman"));

    let gen_test_id = generate_element_locator(&doc, btn, "e1").unwrap();
    assert_eq!(gen_test_id.strategy, "test-id");
    assert_eq!(gen_test_id.locator, "getByTestId(\"join-audio\")");

    let gen_id = generate_element_locator(&doc, roman, "e2").unwrap();
    assert_eq!(gen_id.strategy, "id");
}

#[test]
fn ctap_registration_none_attestation_and_page_base64_work() {
    use agent_browser_dom::{
        CtapCborValue, decode_ctap_cbor, decode_ctap_registration_authenticator_data,
        encode_ctap_cbor, page_atob, page_btoa, project_none_attestation_object,
    };

    assert_eq!(
        page_btoa("Zoom:7982110526").unwrap(),
        "Wm9vbTo3OTgyMTEwNTI2"
    );
    assert_eq!(
        page_atob(" Wm9vbTo3OTgyMTEwNTI2 ").unwrap(),
        "Zoom:7982110526"
    );
    assert!(page_btoa("Zoom\u{0100}").is_err());

    let cose_key = encode_ctap_cbor(&CtapCborValue::Map(vec![
        (CtapCborValue::Unsigned(1), CtapCborValue::Unsigned(2)),
        (CtapCborValue::Unsigned(3), CtapCborValue::Negative(-7)),
        (CtapCborValue::Negative(-1), CtapCborValue::Unsigned(1)),
        (
            CtapCborValue::Negative(-2),
            CtapCborValue::Bytes(vec![0x11; 32]),
        ),
        (
            CtapCborValue::Negative(-3),
            CtapCborValue::Bytes(vec![0x22; 32]),
        ),
    ]))
    .unwrap();

    let mut auth_data = Vec::new();
    auth_data.extend_from_slice(&[0xaa; 32]); // rpIdHash
    auth_data.push(0x41); // flags: UP | AT
    auth_data.extend_from_slice(&12u32.to_be_bytes()); // signatureCounter
    auth_data.extend_from_slice(&[0x99; 16]); // non-zero AAGUID
    auth_data.extend_from_slice(&4u16.to_be_bytes()); // credId len = 4
    auth_data.extend_from_slice(&[1, 2, 3, 4]); // credentialId
    auth_data.extend_from_slice(&cose_key);

    let reg = decode_ctap_registration_authenticator_data(&auth_data).unwrap();
    assert_eq!(reg.signature_counter, 12);
    assert_eq!(reg.credential_id, vec![1, 2, 3, 4]);

    let attestation = encode_ctap_cbor(&CtapCborValue::Map(vec![
        (
            CtapCborValue::Text("fmt".to_owned()),
            CtapCborValue::Text("packed".to_owned()),
        ),
        (
            CtapCborValue::Text("authData".to_owned()),
            CtapCborValue::Bytes(auth_data),
        ),
        (
            CtapCborValue::Text("attStmt".to_owned()),
            CtapCborValue::Map(vec![(
                CtapCborValue::Text("sig".to_owned()),
                CtapCborValue::Bytes(vec![0x55; 64]),
            )]),
        ),
    ]))
    .unwrap();

    let projected = project_none_attestation_object(&attestation).unwrap();
    let CtapCborValue::Map(entries) = decode_ctap_cbor(&projected).unwrap() else {
        panic!("expected map");
    };
    assert!(entries.contains(&(
        CtapCborValue::Text("fmt".to_owned()),
        CtapCborValue::Text("none".to_owned())
    )));
}

#[test]
fn research_reader_visibility_policy_and_text_document_info_work() {
    use agent_browser_dom::{
        NodeId, RESEARCH_READER_PROFILE, TextDocumentInfo,
        research_reader_hidden_content_semantics, research_reader_notice_for,
        validate_research_reader_visibility_policy,
    };

    assert_eq!(RESEARCH_READER_PROFILE, "native-semantic-reader-v1");
    let vis = validate_research_reader_visibility_policy(Some("source-hidden-inline-v1")).unwrap();
    assert_eq!(
        research_reader_hidden_content_semantics(vis),
        Some("source-attributes-and-inline-display")
    );
    assert!(research_reader_notice_for(vis).contains("inline display:none subtrees omitted"));

    let info = TextDocumentInfo {
        text_node: NodeId(2),
        mime: "text/plain".to_owned(),
    };
    assert_eq!(info.text_node, NodeId(2));
}

#[test]
fn research_source_access_collector_extracts_jsonld_declarations() {
    use agent_browser_dom::ResearchSourceAccessCollector;

    let mut collector = ResearchSourceAccessCollector::new();
    collector.add_jsonld_block(
        r#"{"@context":"https://schema.org","isAccessibleForFree":true}"#,
        42,
    );
    let access = collector.finish().unwrap();
    assert_eq!(access.kind, "jsonld-free-access-declarations-v1");
    assert_eq!(access.entries.len(), 1);
    assert_eq!(access.entries[0].offset, 42);
    assert!(access.entries[0].is_accessible_for_free);
}

#[test]
fn page_storage_event_queue_filters_by_origin_and_tab() {
    use agent_browser_dom::{
        PageStorageEventQueue, PageStorageEventQueueLimits, StorageEventRecord,
    };

    let mut queue = PageStorageEventQueue::new(PageStorageEventQueueLimits::default()).unwrap();
    queue.register(1, "tab-a", "https://quora.zoom.us").unwrap();
    queue.register(2, "tab-b", "https://quora.zoom.us").unwrap();
    queue.register(3, "tab-c", "https://example.com").unwrap();

    queue.publish(&StorageEventRecord {
        kind: "local".to_owned(),
        key: Some("zoom_mic".to_owned()),
        old_value: Some("muted".to_owned()),
        new_value: Some("unmuted".to_owned()),
        url: "https://quora.zoom.us/j/7982110526".to_owned(),
        origin: "https://quora.zoom.us".to_owned(),
        tab_id: "tab-a".to_owned(),
        source_document_id: 1,
    });

    assert!(queue.drain_for_document(1).is_empty());
    let delivered = queue.drain_for_document(2);
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].new_value.as_deref(), Some("unmuted"));
    assert_eq!(queue.metrics().delivered, 1);
}

#[test]
fn inspect_dom_redacts_password_selectedcontent_and_document_write_session_work() {
    use agent_browser_dom::{
        DocumentQueries, DocumentWriteSession, DomInspectionOptions, inspect_dom,
        parse_html_document, sync_selected_content_text,
    };

    let doc = parse_html_document(
        "<form><input type=\"password\" value=\"secret123\"><select id=\"mic\"><button><selectedcontent></selectedcontent></button><option>Muted</option><option selected>Computer Audio</option></select></form>",
        "https://quora.zoom.us",
        None,
    )
    .unwrap();

    let inspected = inspect_dom(&doc, &DomInspectionOptions::default()).unwrap();
    let pw = inspected.nodes.iter().find(|n| n.name == "input").unwrap();
    assert!(pw.is_protected);
    assert_eq!(
        pw.attributes
            .iter()
            .find(|a| a.name == "value")
            .unwrap()
            .value,
        "[redacted]"
    );

    let select_id = DocumentQueries::query_selector(&doc, doc.root(), "#mic")
        .unwrap()
        .unwrap();
    assert_eq!(
        sync_selected_content_text(&doc, select_id).unwrap(),
        Some("Computer Audio".to_owned())
    );

    let mut writer = DocumentWriteSession::new();
    assert!(writer.write("outside").is_err());
    writer.enter_writer().unwrap();
    assert!(writer.enter_writer().is_err());
    writer.write("<span>Zoom</span>").unwrap();
    writer.exit_writer();
    assert_eq!(writer.take_buffer(), "<span>Zoom</span>");
}

#[test]
fn inspect_editable_block_merge_candidate_validates_adjacent_paragraphs() {
    use agent_browser_dom::{
        DocumentQueries, EditableBlockMergeKind, inspect_editable_block_merge_candidate,
        parse_html_document,
    };

    let doc = parse_html_document(
        "<div contenteditable=\"true\"><p id=\"p1\">Hello <strong>Zoom</strong></p><p id=\"p2\"><span>7982110526</span></p></div>",
        "https://quora.zoom.us",
        None,
    )
    .unwrap();
    let p1 = DocumentQueries::query_selector(&doc, doc.root(), "#p1")
        .unwrap()
        .unwrap();
    let p2 = DocumentQueries::query_selector(&doc, doc.root(), "#p2")
        .unwrap()
        .unwrap();
    assert_eq!(
        inspect_editable_block_merge_candidate(&doc, p1, p2).unwrap(),
        EditableBlockMergeKind::Merge
    );
}

#[test]
fn editable_fill_host_element_tab_index_and_event_action_steps_work() {
    use agent_browser_dom::{
        DocumentQueries, EventDispatchStep, editable_fill_host, element_tab_index,
        evaluate_event_action_steps, parse_html_document,
    };

    let doc = parse_html_document(
        "<div id=\"host\" contenteditable=\"true\"><p><span id=\"leaf\">Edit me</span></p></div>\
         <details><summary id=\"sum\">More</summary></details>\
         <div id=\"custom\" tabindex=\" -3items \"></div>",
        "https://quora.zoom.us",
        None,
    )
    .unwrap();

    let host = DocumentQueries::query_selector(&doc, doc.root(), "#host")
        .unwrap()
        .unwrap();
    let leaf = DocumentQueries::query_selector(&doc, doc.root(), "#leaf")
        .unwrap()
        .unwrap();
    let sum = DocumentQueries::query_selector(&doc, doc.root(), "#sum")
        .unwrap()
        .unwrap();
    let custom = DocumentQueries::query_selector(&doc, doc.root(), "#custom")
        .unwrap()
        .unwrap();

    assert_eq!(editable_fill_host(&doc, leaf), Some(host));
    assert_eq!(element_tab_index(&doc, sum), 0);
    assert_eq!(element_tab_index(&doc, custom), -3);

    let results = evaluate_event_action_steps(
        &[
            EventDispatchStep {
                target: leaf,
                event_type: "focus".to_owned(),
            },
            EventDispatchStep {
                target: leaf,
                event_type: "input".to_owned(),
            },
        ],
        |_, kind| kind == "focus",
    );
    assert_eq!(results, vec![true, false]);
}

#[test]
fn select_content_focus_and_bounded_extraction_text_prefix_work() {
    use agent_browser_dom::{
        ContentFocusPolicy, DocumentQueries, bounded_extraction_text_prefix, parse_html_document,
        select_content_focus,
    };

    let doc = parse_html_document(
        "<header>Nav</header><main id=\"m1\"><article>Meeting 7982110526 Notes</article></main>",
        "https://quora.zoom.us",
        None,
    )
    .unwrap();
    let m1 = DocumentQueries::query_selector(&doc, doc.root(), "#m1")
        .unwrap()
        .unwrap();
    let (focus_root, meta) =
        select_content_focus(&doc, ContentFocusPolicy::MainContentV3, 1024, 64).unwrap();
    assert_eq!(focus_root, m1);
    assert_eq!(meta.selected, "main");
    assert_eq!(meta.reason, "unique-main");

    let (indented, fallback) =
        bounded_extraction_text_prefix("Line one\nLine two that is longer", 20).unwrap();
    assert!(indented.starts_with("    Line one"));
    assert!(fallback.truncated);
}

#[test]
fn form_submit_cycle_tracker_and_html_json_script_extraction_work() {
    use agent_browser_dom::{
        DocumentQueries, FormSubmitCycleTracker, extract_html_json_script_by_id,
        parse_html_document, should_validate_form_submission, validate_html_json_source_selection,
    };

    let doc = parse_html_document(
        "<form id=\"f1\"><button id=\"b1\" formnovalidate>Skip</button></form>\
         <script id=\"__NEXT_DATA__\" type=\"application/json\">{\"meeting\":\"7982110526\"}</script>",
        "https://quora.zoom.us",
        None,
    )
    .unwrap();

    let f1 = DocumentQueries::query_selector(&doc, doc.root(), "#f1")
        .unwrap()
        .unwrap();
    let b1 = DocumentQueries::query_selector(&doc, doc.root(), "#b1")
        .unwrap()
        .unwrap();

    let mut tracker = FormSubmitCycleTracker::new();
    assert!(tracker.enter_submit(f1));
    assert!(!tracker.enter_submit(f1));
    tracker.exit_submit(f1);

    assert!(should_validate_form_submission(&doc, f1, None));
    assert!(!should_validate_form_submission(&doc, f1, Some(b1)));

    let sel = validate_html_json_source_selection("__NEXT_DATA__", "/meeting").unwrap();
    assert_eq!(
        extract_html_json_script_by_id(&doc, &sel).unwrap(),
        "{\"meeting\":\"7982110526\"}"
    );
}

#[test]
fn html_json_binding_source_selection_validates_and_extracts_literal() {
    use agent_browser_dom::{
        HtmlJsonBindingSourceSelection, extract_html_json_binding_literal,
        validate_html_json_binding_source_selection,
    };
    let doc = parse_html_document(
        "<script id=\"boot\">const __BOOT = {\"zoom\":\"7982110526\"};</script>",
        "https://quora.zoom.us/j/7982110526",
        None,
    )
    .unwrap();
    let valid = HtmlJsonBindingSourceSelection {
        script_id: "boot".to_string(),
        binding: "__BOOT".to_string(),
        pointer: "/zoom".to_string(),
    };
    assert!(validate_html_json_binding_source_selection(&valid).is_ok());
    assert_eq!(
        extract_html_json_binding_literal(&doc, &valid).unwrap(),
        "{\"zoom\":\"7982110526\"}"
    );
    let reserved = HtmlJsonBindingSourceSelection {
        script_id: "boot".to_string(),
        binding: "class".to_string(),
        pointer: "/zoom".to_string(),
    };
    assert!(validate_html_json_binding_source_selection(&reserved).is_err());
}

#[test]
fn json_pointer_html_alignment_and_cell_padding_owner_work() {
    use agent_browser_dom::{
        cell_padding_owner, node_html_text_alignment, supports_text_alignment_hint,
        validate_json_source_pointer,
    };
    assert_eq!(
        validate_json_source_pointer("/zoom~1rooms~0id").unwrap(),
        "/zoom~1rooms~0id"
    );
    assert!(validate_json_source_pointer("bad/pointer").is_err());
    assert!(validate_json_source_pointer("/bad~2escape").is_err());

    let doc = parse_html_document(
        "<h2 id=\"hdr\" align=\"CENTER\">Zoom</h2><p id=\"just\" align=\"justify\">Body</p><table id=\"tbl\"><tbody><tr><td id=\"cell\">A</td></tr></tbody></table>",
        "https://quora.zoom.us/j/7982110526",
        None,
    )
    .unwrap();
    let hdr = DocumentQueries::query_selector(&doc, doc.root(), "#hdr")
        .unwrap()
        .unwrap();
    let just = DocumentQueries::query_selector(&doc, doc.root(), "#just")
        .unwrap()
        .unwrap();
    let tbl = DocumentQueries::query_selector(&doc, doc.root(), "#tbl")
        .unwrap()
        .unwrap();
    let cell = DocumentQueries::query_selector(&doc, doc.root(), "#cell")
        .unwrap()
        .unwrap();

    assert_eq!(node_html_text_alignment(&doc, hdr).unwrap(), Some("center"));
    assert!(supports_text_alignment_hint(&doc, hdr));
    assert!(!supports_text_alignment_hint(&doc, just));
    assert_eq!(cell_padding_owner(&doc, cell), Some(tbl));
}

#[test]
fn keyboard_text_utf16_offsets_and_keyboard_scroll_deltas_work() {
    use agent_browser_dom::{
        next_utf16_offset, previous_utf16_offset, resolve_keyboard_scroll_delta,
    };

    let text = "a😀b";
    assert_eq!(next_utf16_offset(text, 0), 1);
    assert_eq!(next_utf16_offset(text, 1), 3);
    assert_eq!(previous_utf16_offset(text, 3), 1);
    assert_eq!(previous_utf16_offset(text, 1), 0);

    assert_eq!(
        resolve_keyboard_scroll_delta("ArrowDown", false, 800.0, 600.0, 2000.0, 100.0),
        Some((0.0, 40.0))
    );
    assert_eq!(
        resolve_keyboard_scroll_delta(" ", false, 800.0, 600.0, 2000.0, 100.0),
        Some((0.0, 525.0))
    );
    assert_eq!(
        resolve_keyboard_scroll_delta(" ", true, 800.0, 600.0, 2000.0, 100.0),
        Some((0.0, -525.0))
    );
}

#[test]
fn editable_paragraph_plan_and_native_control_selection_work() {
    use agent_browser_dom::{
        EditableParagraphInputType, plan_editable_paragraph_action,
        resolve_native_control_selection,
    };
    let doc = parse_html_document(
        "<div id=\"rich\" contenteditable=\"true\">Hello</div><div id=\"plain\" contenteditable=\"plaintext-only\">Text</div>",
        "https://quora.zoom.us/j/7982110526",
        None,
    )
    .unwrap();
    let rich = DocumentQueries::query_selector(&doc, doc.root(), "#rich")
        .unwrap()
        .unwrap();
    let plain = DocumentQueries::query_selector(&doc, doc.root(), "#plain")
        .unwrap()
        .unwrap();

    let p1 = plan_editable_paragraph_action(&doc, rich, false).unwrap();
    assert_eq!(p1.input_type, EditableParagraphInputType::InsertParagraph);
    assert!(!p1.plaintext);

    let p2 = plan_editable_paragraph_action(&doc, plain, false).unwrap();
    assert_eq!(p2.input_type, EditableParagraphInputType::InsertLineBreak);
    assert!(p2.plaintext);

    let sel = resolve_native_control_selection("7982110526", 8, 2);
    assert_eq!(sel.start, 2);
    assert_eq!(sel.end, 8);
    assert_eq!(sel.value_length, 10);
}

#[test]
fn select_keyboard_navigation_and_data_json_table_extraction_work() {
    use agent_browser_dom::{
        extract_research_source_data_json_tables, resolve_select_keyboard_next_index,
    };

    let enabled = [true, false, true, true];
    assert_eq!(
        resolve_select_keyboard_next_index("ArrowDown", &enabled, Some(0)).unwrap(),
        Some(2)
    );
    assert_eq!(
        resolve_select_keyboard_next_index("ArrowUp", &enabled, Some(2)).unwrap(),
        Some(0)
    );
    assert_eq!(
        resolve_select_keyboard_next_index("End", &enabled, Some(0)).unwrap(),
        Some(3)
    );

    let doc = parse_html_document(
        "<div id=\"roster-data\" data-json='[{\"speaker\":\"Host\"}]'></div>",
        "https://quora.zoom.us/j/7982110526",
        None,
    )
    .unwrap();
    let tables = extract_research_source_data_json_tables(&doc);
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].id.as_deref(), Some("roster-data"));
    assert!(tables[0].raw_json.contains("Host"));
}

#[test]
fn upload_protocol_metadata_and_pagefind_source_chunks_validate() {
    use agent_browser_dom::{
        PagefindSourceChunk, UploadFileMetadata, validate_pagefind_source_chunks,
        validate_upload_protocol_metadata,
    };

    let total_upload = validate_upload_protocol_metadata(&[
        UploadFileMetadata {
            name: "avatar.png".to_string(),
            mime_type: Some("image/png".to_string()),
            bytes: 1024,
        },
        UploadFileMetadata {
            name: "notes.txt".to_string(),
            mime_type: None,
            bytes: 512,
        },
    ])
    .unwrap();
    assert_eq!(total_upload, 1536);

    let invalid_upload = validate_upload_protocol_metadata(&[UploadFileMetadata {
        name: "../secret.txt".to_string(),
        mime_type: None,
        bytes: 10,
    }]);
    assert!(invalid_upload.is_err());

    let total_pf = validate_pagefind_source_chunks(&[PagefindSourceChunk {
        hash: "en_7982110526".to_string(),
        bytes: vec![1, 2, 3, 4],
    }])
    .unwrap();
    assert_eq!(total_pf, 4);
}

#[test]
fn source_inline_display_hidden_and_template_fallback_hidden_work() {
    use agent_browser_dom::{source_inline_display_hidden, source_template_fallback_hidden};

    assert!(source_inline_display_hidden(Some(
        "color: red; display: none"
    )));
    assert!(source_inline_display_hidden(Some(
        "display: none !important; display: block"
    )));
    assert!(!source_inline_display_hidden(Some("display: block")));

    let doc = parse_html_document(
        "<div id=\"h1\" style=\"display: none\">A</div><div id=\"h2\" aria-hidden=\"true\">B</div><div id=\"v1\">C</div>",
        "https://quora.zoom.us/j/7982110526",
        None,
    )
    .unwrap();
    let h1 = DocumentQueries::query_selector(&doc, doc.root(), "#h1")
        .unwrap()
        .unwrap();
    let h2 = DocumentQueries::query_selector(&doc, doc.root(), "#h2")
        .unwrap()
        .unwrap();
    let v1 = DocumentQueries::query_selector(&doc, doc.root(), "#v1")
        .unwrap()
        .unwrap();
    assert!(source_template_fallback_hidden(&doc, h1));
    assert!(source_template_fallback_hidden(&doc, h2));
    assert!(!source_template_fallback_hidden(&doc, v1));
}

#[test]
fn streamed_content_response_and_state_replacement_validators_work() {
    use agent_browser_dom::{
        validate_state_array_len, validate_state_record_fields, validate_streamed_content_response,
    };
    assert!(
        validate_streamed_content_response(&["text/html; charset=utf-8".to_string()], 4096).is_ok()
    );
    assert!(validate_streamed_content_response(&["application/json".to_string()], 4096).is_err());
    assert!(validate_state_record_fields(&["url", "cookies"], &["cookies", "url"]).is_ok());
    assert!(validate_state_record_fields(&["url"], &["cookies", "url"]).is_err());
    assert_eq!(validate_state_array_len(8, 16).unwrap(), 8);
}

#[test]
fn text_document_mime_and_loader_build_pre_tree() {
    use agent_browser_dom::{is_supported_text_document_mime, load_text_document_tree};

    assert!(is_supported_text_document_mime(
        "text/markdown; charset=utf-8"
    ));
    assert!(is_supported_text_document_mime("application/ld+json"));
    assert!(!is_supported_text_document_mime("text/html"));

    let (tree, info) = load_text_document_tree(
        "https://quora.zoom.us/notes.md",
        "text/markdown",
        "# Zoom Notes",
    )
    .unwrap();
    assert_eq!(info.mime, "text/markdown");
    assert_eq!(tree.text_content(info.text_node).unwrap(), "# Zoom Notes");
}

#[test]
fn search_source_index_documents_matches_term_intersection() {
    use agent_browser_dom::search_source_index_documents;

    let docs = vec![
        (
            "zoom/audio".to_string(),
            "Participant Audio Capture".to_string(),
        ),
        ("zoom/video".to_string(), "Screen Share Stream".to_string()),
    ];
    let res = search_source_index_documents(&docs, &["zoom", "audio"], 10).unwrap();
    assert_eq!(res.len(), 1);
    assert_eq!(res[0].doc_id, 0);
    assert_eq!(res[0].title_matches, 1);
}

#[test]
fn script_node_brands_and_element_url_reflection_attributes_work() {
    use agent_browser_dom::{
        HTML_NAMESPACE, NodeKind, SVG_NAMESPACE, element_url_reflection_attribute,
        script_node_brand_matches,
    };

    assert!(script_node_brand_matches(
        NodeKind::Element,
        Some(HTML_NAMESPACE),
        Some("form"),
        "HTMLFormElement"
    ));
    assert!(script_node_brand_matches(
        NodeKind::Element,
        Some(SVG_NAMESPACE),
        Some("svg"),
        "SVGElement"
    ));
    assert!(!script_node_brand_matches(
        NodeKind::Text,
        None,
        None,
        "Element"
    ));
    assert_eq!(element_url_reflection_attribute("a"), Some("href"));
    assert_eq!(element_url_reflection_attribute("img"), Some("src"));
    assert_eq!(element_url_reflection_attribute("form"), Some("action"));
    assert_eq!(element_url_reflection_attribute("div"), None);
}

#[test]
fn foreign_svg_adjustments_form_association_and_scope_boundaries_work() {
    use agent_browser_dom::{
        MATHML_NAMESPACE, SVG_NAMESPACE, adjust_foreign_attribute_name,
        adjust_foreign_svg_tag_name, is_body_end_allowed_tag, is_foreign_html_breakout_tag,
        is_form_associated_tag, is_html_scope_boundary_tag, is_implied_end_tag,
        validate_document_observer_limits,
    };

    assert_eq!(
        validate_document_observer_limits(None, None, None).unwrap(),
        (256, 2048, 4096)
    );
    assert!(validate_document_observer_limits(Some(0), None, None).is_err());
    assert_eq!(
        adjust_foreign_svg_tag_name("lineargradient"),
        "linearGradient"
    );
    assert_eq!(adjust_foreign_svg_tag_name("clippath"), "clipPath");
    assert_eq!(
        adjust_foreign_attribute_name("viewbox", SVG_NAMESPACE),
        "viewBox"
    );
    assert_eq!(
        adjust_foreign_attribute_name("definitionurl", MATHML_NAMESPACE),
        "definitionURL"
    );
    assert!(is_foreign_html_breakout_tag("div"));
    assert!(is_form_associated_tag("select"));
    assert!(is_html_scope_boundary_tag("table"));
    assert!(is_implied_end_tag("li"));
    assert!(is_body_end_allowed_tag("tbody"));
}

#[test]
fn button_type_calendar_days_and_action_wait_limits_resolve() {
    use agent_browser_dom::{
        days_before_year, is_submit_button_element, resolve_button_type,
        validate_action_wait_limits,
    };

    assert_eq!(resolve_button_type(None, false, false), "submit");
    assert_eq!(resolve_button_type(None, true, false), "button");
    assert_eq!(resolve_button_type(None, false, true), "button");
    assert!(is_submit_button_element("button", None, false, false));
    assert!(!is_submit_button_element(
        "button",
        Some("button"),
        false,
        false
    ));
    assert!(is_submit_button_element(
        "input",
        Some("image"),
        false,
        false
    ));
    assert_eq!(days_before_year(1), 0);
    assert_eq!(days_before_year(1970), 719_162);
    assert_eq!(validate_action_wait_limits(None, None).unwrap(), (25, 2048));
    assert!(validate_action_wait_limits(Some(0), None).is_err());
}

#[test]
fn generated_control_reference_validates_details_summary_refs() {
    use agent_browser_dom::{GENERATED_CONTROL_MAX_TARGETS, validate_generated_control_reference};

    assert_eq!(GENERATED_CONTROL_MAX_TARGETS, 4096);
    assert_eq!(
        validate_generated_control_reference("u1-details-42").unwrap(),
        (1, 42)
    );
    assert!(validate_generated_control_reference("u0-details-42").is_err());
    assert!(validate_generated_control_reference("e42").is_err());
}

#[test]
fn select_typeahead_flight_data_and_rustdoc_anchor_id_validate() {
    use agent_browser_dom::{
        SELECT_TYPEAHEAD_TIMEOUT_MS, is_flight_data_push_script, is_rustdoc_line_number_anchor_id,
    };

    assert_eq!(SELECT_TYPEAHEAD_TIMEOUT_MS, 1000);
    assert!(is_flight_data_push_script(
        r#"self.__next_f.push([1,"0:["$","div",null,{}]"]);"#
    ));
    assert!(!is_flight_data_push_script("console.log(1);"));
    assert!(is_rustdoc_line_number_anchor_id("42", "#42", "42"));
    assert!(!is_rustdoc_line_number_anchor_id("042", "#042", "042"));
}

#[test]
fn html_doctype_document_origin_and_selector_validity_tags_work() {
    use agent_browser_dom::{
        ROOT_SCROLL_PROPERTIES, is_selector_validity_control_tag, read_html_doctype,
        resolve_document_origin,
    };

    let dt = read_html_doctype("<!DOCTYPE html>");
    assert_eq!(dt.name.as_deref(), Some("html"));
    assert!(!dt.force_quirks);

    let origin = resolve_document_origin("https://quora.zoom.us/j/7982110526");
    assert_eq!(origin.serialized, "https://quora.zoom.us");
    assert!(!origin.opaque);

    let opaque = resolve_document_origin("about:blank");
    assert_eq!(opaque.serialized, "null");
    assert!(opaque.opaque);

    assert!(is_selector_validity_control_tag("input"));
    assert!(!is_selector_validity_control_tag("div"));
    assert_eq!(ROOT_SCROLL_PROPERTIES.len(), 4);
}

#[test]
fn canvas_dimensions_image_limits_and_document_resource_limits_validate() {
    use agent_browser_dom::{
        resolve_canvas_intrinsic_size, validate_document_image_limits,
        validate_document_resource_limits,
    };

    assert_eq!(
        resolve_canvas_intrinsic_size(Some(" 640px"), Some("+360")),
        (640, 360)
    );
    assert_eq!(
        resolve_canvas_intrinsic_size(None, Some("invalid")),
        (300, 150)
    );
    assert_eq!(
        validate_document_image_limits(None, None, None).unwrap(),
        (256, 128, 4)
    );
    assert!(validate_document_image_limits(Some(0), None, None).is_err());
    assert_eq!(
        validate_document_resource_limits(Some(8), None, None).unwrap(),
        (8, 50_000, 2_000_000)
    );
    assert!(validate_document_resource_limits(Some(32), None, None).is_err());
}

#[test]
fn document_body_tag_child_hierarchy_and_select_selection_validate() {
    use agent_browser_dom::{
        is_document_body_tag, validate_document_child_hierarchy, validate_select_selection_count,
    };

    assert!(is_document_body_tag("body"));
    assert!(is_document_body_tag("frameset"));
    assert!(!is_document_body_tag("div"));
    assert!(validate_document_child_hierarchy(&["doctype", "element"]).is_ok());
    assert!(validate_document_child_hierarchy(&["element", "doctype"]).is_err());
    assert!(validate_document_child_hierarchy(&["element", "element"]).is_err());
    assert_eq!(validate_select_selection_count(1, false).unwrap(), 1);
    assert!(validate_select_selection_count(2, false).is_err());
    assert_eq!(validate_select_selection_count(3, true).unwrap(), 3);
}

#[test]
fn keyboard_chord_and_text_cursor_offsets_work() {
    use agent_browser_dom::{next_text_offset, parse_keyboard_chord, previous_text_offset};

    assert_eq!(
        parse_keyboard_chord("Control+Shift+A").unwrap(),
        vec!["Control", "Shift", "A"]
    );
    assert_eq!(parse_keyboard_chord("Shift++").unwrap(), vec!["Shift", "+"]);
    assert!(parse_keyboard_chord("A+B").is_err());

    let text = "a😀b";
    assert_eq!(next_text_offset(text, 0), 1);
    assert_eq!(next_text_offset(text, 1), 5);
    assert_eq!(previous_text_offset(text, 5), 1);
}

#[test]
fn adjacent_html_positions_and_html_table_modes_resolve() {
    use agent_browser_dom::{resolve_html_table_mode, validate_adjacent_html_position};

    assert_eq!(
        validate_adjacent_html_position("BeforeEnd").unwrap(),
        "beforeend"
    );
    assert!(validate_adjacent_html_position("inside").is_err());
    assert_eq!(resolve_html_table_mode("thead"), Some("section"));
    assert_eq!(resolve_html_table_mode("td"), Some("cell"));
    assert_eq!(resolve_html_table_mode("div"), None);
}

#[test]
fn html_token_cursor_limits_validate() {
    use agent_browser_dom::{
        HTML_TOKEN_CURSOR_MAX_SOURCE_CODE_UNITS, validate_html_token_cursor_limits,
    };

    assert_eq!(
        validate_html_token_cursor_limits(None, None, None).unwrap(),
        (HTML_TOKEN_CURSOR_MAX_SOURCE_CODE_UNITS, 65_536, 32_000_000)
    );
    assert!(validate_html_token_cursor_limits(Some(0), None, None).is_err());
    assert!(validate_html_token_cursor_limits(None, Some(100_000), None).is_err());
}

#[test]
fn calendar_input_sanitization_and_input_event_type_validate() {
    use agent_browser_dom::{sanitize_calendar_input, validate_browser_input_event};

    assert_eq!(
        sanitize_calendar_input("date", "2024-02-29"),
        Some("2024-02-29".to_owned())
    );
    assert_eq!(
        sanitize_calendar_input("date", "2023-02-29"),
        Some(String::new())
    );
    assert_eq!(
        sanitize_calendar_input("time", "14:30:05.12"),
        Some("14:30:05.12".to_owned())
    );
    assert_eq!(
        validate_browser_input_event("insertText").unwrap(),
        "insertText"
    );
}

#[test]
fn creating_or_adopting_templates_at_the_node_limit_is_atomic() {
    let mut tree = DocumentTree::new(
        "about:blank",
        Some(DocumentLimits {
            max_nodes: 8,
            ..Default::default()
        }),
    )
    .unwrap();
    let target = tree.create_document(true).unwrap();
    let container = tree.create_element("div").unwrap();
    let template = tree.create_element("template").unwrap();
    tree.append(container, template).unwrap();
    let content = tree.template_content(template).unwrap().unwrap();
    let owner = tree.node_document(content);
    assert_ne!(owner, tree.root());
    let frag = tree.create_fragment().unwrap();
    let first = tree.create_comment("first").unwrap();
    tree.append(frag, first).unwrap();
    tree.append(frag, container).unwrap();
    assert_eq!(tree.node_count(), 8);
    let revision = tree.revision();
    assert!(matches!(
        tree.create_element("template"),
        Err(DomError::ResourceLimit(_))
    ));
    assert!(matches!(
        tree.append(target, container),
        Err(DomError::ResourceLimit(_))
    ));
    assert!(matches!(
        tree.append(target, frag),
        Err(DomError::ResourceLimit(_))
    ));
    assert_eq!(tree.get(frag).unwrap().children, [first, container]);
    assert!(tree.get(target).unwrap().children.is_empty());
    assert_eq!(tree.node_document(container), tree.root());
    assert_eq!(tree.node_document(template), tree.root());
    assert_eq!(tree.node_document(content), owner);
    assert_eq!(tree.revision(), revision);

    tree.append(target, first).unwrap();
    let revision = tree.revision();
    assert!(matches!(
        tree.replace_child(target, container, first),
        Err(DomError::ResourceLimit(_))
    ));
    assert_eq!(tree.children_of(target).unwrap(), &[first]);
    assert_eq!(tree.parent_of(container).unwrap(), Some(frag));
    assert_eq!(tree.revision(), revision);
}

#[test]
fn template_contents_do_not_bypass_depth_limits() {
    let mut tree = DocumentTree::new(
        "about:blank",
        Some(DocumentLimits {
            max_depth: 5,
            ..Default::default()
        }),
    )
    .unwrap();
    let outer = tree.create_element("template").unwrap();
    let inner = tree.create_element("template").unwrap();
    let content = tree.template_content(inner).unwrap().unwrap();
    let div = tree.create_element("div").unwrap();
    tree.append(content, div).unwrap();
    tree.append(tree.template_content(outer).unwrap().unwrap(), inner)
        .unwrap();
    tree.append(tree.root(), outer).unwrap();
    let child = tree.create_element("span").unwrap();
    assert!(matches!(
        tree.append(div, child),
        Err(DomError::ResourceLimit(_))
    ));
    tree.remove(outer).unwrap();
    let container = tree.create_element("div").unwrap();
    tree.append(tree.root(), container).unwrap();
    assert!(matches!(
        tree.append(container, outer),
        Err(DomError::ResourceLimit(_))
    ));
}

#[test]
fn empty_frame_parser_commits_a_complete_document_or_nothing() {
    use agent_browser_dom::DocumentMode;
    let url = "https://example.test/frame";
    for (max_nodes, max_depth, fits) in [(5, 2, true), (4, 2, false), (5, 1, false)] {
        let mut tree = DocumentTree::new(
            "about:blank",
            Some(DocumentLimits {
                max_nodes,
                max_depth,
                ..Default::default()
            }),
        )
        .unwrap();
        let result = tree.start_frame_parser(String::new(), url);
        if fits {
            let (doc, parser) = result.unwrap();
            assert!(parser.is_none());
            assert_ne!(doc, tree.root());
            assert_eq!(tree.document_url(doc).unwrap(), url);
            assert_eq!(tree.parsed_document_mode(doc), DocumentMode::Quirks);
            let html = tree.first_child(doc).unwrap().unwrap();
            let body = tree.document_body(doc).unwrap().unwrap();
            assert_eq!(tree.children_of(html).unwrap().len(), 2);
            assert_eq!(tree.children_of(html).unwrap()[1], body);
            assert_eq!(tree.node_document(body), doc);
        } else {
            assert!(matches!(result, Err(DomError::ResourceLimit(_))));
            assert_eq!(tree.node_count(), 1);
        }
    }
}

#[test]
fn paused_frame_parser_charges_the_remaining_input_to_the_live_tree() {
    let limits = DocumentLimits {
        max_nodes: 16,
        ..DocumentLimits::default()
    };
    let mut tree = DocumentTree::new("about:blank", Some(limits)).unwrap();
    let (doc, parser) = tree
        .start_frame_parser(
            "<script>x</script><body><i></i><i></i><i></i>".into(),
            "about:srcdoc",
        )
        .unwrap();
    let mut parser = parser.unwrap();
    let script = parser.advance(&mut tree).unwrap().unwrap();
    assert_eq!(tree.node_document(script), doc);
    for _ in 0..8 {
        tree.create_comment("during script").unwrap();
    }
    assert!(matches!(
        parser.advance(&mut tree),
        Err(DomError::ResourceLimit(_))
    ));
    assert!(tree.body().unwrap().is_none());
}

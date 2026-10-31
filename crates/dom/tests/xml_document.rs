use agent_browser_dom::{DocumentLimits, DocumentTree, DomError, NodeKind};

#[test]
fn parsed_xml_retains_namespaces_character_data_and_document_identity() {
    let mut tree = DocumentTree::new("https://parent.test/", None).unwrap();
    let doc = tree.parse_xml_document(
        "<?pi ok?><!DOCTYPE Root SYSTEM 'file:///no-external-dtd'><Root xmlns='urn:root' xmlns:p='urn:p' p:ID='9'><p:Mixed/>a\r\nb\rc<![CDATA[<&]]><!--end--></Root>",
        "https://child.test/doc.xml",
    ).unwrap();
    let children = &tree.get(doc).unwrap().children;
    assert_eq!(children.len(), 3);
    assert_eq!(tree.get(children[0]).unwrap().node_name(), "pi");
    assert_eq!(
        tree.get(children[1])
            .unwrap()
            .doctype
            .as_ref()
            .unwrap()
            .system_id,
        "file:///no-external-dtd"
    );
    let root = tree.get(children[2]).unwrap();
    assert_eq!(root.namespace_uri.as_deref(), Some("urn:root"));
    assert_eq!(root.node_name(), "Root");
    assert_eq!(
        tree.get_attribute_ns(root.id, Some("urn:p"), "ID")
            .unwrap()
            .as_deref(),
        Some("9")
    );
    let mixed = tree.get(root.children[0]).unwrap();
    assert_eq!(mixed.node_name(), "p:Mixed");
    assert_eq!(tree.node_document(mixed.id), doc);
    assert_eq!(
        tree.document_url(doc).unwrap(),
        "https://child.test/doc.xml"
    );
    assert_eq!(tree.get(root.children[1]).unwrap().data, "a\nb\nc");
    assert_eq!(tree.get(root.children[2]).unwrap().kind, NodeKind::CData);
    assert_eq!(tree.get(root.children[3]).unwrap().kind, NodeKind::Comment);
}

#[test]
fn malformed_and_over_quota_xml_leave_no_partial_nodes() {
    let mut tree = DocumentTree::new(
        "about:blank",
        Some(DocumentLimits {
            max_nodes: 6,
            ..Default::default()
        }),
    )
    .unwrap();
    let doc = tree
        .parse_xml_document(
            "<r xmlns:a='u' xmlns:b='u'><part/><x a:y='1' b:y='2'/></r>",
            "about:blank",
        )
        .unwrap();
    let error = tree.get(tree.get(doc).unwrap().children[0]).unwrap();
    assert_eq!(error.node_name(), "parsererror");
    assert_eq!(tree.node_count(), 4);
    let revision = tree.revision();
    for markup in ["<r><a/><b/></r>", "<r><a/><b/><c/><d/><e/></r>"] {
        assert!(matches!(
            tree.parse_xml_document(markup, "about:blank"),
            Err(DomError::ResourceLimit(_))
        ));
        assert_eq!((tree.node_count(), tree.revision()), (4, revision));
    }
}

#[test]
fn external_entities_cannot_read_a_local_resource() {
    let mut tree = DocumentTree::new("about:blank", None).unwrap();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let markup = format!(
        "<!DOCTYPE r [<!ENTITY file SYSTEM 'file://{}'>]><r>&file;</r>",
        path.display()
    );
    let doc = tree.parse_xml_document(&markup, "about:blank").unwrap();
    let text = tree
        .text_content(tree.get(doc).unwrap().children.last().copied().unwrap())
        .unwrap();
    assert!(!text.contains("[package]"));
}

#[test]
fn xml_output_counts_escaped_units_and_preserves_lone_surrogates() {
    use agent_browser_dom::{html::SerializedHtml, serialize_xml};

    let expected: Vec<u16> = "<r a=\"&#xA;X\">Y&amp;\u{a0}</r>"
        .encode_utf16()
        .map(|u| match u {
            88 => 0xd800,
            89 => 0xdc00,
            _ => u,
        })
        .collect();
    for limit in [expected.len(), expected.len() - 1] {
        let mut tree = DocumentTree::new(
            "about:blank",
            Some(DocumentLimits {
                max_text_code_units: limit,
                ..Default::default()
            }),
        )
        .unwrap();
        let root = tree.create_xml_element(None, "r").unwrap();
        tree.set_attribute_ns_utf16(root, None, "a", &[10, 0xd800])
            .unwrap();
        let text = tree.create_text("").unwrap();
        tree.set_data_utf16(text, vec![0xdc00, 38, 160]).unwrap();
        tree.append(root, text).unwrap();
        match serialize_xml(&tree, root) {
            Ok(SerializedHtml::Utf16(units)) if limit == expected.len() => {
                assert_eq!(units, expected)
            }
            Err(DomError::ResourceLimit(_)) if limit < expected.len() => (),
            _ => panic!("incorrect XML serialization or limit"),
        }
    }
}

#[test]
fn xhtml_template_contents_keep_an_xml_owner_after_import() {
    let mut tree = DocumentTree::new("https://parent.test/", None).unwrap();
    let doc = tree.parse_xml_document(
        "<template xmlns='http://www.w3.org/1999/xhtml'><template><Mixed/></template></template>",
        "https://parent.test/doc.xhtml",
    ).unwrap();
    let outer = tree.get(doc).unwrap().children[0];
    let content = tree.template_content(outer).unwrap().unwrap();
    let owner = tree.node_document(content);
    let inner = tree.get(content).unwrap().children[0];
    let nested = tree.template_content(inner).unwrap().unwrap();
    let child = tree.get(nested).unwrap().children[0];
    assert!(tree.get(outer).unwrap().children.is_empty());
    assert_ne!(doc, owner);
    assert!(!tree.get(owner).unwrap().in_html_document);
    assert_eq!(tree.node_document(owner), owner);
    assert_eq!(tree.node_document(child), owner);
    assert_eq!(tree.node_document(nested), owner);
    assert_eq!(tree.get(child).unwrap().node_name(), "Mixed");
}

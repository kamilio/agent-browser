mod serialize;
pub use serialize::{serialize_xml, serialize_xml_fragment};

use crate::{DocumentLimits, DocumentTree, DomError, NodeId};
use ::xml::{
    Encoding, ParserConfig,
    namespace::Namespace,
    reader::{ErrorKind, XmlEvent},
};

impl DocumentTree {
    /// Parse already-decoded markup in isolation. Only a complete document consumes
    /// nodes in the caller's tree; the reader never resolves an external resource.
    pub fn parse_xml_document(&mut self, markup: &str, url: &str) -> Result<NodeId, DomError> {
        let parsed = parse_xml_document(markup, url, Some(self.limits()))?;
        self.import_parsed_document(parsed, false)
    }

    pub fn parse_well_formed_xml_document(
        &mut self,
        markup: &str,
        url: &str,
    ) -> Result<NodeId, DomError> {
        let parsed = parse(markup, url, self.limits())?;
        self.import_parsed_document(parsed, false)
    }
}

/// Parse an active XML document, retaining XML naming and CDATA nodes.
/// Malformed markup produces an XML parser-error document, never an HTML tree.
pub fn parse_xml_document(
    markup: &str,
    url: &str,
    limits: Option<DocumentLimits>,
) -> Result<DocumentTree, DomError> {
    match parse(markup, url, limits.unwrap_or_default()) {
        Err(
            DomError::SyntaxError(message)
            | DomError::HierarchyRequest(message)
            | DomError::InvalidInput(message)
            | DomError::Namespace(message),
        ) => {
            let mut tree = DocumentTree::new_xml(url, limits)?;
            let el = tree.create_xml_element(
                Some("http://www.mozilla.org/newlayout/xml/parsererror.xml"),
                "parsererror",
            )?;
            let text = tree.create_text(&message)?;
            tree.append(el, text)?;
            tree.append(tree.root(), el)?;
            Ok(tree)
        }
        result => result,
    }
}

fn parse(markup: &str, url: &str, limits: DocumentLimits) -> Result<DocumentTree, DomError> {
    let mut tree = DocumentTree::new_xml(url, Some(limits))?;
    if crate::utf16_code_units(markup) > limits.max_text_code_units {
        return Err(DomError::ResourceLimit(
            "XML source text limit exceeded".into(),
        ));
    }
    let mut reader = ParserConfig::new()
        .allow_multiple_root_elements(false)
        .ignore_comments(false)
        .override_encoding(Some(Encoding::Utf8))
        .ignore_invalid_encoding_declarations(true)
        .max_data_length(limits.max_text_code_units.saturating_mul(3))
        // The reader copies each bound URI into every prefixed attribute on a tag.
        .max_attributes(1024)
        .max_attribute_length(limits.max_text_code_units.saturating_mul(3).min(64 * 1024))
        .create_reader(markup.as_bytes());
    let mut stack = vec![(tree.root(), Namespace::empty(), 0usize)];
    let mut scope_bytes = 0usize;
    loop {
        let event = reader.next().map_err(|e| match e.kind() {
            ErrorKind::Syntax(msg) if matches!(msg.as_ref(), "Entity too big" | "This document is larger/more complex than allowed by the parser's configuration") => DomError::ResourceLimit(e.to_string()),
            _ => DomError::SyntaxError(e.to_string()),
        })?;
        let (parent, inherited, _) = stack.last().unwrap();
        let node = match event {
            XmlEvent::StartDocument { .. } => continue,
            XmlEvent::EndDocument => break,
            XmlEvent::EndElement { .. } => {
                scope_bytes -= stack.pop().unwrap().2;
                continue;
            }
            XmlEvent::StartElement {
                name,
                attributes,
                namespace,
            } => {
                let size: usize = namespace.0.iter().map(|(k, v)| k.len() + v.len()).sum();
                scope_bytes += size;
                if scope_bytes > limits.max_text_code_units.saturating_mul(3).max(256) {
                    return Err(DomError::ResourceLimit(
                        "XML namespace scope limit exceeded".into(),
                    ));
                }
                let qualified = name.prefix.as_ref().map(|_| name.borrow().to_repr());
                tree.charge_parser_name(
                    &name.local_name,
                    name.namespace.as_deref(),
                    qualified.as_deref(),
                )?;
                let el = tree.create_element_from_parts(
                    name.namespace.as_deref(),
                    qualified.as_deref(),
                    name.local_name,
                )?;
                for (prefix, uri) in &namespace.0 {
                    if prefix == "xml"
                        || prefix == "xmlns"
                        || inherited.get(prefix).unwrap_or("") == uri
                    {
                        continue;
                    }
                    let attr = if prefix.is_empty() {
                        "xmlns".into()
                    } else {
                        format!("xmlns:{prefix}")
                    };
                    tree.set_attribute_ns(el, Some(crate::XMLNS_NAMESPACE), &attr, uri)?;
                }
                for attr in attributes {
                    let name = &attr.name;
                    tree.set_attribute_ns(
                        el,
                        name.namespace.as_deref(),
                        &name.borrow().to_repr(),
                        &attr.value,
                    )?;
                }
                tree.append(*parent, el)?;
                stack.push((tree.template_content(el)?.unwrap_or(el), namespace, size));
                continue;
            }
            XmlEvent::Doctype { .. } => {
                let ids = reader
                    .doctype_ids()
                    .ok_or_else(|| DomError::SyntaxError("Invalid XML doctype".into()))?;
                tree.create_doctype(
                    ids.name(),
                    ids.public_id().unwrap_or(""),
                    ids.system_id().unwrap_or(""),
                )?
            }
            XmlEvent::Characters(data) | XmlEvent::Whitespace(data) => tree.create_text(&data)?,
            XmlEvent::CData(data) => tree.create_cdata(&data)?,
            XmlEvent::Comment(data) => tree.create_comment(&data)?,
            XmlEvent::ProcessingInstruction { name, data } => {
                tree.create_processing_instruction(&name, data.as_deref().unwrap_or(""))?
            }
        };
        tree.append(*parent, node)?;
    }
    Ok(tree)
}

use crate::{
    DocumentTree, DomError, HTML_NAMESPACE, NodeId, NodeKind, XML_NAMESPACE, XMLNS_NAMESPACE,
    html::{MarkupOutput, SerializedHtml, is_void_tag},
};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};

fn escape(code: u16, attr: bool) -> Option<&'static str> {
    Some(match code {
        38 => "&amp;",
        60 => "&lt;",
        62 => "&gt;",
        34 if attr => "&quot;",
        9 if attr => "&#9;",
        10 if attr => "&#xA;",
        13 if attr => "&#xD;",
        _ => return None,
    })
}

// Scan ASCII delimiters in place. DOM strings containing unpaired surrogates
// have a separate UTF-16 representation which must survive serialization.
fn value(
    out: &mut MarkupOutput,
    text: &str,
    wide: Option<&[u16]>,
    attr: bool,
) -> Result<(), DomError> {
    let mut start = 0;
    if let Some(units) = wide {
        for (i, &unit) in units.iter().enumerate() {
            if let Some(entity) = escape(unit, attr) {
                out.raw_units(&units[start..i])?;
                out.append(entity)?;
                start = i + 1;
            }
        }
        out.raw_units(&units[start..])
    } else {
        for (i, byte) in text.bytes().enumerate() {
            if let Some(entity) = escape(byte.into(), attr) {
                out.append(&text[start..i])?;
                out.append(entity)?;
                start = i + 1;
            }
        }
        out.append(&text[start..])
    }
}

fn declaration(out: &mut MarkupOutput, prefix: Option<&str>, ns: &str) -> Result<(), DomError> {
    out.append(" xmlns")?;
    if let Some(prefix) = prefix {
        out.append(":")?;
        out.append(prefix)?;
    }
    out.append("=\"")?;
    value(out, ns, None, true)?;
    out.append("\"")
}

#[derive(Default)]
struct Prefixes<'a> {
    by_namespace: HashMap<&'a str, Vec<Cow<'a, str>>>,
    by_prefix: HashMap<Cow<'a, str>, Vec<&'a str>>,
    // Undo only this element's additions when leaving its subtree.
    scope: Vec<&'a str>,
    generated: usize,
}

impl<'a> Prefixes<'a> {
    fn push(&mut self, ns: &'a str, prefix: Cow<'a, str>) {
        self.by_prefix.entry(prefix.clone()).or_default().push(ns);
        self.by_namespace.entry(ns).or_default().push(prefix);
        self.scope.push(ns);
    }
    fn truncate(&mut self, len: usize) {
        if self.scope.len() == len {
            return;
        }
        for ns in self.scope.drain(len..) {
            let prefixes = self.by_namespace.get_mut(ns).unwrap();
            let prefix = prefixes.pop().unwrap();
            let bindings = self.by_prefix.get_mut(&prefix).unwrap();
            bindings.pop();
            if bindings.is_empty() {
                self.by_prefix.remove(&prefix);
            }
            if prefixes.is_empty() {
                self.by_namespace.remove(ns);
            }
        }
    }
    fn preferred<'p>(&'p self, ns: &str, prefix: Option<&'p str>) -> Option<&'p str> {
        if ns == XML_NAMESPACE {
            return Some("xml");
        }
        if let Some(p) = prefix
            && self
                .by_prefix
                .get(p)
                .is_some_and(|bindings| bindings.contains(&ns))
        {
            return Some(p);
        }
        self.by_namespace.get(ns)?.last().map(AsRef::as_ref)
    }
    fn generate(&mut self) -> Cow<'a, str> {
        self.generated += 1;
        format!("ns{}", self.generated).into()
    }
}

/// XMLSerializer.serializeToString uses XML serialization without the
/// require-well-formed flag, including when serializing HTML documents.
pub fn serialize_xml(tree: &DocumentTree, root: NodeId) -> Result<SerializedHtml, DomError> {
    serialize_nodes::<false>(tree, std::slice::from_ref(&root))
}

pub fn serialize_xml_fragment(
    tree: &DocumentTree,
    root: NodeId,
    include_self: bool,
) -> Result<SerializedHtml, DomError> {
    serialize_xml_contents(tree, root, include_self, false)
}

pub fn serialize_xml_contents(
    tree: &DocumentTree,
    root: NodeId,
    include_self: bool,
    shadow: bool,
) -> Result<SerializedHtml, DomError> {
    if include_self {
        return serialize_nodes::<true>(tree, std::slice::from_ref(&root));
    }
    let node = tree.get(root)?;
    let children = match node.template_content {
        Some(fragment) => &tree.get(fragment)?.children,
        None => &node.children,
    };
    if tree.shadow_options(root).is_some() {
        let scoped: Vec<_> = children
            .iter()
            .copied()
            .filter(|id| tree.is_shadow_child(*id) == shadow)
            .collect();
        return serialize_nodes::<true>(tree, &scoped);
    }
    serialize_nodes::<true>(tree, children)
}

fn serialize_nodes<const WELL_FORMED: bool>(
    tree: &DocumentTree,
    roots: &[NodeId],
) -> Result<SerializedHtml, DomError> {
    enum Task<'a> {
        Node(NodeId, Option<&'a str>),
        End(Cow<'a, str>, usize),
    }
    let mut out = MarkupOutput::new(tree.limits().max_text_code_units);
    let mut prefixes = Prefixes::default();
    let mut pending = Vec::new();
    let mut roots = roots.iter();
    while let Some(task) = pending.pop().or_else(|| {
        prefixes.generated = 0;
        roots.next().map(|id| Task::Node(*id, None))
    }) {
        let (id, inherited) = match task {
            Task::Node(id, inherited) => (id, inherited),
            Task::End(name, scope) => {
                out.wrapped("</", &name, ">")?;
                prefixes.truncate(scope);
                continue;
            }
        };
        let node = tree.get(id)?;
        if WELL_FORMED {
            check_well_formed(tree, node)?;
        }
        match node.kind {
            NodeKind::Document | NodeKind::Fragment => {
                pending.extend(
                    node.children
                        .iter()
                        .rev()
                        .map(|id| Task::Node(*id, inherited)),
                );
            }
            NodeKind::Text => value(&mut out, &node.data, tree.unpaired_data(id), false)?,
            NodeKind::Comment | NodeKind::CData | NodeKind::ProcessingInstruction => {
                let (open, close) = match node.kind {
                    NodeKind::Comment => ("<!--", "-->"),
                    NodeKind::CData => ("<![CDATA[", "]]>"),
                    _ => ("<?", "?>"),
                };
                out.append(open)?;
                if node.kind == NodeKind::ProcessingInstruction {
                    out.append(&node.tag_name)?;
                    out.append(" ")?;
                }
                if let Some(units) = tree.unpaired_data(id) {
                    out.raw_units(units)?;
                } else {
                    out.append(&node.data)?;
                }
                out.append(close)?;
            }
            NodeKind::Doctype => {
                let dt = node.doctype.as_ref().unwrap();
                out.append("<!DOCTYPE ")?;
                out.append(&dt.name)?;
                if !dt.public_id.is_empty() {
                    out.append(" PUBLIC")?;
                } else if !dt.system_id.is_empty() {
                    out.append(" SYSTEM")?;
                }
                for id in [&dt.public_id, &dt.system_id]
                    .into_iter()
                    .filter(|v| !v.is_empty())
                {
                    let q = if id.contains('"') { "'" } else { "\"" };
                    out.append(" ")?;
                    out.append(q)?;
                    out.append(id)?;
                    out.append(q)?;
                }
                out.append(">")?;
            }
            NodeKind::Element => {
                let scope = prefixes.scope.len();
                let ns = node.namespace_uri.as_deref();
                let (name, child_ns) = write_start(&mut out, tree, node, inherited, &mut prefixes)?;
                let children = if let Some(fragment) = node.template_content {
                    &tree.get(fragment)?.children
                } else {
                    &node.children
                };
                let has_shadow = tree.shadow_options(id).is_some();
                let children = children
                    .iter()
                    .copied()
                    .filter(|id| !has_shadow || !tree.is_shadow_child(*id));
                if children.clone().next().is_none()
                    && (ns != Some(HTML_NAMESPACE)
                        || is_void_tag(&node.tag_name)
                        || node.tag_name == "menuitem")
                {
                    out.append(if ns == Some(HTML_NAMESPACE) {
                        " />"
                    } else {
                        "/>"
                    })?;
                    prefixes.truncate(scope);
                } else {
                    out.append(">")?;
                    pending.push(Task::End(name, scope));
                    pending.extend(children.rev().map(|id| Task::Node(id, child_ns)));
                }
            }
        }
    }
    Ok(out.finish())
}

fn check_well_formed(tree: &DocumentTree, node: &crate::DocumentNode) -> Result<(), DomError> {
    use ::xml::common::{is_name_char, is_name_start_char, is_xml10_char};

    let ncname = |s: &str| {
        let mut chars = s.chars();
        chars
            .next()
            .is_some_and(|c| c != ':' && is_name_start_char(c))
            && chars.all(|c| c != ':' && is_name_char(c))
    };
    let valid_namespace = |uri: &str| uri.chars().all(is_xml10_char);
    let invalid = match node.kind {
        NodeKind::Element => {
            !ncname(&node.tag_name)
                || !node.namespace_uri.as_deref().is_none_or(valid_namespace)
                || node.prefix().is_some_and(|p| p == "xmlns" || !ncname(p))
                || node.attributes.iter().enumerate().any(|(i, (_, value))| {
                    let ns = node.attribute_namespace(i);
                    let local = node.attribute_local_name(i);
                    !ncname(local)
                        || !ns.is_none_or(valid_namespace)
                        || (local == "xmlns" && ns.is_none())
                        || (ns == Some(XMLNS_NAMESPACE)
                            && (value == XMLNS_NAMESPACE || (local != "xmlns" && value.is_empty())))
                        || tree.attribute_unpaired_units(node.id, i).is_some()
                        || !value.chars().all(is_xml10_char)
                })
        }
        NodeKind::Comment | NodeKind::ProcessingInstruction | NodeKind::Text | NodeKind::CData => {
            tree.unpaired_data(node.id).is_some()
                || !node.data.chars().all(is_xml10_char)
                || match node.kind {
                    NodeKind::Comment => node.data.contains("--") || node.data.ends_with('-'),
                    NodeKind::ProcessingInstruction => {
                        !ncname(&node.tag_name)
                            || node.tag_name.eq_ignore_ascii_case("xml")
                            || node.data.contains("?>")
                    }
                    NodeKind::CData => node.data.contains("]]>"),
                    _ => false,
                }
        }
        _ => false,
    };
    if invalid {
        Err(DomError::InvalidState(
            "Cannot serialize node as well-formed XML".into(),
        ))
    } else {
        Ok(())
    }
}

fn write_start<'a>(
    out: &mut MarkupOutput,
    tree: &'a DocumentTree,
    node: &'a crate::DocumentNode,
    inherited: Option<&'a str>,
    prefixes: &mut Prefixes<'a>,
) -> Result<(Cow<'a, str>, Option<&'a str>), DomError> {
    let ns = node.namespace_uri.as_deref();
    if ns == inherited && node.attributes.is_empty() {
        out.wrapped("<", &node.tag_name, "")?;
        return Ok((Cow::Borrowed(&node.tag_name), ns));
    }
    let id = node.id;
    let mut local = BTreeSet::<Cow<str>>::new();
    let mut default_attr = None;
    for (i, (name, uri)) in node.attributes.iter().enumerate() {
        if node.attribute_namespace(i) != Some(XMLNS_NAMESPACE) {
            continue;
        }
        if name == "xmlns" {
            default_attr = Some(uri.as_str());
        } else if uri != XML_NAMESPACE {
            let prefix = node.attribute_local_name(i);
            if prefixes.preferred(uri, Some(prefix)) != Some(prefix) {
                local.insert(Cow::Borrowed(prefix));
                prefixes.push(uri, prefix.into());
            }
        }
    }
    let mut child_ns = inherited;
    let mut skip_default = false;
    let mut name: Cow<str> = (&node.tag_name).into();
    if ns == inherited {
        skip_default = true;
        out.wrapped("<", &name, "")?;
    } else if let Some(prefix) = ns.and_then(|ns| prefixes.preferred(ns, node.prefix())) {
        name = format!("{prefix}:{name}").into();
        out.wrapped("<", &name, "")?;
        if let Some(uri) = default_attr.filter(|u| *u != XML_NAMESPACE) {
            child_ns = (!uri.is_empty()).then_some(uri);
        }
    } else if let Some(prefix) = node.prefix() {
        let prefix = if local.contains(prefix) {
            prefixes.generate()
        } else {
            prefix.into()
        };
        name = format!("{prefix}:{name}").into();
        out.wrapped("<", &name, "")?;
        declaration(out, Some(&prefix), ns.unwrap_or(""))?;
        local.insert(prefix.clone());
        prefixes.push(ns.unwrap_or(""), prefix);
        if let Some(uri) = default_attr.filter(|u| *u != XML_NAMESPACE) {
            child_ns = (!uri.is_empty()).then_some(uri);
        }
    } else {
        child_ns = ns;
        out.wrapped("<", &name, "")?;
        if default_attr != Some(ns.unwrap_or("")) {
            skip_default = true;
            declaration(out, None, ns.unwrap_or(""))?;
        }
    }
    for (i, (attr, text)) in node.attributes.iter().enumerate() {
        let attr_ns = node.attribute_namespace(i);
        let attr_local = node.attribute_local_name(i);
        let prefix = attr.split_once(':').map(|(p, _)| p);
        if attr_ns == Some(XMLNS_NAMESPACE) {
            if text == XML_NAMESPACE
                || (prefix.is_none() && skip_default)
                || (prefix.is_some() && !local.contains(attr_local))
            {
                continue;
            }
            out.wrapped(" ", attr, "=\"")?;
        } else if let Some(uri) = attr_ns {
            if prefixes.preferred(uri, prefix).is_none() {
                let new_prefix =
                    if let Some(p) = prefix.filter(|p| !prefixes.by_prefix.contains_key(*p)) {
                        Cow::Borrowed(p)
                    } else {
                        prefixes.generate()
                    };
                declaration(out, Some(&new_prefix), uri)?;
                local.insert(new_prefix.clone());
                prefixes.push(uri, new_prefix);
            }
            out.append(" ")?;
            out.append(prefixes.preferred(uri, prefix).unwrap())?;
            out.append(":")?;
            out.wrapped("", attr_local, "=\"")?;
        } else {
            if attr == "xmlns" && skip_default {
                continue;
            }
            out.wrapped(" ", attr, "=\"")?;
        }
        value(out, text, tree.attribute_unpaired_units(id, i), true)?;
        out.append("\"")?;
    }
    Ok((name, child_ns))
}

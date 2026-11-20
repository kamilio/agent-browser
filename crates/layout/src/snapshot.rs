use std::collections::BTreeMap;

use agent_browser_dom::{DocumentQueries, DocumentTree, NodeId, NodeKind};

use crate::box_model::{LayoutTree, Rect};
use crate::style::{Display, TextTransform, apply_text_transform};

#[derive(Clone, Debug, PartialEq)]
pub struct AccessibilityNode {
    pub node_id: NodeId,
    pub ref_id: Option<String>,
    pub role: String,
    pub name: String,
    pub value: Option<String>,
    pub disabled: bool,
    pub checked: Option<bool>,
    pub selected: Option<bool>,
    pub focused: bool,
    pub expanded: Option<bool>,
    pub level: Option<u8>,
    pub rect: Rect,
    pub children: Vec<AccessibilityNode>,
}

#[derive(Clone, Debug)]
pub struct PageSnapshot {
    pub url: String,
    pub title: String,
    pub nodes: Vec<AccessibilityNode>,
    pub ref_map: BTreeMap<String, NodeId>,
}

#[derive(Clone, Debug)]
pub struct SnapshotSearchOptions {
    pub case_sensitive: bool,
    pub max_results: usize,
    pub context: usize,
    pub max_bytes: usize,
}

impl Default for SnapshotSearchOptions {
    fn default() -> Self {
        Self {
            case_sensitive: false,
            max_results: 100,
            context: 3,
            max_bytes: 32_768,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotSearchContextLine {
    pub line: usize,
    pub ref_id: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotSearchMatch {
    pub ref_id: String,
    pub line: usize,
    pub path: Vec<String>,
    pub context: Vec<SnapshotSearchContextLine>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotSearchResult {
    pub matched: usize,
    pub scanned_entries: usize,
    pub matches: Vec<SnapshotSearchMatch>,
    pub truncated: bool,
}

impl PageSnapshot {
    pub fn build(tree: &DocumentTree, layout: &LayoutTree) -> Self {
        let mut ref_counter = 0usize;
        let mut ref_map = BTreeMap::new();
        let mut nodes = Vec::new();

        let root = tree.root();
        build_ax_children(
            tree,
            layout,
            root,
            &mut ref_counter,
            &mut ref_map,
            &mut nodes,
        );

        Self {
            url: tree.url().unwrap_or("").to_owned(),
            title: tree.title().unwrap_or_default(),
            nodes,
            ref_map,
        }
    }

    pub fn resolve_ref(&self, ref_or_selector: &str) -> Option<NodeId> {
        let trimmed = ref_or_selector.trim();
        if let Some(id) = self.ref_map.get(trimmed) {
            return Some(*id);
        }
        let normalized = if trimmed.starts_with('@') {
            trimmed.to_owned()
        } else if trimmed.starts_with('e') && trimmed[1..].chars().all(|c| c.is_ascii_digit()) {
            format!("@{trimmed}")
        } else {
            return None;
        };
        self.ref_map.get(&normalized).copied()
    }

    pub fn format_tree(&self) -> String {
        let mut lines = Vec::new();
        for node in &self.nodes {
            format_ax_node(node, 0, &mut lines);
        }
        lines.join("\n")
    }

    pub fn to_aria_yaml(&self) -> String {
        let mut lines = Vec::new();
        for node in &self.nodes {
            format_aria_yaml_node(node, 0, &mut lines);
        }
        lines.join("\n")
    }

    pub fn format_node_aria_yaml(&self, target_node_id: NodeId) -> Option<String> {
        fn find_ax(nodes: &[AccessibilityNode], target: NodeId) -> Option<&AccessibilityNode> {
            for n in nodes {
                if n.node_id == target {
                    return Some(n);
                }
                if let Some(found) = find_ax(&n.children, target) {
                    return Some(found);
                }
            }
            None
        }
        let node = find_ax(&self.nodes, target_node_id)?;
        let mut lines = Vec::new();
        format_aria_yaml_node(node, 0, &mut lines);
        Some(lines.join("\n"))
    }

    pub fn to_json(&self) -> String {
        let nodes_json = self
            .nodes
            .iter()
            .map(ax_node_to_json)
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"url\":{},\"title\":{},\"refCount\":{},\"nodes\":[{}]}}",
            json_escape_str(&self.url),
            json_escape_str(&self.title),
            self.ref_map.len(),
            nodes_json
        )
    }
}

fn format_ax_node(node: &AccessibilityNode, depth: usize, out: &mut Vec<String>) {
    let indent = "  ".repeat(depth);
    let mut line = format!("{indent}- {}", node.role);
    if !node.name.is_empty() {
        let escaped = node.name.replace('"', "\\\"");
        line.push_str(&format!(" \"{escaped}\""));
    }
    if let Some(ref_id) = &node.ref_id {
        line.push_str(&format!(" [{ref_id}]"));
    }
    if let Some(val) = &node.value {
        if !val.is_empty() && val != &node.name {
            let escaped = val.replace('"', "\\\"");
            line.push_str(&format!(" value=\"{escaped}\""));
        }
    }
    if node.disabled {
        line.push_str(" [disabled]");
    }
    if let Some(checked) = node.checked {
        if checked {
            line.push_str(" [checked]");
        }
    }
    if node.focused {
        line.push_str(" [focused]");
    }
    if let Some(level) = node.level {
        line.push_str(&format!(" [level={level}]"));
    }
    if let Some(expanded) = node.expanded {
        line.push_str(if expanded {
            " [expanded]"
        } else {
            " [collapsed]"
        });
    }
    out.push(line);
    for child in &node.children {
        format_ax_node(child, depth + 1, out);
    }
}

fn format_aria_yaml_node(node: &AccessibilityNode, depth: usize, out: &mut Vec<String>) {
    let indent = "  ".repeat(depth);
    let mut line = format!("{indent}- {}", node.role);
    if !node.name.is_empty() {
        let escaped = node.name.replace('"', "\\\"");
        line.push_str(&format!(" \"{escaped}\""));
    }
    let mut attrs = Vec::new();
    if let Some(level) = node.level {
        attrs.push(format!("level={level}"));
    }
    if let Some(ref_id) = &node.ref_id {
        attrs.push(format!("ref={ref_id}"));
    }
    if node.disabled {
        attrs.push("disabled".to_owned());
    }
    if let Some(checked) = node.checked {
        attrs.push(format!("checked={checked}"));
    }
    if let Some(expanded) = node.expanded {
        attrs.push(format!("expanded={expanded}"));
    }
    if node.focused {
        attrs.push("focused".to_owned());
    }
    if !attrs.is_empty() {
        line.push_str(&format!(" [{}]", attrs.join(", ")));
    }
    if !node.children.is_empty() {
        line.push(':');
    }
    out.push(line);
    for child in &node.children {
        format_aria_yaml_node(child, depth + 1, out);
    }
}

fn json_escape_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn ax_node_to_json(node: &AccessibilityNode) -> String {
    let children_json = node
        .children
        .iter()
        .map(ax_node_to_json)
        .collect::<Vec<_>>()
        .join(",");
    let ref_str = node
        .ref_id
        .as_deref()
        .map_or("null".to_owned(), json_escape_str);
    let val_str = node
        .value
        .as_deref()
        .map_or("null".to_owned(), json_escape_str);
    let checked_str = node.checked.map_or("null".to_owned(), |b| b.to_string());
    let expanded_str = node.expanded.map_or("null".to_owned(), |b| b.to_string());
    let level_str = node.level.map_or("null".to_owned(), |l| l.to_string());
    format!(
        "{{\"role\":{},\"name\":{},\"ref\":{},\"value\":{},\"disabled\":{},\"checked\":{},\"focused\":{},\"expanded\":{},\"level\":{},\"children\":[{}]}}",
        json_escape_str(&node.role),
        json_escape_str(&node.name),
        ref_str,
        val_str,
        node.disabled,
        checked_str,
        node.focused,
        expanded_str,
        level_str,
        children_json
    )
}

fn build_ax_children(
    tree: &DocumentTree,
    layout: &LayoutTree,
    parent_id: NodeId,
    ref_counter: &mut usize,
    ref_map: &mut BTreeMap<String, NodeId>,
    out: &mut Vec<AccessibilityNode>,
) {
    let Ok(parent) = tree.get(parent_id) else {
        return;
    };
    let children = parent.children.clone();
    for child_id in children {
        if let Some(ax_node) = build_ax_node(tree, layout, child_id, ref_counter, ref_map) {
            out.push(ax_node);
        } else {
            // If transparent container, hoist visible children if container itself is not display:none
            if !is_subtree_hidden(tree, layout, child_id) {
                build_ax_children(tree, layout, child_id, ref_counter, ref_map, out);
            }
        }
    }
}

fn is_subtree_hidden(tree: &DocumentTree, layout: &LayoutTree, node_id: NodeId) -> bool {
    let Ok(node) = tree.get(node_id) else {
        return true;
    };
    if node.get_attribute("hidden").is_some()
        || node.get_attribute("fs-cc").is_some()
        || node
            .get_attribute("aria-hidden")
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
    {
        return true;
    }
    if let Some(cls) = node.get_attribute("class") {
        let has_open = cls.split_whitespace().any(|t| {
            matches!(
                t,
                "navbar-sidebar--show" | "open" | "is-open" | "show" | "active" | "visible"
            ) || t.ends_with(":block")
                || t.ends_with(":flex")
                || t.ends_with(":grid")
                || t.ends_with(":inline")
                || t.ends_with(":inline-block")
                || t.ends_with(":inline-flex")
                || t.ends_with(":table")
                || t.ends_with(":visible")
                || t.ends_with(":opacity-100")
                || ((t.starts_with("d-sm-")
                    || t.starts_with("d-md-")
                    || t.starts_with("d-lg-")
                    || t.starts_with("d-xl-"))
                    && !t.ends_with("-none"))
        });
        if !has_open
            && cls.split_whitespace().any(|t| {
                matches!(
                    t,
                    "hidden"
                        | "d-none"
                        | "u-hidden"
                        | "is-hidden"
                        | "invisible"
                        | "rich-snippet-hidden"
                        | "modal"
                        | "navbar-sidebar"
                        | "navbar-sidebar__backdrop"
                        | "offcanvas"
                        | "off-canvas"
                        | "mobile-menu-drawer"
                        | "w-form-done"
                        | "w-form-fail"
                        | "fs-cc-prefs"
                        | "fs-cc-banner"
                        | "fs-cc-manager"
                        | "cookie-banner"
                        | "cookie-modal"
                )
            })
        {
            return true;
        }
    }
    if let Some(parent_id) = node.parent
        && let Ok(parent_node) = tree.get(parent_id)
    {
        let is_rustdoc_decl_toggle = parent_node
            .get_attribute("class")
            .is_some_and(|c| c.split_whitespace().any(|t| t == "type-contents-toggle"));
        let is_summary =
            node.kind == NodeKind::Element && node.tag_name.eq_ignore_ascii_case("summary");
        if parent_node.kind == NodeKind::Element
            && parent_node.tag_name.eq_ignore_ascii_case("details")
            && parent_node.get_attribute("open").is_none()
            && !is_rustdoc_decl_toggle
            && !is_summary
        {
            return true;
        }
    }
    if let Some(style) = layout.style_of(node_id) {
        if style.display == Display::None || !style.is_visible() {
            return true;
        }
    }
    false
}

fn build_ax_node(
    tree: &DocumentTree,
    layout: &LayoutTree,
    node_id: NodeId,
    ref_counter: &mut usize,
    ref_map: &mut BTreeMap<String, NodeId>,
) -> Option<AccessibilityNode> {
    if is_subtree_hidden(tree, layout, node_id) {
        return None;
    }
    let node = tree.get(node_id).ok()?;
    if node.kind != NodeKind::Element {
        return None;
    }
    let tag = node.tag_name.to_ascii_lowercase();

    if matches!(
        tag.as_str(),
        "html" | "head" | "body" | "script" | "style" | "meta" | "link" | "template" | "noscript"
    ) {
        return None;
    }

    let role = infer_role(tree, node_id, &tag)?;
    let interactive = is_interactive(tree, node_id, &tag, &role);
    let ref_id = if interactive {
        *ref_counter += 1;
        let r = format!("@e{}", *ref_counter);
        ref_map.insert(r.clone(), node_id);
        Some(r)
    } else {
        None
    };

    let name = compute_accessible_name(tree, layout, node_id, &tag);
    let value = if matches!(role.as_str(), "textbox" | "searchbox" | "combobox") {
        let is_password = tree
            .get(node_id)
            .ok()
            .and_then(|n| n.get_attribute("type"))
            .is_some_and(|t| t.eq_ignore_ascii_case("password"));
        tree.control_value(node_id).ok().map(|v| {
            if is_password {
                "*".repeat(v.chars().count())
            } else {
                v
            }
        })
    } else {
        None
    };
    let disabled =
        tree.is_disabled(node_id) || agent_browser_dom::inherited_aria_disabled(tree, node_id);
    let checked = if matches!(role.as_str(), "checkbox" | "radio" | "switch") {
        Some(tree.control_checked(node_id).unwrap_or(false))
    } else {
        None
    };
    let selected = if tag == "option" {
        Some(tree.control_selected(node_id).unwrap_or(false))
    } else {
        None
    };
    let focused = tree.active_element().ok().flatten() == Some(node_id);
    let expanded = if let Some(exp) = node.get_attribute("aria-expanded") {
        match exp.trim().to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    } else if tag == "details" {
        Some(node.get_attribute("open").is_some())
    } else {
        None
    };
    let level = if matches!(tag.as_str(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
        tag[1..].parse::<u8>().ok()
    } else {
        node.get_attribute("aria-level")
            .and_then(|v| v.trim().parse::<u8>().ok())
    };
    let rect = layout.rect_of(node_id);

    let mut children = Vec::new();
    // Leaf controls like button/input/a/option/heading already summarize their text in `name`
    if !matches!(
        role.as_str(),
        "button" | "textbox" | "checkbox" | "radio" | "combobox" | "link" | "heading" | "option"
    ) {
        build_ax_children(tree, layout, node_id, ref_counter, ref_map, &mut children);
    }

    if !interactive && name.is_empty() && children.is_empty() {
        return None;
    }

    Some(AccessibilityNode {
        node_id,
        ref_id,
        role,
        name,
        value,
        disabled,
        checked,
        selected,
        focused,
        expanded,
        level,
        rect,
        children,
    })
}

fn infer_role(tree: &DocumentTree, node_id: NodeId, tag: &str) -> Option<String> {
    let node = tree.get(node_id).ok()?;
    if let Some(explicit) = node.get_attribute("role") {
        let r = explicit.trim().to_ascii_lowercase();
        if !r.is_empty() {
            if r == "presentation" || r == "none" {
                return None;
            }
            return Some(r);
        }
    }
    match tag {
        "button" => Some("button".to_owned()),
        "a" if node.get_attribute("href").is_some() => Some("link".to_owned()),
        "input" => {
            let input_type = node
                .get_attribute("type")
                .unwrap_or("text")
                .to_ascii_lowercase();
            match input_type.as_str() {
                "hidden" => None,
                "button" | "submit" | "reset" | "image" => Some("button".to_owned()),
                "checkbox" => Some("checkbox".to_owned()),
                "radio" => Some("radio".to_owned()),
                "search" => Some("searchbox".to_owned()),
                _ => Some("textbox".to_owned()),
            }
        }
        "textarea" => Some("textbox".to_owned()),
        "select" => Some("combobox".to_owned()),
        "option" => Some("option".to_owned()),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Some("heading".to_owned()),
        "nav" => Some("navigation".to_owned()),
        "main" => Some("main".to_owned()),
        "header" => Some("banner".to_owned()),
        "footer" => Some("contentinfo".to_owned()),
        "form" => Some("form".to_owned()),
        "ul" | "ol" => Some("list".to_owned()),
        "li" => Some("listitem".to_owned()),
        "table" => Some("table".to_owned()),
        "tr" => Some("row".to_owned()),
        "td" => Some("cell".to_owned()),
        "th" => Some("columnheader".to_owned()),
        "img" => Some("img".to_owned()),
        "dialog" => Some("dialog".to_owned()),
        "p" => Some("paragraph".to_owned()),
        _ => {
            if node.get_attribute("onclick").is_some() || node.get_attribute("tabindex").is_some() {
                Some("generic".to_owned())
            } else {
                None
            }
        }
    }
}

fn is_interactive(tree: &DocumentTree, node_id: NodeId, tag: &str, role: &str) -> bool {
    if tag == "a"
        && let Ok(n) = tree.get(node_id)
    {
        if n.get_attribute("class").is_some_and(|cls| {
            cls.split_whitespace().any(|c| {
                matches!(
                    c,
                    "headerlink" | "header-anchor" | "hash-link" | "anchor-link" | "pilcrow"
                )
            })
        }) {
            return false;
        }
        if let Ok(raw_txt) = tree.text_content(node_id) {
            let clean = raw_txt.replace(
                ['\u{200B}', '\u{200C}', '\u{200D}', '\u{2060}', '\u{FEFF}'],
                "",
            );
            let t = clean.trim();
            if matches!(t, "¶" | "🔗" | "§" | "#" | "Jump to heading" | "Permalink")
                || (t.is_empty()
                    && n.get_attribute("aria-label").is_none()
                    && n.get_attribute("title").is_none()
                    && n.children.iter().all(|&cid| {
                        tree.get(cid)
                            .ok()
                            .is_none_or(|cn| cn.tag_name != "img" && cn.tag_name != "svg")
                    }))
            {
                return false;
            }
        }
    }
    if matches!(
        tag,
        "button" | "input" | "select" | "textarea" | "option" | "summary"
    ) {
        return true;
    }
    if tag == "a"
        && tree
            .get(node_id)
            .ok()
            .is_some_and(|n| n.get_attribute("href").is_some())
    {
        return true;
    }
    if matches!(
        role,
        "button"
            | "link"
            | "textbox"
            | "searchbox"
            | "checkbox"
            | "radio"
            | "combobox"
            | "switch"
            | "tab"
            | "menuitem"
    ) {
        return true;
    }
    tree.get(node_id).ok().is_some_and(|n| {
        n.get_attribute("onclick").is_some()
            || n.get_attribute("tabindex")
                .is_some_and(|t| t.trim() != "-1")
    })
}

fn compute_accessible_name(
    tree: &DocumentTree,
    layout: &LayoutTree,
    node_id: NodeId,
    tag: &str,
) -> String {
    let Ok(node) = tree.get(node_id) else {
        return String::new();
    };
    if let Some(aria_label) = node.get_attribute("aria-label") {
        let trimmed = collapse_whitespace(aria_label);
        if !trimmed.is_empty() {
            return trimmed;
        }
    }
    if let Some(labelled_by) = node.get_attribute("aria-labelledby") {
        let mut parts = Vec::new();
        for ref_id in labelled_by.split_whitespace() {
            if let Ok(Some(target)) = DocumentQueries::get_element_by_id(tree, tree.root(), ref_id)
            {
                let txt = extract_visible_text_from_node(tree, layout, target);
                if !txt.is_empty() {
                    parts.push(txt);
                }
            }
        }
        if !parts.is_empty() {
            return parts.join(" ");
        }
    }
    if matches!(tag, "input" | "select" | "textarea") {
        if let Some(id_val) = node.get_attribute("id") {
            let selector = format!("label[for=\"{}\"]", id_val.replace('"', "\\\""));
            if let Ok(Some(label_id)) =
                DocumentQueries::query_selector(tree, tree.root(), &selector)
            {
                let label_text = extract_visible_text_from_node(tree, layout, label_id);
                if !label_text.is_empty() {
                    return label_text;
                }
            }
        }
        let mut cur_parent = node.parent;
        while let Some(pid) = cur_parent {
            let Ok(pnode) = tree.get(pid) else { break };
            if pnode.tag_name.eq_ignore_ascii_case("label") {
                let label_text = extract_visible_text_from_node(tree, layout, pid);
                if !label_text.is_empty() {
                    return label_text;
                }
                break;
            }
            cur_parent = pnode.parent;
        }
        if let Some(placeholder) = node.get_attribute("placeholder") {
            let trimmed = collapse_whitespace(placeholder);
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
    }
    if tag == "img" || tag == "input" {
        if let Some(alt) = node.get_attribute("alt") {
            let trimmed = collapse_whitespace(alt);
            let lower = trimmed.to_ascii_lowercase();
            if !trimmed.is_empty() && !lower.contains("[object object]") && lower != "undefined" {
                return trimmed;
            }
        }
    }
    let text = extract_visible_text_from_node(tree, layout, node_id);
    if !text.is_empty() {
        return text;
    }
    if let Some(title) = node.get_attribute("title") {
        return collapse_whitespace(title);
    }
    String::new()
}

pub fn extract_visible_text(tree: &DocumentTree, layout: &LayoutTree) -> String {
    let root = tree.body().ok().flatten().unwrap_or_else(|| tree.root());
    extract_visible_text_from_node(tree, layout, root)
}

pub fn extract_visible_text_from_node(
    tree: &DocumentTree,
    layout: &LayoutTree,
    node_id: NodeId,
) -> String {
    let mut anc = tree.get(node_id).ok().and_then(|n| n.parent);
    while let Some(aid) = anc {
        if is_subtree_hidden(tree, layout, aid) {
            return String::new();
        }
        anc = tree.get(aid).ok().and_then(|n| n.parent);
    }
    let mut out = String::new();
    collect_visible_text(tree, layout, node_id, &mut out);
    let collapsed = collapse_multiline_whitespace(&out);
    if collapsed
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase())
    {
        let first_word = collapsed.split_whitespace().next().unwrap_or("");
        if first_word.len() >= 3
            && let Ok(node) = tree.get(node_id)
        {
            for &child_id in &node.children {
                if let Ok(child) = tree.get(child_id)
                    && child.kind == NodeKind::Element
                    && child.tag_name.eq_ignore_ascii_case("img")
                    && let Some(alt) = child.get_attribute("alt")
                {
                    for alt_word in alt.split_whitespace() {
                        let clean_alt = alt_word.trim_matches(|c: char| !c.is_alphanumeric());
                        if clean_alt.len() > first_word.len()
                            && clean_alt
                                .to_ascii_lowercase()
                                .ends_with(&first_word.to_ascii_lowercase())
                        {
                            let rest = &collapsed[first_word.len()..];
                            return format!("{clean_alt}{rest}");
                        }
                    }
                }
            }
        }
    }
    collapsed
}

fn extract_inline_markdown_from_node(
    tree: &DocumentTree,
    layout: &LayoutTree,
    node_id: NodeId,
) -> String {
    let mut out = String::new();
    collect_inline_markdown(tree, layout, node_id, &mut out);
    collapse_multiline_whitespace(&out)
}

fn collect_inline_markdown(
    tree: &DocumentTree,
    layout: &LayoutTree,
    node_id: NodeId,
    out: &mut String,
) {
    if is_subtree_hidden(tree, layout, node_id) {
        return;
    }
    let Ok(node) = tree.get(node_id) else {
        return;
    };
    match &node.kind {
        NodeKind::Text | NodeKind::CData => {
            let transform = node
                .parent
                .and_then(|pid| layout.style_of(pid))
                .map(|st| TextTransform::parse(&st.get_property_value("text-transform")))
                .unwrap_or(TextTransform::None);
            let transformed = apply_text_transform(&node.data, transform);
            if (transformed.starts_with(|c: char| c.is_ascii_uppercase())
                && out.ends_with(|c: char| {
                    c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | ':' | '/')
                }))
                || (transformed.trim().len() == 4
                    && transformed.trim().chars().all(|c| c.is_ascii_digit())
                    && out.ends_with(|c: char| c.is_ascii_alphanumeric()))
            {
                out.push(' ');
            }
            out.push_str(&transformed.replace(['\r', '\n', '\t'], " "));
        }
        NodeKind::Element => {
            let tag = node.tag_name.to_ascii_lowercase();
            if matches!(
                tag.as_str(),
                "script" | "style" | "template" | "noscript" | "head"
            ) {
                return;
            }
            if tag == "br" {
                out.push('\n');
                return;
            }
            if matches!(tag.as_str(), "code" | "kbd" | "samp" | "tt") {
                let txt = extract_visible_text_from_node(tree, layout, node_id);
                if !txt.is_empty() {
                    out.push('`');
                    out.push_str(&txt);
                    out.push('`');
                }
                return;
            }
            if matches!(tag.as_str(), "strong" | "b") {
                let txt = extract_visible_text_from_node(tree, layout, node_id);
                if !txt.is_empty() {
                    out.push_str("**");
                    out.push_str(&txt);
                    out.push_str("**");
                }
                return;
            }
            if matches!(tag.as_str(), "em" | "i") {
                let txt = extract_visible_text_from_node(tree, layout, node_id);
                if !txt.is_empty() {
                    out.push('*');
                    out.push_str(&txt);
                    out.push('*');
                }
                return;
            }
            if tag == "a"
                && let Some(href) = node.get_attribute("href")
            {
                let txt = extract_visible_text_from_node(tree, layout, node_id);
                if !txt.is_empty() {
                    out.push('[');
                    out.push_str(&txt);
                    out.push_str("](");
                    out.push_str(href.trim());
                    out.push(')');
                }
                return;
            }
            let is_block = layout
                .style_of(node_id)
                .is_some_and(|s| !matches!(s.display, Display::Inline | Display::InlineBlock));
            if is_block && !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            let children = node.children.clone();
            for child in children {
                collect_inline_markdown(tree, layout, child, out);
            }
            if is_block && !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
        }
        _ => {
            let children = node.children.clone();
            for child in children {
                collect_inline_markdown(tree, layout, child, out);
            }
        }
    }
}

fn extract_preformatted_text_from_node(
    tree: &DocumentTree,
    layout: &LayoutTree,
    node_id: NodeId,
) -> String {
    let mut out = String::new();
    collect_preformatted_text(tree, layout, node_id, &mut out);
    out.replace('\t', "    ")
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim_matches('\n')
        .to_owned()
}

fn collect_preformatted_text(
    tree: &DocumentTree,
    layout: &LayoutTree,
    node_id: NodeId,
    out: &mut String,
) {
    if is_subtree_hidden(tree, layout, node_id) {
        return;
    }
    let Ok(node) = tree.get(node_id) else {
        return;
    };
    match &node.kind {
        NodeKind::Text | NodeKind::CData => {
            out.push_str(&node.data);
        }
        NodeKind::Element => {
            let tag = node.tag_name.to_ascii_lowercase();
            if matches!(
                tag.as_str(),
                "script" | "style" | "template" | "noscript" | "head"
            ) {
                return;
            }
            if tag == "br" {
                out.push('\n');
                return;
            }
            let is_code_line = matches!(tag.as_str(), "div" | "p" | "li" | "tr")
                || (tag == "span"
                    && node.get_attribute("class").is_some_and(|c| {
                        c.split_whitespace().any(|t| {
                            matches!(t, "line" | "token-line" | "code-line" | "ec-line" | "where")
                        })
                    }));
            if is_code_line && !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            let children = node.children.clone();
            for child in children {
                collect_preformatted_text(tree, layout, child, out);
            }
            if is_code_line && !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
        }
        _ => {
            let children = node.children.clone();
            for child in children {
                collect_preformatted_text(tree, layout, child, out);
            }
        }
    }
}

fn dedup_repeating_children(
    tree: &DocumentTree,
    _layout: &LayoutTree,
    children: &[NodeId],
) -> Vec<NodeId> {
    let elem_children: Vec<NodeId> = children
        .iter()
        .copied()
        .filter(|&cid| {
            tree.get(cid)
                .map(|n| n.kind == NodeKind::Element)
                .unwrap_or(false)
        })
        .collect();
    if elem_children.len() >= 6 {
        let texts: Vec<String> = elem_children
            .iter()
            .map(|&cid| {
                let mut s = String::new();
                if let Ok(n) = tree.get(cid) {
                    for &gc in &n.children {
                        if let Ok(gn) = tree.get(gc)
                            && gn.kind.is_text()
                        {
                            s.push_str(gn.data.trim());
                        }
                    }
                }
                s
            })
            .collect();
        if texts.iter().all(|t| !t.is_empty()) {
            for k in 2..=(elem_children.len() / 2) {
                if elem_children.len() % k == 0 {
                    let is_periodic = (k..elem_children.len()).all(|i| texts[i] == texts[i % k]);
                    if is_periodic {
                        let keep_set: std::collections::HashSet<NodeId> =
                            elem_children[..k].iter().copied().collect();
                        return children
                            .iter()
                            .copied()
                            .filter(|cid| {
                                tree.get(*cid)
                                    .map(|n| n.kind != NodeKind::Element || keep_set.contains(cid))
                                    .unwrap_or(true)
                            })
                            .collect();
                    }
                }
            }
        }
    }
    children.to_vec()
}

fn collect_visible_text(
    tree: &DocumentTree,
    layout: &LayoutTree,
    node_id: NodeId,
    out: &mut String,
) {
    if is_subtree_hidden(tree, layout, node_id) {
        return;
    }
    let Ok(node) = tree.get(node_id) else {
        return;
    };
    match &node.kind {
        NodeKind::Text | NodeKind::CData => {
            let transform = node
                .parent
                .and_then(|pid| layout.style_of(pid))
                .map(|st| TextTransform::parse(&st.get_property_value("text-transform")))
                .unwrap_or(TextTransform::None);
            let transformed = apply_text_transform(&node.data, transform);
            let parent_has_wbr =
                node.parent
                    .and_then(|pid| tree.get(pid).ok())
                    .is_some_and(|pnode| {
                        pnode.children.iter().any(|&scid| {
                            tree.get(scid).is_ok_and(|sn| {
                                sn.kind == NodeKind::Element
                                    && sn.tag_name.eq_ignore_ascii_case("wbr")
                            })
                        })
                    });
            if !parent_has_wbr
                && transformed.starts_with(|c: char| c.is_ascii_uppercase())
                && out.ends_with(|c: char| {
                    c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | ':' | '/')
                })
            {
                out.push(' ');
            }
            out.push_str(&transformed.replace(['\r', '\n', '\t'], " "));
        }
        NodeKind::Element => {
            let tag = node.tag_name.to_ascii_lowercase();
            if matches!(
                tag.as_str(),
                "script" | "style" | "template" | "noscript" | "head"
            ) {
                return;
            }
            if tag == "br" {
                out.push('\n');
                return;
            }
            let is_block = layout
                .style_of(node_id)
                .is_some_and(|s| !matches!(s.display, Display::Inline | Display::InlineBlock));
            let is_word_animation_span = tag == "span"
                && node.children.iter().any(|&cid| {
                    tree.get(cid)
                        .map(|cn| cn.kind.is_text() && cn.data.trim().chars().count() >= 2)
                        .unwrap_or(false)
                })
                && node
                    .parent
                    .and_then(|pid| tree.get(pid).ok())
                    .map(|pnode| {
                        !pnode.children.iter().any(|&scid| {
                            tree.get(scid)
                                .map(|sn| {
                                    sn.kind == NodeKind::Element
                                        && sn.tag_name.eq_ignore_ascii_case("wbr")
                                })
                                .unwrap_or(false)
                        }) && pnode
                            .children
                            .iter()
                            .filter(|&&scid| {
                                tree.get(scid)
                                    .map(|sn| {
                                        sn.kind == NodeKind::Element
                                            && sn.tag_name.eq_ignore_ascii_case("span")
                                    })
                                    .unwrap_or(false)
                            })
                            .count()
                            >= 3
                    })
                    .unwrap_or(false);
            let is_multiword_sibling_span = is_word_animation_span
                || (tag == "span"
                    && node.children.iter().any(|&cid| {
                        tree.get(cid)
                            .map(|cn| cn.kind.is_text() && cn.data.trim().contains(' '))
                            .unwrap_or(false)
                    }));
            let is_card_span = tag == "text"
                || is_multiword_sibling_span
                || (tag == "span"
                    && node.get_attribute("class").is_some_and(|cls| {
                        let c = cls.to_ascii_lowercase();
                        c.contains("title")
                            || c.contains("meta")
                            || c.contains("author")
                            || c.contains("date")
                            || c.contains("sub")
                            || c.contains("desc")
                            || c.contains("badge")
                            || c.contains("card")
                    }));
            if is_block && !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            } else if is_card_span && !out.is_empty() && !out.ends_with([' ', '\n']) {
                out.push(' ');
            }
            let children = dedup_repeating_children(tree, layout, &node.children);
            for child in children {
                collect_visible_text(tree, layout, child, out);
            }
            if is_block && !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            } else if is_card_span && !out.is_empty() && !out.ends_with([' ', '\n']) {
                out.push(' ');
            }
        }
        _ => {
            let children = node.children.clone();
            for child in children {
                collect_visible_text(tree, layout, child, out);
            }
        }
    }
}

pub fn extract_markdown(tree: &DocumentTree, layout: &LayoutTree) -> String {
    render_page_as_markdown(tree, layout, &MarkdownRenderOptions::default())
}

#[derive(Clone, Debug, Default)]
pub struct MarkdownRenderOptions {
    pub include_frontmatter: bool,
    pub include_interactive_refs: bool,
    pub include_accessibility_section: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownHttpResponse {
    pub status: u16,
    pub content_type: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentFeedEntry {
    pub mime_type: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DocumentMetadata {
    pub descriptions: Vec<(String, String)>,
    pub feeds: Vec<DocumentFeedEntry>,
    pub markdown_alternates: Vec<String>,
}

pub fn extract_document_metadata(tree: &DocumentTree) -> DocumentMetadata {
    let mut meta = DocumentMetadata::default();
    let Some(head_id) = tree.head().ok().flatten() else {
        return meta;
    };
    let Ok(head) = tree.get(head_id) else {
        return meta;
    };
    for &child_id in head.children.iter().take(1024) {
        let Ok(node) = tree.get(child_id) else {
            continue;
        };
        if node.kind != NodeKind::Element {
            continue;
        }
        let tag = node.tag_name.to_ascii_lowercase();
        if tag == "meta" {
            if node.get_attribute("http-equiv").is_some() {
                continue;
            }
            let Some(content) = node.get_attribute("content").map(str::trim) else {
                continue;
            };
            if content.is_empty() {
                continue;
            }
            for attr in ["name", "property"] {
                if let Some(raw_name) = node.get_attribute(attr) {
                    let name = raw_name.trim().to_ascii_lowercase();
                    if matches!(
                        name.as_str(),
                        "description" | "og:description" | "twitter:description"
                    ) && meta.descriptions.len() < 8
                    {
                        let truncated: String = content.chars().take(2048).collect();
                        meta.descriptions.push((name, truncated));
                        break;
                    }
                }
            }
        } else if tag == "link" {
            let rel = node
                .get_attribute("rel")
                .unwrap_or("")
                .split_ascii_whitespace()
                .map(str::to_ascii_lowercase)
                .collect::<Vec<_>>();
            if !rel.iter().any(|r| r == "alternate") {
                continue;
            }
            let Some(href) = node.get_attribute("href").map(str::trim) else {
                continue;
            };
            if href.is_empty() || href.len() > 4096 {
                continue;
            }
            let mime = node
                .get_attribute("type")
                .unwrap_or("")
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if matches!(
                mime.as_str(),
                "application/rss+xml" | "application/atom+xml"
            ) && meta.feeds.len() < 8
            {
                meta.feeds.push(DocumentFeedEntry {
                    mime_type: mime,
                    url: href.to_owned(),
                });
            } else if matches!(mime.as_str(), "text/markdown" | "text/x-markdown")
                && meta.markdown_alternates.len() < 8
            {
                meta.markdown_alternates.push(href.to_owned());
            }
        }
    }
    meta
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownSourceLink {
    pub label: String,
    pub url: String,
    pub line: usize,
}

pub fn discover_markdown_source_links(source: &str, query: &str) -> Vec<MarkdownSourceLink> {
    let needle = query.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    for (line_idx, line) in source.lines().enumerate() {
        let mut rest = line;
        while let Some(open_bracket) = rest.find('[') {
            let after_open = &rest[open_bracket + 1..];
            let Some(close_bracket) = after_open.find("](") else {
                break;
            };
            let label = &after_open[..close_bracket];
            let after_mid = &after_open[close_bracket + 2..];
            let Some(close_paren) = after_mid.find(')') else {
                break;
            };
            let url = after_mid[..close_paren].trim();
            if !label.starts_with('!')
                && !url.is_empty()
                && (needle.is_empty()
                    || label.to_ascii_lowercase().contains(&needle)
                    || url.to_ascii_lowercase().contains(&needle))
            {
                out.push(MarkdownSourceLink {
                    label: label.to_owned(),
                    url: url.to_owned(),
                    line: line_idx + 1,
                });
                if out.len() >= 32 {
                    return out;
                }
            }
            rest = &after_mid[close_paren + 1..];
        }
    }
    out
}

pub fn render_page_as_markdown(
    tree: &DocumentTree,
    layout: &LayoutTree,
    options: &MarkdownRenderOptions,
) -> String {
    let snapshot = PageSnapshot::build(tree, layout);
    let doc_meta = extract_document_metadata(tree);
    let mut node_to_ref = BTreeMap::new();
    for (ref_id, &nid) in &snapshot.ref_map {
        node_to_ref.insert(nid, ref_id.clone());
    }

    let root = tree.body().ok().flatten().unwrap_or_else(|| tree.root());
    let mut body_md = String::new();
    render_markdown_node(tree, layout, root, options, &node_to_ref, &mut body_md);
    let mut cleaned_body = collapse_multiline_whitespace(&body_md);
    let visible_prose_len: usize = cleaned_body
        .lines()
        .filter(|l| {
            let t = l.trim();
            !t.starts_with('!') && !t.starts_with('#')
        })
        .map(|l| l.trim().len())
        .sum();
    if visible_prose_len < 45 {
        let mut fallback_lines = Vec::new();
        if !snapshot.title.is_empty() && !cleaned_body.starts_with('#') {
            fallback_lines.push(format!("# {}", snapshot.title));
        }
        if !cleaned_body.is_empty() && cleaned_body != snapshot.title {
            fallback_lines.push(cleaned_body.clone());
        }
        if let Some((_, desc)) = doc_meta.descriptions.first()
            && !cleaned_body.contains(desc)
        {
            fallback_lines.push(desc.clone());
        }
        if !fallback_lines.is_empty() {
            cleaned_body = fallback_lines.join("\n\n");
        }
    }

    let mut out = String::new();
    if options.include_frontmatter {
        out.push_str("---\n");
        out.push_str(&format!("title: {}\n", json_escape_str(&snapshot.title)));
        out.push_str(&format!("url: {}\n", json_escape_str(&snapshot.url)));
        if let Some((_, desc)) = doc_meta.descriptions.first() {
            out.push_str(&format!("description: {}\n", json_escape_str(desc)));
        }
        if let Some(feed) = doc_meta.feeds.first() {
            out.push_str(&format!("feed: {}\n", json_escape_str(&feed.url)));
        }
        if let Some(alt_md) = doc_meta.markdown_alternates.first() {
            out.push_str(&format!(
                "markdown_alternate: {}\n",
                json_escape_str(alt_md)
            ));
        }
        out.push_str(&format!("interactive_refs: {}\n", snapshot.ref_map.len()));
        out.push_str("---\n\n");
    }
    out.push_str(&cleaned_body);

    if options.include_accessibility_section && !snapshot.nodes.is_empty() {
        if !out.is_empty() && !out.ends_with("\n\n") {
            if out.ends_with('\n') {
                out.push('\n');
            } else {
                out.push_str("\n\n");
            }
        }
        out.push_str("## Accessibility Snapshot\n\n```yaml\n");
        out.push_str(&snapshot.to_aria_yaml());
        out.push_str("\n```");
    }
    out.trim().to_owned()
}

pub fn serve_page_as_markdown(
    tree: &DocumentTree,
    layout: &LayoutTree,
    options: &MarkdownRenderOptions,
) -> MarkdownHttpResponse {
    let snapshot = PageSnapshot::build(tree, layout);
    let body = render_page_as_markdown(tree, layout, options);
    let headers = vec![
        (
            "Content-Type".to_owned(),
            "text/markdown; charset=utf-8".to_owned(),
        ),
        ("X-Page-Title".to_owned(), snapshot.title),
        ("X-Page-Url".to_owned(), snapshot.url),
        (
            "X-Accessibility-Refs".to_owned(),
            snapshot.ref_map.len().to_string(),
        ),
        ("Content-Length".to_owned(), body.len().to_string()),
    ];
    MarkdownHttpResponse {
        status: 200,
        content_type: "text/markdown; charset=utf-8".to_owned(),
        headers,
        body,
    }
}

fn render_markdown_node(
    tree: &DocumentTree,
    layout: &LayoutTree,
    node_id: NodeId,
    options: &MarkdownRenderOptions,
    node_to_ref: &BTreeMap<NodeId, String>,
    out: &mut String,
) {
    if is_subtree_hidden(tree, layout, node_id) {
        return;
    }
    let Ok(node) = tree.get(node_id) else {
        return;
    };
    match &node.kind {
        NodeKind::Text | NodeKind::CData => {
            let has_leading_ws = node.data.starts_with(char::is_whitespace);
            let has_trailing_ws = node.data.ends_with(char::is_whitespace);
            let transform = node
                .parent
                .and_then(|pid| layout.style_of(pid))
                .map(|st| TextTransform::parse(&st.get_property_value("text-transform")))
                .unwrap_or(TextTransform::None);
            let transformed = apply_text_transform(&node.data, transform);
            let collapsed = collapse_whitespace(&transformed);
            if !collapsed.is_empty() {
                let needs_space_after_inline = out.ends_with([')', ']', '*', '`'])
                    && collapsed.chars().next().is_some_and(char::is_alphanumeric);
                let needs_space_at_tag_boundary = (collapsed
                    .starts_with(|c: char| c.is_ascii_uppercase())
                    && out.ends_with(|c: char| {
                        c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | ':' | '/')
                    }))
                    || (collapsed.len() == 4
                        && collapsed.chars().all(|c| c.is_ascii_digit())
                        && out.ends_with(|c: char| c.is_ascii_alphanumeric()));
                if (has_leading_ws || needs_space_after_inline || needs_space_at_tag_boundary)
                    && !out.is_empty()
                    && !out.ends_with(['\n', ' ', '[', '('])
                {
                    out.push(' ');
                }
                out.push_str(&collapsed);
                if has_trailing_ws && !out.ends_with(' ') {
                    out.push(' ');
                }
            } else if !node.data.is_empty()
                && !node.data.contains('\n')
                && !out.is_empty()
                && !out.ends_with(['\n', ' ', '[', '('])
            {
                out.push(' ');
            }
        }
        NodeKind::Element => {
            let tag = node.tag_name.to_ascii_lowercase();
            if matches!(
                tag.as_str(),
                "script" | "style" | "template" | "noscript" | "head"
            ) {
                return;
            }
            let explicit_role = node
                .get_attribute("role")
                .map(|r| r.trim().to_ascii_lowercase())
                .unwrap_or_default();
            if tag == "table" || matches!(explicit_role.as_str(), "table" | "grid" | "treegrid") {
                let mut caption = None;
                let mut rows = Vec::new();
                collect_table_rows(tree, layout, node_id, "body", &mut caption, &mut rows);
                let has_th = rows.iter().any(|r| r.cells.iter().any(|c| c.is_header));
                let has_huge_cell = rows
                    .iter()
                    .any(|r| r.cells.iter().any(|c| c.text.len() > 240));
                let has_nested_table_or_form =
                    DocumentQueries::get_elements_by_tag_name(tree, node_id, "table")
                        .map(|v| !v.is_empty())
                        .unwrap_or(false)
                        || DocumentQueries::get_elements_by_tag_name(tree, node_id, "form")
                            .map(|v| !v.is_empty())
                            .unwrap_or(false);
                let has_empty_cell_or_border0 = node.get_attribute("border") == Some("0")
                    || rows
                        .iter()
                        .any(|r| r.cells.iter().any(|c| c.text.trim().is_empty()));
                let is_layout_table = matches!(explicit_role.as_str(), "presentation" | "none")
                    || !has_th
                    || has_huge_cell
                    || has_nested_table_or_form
                    || has_empty_cell_or_border0;
                if !rows.is_empty() && !is_layout_table {
                    let headers = rows
                        .first()
                        .filter(|r| r.cells.iter().any(|c| c.is_header))
                        .map(|r| r.cells.iter().map(|c| c.text.clone()).collect())
                        .unwrap_or_default();
                    let extracted = ExtractedTable {
                        node_id,
                        kind: if tag == "table" {
                            "native-table-source-v1".to_owned()
                        } else {
                            "native-aria-table-source-v1".to_owned()
                        },
                        id: node.get_attribute("id").map(str::to_owned),
                        caption,
                        headers,
                        rows,
                    };
                    ensure_blank_line(out);
                    out.push_str(&extracted.to_markdown());
                    out.push('\n');
                    return;
                }
            }
            match tag.as_str() {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    let level = tag[1..].parse::<usize>().unwrap_or(1);
                    let raw_txt = extract_visible_text_from_node(tree, layout, node_id);
                    let collapsed_txt = collapse_whitespace(&raw_txt);
                    let mut txt = collapsed_txt
                        .trim_start_matches(['#', '¶', '🔗', '§'])
                        .trim_end_matches(['¶', '🔗', '§'])
                        .trim_end_matches("Copy item path")
                        .trim_end_matches("Jump to heading")
                        .trim_end_matches("Permalink")
                        .trim()
                        .to_owned();
                    if txt.ends_with('#') && !txt.ends_with("C#") && !txt.ends_with("F#") {
                        txt = txt.trim_end_matches('#').trim().to_owned();
                    }
                    let words: Vec<&str> = txt.split_whitespace().collect();
                    if words.len() >= 6 {
                        if words.len().is_multiple_of(3) {
                            let third = words.len() / 3;
                            if words[..third] == words[third..2 * third]
                                && words[..third] == words[2 * third..]
                            {
                                txt = words[..third].join(" ");
                            }
                        } else if words.len().is_multiple_of(2) {
                            let half = words.len() / 2;
                            if words[..half] == words[half..] {
                                txt = words[..half].join(" ");
                            }
                        }
                    }
                    if !txt.is_empty() {
                        ensure_blank_line(out);
                        out.push_str(&"#".repeat(level));
                        out.push(' ');
                        out.push_str(&txt);
                        out.push('\n');
                    }
                }
                "a" => {
                    let txt = extract_visible_text_from_node(tree, layout, node_id);
                    let is_multiline_card = txt.contains('\n');
                    let clean_txt = if is_multiline_card {
                        txt.lines()
                            .map(str::trim)
                            .filter(|l| !l.is_empty())
                            .collect::<Vec<_>>()
                            .join(" — ")
                    } else {
                        txt
                    };
                    let href = node.get_attribute("href").unwrap_or("");
                    let ref_badge = if options.include_interactive_refs {
                        node_to_ref
                            .get(&node_id)
                            .map(|r| format!(" [{r}]"))
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    if is_multiline_card && !clean_txt.is_empty() {
                        ensure_newline(out);
                        if !href.is_empty() {
                            out.push_str(&format!("- [{clean_txt}]({href}){ref_badge}\n"));
                        } else {
                            out.push_str(&format!("- {clean_txt}{ref_badge}\n"));
                        }
                    } else if !clean_txt.is_empty() && !href.is_empty() {
                        if !out.is_empty()
                            && !out.ends_with(['\n', ' ', '(', '[', '{', '"', '“', '‘'])
                        {
                            out.push(' ');
                        }
                        out.push_str(&format!("[{clean_txt}]({href}){ref_badge}"));
                    } else if !clean_txt.is_empty() {
                        out.push_str(&clean_txt);
                        out.push_str(&ref_badge);
                    }
                }
                "button" => {
                    let label = collapse_whitespace(&compute_accessible_name(
                        tree, layout, node_id, "button",
                    ));
                    let is_decorative_codepoint_tile = {
                        let mut parts = label.split_whitespace();
                        let p1 = parts.next().unwrap_or("");
                        let p2 = parts.next().unwrap_or("");
                        parts.next().is_none()
                            && p1.chars().count() <= 2
                            && p2.starts_with("U+")
                            && p2.len() >= 6
                            && p2[2..].chars().all(|c| c.is_ascii_hexdigit())
                    };
                    if is_decorative_codepoint_tile {
                        return;
                    }
                    if options.include_interactive_refs {
                        let ref_str = node_to_ref
                            .get(&node_id)
                            .map(|r| format!(" {r}"))
                            .unwrap_or_default();
                        if !out.is_empty() && !out.ends_with(['\n', ' ']) {
                            out.push(' ');
                        }
                        out.push_str(&format!("[Button: \"{label}\"{ref_str}]"));
                    } else if !label.is_empty() {
                        if !out.is_empty() && !out.ends_with(['\n', ' ']) {
                            out.push(' ');
                        }
                        out.push_str(&format!("[{label}]"));
                    }
                }
                "input" | "select" | "textarea" => {
                    if options.include_interactive_refs {
                        let name = compute_accessible_name(tree, layout, node_id, &tag);
                        let val = tree.control_value(node_id).unwrap_or_default();
                        let ref_str = node_to_ref
                            .get(&node_id)
                            .map(|r| format!(" {r}"))
                            .unwrap_or_default();
                        if !out.is_empty() && !out.ends_with(['\n', ' ']) {
                            out.push(' ');
                        }
                        if !val.is_empty() {
                            out.push_str(&format!("[Input: \"{name}\" value=\"{val}\"{ref_str}]"));
                        } else {
                            out.push_str(&format!("[Input: \"{name}\"{ref_str}]"));
                        }
                    }
                }
                "img" => {
                    let alt = node.get_attribute("alt").unwrap_or("").trim();
                    let src = node.get_attribute("src").unwrap_or("").trim();
                    let alt_lower = alt.to_ascii_lowercase();
                    let is_generic_alt = alt_lower.contains("[object object]")
                        || alt.chars().all(|c| c.is_ascii_digit())
                        || alt.len() > 48
                        || alt_lower.contains("background")
                        || alt_lower.contains("decorative")
                        || alt_lower.contains("no visible content")
                        || alt_lower.ends_with(" logo")
                        || alt_lower.starts_with("logo ")
                        || matches!(
                            alt_lower.as_str(),
                            "logo"
                                | "image"
                                | "icon"
                                | "avatar"
                                | "banner"
                                | "thumbnail"
                                | "photo"
                                | "picture"
                                | "decoration"
                                | "spacer"
                                | "undefined"
                                | "null"
                        );
                    let dup_prefix = format!("![{alt}](");
                    let last_line = out.lines().last().unwrap_or("");
                    if !alt.is_empty() && !is_generic_alt && !last_line.contains(&dup_prefix) {
                        if !out.is_empty() && !out.ends_with(['\n', ' ']) {
                            out.push(' ');
                        }
                        out.push_str(&format!("![{alt}]({src})"));
                    }
                }
                "hr" => {
                    ensure_blank_line(out);
                    out.push_str("---\n");
                }
                "blockquote" => {
                    let txt = extract_visible_text_from_node(tree, layout, node_id);
                    if !txt.is_empty() {
                        ensure_blank_line(out);
                        for line in txt.lines() {
                            out.push_str("> ");
                            out.push_str(line);
                            out.push('\n');
                        }
                    }
                }
                "pre" => {
                    let txt = extract_preformatted_text_from_node(tree, layout, node_id);
                    if !txt.is_empty() {
                        ensure_blank_line(out);
                        out.push_str("```\n");
                        out.push_str(&txt);
                        if !txt.ends_with('\n') {
                            out.push('\n');
                        }
                        out.push_str("```\n");
                    }
                }
                "strong" | "b" => {
                    let txt = extract_visible_text_from_node(tree, layout, node_id);
                    if !txt.is_empty() {
                        if !out.is_empty()
                            && !out.ends_with(['\n', ' ', '(', '[', '{', '"', '“', '‘'])
                        {
                            out.push(' ');
                        }
                        out.push_str(&format!("**{txt}**"));
                    }
                }
                "em" | "i" => {
                    let txt = extract_visible_text_from_node(tree, layout, node_id);
                    if !txt.is_empty() {
                        if !out.is_empty()
                            && !out.ends_with(['\n', ' ', '(', '[', '{', '"', '“', '‘'])
                        {
                            out.push(' ');
                        }
                        out.push_str(&format!("*{txt}*"));
                    }
                }
                "li" => {
                    let txt = extract_inline_markdown_from_node(tree, layout, node_id);
                    if !txt.is_empty() {
                        let joined = txt
                            .lines()
                            .map(str::trim)
                            .filter(|l| !l.is_empty())
                            .collect::<Vec<_>>()
                            .join(" · ");
                        if !out.is_empty() && !out.ends_with('\n') {
                            out.push('\n');
                        }
                        out.push_str("- ");
                        out.push_str(&joined);
                        out.push('\n');
                    }
                }
                "dt" => {
                    let txt = extract_visible_text_from_node(tree, layout, node_id);
                    if !txt.is_empty() {
                        ensure_newline(out);
                        out.push_str(&format!("- **{txt}**: "));
                    }
                }
                "dd" => {
                    let txt = extract_inline_markdown_from_node(tree, layout, node_id);
                    if !txt.is_empty() {
                        let joined = txt
                            .lines()
                            .map(str::trim)
                            .filter(|l| !l.is_empty())
                            .collect::<Vec<_>>()
                            .join(" · ");
                        if !out.ends_with(": ") && !out.ends_with(['\n', ' ']) {
                            out.push(' ');
                        }
                        out.push_str(&joined);
                        out.push('\n');
                    }
                }
                "code" => {
                    let txt = extract_visible_text_from_node(tree, layout, node_id);
                    if !txt.is_empty() {
                        if !out.is_empty()
                            && !out.ends_with(['\n', ' ', '(', '[', '{', '"', '“', '‘'])
                        {
                            out.push(' ');
                        }
                        out.push('`');
                        out.push_str(&txt);
                        out.push('`');
                    }
                }
                "p" | "div" | "section" | "article" | "main" | "tr" => {
                    ensure_newline(out);
                    let children = dedup_repeating_children(tree, layout, &node.children);
                    let span_count = children
                        .iter()
                        .filter(|&&cid| {
                            tree.get(cid)
                                .map(|n| {
                                    n.kind == NodeKind::Element
                                        && n.tag_name.eq_ignore_ascii_case("span")
                                })
                                .unwrap_or(false)
                        })
                        .count();
                    for (idx, child) in children.into_iter().enumerate() {
                        if idx > 0
                            && span_count >= 3
                            && tree
                                .get(child)
                                .map(|n| {
                                    n.kind == NodeKind::Element
                                        && n.tag_name.eq_ignore_ascii_case("span")
                                })
                                .unwrap_or(false)
                            && !out.ends_with(['\n', ' '])
                        {
                            out.push_str(" · ");
                        }
                        render_markdown_node(tree, layout, child, options, node_to_ref, out);
                    }
                    ensure_newline(out);
                }
                "td" | "th" => {
                    if !out.is_empty() && !out.ends_with(['\n', ' ']) {
                        out.push(' ');
                    }
                    let children = node.children.clone();
                    for child in children {
                        render_markdown_node(tree, layout, child, options, node_to_ref, out);
                    }
                }
                _ => {
                    let is_chip_or_multiword_span = tag == "span"
                        && (node.get_attribute("class").is_some_and(|cls| {
                            let c = cls.to_ascii_lowercase();
                            c.contains("chip")
                                || c.contains("badge")
                                || c.contains("label")
                                || c.contains("tag")
                        }) || node.children.iter().any(|&cid| {
                            tree.get(cid)
                                .map(|cn| cn.kind.is_text() && cn.data.trim().contains(' '))
                                .unwrap_or(false)
                        }));
                    if tag == "text" && !out.is_empty() && !out.ends_with(['\n', ' ']) {
                        out.push(' ');
                    }
                    if tag == "span"
                        && !out.is_empty()
                        && !out.ends_with(['\n', ' '])
                        && (is_chip_or_multiword_span
                            || (node.children.iter().any(|&cid| {
                                tree.get(cid)
                                    .map(|cn| {
                                        cn.kind.is_text()
                                            && cn.data.trim().chars().count() >= 2
                                    })
                                    .unwrap_or(false)
                            }) && node
                                .parent
                                .and_then(|pid| tree.get(pid).ok())
                                .map(|pnode| {
                                    !pnode.children.iter().any(|&scid| {
                                        tree.get(scid)
                                            .map(|sn| {
                                                sn.kind == NodeKind::Element
                                                    && sn.tag_name.eq_ignore_ascii_case("wbr")
                                            })
                                            .unwrap_or(false)
                                    }) && pnode
                                        .children
                                        .iter()
                                        .filter(|&&scid| {
                                            tree.get(scid)
                                                .map(|sn| {
                                                    sn.kind == NodeKind::Element
                                                        && sn.tag_name.eq_ignore_ascii_case("span")
                                                })
                                                .unwrap_or(false)
                                        })
                                        .count()
                                        >= 3
                                })
                                .unwrap_or(false)))
                    {
                        out.push(' ');
                    }
                    let children = node.children.clone();
                    for child in children {
                        render_markdown_node(tree, layout, child, options, node_to_ref, out);
                    }
                }
            }
        }
        _ => {
            let children = node.children.clone();
            for child in children {
                render_markdown_node(tree, layout, child, options, node_to_ref, out);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormSubmission {
    pub form_id: NodeId,
    pub action: String,
    pub method: String,
    pub enctype: String,
    pub fields: Vec<(String, String)>,
}

impl FormSubmission {
    pub fn to_urlencoded(&self) -> String {
        self.fields
            .iter()
            .map(|(k, v)| format!("{}={}", url_encode_component(k), url_encode_component(v)))
            .collect::<Vec<_>>()
            .join("&")
    }
}

pub fn serialize_form(tree: &DocumentTree, form_or_control_id: NodeId) -> Option<FormSubmission> {
    let form_id = find_enclosing_form(tree, form_or_control_id)?;
    let form_node = tree.get(form_id).ok()?;
    let action = form_node
        .get_attribute("action")
        .unwrap_or_else(|| tree.url().unwrap_or(""))
        .to_owned();
    let method = form_node
        .get_attribute("method")
        .unwrap_or("GET")
        .trim()
        .to_ascii_uppercase();
    let enctype = form_node
        .get_attribute("enctype")
        .unwrap_or("application/x-www-form-urlencoded")
        .to_owned();

    let mut fields = Vec::new();
    collect_form_controls(
        tree,
        form_id,
        if form_or_control_id != form_id {
            Some(form_or_control_id)
        } else {
            None
        },
        &mut fields,
    );
    if form_or_control_id != form_id && !is_descendant_of(tree, form_or_control_id, form_id) {
        collect_form_controls(
            tree,
            form_or_control_id,
            Some(form_or_control_id),
            &mut fields,
        );
    }

    Some(FormSubmission {
        form_id,
        action,
        method,
        enctype,
        fields,
    })
}

fn is_descendant_of(tree: &DocumentTree, node_id: NodeId, ancestor_id: NodeId) -> bool {
    let mut cur = tree.get(node_id).ok().and_then(|n| n.parent);
    while let Some(pid) = cur {
        if pid == ancestor_id {
            return true;
        }
        cur = tree.get(pid).ok().and_then(|n| n.parent);
    }
    false
}

fn find_enclosing_form(tree: &DocumentTree, start: NodeId) -> Option<NodeId> {
    if let Ok(start_node) = tree.get(start)
        && let Some(form_attr) = start_node.get_attribute("form")
        && !form_attr.trim().is_empty()
        && let Ok(Some(target_form)) = agent_browser_dom::DocumentQueries::get_element_by_id(
            tree,
            tree.root(),
            form_attr.trim(),
        )
    {
        return Some(target_form);
    }
    let mut cur = Some(start);
    while let Some(id) = cur {
        let node = tree.get(id).ok()?;
        if node.kind == NodeKind::Element
            && (node.tag_name.eq_ignore_ascii_case("form")
                || node.tag_name.eq_ignore_ascii_case("faceplate-form"))
        {
            return Some(id);
        }
        cur = node.parent;
    }
    None
}

fn collect_form_controls(
    tree: &DocumentTree,
    node_id: NodeId,
    submitter: Option<NodeId>,
    fields: &mut Vec<(String, String)>,
) {
    let Ok(node) = tree.get(node_id) else {
        return;
    };
    if node.kind == NodeKind::Element {
        let tag = node.tag_name.to_ascii_lowercase();
        let disabled = tree.is_disabled(node_id);
        if !disabled {
            let fallback_name = node
                .get_attribute("name")
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .or_else(|| {
                    let has_val = tree
                        .control_value(node_id)
                        .ok()
                        .is_some_and(|v| !v.is_empty());
                    if has_val && matches!(tag.as_str(), "input" | "textarea" | "select") {
                        node.get_attribute("id")
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .or_else(|| {
                                node.get_attribute("autocomplete")
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                            })
                            .or_else(|| {
                                node.get_attribute("type")
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                            })
                    } else {
                        None
                    }
                });
            if let Some(name) = fallback_name {
                match tag.as_str() {
                    "input" => {
                        let input_type = node
                            .get_attribute("type")
                            .unwrap_or("text")
                            .to_ascii_lowercase();
                        match input_type.as_str() {
                            "checkbox" | "radio" => {
                                if tree.control_checked(node_id).unwrap_or(false) {
                                    let val = tree
                                        .control_value(node_id)
                                        .ok()
                                        .filter(|v| !v.is_empty())
                                        .unwrap_or_else(|| "on".to_owned());
                                    fields.push((name.to_owned(), val));
                                }
                            }
                            "submit" | "button" | "image" => {
                                if submitter == Some(node_id) {
                                    let val = tree.control_value(node_id).unwrap_or_default();
                                    fields.push((name.to_owned(), val));
                                }
                            }
                            "reset" | "file" => {}
                            _ => {
                                let val = tree.control_value(node_id).unwrap_or_default();
                                fields.push((name.to_owned(), val));
                            }
                        }
                    }
                    "textarea" | "select" => {
                        let val = tree.control_value(node_id).unwrap_or_default();
                        fields.push((name.to_owned(), val));
                    }
                    "button" if submitter == Some(node_id) => {
                        let val = tree.control_value(node_id).unwrap_or_default();
                        fields.push((name.to_owned(), val));
                    }
                    _ => {}
                }
            }
        }
    }
    let children = node.children.clone();
    for child in children {
        collect_form_controls(tree, child, submitter, fields);
    }
}

fn url_encode_component(input: &str) -> String {
    let mut out = String::new();
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn ensure_newline(out: &mut String) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

fn ensure_blank_line(out: &mut String) {
    if !out.is_empty() {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        if !out.ends_with("\n\n") {
            out.push('\n');
        }
    }
}

fn collapse_whitespace(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !matches!(
                c,
                '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2060}' | '\u{FEFF}' | '\u{E000}'
                    ..='\u{F8FF}'
            )
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn collapse_multiline_whitespace(s: &str) -> String {
    let s_clean = s.replace(
        ['\u{200B}', '\u{200C}', '\u{200D}', '\u{2060}', '\u{FEFF}'],
        "",
    );
    let mut out = Vec::new();
    let mut in_code_fence = false;
    let mut prev_code_blank = false;
    for raw_line in s_clean.lines() {
        let trimmed_start = raw_line.trim_start();
        if trimmed_start.starts_with("```") {
            in_code_fence = !in_code_fence;
            prev_code_blank = false;
            out.push(trimmed_start.trim_end().to_owned());
            continue;
        }
        if in_code_fence {
            let line = raw_line.trim_end();
            if line.is_empty() {
                if !prev_code_blank {
                    out.push(String::new());
                    prev_code_blank = true;
                }
            } else {
                prev_code_blank = false;
                out.push(line.to_owned());
            }
        } else {
            let collapsed = collapse_whitespace(raw_line);
            if !collapsed.is_empty() {
                out.push(collapsed);
            }
        }
    }
    out.join("\n")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TargetLocator {
    Role {
        role: String,
        name: Option<String>,
        exact: bool,
    },
    Text {
        value: String,
        exact: bool,
    },
    Label {
        value: String,
        exact: bool,
    },
    Placeholder {
        value: String,
        exact: bool,
    },
    AltText {
        value: String,
        exact: bool,
    },
    Title {
        value: String,
        exact: bool,
    },
    TestId {
        value: String,
    },
    Css {
        value: String,
    },
}

pub fn parse_target_locator(source: &str) -> Result<Option<TargetLocator>, String> {
    let trimmed = source.trim();
    if trimmed.len() > 8192 {
        return Err("Locator source limit exceeded".to_owned());
    }
    let Some(open_paren) = trimmed.find('(') else {
        return Ok(None);
    };
    let method = trimmed[..open_paren].trim();
    if !matches!(
        method,
        "getByRole"
            | "getByText"
            | "getByLabel"
            | "getByPlaceholder"
            | "getByAltText"
            | "getByTitle"
            | "getByTestId"
            | "locator"
    ) {
        return Ok(None);
    }
    if !trimmed.ends_with(')') {
        return Err("Locator chaining and executable expressions are not implemented".to_owned());
    }
    let inner = trimmed[open_paren + 1..trimmed.len() - 1].trim();
    let (first_arg, rest) = parse_quoted_locator_string(inner)?;
    let mut name_opt: Option<String> = None;
    let mut exact = false;
    let rest = rest.trim();
    if !rest.is_empty() {
        if !rest.starts_with(',') {
            return Err("Expected comma after first locator argument".to_owned());
        }
        let opts_str = rest[1..].trim();
        if !opts_str.starts_with('{') || !opts_str.ends_with('}') {
            return Err("Expected options object in locator".to_owned());
        }
        let body = opts_str[1..opts_str.len() - 1].trim();
        if !body.is_empty() {
            let mut rem = body;
            while !rem.is_empty() {
                let Some(colon) = rem.find(':') else {
                    return Err("Invalid locator option syntax".to_owned());
                };
                let raw_key = rem[..colon].trim().trim_matches('"').trim_matches('\'');
                let after_colon = rem[colon + 1..].trim();
                if raw_key == "name" {
                    let (val, after_val) = parse_quoted_locator_string(after_colon)?;
                    name_opt = Some(val);
                    rem = after_val.trim();
                } else if raw_key == "exact" {
                    if let Some(stripped) = after_colon.strip_prefix("true") {
                        exact = true;
                        rem = stripped.trim();
                    } else if let Some(stripped) = after_colon.strip_prefix("false") {
                        exact = false;
                        rem = stripped.trim();
                    } else {
                        return Err("Expected boolean for exact option".to_owned());
                    }
                } else {
                    return Err(format!("Unsupported locator option: {raw_key}"));
                }
                if rem.starts_with(',') {
                    rem = rem[1..].trim();
                }
            }
        }
    }
    match method {
        "getByRole" => Ok(Some(TargetLocator::Role {
            role: first_arg.to_ascii_lowercase(),
            name: name_opt,
            exact,
        })),
        "getByText" => Ok(Some(TargetLocator::Text {
            value: first_arg,
            exact,
        })),
        "getByLabel" => Ok(Some(TargetLocator::Label {
            value: first_arg,
            exact,
        })),
        "getByPlaceholder" => Ok(Some(TargetLocator::Placeholder {
            value: first_arg,
            exact,
        })),
        "getByAltText" => Ok(Some(TargetLocator::AltText {
            value: first_arg,
            exact,
        })),
        "getByTitle" => Ok(Some(TargetLocator::Title {
            value: first_arg,
            exact,
        })),
        "getByTestId" => Ok(Some(TargetLocator::TestId { value: first_arg })),
        "locator" => Ok(Some(TargetLocator::Css { value: first_arg })),
        _ => Ok(None),
    }
}

fn parse_quoted_locator_string(input: &str) -> Result<(String, &str), String> {
    let s = input.trim_start();
    let Some(quote) = s.chars().next() else {
        return Err("Expected string literal".to_owned());
    };
    if quote != '"' && quote != '\'' {
        return Err("Expected quoted string literal".to_owned());
    }
    let mut out = String::new();
    let mut chars = s[quote.len_utf8()..].char_indices();
    while let Some((idx, ch)) = chars.next() {
        if ch == quote {
            let rest = &s[quote.len_utf8() + idx + ch.len_utf8()..];
            return Ok((out, rest));
        }
        if ch == '\\' {
            let Some((_, esc)) = chars.next() else {
                return Err("Unterminated escape in locator string".to_owned());
            };
            match esc {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                '\'' => out.push('\''),
                other => out.push(other),
            }
        } else {
            out.push(ch);
        }
    }
    Err("Unterminated string literal in locator".to_owned())
}

fn match_locator_text(candidate: &str, expected: &str, exact: bool, normalize_ws: bool) -> bool {
    let cand = if normalize_ws {
        collapse_whitespace(candidate)
    } else {
        candidate.to_owned()
    };
    let exp = if normalize_ws {
        collapse_whitespace(expected)
    } else {
        expected.to_owned()
    };
    if exact {
        cand == exp
    } else {
        cand.to_ascii_lowercase()
            .contains(&exp.to_ascii_lowercase())
    }
}

fn walk_tree(tree: &DocumentTree, root: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        out.push(id);
        if let Ok(node) = tree.get(id) {
            for &child in node.children.iter().rev() {
                stack.push(child);
            }
        }
    }
    out
}

pub fn resolve_target_locator(
    tree: &DocumentTree,
    layout: &LayoutTree,
    locator: &TargetLocator,
) -> Result<Vec<NodeId>, String> {
    match locator {
        TargetLocator::Css { value } => {
            DocumentQueries::query_selector_all(tree, tree.root(), value).map_err(|e| e.to_string())
        }
        TargetLocator::TestId { value } => {
            let mut out = Vec::new();
            for node_id in walk_tree(tree, tree.root()) {
                if let Ok(node) = tree.get(node_id) {
                    if node.kind == NodeKind::Element
                        && node.get_attribute("data-testid") == Some(value.as_str())
                    {
                        out.push(node_id);
                    }
                }
            }
            Ok(out)
        }
        TargetLocator::Placeholder { value, exact } => {
            let mut out = Vec::new();
            for node_id in walk_tree(tree, tree.root()) {
                if let Ok(node) = tree.get(node_id) {
                    if node.kind == NodeKind::Element
                        && let Some(attr) = node.get_attribute("placeholder")
                        && match_locator_text(attr, value, *exact, false)
                    {
                        out.push(node_id);
                    }
                }
            }
            Ok(out)
        }
        TargetLocator::AltText { value, exact } => {
            let mut out = Vec::new();
            for node_id in walk_tree(tree, tree.root()) {
                if let Ok(node) = tree.get(node_id) {
                    if node.kind == NodeKind::Element
                        && let Some(attr) = node.get_attribute("alt")
                        && match_locator_text(attr, value, *exact, false)
                    {
                        out.push(node_id);
                    }
                }
            }
            Ok(out)
        }
        TargetLocator::Title { value, exact } => {
            let mut out = Vec::new();
            for node_id in walk_tree(tree, tree.root()) {
                if let Ok(node) = tree.get(node_id) {
                    if node.kind == NodeKind::Element
                        && let Some(attr) = node.get_attribute("title")
                        && match_locator_text(attr, value, *exact, false)
                    {
                        out.push(node_id);
                    }
                }
            }
            Ok(out)
        }
        TargetLocator::Role { role, name, exact } => {
            let mut out = Vec::new();
            for node_id in walk_tree(tree, tree.root()) {
                if is_subtree_hidden(tree, layout, node_id) {
                    continue;
                }
                if let Ok(node) = tree.get(node_id) {
                    if node.kind != NodeKind::Element {
                        continue;
                    }
                    let tag = node.tag_name.to_ascii_lowercase();
                    if let Some(inferred) = infer_role(tree, node_id, &tag) {
                        if inferred == *role {
                            if let Some(expected_name) = name {
                                let actual_name =
                                    compute_accessible_name(tree, layout, node_id, &tag);
                                if match_locator_text(&actual_name, expected_name, *exact, true) {
                                    out.push(node_id);
                                }
                            } else {
                                out.push(node_id);
                            }
                        }
                    }
                }
            }
            Ok(out)
        }
        TargetLocator::Label { value, exact } => {
            let mut out = Vec::new();
            for node_id in walk_tree(tree, tree.root()) {
                if is_subtree_hidden(tree, layout, node_id) {
                    continue;
                }
                let Ok(node) = tree.get(node_id) else {
                    continue;
                };
                if node.kind != NodeKind::Element {
                    continue;
                }
                let tag = node.tag_name.to_ascii_lowercase();
                if !matches!(tag.as_str(), "input" | "textarea" | "select" | "button")
                    && node.get_attribute("aria-label").is_none()
                    && node.get_attribute("aria-labelledby").is_none()
                {
                    continue;
                }
                let acc_name = compute_accessible_name(tree, layout, node_id, &tag);
                if !acc_name.is_empty() && match_locator_text(&acc_name, value, *exact, true) {
                    out.push(node_id);
                }
            }
            Ok(out)
        }
        TargetLocator::Text { value, exact } => {
            let mut candidates = Vec::new();
            for node_id in walk_tree(tree, tree.root()) {
                if is_subtree_hidden(tree, layout, node_id) {
                    continue;
                }
                let Ok(node) = tree.get(node_id) else {
                    continue;
                };
                if node.kind != NodeKind::Element {
                    continue;
                }
                let tag = node.tag_name.to_ascii_lowercase();
                if matches!(
                    tag.as_str(),
                    "html" | "head" | "body" | "script" | "style" | "noscript"
                ) {
                    continue;
                }
                let txt = if tag == "input"
                    && matches!(
                        node.get_attribute("type")
                            .unwrap_or("text")
                            .to_ascii_lowercase()
                            .as_str(),
                        "button" | "submit" | "reset"
                    ) {
                    tree.control_value(node_id).unwrap_or_default()
                } else {
                    extract_visible_text_from_node(tree, layout, node_id)
                };
                if match_locator_text(&txt, value, *exact, true) {
                    candidates.push(node_id);
                }
            }
            // Filter out ancestor elements whose child element also matched
            let mut leaf_matches = Vec::new();
            for &id in &candidates {
                let has_matching_descendant = candidates
                    .iter()
                    .any(|&other| other != id && tree.contains(id, other));
                if !has_matching_descendant {
                    leaf_matches.push(id);
                }
            }
            Ok(leaf_matches)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractedTableCell {
    pub text: String,
    pub is_header: bool,
    pub colspan: usize,
    pub rowspan: usize,
    pub scope: Option<String>,
    pub headers: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractedTableRow {
    pub section: String,
    pub cells: Vec<ExtractedTableCell>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractedTable {
    pub node_id: NodeId,
    pub kind: String,
    pub id: Option<String>,
    pub caption: Option<String>,
    pub headers: Vec<String>,
    pub rows: Vec<ExtractedTableRow>,
}

impl ExtractedTable {
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        if let Some(cap) = &self.caption {
            if !cap.is_empty() {
                out.push_str(&format!("**{cap}**\n\n"));
            }
        }
        let cols = self
            .rows
            .iter()
            .map(|r| r.cells.len())
            .max()
            .unwrap_or(self.headers.len());
        if cols == 0 {
            return out;
        }
        if !self.headers.is_empty() {
            let mut h_cells = self.headers.clone();
            while h_cells.len() < cols {
                h_cells.push(String::new());
            }
            out.push_str(&format!("| {} |\n", h_cells.join(" | ")));
            let sep = vec!["---"; cols].join(" | ");
            out.push_str(&format!("| {sep} |\n"));
        }
        for (idx, row) in self.rows.iter().enumerate() {
            if idx == 0 && !self.headers.is_empty() && row.cells.iter().all(|c| c.is_header) {
                continue;
            }
            let mut vals: Vec<String> = row.cells.iter().map(|c| c.text.clone()).collect();
            while vals.len() < cols {
                vals.push(String::new());
            }
            out.push_str(&format!("| {} |\n", vals.join(" | ")));
            if idx == 0 && self.headers.is_empty() {
                let sep = vec!["---"; cols].join(" | ");
                out.push_str(&format!("| {sep} |\n"));
            }
        }
        out.trim_end().to_owned()
    }
}

pub fn extract_tables(tree: &DocumentTree, layout: &LayoutTree) -> Vec<ExtractedTable> {
    let mut tables = Vec::new();
    for node_id in walk_tree(tree, tree.root()) {
        if is_subtree_hidden(tree, layout, node_id) {
            continue;
        }
        let Ok(node) = tree.get(node_id) else {
            continue;
        };
        if node.kind != NodeKind::Element {
            continue;
        }
        let tag = node.tag_name.to_ascii_lowercase();
        let role = node
            .get_attribute("role")
            .map(|r| r.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let is_native_table = tag == "table";
        let is_aria_table =
            !is_native_table && matches!(role.as_str(), "table" | "grid" | "treegrid");
        if !is_native_table && !is_aria_table {
            continue;
        }
        let kind = if is_native_table {
            "native-table-source-v1".to_owned()
        } else {
            "native-aria-table-source-v1".to_owned()
        };
        let id = node.get_attribute("id").map(str::to_owned);
        let mut caption = node
            .get_attribute("aria-label")
            .map(collapse_whitespace)
            .filter(|s| !s.is_empty());
        let mut rows = Vec::new();
        collect_table_rows(tree, layout, node_id, "body", &mut caption, &mut rows);
        let headers = rows
            .first()
            .filter(|r| r.cells.iter().any(|c| c.is_header))
            .map(|r| r.cells.iter().map(|c| c.text.clone()).collect())
            .unwrap_or_default();
        tables.push(ExtractedTable {
            node_id,
            kind,
            id,
            caption,
            headers,
            rows,
        });
    }
    tables
}

fn collect_table_rows(
    tree: &DocumentTree,
    layout: &LayoutTree,
    parent_id: NodeId,
    current_section: &str,
    caption: &mut Option<String>,
    rows: &mut Vec<ExtractedTableRow>,
) {
    let Ok(parent) = tree.get(parent_id) else {
        return;
    };
    let children = parent.children.clone();
    for child_id in children {
        let Ok(child) = tree.get(child_id) else {
            continue;
        };
        if child.kind != NodeKind::Element {
            continue;
        }
        let tag = child.tag_name.to_ascii_lowercase();
        let role = child
            .get_attribute("role")
            .map(|r| r.trim().to_ascii_lowercase())
            .unwrap_or_default();
        if tag == "caption" && caption.is_none() {
            let text = collapse_whitespace(&extract_visible_text_from_node(tree, layout, child_id));
            if !text.is_empty() {
                *caption = Some(text);
            }
            continue;
        }
        if matches!(tag.as_str(), "thead" | "tbody" | "tfoot") || role == "rowgroup" {
            let sec = match tag.as_str() {
                "thead" => "head",
                "tfoot" => "foot",
                _ => "body",
            };
            collect_table_rows(tree, layout, child_id, sec, caption, rows);
            continue;
        }
        if tag == "tr" || role == "row" {
            let mut cells = Vec::new();
            for cell_id in &child.children {
                if let Ok(cell_node) = tree.get(*cell_id) {
                    if cell_node.kind != NodeKind::Element {
                        continue;
                    }
                    let ctag = cell_node.tag_name.to_ascii_lowercase();
                    let crole = cell_node
                        .get_attribute("role")
                        .map(|r| r.trim().to_ascii_lowercase())
                        .unwrap_or_default();
                    let is_header =
                        ctag == "th" || matches!(crole.as_str(), "columnheader" | "rowheader");
                    let is_cell =
                        is_header || ctag == "td" || matches!(crole.as_str(), "cell" | "gridcell");
                    if !is_cell {
                        continue;
                    }
                    let colspan = cell_node
                        .get_attribute("colspan")
                        .or_else(|| cell_node.get_attribute("aria-colspan"))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .filter(|&v| v >= 1)
                        .unwrap_or(1);
                    let rowspan = cell_node
                        .get_attribute("rowspan")
                        .or_else(|| cell_node.get_attribute("aria-rowspan"))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .filter(|&v| v >= 1)
                        .unwrap_or(1);
                    let scope = cell_node.get_attribute("scope").map(str::to_owned);
                    let headers = cell_node.get_attribute("headers").map(str::to_owned);
                    let text = collapse_whitespace(&extract_visible_text_from_node(
                        tree, layout, *cell_id,
                    ));
                    cells.push(ExtractedTableCell {
                        text,
                        is_header,
                        colspan,
                        rowspan,
                        scope,
                        headers,
                    });
                }
            }
            if !cells.is_empty() {
                rows.push(ExtractedTableRow {
                    section: current_section.to_owned(),
                    cells,
                });
            }
        }
    }
}
impl PageSnapshot {
    pub fn find_in_snapshot(
        &self,
        query: &str,
        options: &SnapshotSearchOptions,
    ) -> SnapshotSearchResult {
        struct FlatEntry {
            line: usize,
            ref_id: String,
            text: String,
            path: Vec<String>,
        }

        fn flatten_nodes(
            nodes: &[AccessibilityNode],
            ancestors: &mut Vec<String>,
            entries: &mut Vec<FlatEntry>,
        ) {
            for node in nodes {
                let line_no = entries.len() + 1;
                let ref_id = node
                    .ref_id
                    .clone()
                    .unwrap_or_else(|| format!("@n{}", node.node_id));
                let label = if node.name.is_empty() {
                    node.role.clone()
                } else {
                    format!("{}: {}", node.role, node.name)
                };
                entries.push(FlatEntry {
                    line: line_no,
                    ref_id: ref_id.clone(),
                    text: label,
                    path: ancestors.clone(),
                });
                ancestors.push(ref_id);
                flatten_nodes(&node.children, ancestors, entries);
                ancestors.pop();
            }
        }

        let mut flat = Vec::new();
        let mut ancestors = Vec::new();
        flatten_nodes(&self.nodes, &mut ancestors, &mut flat);

        let needle = if options.case_sensitive {
            query.to_owned()
        } else {
            query.to_ascii_lowercase()
        };

        let mut matches = Vec::new();
        let mut matched_total = 0usize;
        let mut used_bytes = 0usize;
        let mut truncated = false;

        for (idx, entry) in flat.iter().enumerate() {
            let haystack = if options.case_sensitive {
                entry.text.clone()
            } else {
                entry.text.to_ascii_lowercase()
            };
            if !needle.is_empty() && haystack.contains(&needle) {
                matched_total += 1;
                if matches.len() >= options.max_results {
                    truncated = true;
                    continue;
                }
                let start = idx.saturating_sub(options.context);
                let end = (idx + options.context + 1).min(flat.len());
                let mut ctx = Vec::new();
                for item in &flat[start..end] {
                    ctx.push(SnapshotSearchContextLine {
                        line: item.line,
                        ref_id: item.ref_id.clone(),
                        text: item.text.clone(),
                    });
                }
                let cost: usize = ctx.iter().map(|c| c.text.len() + 24).sum();
                if used_bytes + cost > options.max_bytes {
                    truncated = true;
                    continue;
                }
                used_bytes += cost;
                matches.push(SnapshotSearchMatch {
                    ref_id: entry.ref_id.clone(),
                    line: entry.line,
                    path: entry.path.clone(),
                    context: ctx,
                });
            }
        }

        SnapshotSearchResult {
            matched: matched_total,
            scanned_entries: flat.len(),
            matches,
            truncated,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratedLocator {
    pub node_id: NodeId,
    pub locator: String,
    pub strategy: String,
    pub structural: bool,
}

pub fn generate_playwright_locator(
    tree: &DocumentTree,
    layout: &LayoutTree,
    target_id: NodeId,
) -> Option<GeneratedLocator> {
    let node = tree.get(target_id).ok()?;
    if node.kind != NodeKind::Element {
        return None;
    }
    let tag = node.tag_name.to_ascii_lowercase();

    let check_unique = |expr: &str, strategy: &str| -> Option<GeneratedLocator> {
        let parsed = parse_target_locator(expr).ok()??;
        let matches = resolve_target_locator(tree, layout, &parsed).ok()?;
        if matches.len() == 1 && matches[0] == target_id {
            Some(GeneratedLocator {
                node_id: target_id,
                locator: expr.to_owned(),
                strategy: strategy.to_owned(),
                structural: strategy == "path",
            })
        } else {
            None
        }
    };

    if let Some(tid) = node
        .get_attribute("data-testid")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let expr = format!("getByTestId('{}')", tid.replace('\'', "\\'"));
        if let Some(res) = check_unique(&expr, "test-id") {
            return Some(res);
        }
    }
    if let Some(role) = infer_role(tree, target_id, &tag) {
        let name = compute_accessible_name(tree, layout, target_id, &tag);
        if !name.is_empty() {
            let expr = format!(
                "getByRole('{}', {{ name: '{}', exact: true }})",
                role,
                name.replace('\'', "\\'")
            );
            if let Some(res) = check_unique(&expr, "role") {
                return Some(res);
            }
        }
    }
    if let Some(id) = node
        .get_attribute("id")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let expr = format!("locator('#{}')", id.replace('\'', "\\'"));
        if let Some(res) = check_unique(&expr, "id") {
            return Some(res);
        }
    }
    if let Some(ph) = node
        .get_attribute("placeholder")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let expr = format!(
            "getByPlaceholder('{}', {{ exact: true }})",
            ph.replace('\'', "\\'")
        );
        if let Some(res) = check_unique(&expr, "placeholder") {
            return Some(res);
        }
    }
    if let Some(alt) = node
        .get_attribute("alt")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let expr = format!(
            "getByAltText('{}', {{ exact: true }})",
            alt.replace('\'', "\\'")
        );
        if let Some(res) = check_unique(&expr, "alt-text") {
            return Some(res);
        }
    }
    if let Some(title) = node
        .get_attribute("title")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let expr = format!(
            "getByTitle('{}', {{ exact: true }})",
            title.replace('\'', "\\'")
        );
        if let Some(res) = check_unique(&expr, "title") {
            return Some(res);
        }
    }

    // Structural CSS path fallback
    let mut segments = Vec::new();
    let mut cur = Some(target_id);
    while let Some(cid) = cur {
        let Ok(cnode) = tree.get(cid) else {
            break;
        };
        if cnode.kind != NodeKind::Element {
            break;
        }
        let ctag = cnode.tag_name.to_ascii_lowercase();
        if ctag == "html" {
            segments.push("html".to_owned());
            break;
        }
        let mut nth = 1usize;
        if let Some(pid) = cnode.parent {
            if let Ok(pnode) = tree.get(pid) {
                let mut idx = 0usize;
                for &sib in &pnode.children {
                    if let Ok(snode) = tree.get(sib) {
                        if snode.kind == NodeKind::Element {
                            idx += 1;
                            if sib == cid {
                                nth = idx;
                                break;
                            }
                        }
                    }
                }
            }
        }
        segments.push(format!("{ctag}:nth-child({nth})"));
        cur = cnode.parent;
    }
    segments.reverse();
    let path_sel = segments.join(" > ");
    Some(GeneratedLocator {
        node_id: target_id,
        locator: format!("locator('{path_sel}')"),
        strategy: "path".to_owned(),
        structural: true,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownSourceHeading {
    pub level: u8,
    pub title: String,
    pub start_line: usize,
    pub end_line: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownSourceOutline {
    pub total_lines: usize,
    pub leading_metadata_lines: usize,
    pub entries: Vec<MarkdownSourceHeading>,
}

pub fn discover_markdown_outline(source: &str) -> MarkdownSourceOutline {
    let lines: Vec<&str> = source.lines().collect();
    let total_lines = lines.len();
    let mut leading_metadata_lines = 0usize;
    if let Some(&first) = lines.first() {
        let trimmed = first.trim_start_matches('\u{feff}').trim();
        if trimmed == "---" || trimmed == "+++" {
            for (idx, &line) in lines.iter().enumerate().skip(1).take(128) {
                let t = line.trim();
                if t == trimmed || (trimmed == "---" && t == "...") {
                    leading_metadata_lines = idx + 1;
                    break;
                }
            }
        }
    }

    let mut entries: Vec<MarkdownSourceHeading> = Vec::new();
    let mut in_fence = false;
    for (idx, &raw_line) in lines.iter().enumerate().skip(leading_metadata_lines) {
        let line_no = idx + 1;
        let trimmed = raw_line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let hashes = trimmed.chars().take_while(|&c| c == '#').count();
        if (1..=6).contains(&hashes) {
            let after = &trimmed[hashes..];
            if after.starts_with([' ', '\t']) {
                let title = after
                    .trim()
                    .trim_end_matches('#')
                    .trim()
                    .chars()
                    .take(128)
                    .collect::<String>();
                if !title.is_empty() {
                    let lvl = hashes as u8;
                    for prev in entries.iter_mut().rev() {
                        if prev.end_line == total_lines && prev.level >= lvl {
                            prev.end_line = line_no.saturating_sub(1);
                        }
                    }
                    entries.push(MarkdownSourceHeading {
                        level: lvl,
                        title,
                        start_line: line_no,
                        end_line: total_lines,
                    });
                    if entries.len() >= 128 {
                        break;
                    }
                }
            }
        }
    }

    MarkdownSourceOutline {
        total_lines,
        leading_metadata_lines,
        entries,
    }
}

pub fn extract_heading_section_markdown(
    tree: &DocumentTree,
    layout: &LayoutTree,
    heading_title_query: &str,
) -> Option<String> {
    let full_md = render_page_as_markdown(tree, layout, &MarkdownRenderOptions::default());
    let outline = discover_markdown_outline(&full_md);
    let needle = heading_title_query.trim().to_ascii_lowercase();
    let target = outline
        .entries
        .iter()
        .find(|h| h.title.to_ascii_lowercase().contains(&needle))?;
    let lines: Vec<&str> = full_md.lines().collect();
    let start_idx = target.start_line.saturating_sub(1);
    let end_idx = target.end_line.min(lines.len());
    Some(lines[start_idx..end_idx].join("\n").trim().to_owned())
}

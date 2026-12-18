use crate::StyleProperties;
use std::collections::BTreeMap;

use agent_browser_dom::{DocumentQueries, DocumentTree, NodeId, NodeKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextTransform {
    None,
    Uppercase,
    Lowercase,
    Capitalize,
    FullWidth,
}

impl TextTransform {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "uppercase" => Self::Uppercase,
            "lowercase" => Self::Lowercase,
            "capitalize" => Self::Capitalize,
            "full-width" => Self::FullWidth,
            _ => Self::None,
        }
    }
}

pub fn apply_text_transform(text: &str, transform: TextTransform) -> String {
    match transform {
        TextTransform::None => text.to_owned(),
        TextTransform::Uppercase => text.to_uppercase(),
        TextTransform::Lowercase => text.to_lowercase(),
        TextTransform::Capitalize => {
            let mut out = String::with_capacity(text.len());
            let mut prev_is_word = false;
            for ch in text.chars() {
                if ch.is_alphabetic() || ch.is_numeric() {
                    if !prev_is_word {
                        if let Some(title_mapped) = unicode_titlecase_mapping(ch) {
                            out.push_str(title_mapped);
                        } else {
                            for u in ch.to_uppercase() {
                                out.push(u);
                            }
                        }
                    } else {
                        out.push(ch);
                    }
                    prev_is_word = true;
                } else {
                    out.push(ch);
                    prev_is_word = false;
                }
            }
            out
        }
        TextTransform::FullWidth => text
            .chars()
            .map(|ch| match ch {
                ' ' => '\u{3000}',
                '!'..='~' => char::from_u32((ch as u32) - 0x21 + 0xFF01).unwrap_or(ch),
                other => other,
            })
            .collect(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display {
    Block,
    Inline,
    InlineBlock,
    Flex,
    Grid,
    Table,
    TableRow,
    TableRowGroup,
    TableHeaderGroup,
    TableFooterGroup,
    TableCell,
    TableCaption,
    None,
}

impl Display {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "block" | "list-item" => Some(Self::Block),
            "inline" => Some(Self::Inline),
            "inline-block" => Some(Self::InlineBlock),
            "flex" | "inline-flex" => Some(Self::Flex),
            "grid" | "inline-grid" => Some(Self::Grid),
            "table" => Some(Self::Table),
            "table-row" => Some(Self::TableRow),
            "table-row-group" => Some(Self::TableRowGroup),
            "table-header-group" => Some(Self::TableHeaderGroup),
            "table-footer-group" => Some(Self::TableFooterGroup),
            "table-cell" => Some(Self::TableCell),
            "table-caption" => Some(Self::TableCaption),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    Visible,
    Hidden,
    Collapse,
}

impl Visibility {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "visible" => Some(Self::Visible),
            "hidden" => Some(Self::Hidden),
            "collapse" => Some(Self::Collapse),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

impl Position {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "static" => Some(Self::Static),
            "relative" => Some(Self::Relative),
            "absolute" => Some(Self::Absolute),
            "fixed" => Some(Self::Fixed),
            "sticky" => Some(Self::Sticky),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlexDirection {
    Row,
    Column,
}

impl FlexDirection {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "row" | "row-reverse" => Some(Self::Row),
            "column" | "column-reverse" => Some(Self::Column),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EdgeSizes {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl EdgeSizes {
    pub fn horizontal(&self) -> f32 {
        self.left + self.right
    }

    pub fn vertical(&self) -> f32 {
        self.top + self.bottom
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComputedStyle {
    pub display: Display,
    pub visibility: Visibility,
    pub position: Position,
    pub flex_direction: FlexDirection,
    pub flex_grow: f32,
    pub flex_basis: Option<f32>,
    pub border_box: bool,
    pub width_pct: Option<f32>,
    pub height_pct: Option<f32>,
    pub grid_columns: usize,
    pub gap: f32,
    pub row_gap: f32,
    pub column_gap: f32,
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub min_width: f32,
    pub min_height: f32,
    pub max_width: Option<f32>,
    pub max_height: Option<f32>,
    pub top: Option<f32>,
    pub left: Option<f32>,
    pub margin: EdgeSizes,
    pub padding: EdgeSizes,
    pub border: EdgeSizes,
    pub font_size: f32,
    pub root_font_size: f32,
    pub color: String,
    pub background_color: String,
    pub opacity: f32,
    pub properties: StyleProperties,
}

impl Default for ComputedStyle {
    fn default() -> Self {
        Self {
            display: Display::Block,
            visibility: Visibility::Visible,
            position: Position::Static,
            flex_direction: FlexDirection::Row,
            flex_grow: 0.0,
            flex_basis: None,
            border_box: false,
            width_pct: None,
            height_pct: None,
            grid_columns: 1,
            gap: 0.0,
            row_gap: 0.0,
            column_gap: 0.0,
            width: None,
            height: None,
            min_width: 0.0,
            min_height: 0.0,
            max_width: None,
            max_height: None,
            top: None,
            left: None,
            margin: EdgeSizes::default(),
            padding: EdgeSizes::default(),
            border: EdgeSizes::default(),
            font_size: 16.0,
            root_font_size: 16.0,
            color: "rgb(0, 0, 0)".to_owned(),
            background_color: "rgba(0, 0, 0, 0)".to_owned(),
            opacity: 1.0,
            properties: StyleProperties::default(),
        }
    }
}

impl ComputedStyle {
    pub fn has_zero_scale_transform(&self) -> bool {
        self.properties.get("transform").is_some_and(|raw| {
            let lower = raw.to_ascii_lowercase().replace(' ', "");
            lower.contains("scale(0)")
                || lower.contains("scalex(0)")
                || lower.contains("scaley(0)")
                || lower.contains("scale(0,")
                || lower.contains("scale(1,0)")
                || lower.contains("scale3d(0,")
                || lower.contains("scale3d(1,0,")
        })
    }

    pub fn is_visible(&self) -> bool {
        self.display != Display::None
            && self.visibility == Visibility::Visible
            && self.opacity > 0.0
    }

    pub fn is_bold(&self) -> bool {
        let Some(raw) = self.properties.get("font-weight") else {
            return false;
        };
        let lower = raw.trim().to_ascii_lowercase();
        if matches!(lower.as_str(), "bold" | "bolder") {
            return true;
        }
        lower.parse::<u16>().is_ok_and(|w| w >= 600)
    }

    pub fn get_property_value(&self, name: &str) -> String {
        let trimmed = name.trim();
        if trimmed.starts_with("--") {
            return self.properties.get(trimmed).map(|value| {
                if value.is_empty() { " ".to_owned() } else { value.clone() }
            }).unwrap_or_default();
        }
        let key = trimmed.to_ascii_lowercase();
        match key.as_str() {
            "display" => {
                return match self.display {
                    Display::Block => "block".to_owned(),
                    Display::Inline => "inline".to_owned(),
                    Display::InlineBlock => "inline-block".to_owned(),
                    Display::Flex => "flex".to_owned(),
                    Display::Grid => "grid".to_owned(),
                    Display::Table => "table".to_owned(),
                    Display::TableRow => "table-row".to_owned(),
                    Display::TableRowGroup => "table-row-group".to_owned(),
                    Display::TableHeaderGroup => "table-header-group".to_owned(),
                    Display::TableFooterGroup => "table-footer-group".to_owned(),
                    Display::TableCell => "table-cell".to_owned(),
                    Display::TableCaption => "table-caption".to_owned(),
                    Display::None => "none".to_owned(),
                };
            }
            "border" => {
                let value = self.get_property_value("border-top");
                return if ["border-right", "border-bottom", "border-left"]
                    .into_iter()
                    .all(|side| self.get_property_value(side) == value)
                {
                    value
                } else {
                    String::new()
                };
            }
            "border-top" | "border-right" | "border-bottom" | "border-left" => {
                return format!(
                    "{} {} {}",
                    self.get_property_value(&format!("{key}-width")),
                    self.get_property_value(&format!("{key}-style")),
                    self.get_property_value(&format!("{key}-color"))
                );
            }
            "margin" | "border-width" | "border-style" | "border-color" => {
                let suffix = key.strip_prefix("border-");
                let mut values: Vec<_> = ["top", "right", "bottom", "left"]
                    .into_iter()
                    .map(|side| {
                        self.get_property_value(&match suffix {
                            Some(suffix) => format!("border-{side}-{suffix}"),
                            None => format!("margin-{side}"),
                        })
                    })
                    .collect();
                if values[3] == values[1] {
                    values.pop();
                    if values[2] == values[0] {
                        values.pop();
                        if values[1] == values[0] {
                            values.pop();
                        }
                    }
                }
                return values.join(" ");
            }
            "border-top-width" => return format!("{}px", self.border.top),
            "border-right-width" => return format!("{}px", self.border.right),
            "border-bottom-width" => return format!("{}px", self.border.bottom),
            "border-left-width" => return format!("{}px", self.border.left),
            "font-size" => return format!("{}px", self.font_size),
            "color" => return self.color.clone(),
            "background-color" => return self.background_color.clone(),
            _ => {}
        }
        if let Some(val) = self.properties.get(&key) {
            if key.starts_with("border-")
                && key.ends_with("-color")
                && val.eq_ignore_ascii_case("currentcolor")
            {
                return self.color.clone();
            }
            return val.clone();
        }
        match key.as_str() {
            "display" => match self.display {
                Display::Block => "block".to_owned(),
                Display::Inline => "inline".to_owned(),
                Display::InlineBlock => "inline-block".to_owned(),
                Display::Flex => "flex".to_owned(),
                Display::Grid => "grid".to_owned(),
                Display::Table => "table".to_owned(),
                Display::TableRow => "table-row".to_owned(),
                Display::TableRowGroup => "table-row-group".to_owned(),
                Display::TableHeaderGroup => "table-header-group".to_owned(),
                Display::TableFooterGroup => "table-footer-group".to_owned(),
                Display::TableCell => "table-cell".to_owned(),
                Display::TableCaption => "table-caption".to_owned(),
                Display::None => "none".to_owned(),
            },
            "visibility" => match self.visibility {
                Visibility::Visible => "visible".to_owned(),
                Visibility::Hidden => "hidden".to_owned(),
                Visibility::Collapse => "collapse".to_owned(),
            },
            "position" => match self.position {
                Position::Static => "static".to_owned(),
                Position::Relative => "relative".to_owned(),
                Position::Absolute => "absolute".to_owned(),
                Position::Fixed => "fixed".to_owned(),
                Position::Sticky => "sticky".to_owned(),
            },
            "color" => self.color.clone(),
            "background-color" => self.background_color.clone(),
            "font-variant" => {
                let values: Vec<_> = crate::FONT_VARIANT_LONGHANDS
                    .iter()
                    .map(|k| self.get_property_value(k))
                    .filter(|v| v != "normal")
                    .collect();
                if values.first().is_some_and(|v| v == "none") && values.len() > 1 {
                    String::new()
                } else if values.is_empty() {
                    "normal".into()
                } else {
                    values.join(" ")
                }
            }
            "border-top-color"
            | "border-right-color"
            | "border-bottom-color"
            | "border-left-color" => self.color.clone(),
            "margin-top" => format!("{}px", self.margin.top),
            "margin-right" => format!("{}px", self.margin.right),
            "margin-bottom" => format!("{}px", self.margin.bottom),
            "margin-left" => format!("{}px", self.margin.left),
            "border-spacing" | "text-indent" => "0px".to_owned(),
            "caption-side" => "top".to_owned(),
            "font-weight" => "400".to_owned(),
            "font-kerning" | "font-optical-sizing" => "auto".to_owned(),
            "font-size-adjust" => "none".to_owned(),
            "font-style"
            | "font-stretch"
            | "font-variant-caps"
            | "font-variant-ligatures"
            | "font-variant-numeric"
            | "font-variant-east-asian"
            | "font-variant-alternates"
            | "font-variant-position"
            | "font-variant-emoji"
            | "font-feature-settings"
            | "font-variation-settings"
            | "font-language-override"
            | "line-height" => "normal".to_owned(),
            "font-family" => "serif".to_owned(),
            "opacity" => format!("{}", self.opacity),
            "width" => self
                .width
                .map_or_else(|| "auto".to_owned(), |w| format!("{w}px")),
            "height" => self
                .height
                .map_or_else(|| "auto".to_owned(), |h| format!("{h}px")),
            "overflow-x" | "overflow-y" => self
                .properties
                .get("overflow")
                .cloned()
                .unwrap_or_else(|| "visible".to_owned()),
            "overflow" => "visible".to_owned(),
            "box-sizing" => if self.border_box {
                "border-box"
            } else {
                "content-box"
            }
            .to_owned(),
            "direction" => "ltr".to_owned(),
            "pointer-events" => "auto".to_owned(),
            "outline-width" | "outline-offset" | "border-width" => "0px".to_owned(),
            "border-top-style"
            | "border-right-style"
            | "border-bottom-style"
            | "border-left-style"
            | "outline-style"
            | "border-style"
            | "animation-name"
            | "transform"
            | "max-width"
            | "max-height"
            | "float"
            | "clear" => "none".to_owned(),
            _ => String::new(),
        }
    }
}

#[derive(Clone, Debug)]
struct CssDeclaration {
    property: String,
    value: String,
    important: bool,
    border: Option<Vec<(&'static str, String)>>,
}

#[derive(Clone, Debug)]
struct CssRule {
    selector: String,
    parsed: Vec<agent_browser_dom::selectors::ComplexSelector>,
    declarations: Vec<CssDeclaration>,
    order: usize,
    layer_order: Vec<usize>,
    specificity: agent_browser_dom::Specificity,
}

#[derive(Default)]
struct StylesheetOrder {
    rule: usize,
    anonymous: usize,
    layers: BTreeMap<Vec<String>, Vec<usize>>,
    child_counts: BTreeMap<Vec<String>, usize>,
}

impl StylesheetOrder {
    fn register_layer(&mut self, parent: &[String], name: &str) -> Vec<String> {
        let mut path = parent.to_vec();
        let parts = if name.trim().is_empty() {
            self.anonymous += 1;
            vec![format!("\0anonymous{}", self.anonymous)]
        } else {
            name.split('.').map(|part| part.trim().to_owned()).collect()
        };
        for part in parts {
            let parent = path.clone();
            path.push(part);
            if !self.layers.contains_key(&path) {
                let mut rank = self.layers.get(&parent).cloned().unwrap_or_default();
                let next = self.child_counts.entry(parent).or_default();
                rank.push(*next);
                *next += 1;
                self.layers.insert(path.clone(), rank);
            }
        }
        path
    }

    fn layer_rank(&self, path: &[String]) -> Vec<usize> {
        let mut rank = self.layers.get(path).cloned().unwrap_or_default();
        // Unlayered declarations sort after sublayers in each enclosing layer.
        // The comparison is reversed for important declarations.
        rank.push(usize::MAX);
        rank
    }
}

#[derive(Default)]
struct StylesheetIndex {
    may_rollback: bool,
    rules: Vec<CssRule>,
    by_id: BTreeMap<String, Vec<usize>>,
    by_class: BTreeMap<String, Vec<usize>>,
    by_tag: BTreeMap<String, Vec<usize>>,
    universal: Vec<usize>,
}

fn extract_rightmost_key(selector: &str) -> (Option<String>, Option<String>, Option<String>) {
    let trimmed = selector.trim();
    if trimmed.is_empty() {
        return (None, None, None);
    }
    let mut last_split = 0usize;
    let mut bracket_depth = 0usize;
    let mut paren_depth = 0usize;
    for (idx, ch) in trimmed.char_indices() {
        match ch {
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            ' ' | '\t' | '\n' | '>' | '+' | '~' if bracket_depth == 0 && paren_depth == 0 => {
                last_split = idx + ch.len_utf8();
            }
            _ => {}
        }
    }
    let right = trimmed[last_split..].trim();
    if right.is_empty() {
        return (None, None, None);
    }
    if right.eq_ignore_ascii_case(":root") || right.eq_ignore_ascii_case(":scope") {
        return (None, None, Some("html".to_owned()));
    }
    let right_lower = right.to_ascii_lowercase();
    if right_lower.starts_with(":is(")
        || right_lower.starts_with(":where(")
        || right_lower.starts_with(":matches(")
        || right_lower.starts_with(":has(")
        || right_lower.starts_with(":not(")
    {
        return (None, None, None);
    }
    let right = right.split('(').next().unwrap_or(right).trim();
    if right.is_empty() {
        return (None, None, None);
    }
    if let Some(hash_pos) = right.find('#') {
        let after = &right[hash_pos + 1..];
        let id_str: String = after
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        if !id_str.is_empty() {
            return (Some(id_str), None, None);
        }
    }
    if let Some(dot_pos) = right.rfind('.') {
        let after = &right[dot_pos + 1..];
        let cls_str: String = after
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        if !cls_str.is_empty() {
            return (None, Some(cls_str), None);
        }
    }
    let tag_str: String = right
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    if !tag_str.is_empty() {
        return (None, None, Some(tag_str.to_ascii_lowercase()));
    }
    (None, None, None)
}

impl StylesheetIndex {
    fn build(rules: Vec<CssRule>) -> Self {
        let mut index = Self {
            may_rollback: rules.iter().any(|r| {
                r.declarations.iter().any(|d| {
                    !d.property.starts_with("--") && crate::cascade::may_rollback(&d.value)
                })
            }),
            rules,
            ..Self::default()
        };
        for (idx, rule) in index.rules.iter().enumerate() {
            let (id_opt, cls_opt, tag_opt) = extract_rightmost_key(&rule.selector);
            if let Some(id) = id_opt {
                index.by_id.entry(id).or_default().push(idx);
            } else if let Some(cls) = cls_opt {
                index.by_class.entry(cls).or_default().push(idx);
            } else if let Some(tag) = tag_opt {
                index.by_tag.entry(tag).or_default().push(idx);
            } else {
                index.universal.push(idx);
            }
        }
        index
    }
}

pub fn compute_styles(tree: &DocumentTree) -> BTreeMap<NodeId, ComputedStyle> {
    compute_styles_with_viewport(tree, 1280.0, 720.0)
}

pub fn compute_styles_with_viewport(
    tree: &DocumentTree,
    viewport_w: f32,
    viewport_h: f32,
) -> BTreeMap<NodeId, ComputedStyle> {
    let index = cached_stylesheet_index(tree, viewport_w, viewport_h);
    let mut styles = BTreeMap::new();
    let root = tree.root();
    compute_node_style_recursive(
        tree,
        root,
        None,
        &index,
        viewport_w,
        viewport_h,
        &mut styles,
    );
    styles
}

pub fn compute_style_for_node_with_viewport(
    tree: &DocumentTree,
    node_id: NodeId,
    viewport_w: f32,
    viewport_h: f32,
) -> Option<ComputedStyle> {
    let target_node = tree.get(node_id).ok()?;
    if target_node.kind != NodeKind::Element {
        return None;
    }
    let mut chain = Vec::with_capacity(16);
    let mut cur = Some(node_id);
    while let Some(id) = cur {
        chain.push(id);
        let node = tree.get(id).ok()?;
        cur = tree.assigned_slot(node).or(node.parent);
    }
    if chain.last().copied() != Some(tree.root()) {
        return None;
    }
    chain.reverse();
    let index = cached_stylesheet_index(tree, viewport_w, viewport_h);
    let mut current_style: Option<ComputedStyle> = None;
    for (idx, &id) in chain.iter().enumerate() {
        let node = tree.get(id).ok()?;
        let is_target = idx + 1 == chain.len();
        if !is_target
            && node.tag_name == "slot"
            && node.is_html_element()
            && tree.get(chain[idx + 1]).ok()?.parent == Some(id)
            && !tree.assigned_nodes(id).is_empty()
        {
            return None;
        }
        if node.kind == NodeKind::Element {
            let (style, skip_children) = compute_single_element_style(
                tree,
                id,
                node,
                current_style.as_ref(),
                &index,
                viewport_w,
                viewport_h,
            );
            if skip_children && !is_target {
                return None;
            }
            current_style = Some(style);
        } else if current_style.is_none() {
            current_style = Some(ComputedStyle::default());
        }
    }
    current_style
}

struct CachedStylesheetEntry {
    tree_id: u64,
    source_revision: u64,
    vw_bits: u32,
    vh_bits: u32,
    coarse_pointer: bool,
    style_texts: Vec<String>,
    index: std::rc::Rc<StylesheetIndex>,
}

thread_local! {
    static STYLESHEET_INDEX_CACHE: std::cell::RefCell<Vec<CachedStylesheetEntry>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn cached_stylesheet_index(
    tree: &DocumentTree,
    viewport_w: f32,
    viewport_h: f32,
) -> std::rc::Rc<StylesheetIndex> {
    let vw_bits = viewport_w.to_bits();
    let vh_bits = viewport_h.to_bits();
    let coarse_pointer = tree
        .document_element()
        .ok()
        .flatten()
        .and_then(|doc_el| {
            tree.get_attribute(doc_el, "data-touch-emulation")
                .ok()
                .flatten()
        })
        .as_deref()
        == Some("true");
    let tree_id = tree.tree_id();
    let source_revision = tree.stylesheet_revision();
    if let Some(hit) = STYLESHEET_INDEX_CACHE.with(|cache| {
        cache
            .borrow()
            .iter()
            .find(|entry| {
                entry.tree_id == tree_id
                    && entry.source_revision == source_revision
                    && entry.vw_bits == vw_bits
                    && entry.vh_bits == vh_bits
                    && entry.coarse_pointer == coarse_pointer
            })
            .map(|entry| entry.index.clone())
    }) {
        return hit;
    }
    let style_ids =
        DocumentQueries::query_selector_all(tree, tree.root(), "style, link").unwrap_or_default();
    let mut style_texts = Vec::with_capacity(style_ids.len());
    for id in style_ids {
        let mut inside_noscript = false;
        let mut p = tree.get(id).ok().and_then(|n| n.parent);
        while let Some(pid) = p {
            if let Ok(pn) = tree.get(pid) {
                if pn.tag_name.eq_ignore_ascii_case("noscript") {
                    inside_noscript = true;
                    break;
                }
                p = pn.parent;
            } else {
                break;
            }
        }
        if inside_noscript {
            continue;
        }
        let Ok(node) = tree.get(id) else { continue };
        let css = if node.tag_name == "link" {
            tree.link_stylesheet(id)
                .map(|css| tree.stylesheet_override(id).unwrap_or(css).to_owned())
        } else {
            tree.stylesheet_override(id)
                .map(str::to_owned)
                .or_else(|| tree.text_content(id).ok())
        };
        if let Some(css) = css {
            let media = node.get_attribute("media").unwrap_or("").trim();
            style_texts.push(if media.is_empty() {
                css
            } else {
                format!("@media {media} {{{css}}}")
            });
        }
    }
    if let Some(hit) = STYLESHEET_INDEX_CACHE.with(|cache| {
        let mut borrow = cache.borrow_mut();
        borrow
            .iter_mut()
            .find(|entry| {
                entry.vw_bits == vw_bits
                    && entry.vh_bits == vh_bits
                    && entry.coarse_pointer == coarse_pointer
                    && entry.style_texts == style_texts
            })
            .map(|entry| {
                entry.tree_id = tree_id;
                entry.source_revision = source_revision;
                entry.index.clone()
            })
    }) {
        return hit;
    }
    let mut rules = Vec::new();
    let mut order = StylesheetOrder::default();
    for css_text in &style_texts {
        parse_stylesheet_with_pointer(
            css_text,
            &mut order,
            &mut rules,
            (viewport_w, viewport_h),
            coarse_pointer,
            &[],
            None,
        );
    }
    let built = std::rc::Rc::new(StylesheetIndex::build(rules));
    STYLESHEET_INDEX_CACHE.with(|cache| {
        let mut borrow = cache.borrow_mut();
        if borrow.len() >= 4 {
            borrow.remove(0);
        }
        borrow.push(CachedStylesheetEntry {
            tree_id,
            source_revision,
            vw_bits,
            vh_bits,
            coarse_pointer,
            style_texts,
            index: built.clone(),
        });
    });
    built
}

pub(crate) fn split_top_level_commas(input: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in input.char_indices() {
        match ch {
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            ',' if paren_depth == 0 && bracket_depth == 0 => {
                out.push(&input[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    out.push(&input[start..]);
    out
}

pub fn evaluate_media_query(query: &str, viewport_w: f32, viewport_h: f32) -> bool {
    evaluate_media_query_with_pointer(query, viewport_w, viewport_h, false)
}

pub fn evaluate_media_query_with_pointer(
    query: &str,
    viewport_w: f32,
    viewport_h: f32,
    coarse_pointer: bool,
) -> bool {
    let sub_queries = split_top_level_commas(query);
    sub_queries
        .into_iter()
        .any(|sub| evaluate_single_media_query(sub, viewport_w, viewport_h, coarse_pointer))
}

fn evaluate_single_media_query(
    query: &str,
    viewport_w: f32,
    viewport_h: f32,
    coarse_pointer: bool,
) -> bool {
    let q = query.trim().to_ascii_lowercase();
    // A query-level modifier applies to the entire conjunction, not just its
    // media type. Fresnel uses `not all and (...)` to hide inactive breakpoints.
    let (modifier, rest) = q
        .split_once(char::is_whitespace)
        .map(|(modifier, rest)| (modifier, rest.trim()))
        .unwrap_or((q.as_str(), ""));
    match modifier {
        "not" if !rest.is_empty() => {
            !evaluate_media_conjunction(rest, viewport_w, viewport_h, coarse_pointer)
        }
        "only" if !rest.is_empty() => {
            evaluate_media_conjunction(rest, viewport_w, viewport_h, coarse_pointer)
        }
        "not" | "only" => false,
        _ => evaluate_media_conjunction(&q, viewport_w, viewport_h, coarse_pointer),
    }
}

fn evaluate_media_conjunction(
    q: &str,
    viewport_w: f32,
    viewport_h: f32,
    coarse_pointer: bool,
) -> bool {
    if q.is_empty() || q == "all" || q == "screen" {
        return true;
    }
    if q.starts_with("print") {
        return false;
    }
    for part in q.split("and") {
        let cond = part
            .trim()
            .trim_start_matches("screen")
            .trim_start_matches("all")
            .trim();
        if cond.is_empty() {
            continue;
        }
        if let Some(inner) = cond.strip_prefix('(').and_then(|s| s.strip_suffix(')'))
            && let Some((k, v)) = inner.split_once(':')
        {
            let key = k.trim();
            let val_str = v.trim();
            let px = val_str
                .trim_end_matches("px")
                .trim()
                .parse::<f32>()
                .unwrap_or(0.0);
            match key {
                "min-width" | "min-device-width" if viewport_w < px => return false,
                "max-width" | "max-device-width" if viewport_w > px => return false,
                "min-height" | "min-device-height" if viewport_h < px => return false,
                "max-height" | "max-device-height" if viewport_h > px => return false,
                "pointer" | "any-pointer" => {
                    if coarse_pointer {
                        if val_str != "coarse" && val_str != "fine" {
                            return false;
                        }
                    } else if val_str != "fine" {
                        return false;
                    }
                }
                "hover" | "any-hover" => {
                    if coarse_pointer {
                        if val_str != "none" && val_str != "hover" {
                            return false;
                        }
                    } else if val_str != "hover" {
                        return false;
                    }
                }
                "prefers-reduced-motion" if val_str != "no-preference" => return false,
                _ => {}
            }
        }
    }
    true
}

fn parse_stylesheet_with_pointer(
    css: &str,
    order: &mut StylesheetOrder,
    out: &mut Vec<CssRule>,
    viewport: (f32, f32),
    coarse_pointer: bool,
    layer: &[String],
    parent: Option<&str>,
) {
    let mut pos = 0usize;
    let mut pending = 0usize;
    let bytes = css.as_bytes();
    while pos < bytes.len() {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let start = pos;
        let Some((open_idx, delimiter)) = css_rule_boundary(css, pos) else {
            break;
        };
        let header = &css[pos..open_idx];
        let header = if header.contains("/*") {
            std::borrow::Cow::Owned(strip_css_comments(header))
        } else {
            std::borrow::Cow::Borrowed(header)
        };
        let header = header.trim();
        if delimiter == b';' {
            pos = open_idx + 1;
            if let Some(names) = layer_prelude(header) {
                if let Some(parent) = parent {
                    append_style_rule(parent, &css[pending..start], order, out, layer);
                }
                pending = pos;
                // Layer statements are not valid inside a style rule.
                if parent.is_none() {
                    for name in names.split(',').filter(|name| !name.trim().is_empty()) {
                        order.register_layer(layer, name);
                    }
                }
            }
            continue;
        }
        let (body_end, end) = css_block_end(css, open_idx);
        let body = &css[open_idx + 1..body_end];
        pos = end;
        // Braces in a custom property's value are a component block, not a rule.
        if parent.is_some()
            && header.split_once(':').is_some_and(|(name, _)| {
                crate::css_variables::identifier(name).is_some_and(|n| n.starts_with("--"))
            })
        {
            continue;
        }
        if let Some(parent) = parent {
            append_style_rule(parent, &css[pending..start], order, out, layer);
        }
        pending = pos;

        if let Some(media_cond) = header.strip_prefix("@media") {
            if evaluate_media_query_with_pointer(media_cond, viewport.0, viewport.1, coarse_pointer)
            {
                parse_stylesheet_with_pointer(
                    body,
                    order,
                    out,
                    viewport,
                    coarse_pointer,
                    layer,
                    parent,
                );
            }
            continue;
        }
        if let Some(name) = layer_prelude(header) {
            if name.contains(',') {
                continue;
            }
            let path = order.register_layer(layer, name);
            parse_stylesheet_with_pointer(
                body,
                order,
                out,
                viewport,
                coarse_pointer,
                &path,
                parent,
            );
            continue;
        }
        if header.is_empty() || header.starts_with('@') {
            continue;
        }
        let selector = parent.map(|parent| nested_selector(header, parent));
        let selector = selector.as_deref().unwrap_or(header);
        if body.contains(['{', '@']) {
            parse_stylesheet_with_pointer(
                body,
                order,
                out,
                viewport,
                coarse_pointer,
                layer,
                Some(selector),
            );
        } else {
            append_style_rule(selector, body, order, out, layer);
        }
    }
    if let Some(parent) = parent {
        append_style_rule(parent, &css[pending..], order, out, layer);
    }
}

fn append_style_rule(
    selector: &str,
    body: &str,
    order: &mut StylesheetOrder,
    out: &mut Vec<CssRule>,
    layer: &[String],
) {
    let declarations: Vec<_> = parse_declarations(body)
        .into_iter()
        .map(|(property, value, important)| {
            // Keep variable-dependent declarations for the element's cascade.
            // Literal border grammar and colors are shared by every match.
            let border = (property.starts_with("border")
                && crate::is_border_shorthand(&property)
                && !crate::cascade::may_rollback(&value))
            .then(|| border_declarations(&property, &value).unwrap_or_default());
            CssDeclaration {
                property,
                value,
                important,
                border,
            }
        })
        .collect();
    if declarations.is_empty() {
        return;
    }
    for single_selector in split_top_level_commas(selector) {
        let trimmed = single_selector.trim();
        if !trimmed.is_empty() {
            let Ok(parsed) = agent_browser_dom::parse_selector_list(trimmed) else {
                continue;
            };
            let specificity = parsed
                .iter()
                .map(|c| c.specificity())
                .max()
                .unwrap_or_default();
            out.push(CssRule {
                selector: trimmed.to_owned(),
                parsed,
                declarations: declarations.clone(),
                order: order.rule,
                layer_order: order.layer_rank(layer),
                specificity,
            });
            order.rule += 1;
        }
    }
}

pub(crate) fn nested_selector(selector: &str, parent: &str) -> String {
    split_top_level_commas(selector)
        .into_iter()
        .map(|selector| {
            let mut result = String::new();
            let mut quote = None;
            let mut escaped = false;
            let mut replaced = false;
            for c in selector.chars() {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if let Some(q) = quote {
                    if c == q {
                        quote = None;
                    }
                } else if matches!(c, '\'' | '"') {
                    quote = Some(c);
                } else if c == '&' {
                    result.push_str(&format!(":is({parent})"));
                    replaced = true;
                    continue;
                }
                result.push(c);
            }
            if replaced {
                result
            } else {
                format!(":is({parent}) {result}")
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn layer_prelude(header: &str) -> Option<&str> {
    if !header.get(..6)?.eq_ignore_ascii_case("@layer") {
        return None;
    }
    let rest = &header[6..];
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    Some(rest.trim())
}

pub(crate) fn css_block_end(css: &str, open: usize) -> (usize, usize) {
    let bytes = css.as_bytes();
    let mut depth = 1usize;
    let mut index = open + 1;
    let mut quote = None;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            index = (index + 2).min(bytes.len());
            continue;
        }
        if let Some(delimiter) = quote {
            if bytes[index] == delimiter {
                quote = None;
            }
        } else if bytes[index..].starts_with(b"/*") {
            index = css[index + 2..]
                .find("*/")
                .map_or(bytes.len(), |end| index + end + 4);
            continue;
        } else if matches!(bytes[index], b'\'' | b'"') {
            quote = Some(bytes[index]);
        } else if bytes[index] == b'{' {
            depth += 1;
        } else if bytes[index] == b'}' {
            depth -= 1;
            if depth == 0 {
                return (index, index + 1);
            }
        }
        index += 1;
    }
    (index, index)
}

pub(crate) fn css_rule_boundary(css: &str, start: usize) -> Option<(usize, u8)> {
    let bytes = css.as_bytes();
    let mut index = start;
    let mut quote = None;
    let mut depth = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'\\' {
            index = (index + 2).min(bytes.len());
            continue;
        }
        if let Some(delimiter) = quote {
            if byte == delimiter {
                quote = None;
            }
        } else if bytes[index..].starts_with(b"/*") {
            index = css[index + 2..].find("*/").map_or(bytes.len(), |end| index + end + 4);
            continue;
        } else {
            match byte {
                b'\'' | b'"' => quote = Some(byte),
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth = depth.saturating_sub(1),
                b'{' | b';' if depth == 0 => return Some((index, byte)),
                _ => {}
            }
        }
        index += 1;
    }
    None
}

pub(crate) fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut chars = css.chars().peekable();
    let mut quote = None;
    while let Some(c) = chars.next() {
        if c == '\\' {
            out.push(c);
            if let Some(next) = chars.next() { out.push(next); }
        } else if let Some(delimiter) = quote {
            out.push(c);
            if c == delimiter { quote = None; }
        } else if matches!(c, '\'' | '"') {
            quote = Some(c);
            out.push(c);
        } else if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            while let Some(nc) = chars.next() {
                if nc == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn parse_declarations(decl_text: &str) -> Vec<(String, String, bool)> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut append = |end, important: Option<usize>| {
        let begin = start;
        start = end + 1;
        if let Some(bang) = important
            && !strip_css_comments(&decl_text[bang + 1..end])
                .trim()
                .eq_ignore_ascii_case("important")
        {
            return;
        }
        let Some((name, value)) = decl_text[begin..important.unwrap_or(end)].split_once(':') else {
            return;
        };
        let name = if name.contains("/*") {
            std::borrow::Cow::Owned(strip_css_comments(name))
        } else {
            std::borrow::Cow::Borrowed(name)
        };
        let name = name.trim();
        let decoded;
        let name = if name.contains('\\') {
            let Some(value) = crate::css_variables::identifier(name) else {
                return;
            };
            decoded = value;
            decoded.as_ref()
        } else {
            name
        };
        let custom = name.starts_with("--");
        let value = if custom {
            if name.len() == 2 { return; }
            let Some(value) = crate::css_variables::custom_property_value(value) else { return; };
            value
        } else if value.contains("/*") {
            let Some(value) = crate::css_variables::custom_property_value(value) else { return; };
            value
        } else {
            std::borrow::Cow::Borrowed(value.trim())
        };
        if !name.is_empty() && (!value.is_empty() || custom) {
            out.push((
                if name.starts_with("--") {
                    name.to_owned()
                } else {
                    name.to_ascii_lowercase()
                },
                value.into_owned(),
                important.is_some(),
            ));
        }
    };
    let bytes = decl_text.as_bytes();
    let mut quote = None;
    let mut depth = 0usize;
    let mut escaped = false;
    let mut comment = false;
    let mut bang = None;
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        if comment {
            if byte == b'*' && bytes.get(i + 1) == Some(&b'/') {
                comment = false;
                i += 1;
            }
        } else if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if let Some(end) = quote {
            if byte == end {
                quote = None;
            }
        } else if byte == b'/' && bytes.get(i + 1) == Some(&b'*') {
            comment = true;
            i += 1;
        } else {
            match byte {
                b'\'' | b'"' => quote = Some(byte),
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                b'!' if depth == 0 => {
                    bang.get_or_insert(i);
                }
                b';' if depth == 0 => append(i, bang.take()),
                _ => (),
            }
        }
        i += 1;
    }
    append(decl_text.len(), bang);
    out
}

fn compute_single_element_style(
    tree: &DocumentTree,
    node_id: NodeId,
    node: &agent_browser_dom::DocumentNode,
    parent_style: Option<&ComputedStyle>,
    index: &StylesheetIndex,
    viewport_w: f32,
    viewport_h: f32,
) -> (ComputedStyle, bool) {
    {
        let tag = node.tag_name.to_ascii_lowercase();
        if matches!(
            tag.as_str(),
            "head"
                | "meta"
                | "link"
                | "script"
                | "style"
                | "title"
                | "noscript"
                | "template"
                | "defs"
                | "clippath"
                | "mask"
                | "pattern"
                | "lineargradient"
                | "radialgradient"
                | "symbol"
                | "marker"
                | "filter"
                | "metadata"
                | "desc"
        ) {
            let mut hidden_style = default_style_for_tag(&tag, parent_style);
            hidden_style.display = Display::None;
            hidden_style
                .properties
                .insert("display".to_owned(), "none".to_owned());
            return (hidden_style, true);
        }

        let mut style = default_style_for_tag(&tag, parent_style);
        if tag == "input"
            && node.get_attribute("type").is_some_and(|kind| {
                ["button", "submit", "reset", "checkbox", "radio", "search", "color"]
                    .iter()
                    .any(|value| kind.eq_ignore_ascii_case(value))
            })
        {
            style.border_box = true;
        }
        if let Some(dir) = tree.html_direction(node, false) {
            style
                .properties
                .insert("direction".to_owned(), dir.to_owned());
        }

        let is_hidden_wiki_menu = node.get_attribute("id").is_some_and(|id| {
            matches!(
                id,
                "vector-main-menu-dropdown"
                    | "vector-page-tools-dropdown"
                    | "vector-appearance-dropdown"
                    | "vector-user-links-dropdown"
                    | "vector-variants-dropdown"
                    | "vector-sticky-header"
                    | "cookieConsentForm"
                    | "cookie-consent"
                    | "cookie-banner"
                    | "cookie-notice"
                    | "onetrust-consent-sdk"
                    | "CybotCookiebotDialog"
                    | "__docusaurus-base-url-issue-banner-container"
                    | "mdbook-help-container"
                    | "mdbook-help-popup"
                    | "help-container"
                    | "theme-list"
                    | "mdbook-theme-list"
                    | "displayMode"
                    | "sitenav-trigger"
            )
        });
        let is_llm_or_docusaurus_fallback_banner =
            matches!(tag.as_str(), "blockquote" | "div" | "p")
                && node.children.len() <= 6
                && tree.text_content(node_id).is_ok_and(|txt| {
                    let t = txt.trim_start();
                    t.starts_with("IMPORTANT: To view this page as Markdown")
                        || t.starts_with("Your Docusaurus site did not load properly.")
                });
        let has_hidden_utility_class = is_hidden_wiki_menu
            || is_llm_or_docusaurus_fallback_banner
            || node.get_attribute("class").is_some_and(|cls| {
                let has_responsive_or_open = cls.split_whitespace().any(|t| {
                    matches!(
                        t,
                        "open" | "is-open" | "show" | "active" | "visible" | "navbar-sidebar--show"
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
                cls.split_whitespace().any(|token| {
                    matches!(
                        token,
                        "hideme"
                            | "v-cloak"
                            | "vector-menu-checkbox"
                            | "vector-sticky-header"
                            | "mw-jump-link"
                            | "mw-editsection"
                            | "md-toggle"
                            | "md-option"
                            | "md-search__output"
                            | "sidebar-toggle"
                            | "toctree-checkbox"
                            | "cookie-banner"
                            | "cookie-consent"
                            | "cookie-notice"
                            | "cookie-bar"
                            | "cc-banner"
                            | "cc-window"
                            | "gdpr-banner"
                            | "w-form-done"
                            | "w-form-fail"
                            | "fs-cc-prefs"
                            | "fs-cc-banner"
                            | "fs-cc-manager"
                            | "os-mac"
                            | "os-win"
                            | "os-windows"
                            | "os-macos"
                            | "os-osx"
                            | "os-ios"
                            | "os-android"
                            | "currentMode"
                            | "vp-navbar-dropdown-title-mobile"
                            | "material-icons"
                            | "material-icons-outlined"
                            | "material-icons-round"
                            | "material-symbols-outlined"
                            | "material-symbols-rounded"
                            | "material-symbols-sharp"
                            | "sidenav-trigger"
                            | "nav-trigger"
                    ) || (!has_responsive_or_open
                        && (matches!(
                            token,
                            "hidden"
                                | "md:hidden"
                                | "lg:hidden"
                                | "xl:hidden"
                                | "d-none"
                                | "u-hidden"
                                | "is-hidden"
                                | "invisible"
                                | "modal"
                        ) || token.starts_with("u-hidden@desktop")))
                })
            });
        let is_css_toggle_checkbox = tag == "input"
            && node
                .get_attribute("type")
                .is_some_and(|t| t.eq_ignore_ascii_case("checkbox"))
            && {
                let id_l = node.get_attribute("id").unwrap_or("").to_ascii_lowercase();
                let cls_l = node
                    .get_attribute("class")
                    .unwrap_or("")
                    .to_ascii_lowercase();
                [
                    "burger",
                    "toggle",
                    "drop",
                    "menu",
                    "nav-trigger",
                    "drawer",
                    "sidebar",
                    "toctree",
                    "vector-",
                    "md-",
                ]
                .iter()
                .any(|kw| id_l.contains(kw) || cls_l.contains(kw))
            };
        let is_unhydrated_template = (node.get_attribute("v-for").is_some()
            || node.get_attribute("ng-repeat").is_some())
            && tree.text_content(node_id).is_ok_and(|t| t.contains("{{"));
        if node.get_attribute("hidden").is_some()
            || (!matches!(tag.as_str(), "a" | "img" | "svg" | "figure" | "picture")
                && node.get_attribute("aria-hidden") == Some("true"))
            || is_unhydrated_template
            || has_hidden_utility_class
            || is_css_toggle_checkbox
            || (tag == "dialog" && node.get_attribute("open").is_none())
        {
            style.display = Display::None;
            style
                .properties
                .insert("display".to_owned(), "none".to_owned());
        }
        if let Some(parent_id) = node.parent
            && let Ok(parent_node) = tree.get(parent_id)
        {
            let is_rustdoc_decl_toggle = parent_node
                .get_attribute("class")
                .is_some_and(|c| c.split_whitespace().any(|t| t == "type-contents-toggle"));
            if parent_node.kind == NodeKind::Element
                && parent_node.tag_name.eq_ignore_ascii_case("details")
                && parent_node.get_attribute("open").is_none()
                && !is_rustdoc_decl_toggle
                && tag != "summary"
            {
                style.display = Display::None;
                style
                    .properties
                    .insert("display".to_owned(), "none".to_owned());
            }
        }

        let mut candidate_indices: Vec<usize> = Vec::with_capacity(32);
        candidate_indices.extend_from_slice(&index.universal);
        if let Some(tag_rules) = index.by_tag.get(&tag) {
            candidate_indices.extend_from_slice(tag_rules);
        }
        if let Some(id_attr) = node.get_attribute("id") {
            let id_trimmed = id_attr.trim();
            if let Some(id_rules) = index.by_id.get(id_trimmed) {
                candidate_indices.extend_from_slice(id_rules);
            }
        }
        if let Some(class_attr) = node.get_attribute("class") {
            for cls in class_attr.split_whitespace() {
                if let Some(cls_rules) = index.by_class.get(cls) {
                    candidate_indices.extend_from_slice(cls_rules);
                }
            }
        }
        candidate_indices.sort_unstable();
        candidate_indices.dedup();

        // Layer order precedes specificity, and reverses for !important.
        let mut matched = Vec::new();
        for rule_idx in candidate_indices {
            let rule = &index.rules[rule_idx];
            if DocumentQueries::matches_parsed(tree, node_id, &rule.parsed).unwrap_or(false) {
                for decl in &rule.declarations {
                    matched.push((rule.specificity, rule.order, decl, &rule.layer_order));
                }
            }
        }
        matched.sort_by(|a, b| {
            a.2.important
                .cmp(&b.2.important)
                .then_with(|| {
                    if a.2.important {
                        b.3.cmp(a.3)
                    } else {
                        a.3.cmp(b.3)
                    }
                })
                .then_with(|| a.0.cmp(&b.0))
                .then_with(|| a.1.cmp(&b.1))
        });

        let inline_css = node.get_attribute("style");
        let saved_inline = tree.inline_style_declarations(node_id);
        let parsed_inline = if saved_inline.is_none() {
            inline_css.map(parse_declarations)
        } else {
            None
        };
        let inline_decls = || {
            parsed_inline
                .iter()
                .flatten()
                .map(|(p, v, i)| (p.as_str(), v.as_str(), *i, None))
                .chain(saved_inline.into_iter().flatten().map(|d| {
                    (
                        d.name.as_str(),
                        d.value.as_str(),
                        d.important,
                        d.pending_shorthand.as_deref(),
                    )
                }))
        };
        let mut important_props = std::collections::BTreeSet::new();

        // Pass 1: cascade custom properties (--*) across stylesheet rules and inline styles
        // so higher-specificity or inline variable overrides are finalized before var() consumers run.
        let mut final_custom_props: BTreeMap<&str, (&str, &[usize])> = BTreeMap::new();
        for (_, _, declaration, layer) in &matched {
            let (prop, val, important) = (
                &declaration.property,
                &declaration.value,
                declaration.important,
            );
            if prop.starts_with("--") {
                if important {
                    important_props.insert(prop.clone());
                }
                final_custom_props.insert(prop.as_str(), (val.as_str(), layer));
            }
        }
        for (prop, val, important, _) in inline_decls() {
            if prop.starts_with("--") && (important || !important_props.contains(prop)) {
                if important {
                    important_props.insert(prop.to_owned());
                }
                final_custom_props.insert(prop, (val, &[usize::MAX, usize::MAX]));
            }
        }
        if !final_custom_props.is_empty() {
            let mut resolver = crate::css_variables::Resolver::new(
                |name: &str, below: Option<&[usize]>| {
                    if let Some(below) = below {
                        matched.iter().rev().find_map(|(_, _, declaration, layer)| {
                            (declaration.property == name && layer.as_slice() < below)
                                .then_some((declaration.value.as_str(), layer.as_slice()))
                        })
                    } else {
                        final_custom_props.get(name).copied()
                    }
                },
                |name| parent_style.and_then(|p| p.properties.get(name)).cloned(),
            );
            for prop in final_custom_props.keys() {
                style
                    .properties
                    .set_custom((*prop).to_owned(), resolver.get(prop));
            }
        }

        let rolled_back =
            if index.may_rollback || inline_css.is_some_and(crate::cascade::may_rollback) {
                crate::cascade::select(
                    matched
                        .iter()
                        .map(|(_, _, d, layer)| {
                            (
                                d.property.as_str(),
                                d.value.as_str(),
                                d.important,
                                layer.as_slice(),
                                false,
                                None,
                            )
                        })
                        .chain(inline_decls().map(|(p, v, i, pending)| {
                            (p, v, i, &[usize::MAX, usize::MAX][..], true, pending)
                        })),
                    &style,
                )
            } else {
                None
            };
        if let Some(declarations) = &rolled_back {
            for d in declarations.iter().filter(|d| !d.inline) {
                apply_declaration_with_viewport(
                    &mut style,
                    parent_style,
                    &d.name,
                    &d.value,
                    viewport_w,
                    viewport_h,
                );
            }
        } else {
            // Pass 2: cascade ordinary properties using the finalized custom-property map.
            for (_, _, declaration, _) in &matched {
                let (prop, val, important) = (
                    &declaration.property,
                    &declaration.value,
                    declaration.important,
                );
                if prop.starts_with("--") {
                    continue;
                }
                if let Some(border) = &declaration.border {
                    apply_border_declarations(
                        &mut style,
                        parent_style,
                        border.iter().cloned(),
                        important,
                        &mut important_props,
                        (viewport_w, viewport_h),
                    );
                    continue;
                }
                apply_cascaded_declaration(
                    &mut style,
                    parent_style,
                    prop,
                    val,
                    important,
                    &mut important_props,
                    (viewport_w, viewport_h),
                );
            }
        }

        if node.get_attribute("hidden").is_some()
            || (!matches!(tag.as_str(), "a" | "img" | "svg" | "figure" | "picture")
                && node.get_attribute("aria-hidden") == Some("true"))
            || has_hidden_utility_class
            || (tag == "dialog" && node.get_attribute("open").is_none())
        {
            style.display = Display::None;
            style
                .properties
                .insert("display".to_owned(), "none".to_owned());
        }

        // Inline style attribute (only overrides !important stylesheet rules if inline is also !important)
        if inline_css.is_some() {
            if let Some(declarations) = &rolled_back {
                for d in declarations.iter().filter(|d| d.inline) {
                    apply_declaration_with_viewport(
                        &mut style,
                        parent_style,
                        &d.name,
                        &d.value,
                        viewport_w,
                        viewport_h,
                    );
                }
            } else {
                let mut pending_parts = BTreeMap::new();
                for (prop, val, important, pending) in inline_decls() {
                    if prop.starts_with("--") {
                        continue;
                    }
                    let value = if let Some(shorthand) = pending {
                        let values = pending_parts.entry((shorthand, val)).or_insert_with(|| {
                            let resolved =
                                resolve_css_variables_with_custom(val, style.properties.custom());
                            if shorthand == "font" {
                                crate::font_components(&resolved).and_then(|values| {
                                    if !values.is_empty() {
                                        Some(values)
                                    } else if crate::system_font(&resolved).is_some() {
                                        crate::font_components("16px Arial")
                                    } else {
                                        None
                                    }
                                })
                            } else {
                                crate::font_variant_components(&resolved)
                                    .map(|v| v.into_iter().map(Into::into).collect())
                            }
                        });
                        let keys = if shorthand == "font" {
                            crate::FONT_LONGHANDS.as_slice()
                        } else {
                            crate::FONT_VARIANT_LONGHANDS.as_slice()
                        };
                        keys.iter()
                            .position(|k| *k == prop)
                            .and_then(|i| values.as_ref()?.get(i))
                            .map_or("unset", |v| v.as_ref())
                    } else {
                        val
                    };
                    apply_cascaded_declaration(
                        &mut style,
                        parent_style,
                        prop,
                        value,
                        important,
                        &mut important_props,
                        (viewport_w, viewport_h),
                    );
                }
            }
        }
        if node.parent == Some(tree.root()) {
            style.root_font_size = style.font_size;
        }
        // Border geometry and computed readback use the same final widths. A
        // width declaration does not make the initial `none` style visible.
        if style.properties.has_border() {
            let mut previous = None;
            let mut px: f32 = 0.;
            for (width_name, style_name, width) in [
                (
                    "border-top-width",
                    "border-top-style",
                    &mut style.border.top,
                ),
                (
                    "border-right-width",
                    "border-right-style",
                    &mut style.border.right,
                ),
                (
                    "border-bottom-width",
                    "border-bottom-style",
                    &mut style.border.bottom,
                ),
                (
                    "border-left-width",
                    "border-left-style",
                    &mut style.border.left,
                ),
            ] {
                *width = if style
                    .properties
                    .get(style_name)
                    .is_some_and(|v| !matches!(v.as_str(), "none" | "hidden"))
                {
                    let raw = style
                        .properties
                        .get(width_name)
                        .map_or("3px", String::as_str);
                    if previous != Some(raw) {
                        // Literal components are already validated and normalized.
                        let resolved = raw
                            .strip_suffix("px")
                            .and_then(|number| number.parse::<f32>().ok())
                            .or_else(|| {
                                computed_border_width(
                                    raw,
                                    style.font_size,
                                    style.root_font_size,
                                    viewport_w,
                                    viewport_h,
                                )
                            })
                            .unwrap_or(3.);
                        px = if resolved > 0. {
                            resolved.floor().max(1.)
                        } else {
                            0.
                        };
                        previous = Some(raw);
                    }
                    px
                } else {
                    0.
                };
            }
        }

        // Width/height HTML attributes fallback for img/svg/canvas/input
        if style.width.is_none()
            && style.width_pct.is_none()
            && !(tag == "canvas" && tree.canvas_placeholder(node_id).is_some())
            && let Some(w_attr) = node.get_attribute("width")
            && let Some(px) =
                parse_px_with_viewport(w_attr, style.font_size, viewport_w, viewport_h)
        {
            style.width = Some(px);
        }
        if style.height.is_none()
            && style.height_pct.is_none()
            && !(tag == "canvas" && tree.canvas_placeholder(node_id).is_some())
            && let Some(h_attr) = node.get_attribute("height")
            && let Some(px) =
                parse_px_with_viewport(h_attr, style.font_size, viewport_w, viewport_h)
        {
            style.height = Some(px);
        }

        let is_suppressed_banner_or_popup = is_hidden_wiki_menu
            || is_llm_or_docusaurus_fallback_banner
            || node.get_attribute("class").is_some_and(|cls| {
                cls.split_whitespace().any(|token| {
                    matches!(
                        token,
                        "cookie-banner"
                            | "cookie-consent"
                            | "cookie-notice"
                            | "cookie-bar"
                            | "cc-banner"
                            | "cc-window"
                            | "gdpr-banner"
                            | "fs-cc-prefs"
                            | "fs-cc-banner"
                            | "fs-cc-manager"
                            | "os-mac"
                            | "os-win"
                            | "os-windows"
                            | "os-macos"
                            | "os-osx"
                            | "os-ios"
                            | "os-android"
                            | "currentMode"
                            | "vp-navbar-dropdown-title-mobile"
                            | "material-icons"
                            | "material-icons-outlined"
                            | "material-icons-round"
                            | "material-symbols-outlined"
                            | "material-symbols-rounded"
                            | "material-symbols-sharp"
                            | "sidenav-trigger"
                            | "nav-trigger"
                    )
                })
            });
        if is_suppressed_banner_or_popup || parent_style.is_some_and(|p| p.display == Display::None)
        {
            style.display = Display::None;
            style
                .properties
                .insert("display".to_owned(), "none".to_owned());
        }
        for prop in ["border-spacing", "text-indent"] {
            if let Some(raw) = style.properties.get(prop)
                && let Some(value) = computed_spacing(
                    prop,
                    raw,
                    style.font_size,
                    style.root_font_size,
                    viewport_w,
                    viewport_h,
                )
            {
                style.properties.insert(prop.to_owned(), value);
            }
        }
        (style, false)
    }
}

fn compute_node_style_recursive(
    tree: &DocumentTree,
    node_id: NodeId,
    parent_style: Option<&ComputedStyle>,
    index: &StylesheetIndex,
    viewport_w: f32,
    viewport_h: f32,
    out: &mut BTreeMap<NodeId, ComputedStyle>,
) {
    let Ok(node) = tree.get(node_id) else {
        return;
    };
    let slotted_parent = tree
        .assigned_slot(node)
        .and_then(|slot| compute_style_for_node_with_viewport(tree, slot, viewport_w, viewport_h));
    let parent_style = slotted_parent.as_ref().or(parent_style);

    if node.kind == NodeKind::Element {
        let (style, skip_children) = compute_single_element_style(
            tree,
            node_id,
            node,
            parent_style,
            index,
            viewport_w,
            viewport_h,
        );
        if skip_children
            || (node.tag_name == "slot"
                && node.is_html_element()
                && !tree.assigned_nodes(node_id).is_empty())
        {
            out.insert(node_id, style);
            return;
        }
        for &child in &node.children {
            compute_node_style_recursive(
                tree,
                child,
                Some(&style),
                index,
                viewport_w,
                viewport_h,
                out,
            );
        }
        out.insert(node_id, style);
    } else {
        let default_style;
        let inherited = match parent_style {
            Some(p) => p,
            None => {
                default_style = ComputedStyle::default();
                &default_style
            }
        };
        for &child in &node.children {
            compute_node_style_recursive(
                tree,
                child,
                Some(inherited),
                index,
                viewport_w,
                viewport_h,
                out,
            );
        }
    }
}

pub(crate) fn default_style_for_tag(
    tag: &str,
    parent_style: Option<&ComputedStyle>,
) -> ComputedStyle {
    let mut style = ComputedStyle::default();
    if let Some(parent) = parent_style {
        style.visibility = parent.visibility;
        style.font_size = parent.font_size;
        style.root_font_size = parent.root_font_size;
        style.color = parent.color.clone();
        style.properties = StyleProperties::inherit(&parent.properties);
    }

    style.display = match tag {
        "head" | "script" | "style" | "template" | "meta" | "link" | "title" | "noscript"
        | "defs" | "clippath" | "mask" | "pattern" | "lineargradient" | "radialgradient"
        | "symbol" | "marker" | "filter" | "metadata" | "desc" => Display::None,
        "span" | "a" | "strong" | "em" | "b" | "i" | "code" | "label" | "small" | "sub" | "sup"
        | "abbr" | "acronym" | "cite" | "dfn" | "kbd" | "mark" | "q" | "s" | "samp" | "time"
        | "tt" | "u" | "var" | "del" | "ins" | "big" | "font" | "bdi" | "bdo" | "wbr" | "ruby"
        | "rt" | "rp" => Display::Inline,
        "button" | "input" | "select" | "textarea" | "img" => Display::InlineBlock,
        "table" => Display::Table,
        "tr" => Display::TableRow,
        "tbody" => Display::TableRowGroup,
        "thead" => Display::TableHeaderGroup,
        "tfoot" => Display::TableFooterGroup,
        "td" | "th" => Display::TableCell,
        "caption" => Display::TableCaption,
        _ => Display::Block,
    };

    if matches!(tag, "table" | "button" | "select") {
        style.border_box = true;
    }

    match tag {
        "body" => {
            style.margin = EdgeSizes {
                top: 8.0,
                right: 8.0,
                bottom: 8.0,
                left: 8.0,
            };
        }
        "caption" => {
            style
                .properties
                .insert("text-align".to_owned(), "-webkit-center".to_owned());
        }
        "button" => {
            style.min_width = 64.0;
            style.min_height = 32.0;
            style.padding = EdgeSizes {
                top: 6.0,
                right: 12.0,
                bottom: 6.0,
                left: 12.0,
            };
        }
        "input" | "select" => {
            style.min_width = 160.0;
            style.min_height = 32.0;
            style.padding = EdgeSizes {
                top: 4.0,
                right: 8.0,
                bottom: 4.0,
                left: 8.0,
            };
        }
        "textarea" => {
            style.min_width = 240.0;
            style.min_height = 72.0;
            style.padding = EdgeSizes {
                top: 6.0,
                right: 8.0,
                bottom: 6.0,
                left: 8.0,
            };
        }
        "h1" => style.font_size = 32.0,
        "h2" => style.font_size = 24.0,
        "h3" => style.font_size = 20.0,
        _ => {}
    }

    style
}

pub fn resolve_css_variables(input: &str, props: &BTreeMap<String, String>) -> String {
    let resolved = crate::resolve_custom_properties_with_cycle_detection(props, &BTreeMap::new());
    crate::css_variables::substitute(input.trim(), &mut |n| resolved.get(n).cloned().flatten(), 0)
        .unwrap_or_else(|| "unset".to_owned())
}

pub(crate) fn resolve_css_variables_with_custom<'a>(
    input: &'a str,
    props: &crate::properties::CustomProperties,
) -> std::borrow::Cow<'a, str> {
    let input = input.trim();
    if !input.contains('(') {
        return std::borrow::Cow::Borrowed(input);
    }
    crate::css_variables::substitute(input, &mut |n| props.get(n).cloned(), 0)
        .map(std::borrow::Cow::Owned)
        .unwrap_or(std::borrow::Cow::Borrowed("unset"))
}

pub fn canonical_css_property(name: &str) -> &str {
    match name {
        "-moz-box-sizing" | "-webkit-box-sizing" => "box-sizing",
        "-moz-hyphens" | "-ms-hyphens" | "-webkit-hyphens" => "hyphens",
        "-webkit-text-decoration" => "text-decoration",
        "-webkit-text-decoration-line" => "text-decoration-line",
        "-webkit-text-decoration-style" => "text-decoration-style",
        "-webkit-text-decoration-color" => "text-decoration-color",
        "word-wrap" => "overflow-wrap",
        other => other,
    }
}

pub fn unicode_titlecase_mapping(ch: char) -> Option<&'static str> {
    match ch as u32 {
        223 => Some("Ss"), // ß
        304 => Some("\u{0130}"),
        329 => Some("\u{02bc}N"),
        452..=454 => Some("\u{01c5}"), // ǅ
        455..=457 => Some("\u{01c8}"), // ǈ
        458..=460 => Some("\u{01cb}"), // ǋ
        496 => Some("J\u{030c}"),
        497..=499 => Some("\u{01f2}"), // ǲ
        912 => Some("\u{0399}\u{0308}\u{0301}"),
        944 => Some("\u{03a5}\u{0308}\u{0301}"),
        1415 => Some("\u{0535}\u{0582}"),
        64256 => Some("Ff"),
        64257 => Some("Fi"),
        64258 => Some("Fl"),
        64259 => Some("Ffi"),
        64260 => Some("Ffl"),
        64261 | 64262 => Some("St"),
        _ => None,
    }
}

// Parse grammar and colors once; lengths and CSS-wide keywords still depend
// on the matched element's cascade and final font size.
fn border_declarations(property: &str, value: &str) -> Option<Vec<(&'static str, String)>> {
    let mut declarations = crate::parse_border_components(property, value)?;
    let mut last_color: Option<(String, String)> = None;
    for (name, value) in &mut declarations {
        if !name.ends_with("-color")
            || matches!(
                value.as_str(),
                "currentcolor" | "inherit" | "initial" | "unset" | "revert" | "revert-layer"
            )
        {
            continue;
        }
        if let Some((raw, computed)) = &last_color
            && raw == value
        {
            *value = computed.clone();
        } else {
            let computed = normalize_css_color(value);
            let raw = std::mem::replace(value, computed.clone());
            last_color = Some((raw, computed));
        }
    }
    Some(declarations)
}

fn apply_border_declarations(
    style: &mut ComputedStyle,
    parent: Option<&ComputedStyle>,
    declarations: impl IntoIterator<Item = (&'static str, String)>,
    important: bool,
    important_props: &mut std::collections::BTreeSet<String>,
    viewport: (f32, f32),
) {
    for (name, value) in declarations {
        if !important && important_props.contains(name) {
            continue;
        }
        if important {
            important_props.insert(name.to_owned());
        }
        if matches!(
            value.as_str(),
            "inherit" | "initial" | "unset" | "revert" | "revert-layer"
        ) {
            apply_declaration_with_viewport(style, parent, name, &value, viewport.0, viewport.1);
        } else {
            style.properties.insert_border(name, value);
        }
    }
}

// Expand shorthands after variable substitution, before longhand importance checks.
fn apply_cascaded_declaration(
    style: &mut ComputedStyle,
    parent: Option<&ComputedStyle>,
    prop: &str,
    value: &str,
    important: bool,
    important_props: &mut std::collections::BTreeSet<String>,
    viewport: (f32, f32),
) {
    if prop == "font" {
        let resolved = resolve_css_variables_with_custom(value, style.properties.custom());
        let values = match crate::font_components(&resolved) {
            Some(values) if !values.is_empty() => values,
            Some(_) if crate::system_font(&resolved).is_some() => {
                crate::font_components("16px Arial").unwrap()
            }
            _ if crate::font_components(value).is_some_and(|v| v.is_empty()) => {
                vec![std::borrow::Cow::Borrowed("unset"); crate::FONT_LONGHANDS.len()]
            }
            _ => return,
        };
        for (i, (name, value)) in crate::FONT_LONGHANDS.into_iter().zip(values).enumerate() {
            // Ordinary font shorthands reset these longhands to their initial
            // values. Avoid reapplying defaults absent from the inherited style.
            if (2..14).contains(&i)
                && !important
                && matches!(value.as_ref(), "normal" | "none" | "auto")
                && !style.properties.contains_key(name)
            {
                continue;
            }
            apply_cascaded_declaration(
                style,
                parent,
                name,
                &value,
                important,
                important_props,
                viewport,
            );
        }
    } else if prop == "font-variant" {
        let resolved = resolve_css_variables_with_custom(value, style.properties.custom());
        let values = match crate::font_variant_components(&resolved) {
            Some(values) if !values.is_empty() => values,
            _ if crate::font_variant_components(value).is_some_and(|v| v.is_empty()) => {
                vec!["unset".to_owned(); crate::FONT_VARIANT_LONGHANDS.len()]
            }
            _ => return,
        };
        for (name, value) in crate::FONT_VARIANT_LONGHANDS.into_iter().zip(values) {
            apply_cascaded_declaration(
                style,
                parent,
                name,
                &value,
                important,
                important_props,
                viewport,
            );
        }
    } else if prop.starts_with("border") && crate::is_border_shorthand(prop) {
        let resolved = resolve_css_variables_with_custom(value, style.properties.custom());
        let declarations = border_declarations(prop, resolved.trim()).or_else(|| {
            (resolved.trim() != value.trim())
                .then(|| border_declarations(prop, "unset"))
                .flatten()
        });
        if let Some(declarations) = declarations {
            apply_border_declarations(
                style,
                parent,
                declarations,
                important,
                important_props,
                viewport,
            );
        }
    } else if important || !important_props.contains(prop) {
        if important
            && matches!(prop, "top" | "right" | "bottom" | "left")
            && !["initial", "inherit", "unset", "revert", "revert-layer"]
                .iter()
                .any(|keyword| value.eq_ignore_ascii_case(keyword))
            && !crate::cascade::may_rollback(value)
            && !crate::cascade::valid_length(value, true, true)
        {
            return;
        }
        if important
            && matches!(
                prop,
                "border-top-width"
                    | "border-right-width"
                    | "border-bottom-width"
                    | "border-left-width"
                    | "border-top-style"
                    | "border-right-style"
                    | "border-bottom-style"
                    | "border-left-style"
            )
        {
            let valid = if prop.ends_with("-width") {
                crate::normalize_border_width(value).is_some()
                    || computed_border_width(
                        value,
                        style.font_size,
                        style.root_font_size,
                        viewport.0,
                        viewport.1,
                    )
                    .is_some()
            } else {
                crate::normalize_border_style(value).is_some()
            };
            if !valid
                && resolve_css_variables_with_custom(value, style.properties.custom()).trim()
                    == value.trim()
            {
                return;
            }
        }
        if important {
            important_props.insert(prop.to_owned());
        }
        let initial = match prop {
            "font-variant-ligatures"
            | "font-variant-numeric"
            | "font-variant-east-asian"
            | "font-variant-alternates"
            | "font-variant-position"
            | "font-variant-emoji"
            | "font-feature-settings"
            | "font-variation-settings"
            | "font-language-override" => Some("normal"),
            "font-kerning" | "font-optical-sizing" => Some("auto"),
            "font-size-adjust" => Some("none"),
            _ => None,
        };
        // An absent property already has its initial value. Keep importance above,
        // but avoid allocating redundant resets for every font-styled element.
        if initial == Some(value) && !style.properties.contains_key(prop) {
            return;
        }
        apply_declaration_with_viewport(style, parent, prop, value, viewport.0, viewport.1);
    }
}

fn apply_declaration_with_viewport(
    style: &mut ComputedStyle,
    parent_style: Option<&ComputedStyle>,
    raw_prop: &str,
    raw_val: &str,
    viewport_w: f32,
    viewport_h: f32,
) {
    let prop = canonical_css_property(raw_prop);
    if prop.starts_with("--") {
        style
            .properties
            .insert(prop.to_owned(), raw_val.trim().to_owned());
        return;
    }
    let resolved = resolve_css_variables_with_custom(raw_val, style.properties.custom());
    let val = resolved.trim();
    if prop == "color" {
        let color = if ["inherit", "unset", "revert", "revert-layer", "currentcolor"]
            .iter()
            .any(|k| val.eq_ignore_ascii_case(k))
        {
            parent_style.map_or_else(|| "rgb(0, 0, 0)".to_owned(), |p| p.color.clone())
        } else if val.eq_ignore_ascii_case("initial") {
            "rgb(0, 0, 0)".to_owned()
        } else if let Some(color) = agent_browser_dom::computed_css_color(val) {
            color
        } else if raw_val.trim() != val {
            parent_style.map_or_else(|| "rgb(0, 0, 0)".to_owned(), |p| p.color.clone())
        } else {
            return;
        };
        style.properties.insert(prop.to_owned(), color.clone());
        style.color = color;
        return;
    }
    if matches!(prop, "border-spacing" | "text-indent") {
        let value = if ["inherit", "unset", "revert", "revert-layer"]
            .iter()
            .any(|k| val.eq_ignore_ascii_case(k))
        {
            parent_style.map_or_else(|| "0px".to_owned(), |p| p.get_property_value(prop))
        } else if val.eq_ignore_ascii_case("initial") {
            "0px".to_owned()
        } else if computed_spacing(
            prop,
            val,
            style.font_size,
            style.root_font_size,
            viewport_w,
            viewport_h,
        )
        .is_some()
        {
            // Resolve relative units only after the element's font-size is final.
            val.to_owned()
        } else if raw_val.trim() != val {
            parent_style.map_or_else(|| "0px".to_owned(), |p| p.get_property_value(prop))
        } else {
            return;
        };
        style.properties.insert(prop.to_owned(), value);
        return;
    }
    if prop == "box-sizing" {
        let value = match val.to_ascii_lowercase().as_str() {
            "border-box" => "border-box".to_owned(),
            "content-box" | "initial" | "unset" => "content-box".to_owned(),
            "inherit" => parent_style.map_or_else(
                || "content-box".to_owned(),
                |parent| parent.get_property_value(prop),
            ),
            _ if raw_val.trim() != val => "content-box".to_owned(),
            _ => return,
        };
        style.border_box = value == "border-box";
        style.properties.insert(prop.to_owned(), value);
        return;
    }
    if prop == "caption-side" {
        let value = match val.to_ascii_lowercase().as_str() {
            "top" | "initial" => "top".to_owned(),
            "bottom" => "bottom".to_owned(),
            "inherit" | "unset" | "revert" | "revert-layer" => {
                parent_style.map_or_else(|| "top".to_owned(), |p| p.get_property_value(prop))
            }
            _ if raw_val.trim() != val => {
                parent_style.map_or_else(|| "top".to_owned(), |p| p.get_property_value(prop))
            }
            _ => return,
        };
        style.properties.insert(prop.to_owned(), value);
        return;
    }
    if prop == "direction" {
        let direction = match val.to_ascii_lowercase().as_str() {
            "ltr" | "initial" => "ltr".to_owned(),
            "rtl" => "rtl".to_owned(),
            "inherit" | "unset" => {
                parent_style.map_or_else(|| "ltr".to_owned(), |p| p.get_property_value("direction"))
            }
            _ => return,
        };
        style.properties.insert(prop.to_owned(), direction);
        return;
    }
    let spacing_reset;
    let val = if matches!(
        prop,
        "margin-top"
            | "margin-right"
            | "margin-bottom"
            | "margin-left"
            | "padding-top"
            | "padding-right"
            | "padding-bottom"
            | "padding-left"
    ) {
        if matches!(val, "initial" | "unset") {
            "0px"
        } else if val == "inherit" {
            spacing_reset = parent_style
                .map(|p| p.get_property_value(prop))
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| "0px".into());
            &spacing_reset
        } else {
            val
        }
    } else {
        val
    };
    if matches!(
        prop,
        "border-top-width"
            | "border-right-width"
            | "border-bottom-width"
            | "border-left-width"
            | "border-top-style"
            | "border-right-style"
            | "border-bottom-style"
            | "border-left-style"
    ) {
        let is_width = prop.ends_with("-width");
        let initial = if is_width { "3px" } else { "none" };
        let value = if val.eq_ignore_ascii_case("inherit") {
            parent_style.map_or_else(|| initial.to_owned(), |p| p.get_property_value(prop))
        } else if matches!(
            val.to_ascii_lowercase().as_str(),
            "initial" | "unset" | "revert" | "revert-layer"
        ) {
            initial.to_owned()
        } else if is_width
            && computed_border_width(
                val,
                style.font_size,
                style.root_font_size,
                viewport_w,
                viewport_h,
            )
            .is_some()
        {
            // Keep relative lengths until all font declarations have been applied.
            crate::normalize_border_width(val).unwrap_or_else(|| val.to_owned())
        } else if !is_width && let Some(value) = crate::normalize_border_style(val) {
            value
        } else if raw_val.trim() != val {
            initial.to_owned()
        } else {
            return;
        };
        style.properties.insert(prop.to_owned(), value);
        return;
    }
    if matches!(
        prop,
        "border-top-color" | "border-right-color" | "border-bottom-color" | "border-left-color"
    ) {
        let color = if ["currentcolor", "initial", "unset"]
            .iter()
            .any(|keyword| val.eq_ignore_ascii_case(keyword))
        {
            "currentcolor".to_owned()
        } else if val.eq_ignore_ascii_case("inherit") {
            parent_style
                .and_then(|p| p.properties.get(prop))
                .cloned()
                .unwrap_or_else(|| "currentcolor".to_owned())
        } else if let Some(color) = agent_browser_dom::computed_css_color(val) {
            color
        } else if raw_val.trim() != val {
            "currentcolor".to_owned()
        } else {
            return;
        };
        style.properties.insert(prop.to_owned(), color);
        return;
    }
    let val = if matches!(prop, "top" | "right" | "bottom" | "left")
        && !["initial", "inherit", "unset", "revert", "revert-layer"]
            .iter()
            .any(|keyword| val.eq_ignore_ascii_case(keyword))
        && !crate::cascade::valid_length(val, true, true)
    {
        if raw_val.trim() == val {
            return;
        }
        // Invalid substitution wins the cascade but resets this non-inherited property.
        "auto"
    } else {
        val
    };
    style.properties.insert(prop.to_owned(), val.to_owned());
    match prop {
        "display" => {
            if let Some(d) = Display::parse(val) {
                style.display = d;
            }
        }
        "visibility" => {
            if let Some(v) = Visibility::parse(val) {
                style.visibility = v;
            }
        }
        "position" => {
            if let Some(p) = Position::parse(val) {
                style.position = p;
            }
        }
        "flex-direction" => {
            if let Some(dir) = FlexDirection::parse(val) {
                style.flex_direction = dir;
            }
        }
        "flex" | "flex-flow" | "gap" => {
            if let Some(declarations) = crate::parse_flex_declarations(prop, val) {
                for (name, value) in declarations {
                    apply_declaration_with_viewport(
                        style,
                        parent_style,
                        name,
                        &value,
                        viewport_w,
                        viewport_h,
                    );
                }
            }
        }
        "flex-grow" => {
            if let Ok(g) = val.parse::<f32>() {
                style.flex_grow = g;
            }
        }
        "flex-basis" => {
            style.flex_basis = parse_px_with_viewport(val, style.font_size, viewport_w, viewport_h);
        }
        "inset" => {
            if let Some(edges) = parse_box_shorthand(val, style.font_size) {
                style.top = Some(edges.top);
                style.left = Some(edges.left);
            }
        }
        "outline" => {
            let lower = val.to_ascii_lowercase();
            if lower == "none" || lower == "0" {
                style
                    .properties
                    .insert("outline-width".to_owned(), "0px".to_owned());
                style
                    .properties
                    .insert("outline-style".to_owned(), "none".to_owned());
            } else if let Some((w, col)) = parse_border_shorthand(val, style.font_size) {
                style
                    .properties
                    .insert("outline-width".to_owned(), format!("{w}px"));
                style
                    .properties
                    .insert("outline-style".to_owned(), "solid".to_owned());
                if let Some(c) = col {
                    style.properties.insert("outline-color".to_owned(), c);
                }
            }
        }
        "column-gap" | "row-gap" => {
            let gap = if val == "normal" {
                Some(0.0)
            } else {
                parse_px_with_viewport(val, style.font_size, viewport_w, viewport_h)
            };
            if let Some(px) = gap.filter(|px| px.is_finite() && *px >= 0.0) {
                if prop == "column-gap" {
                    style.column_gap = px;
                    style.gap = px;
                } else {
                    style.row_gap = px;
                }
            }
        }
        "width" => {
            if let Some(pct_str) = val.strip_suffix('%') {
                style.width_pct = pct_str.trim().parse::<f32>().ok();
                style.width = None;
            } else {
                style.width = parse_px_with_viewport(val, style.font_size, viewport_w, viewport_h);
                style.width_pct = None;
            }
            if (style.width.is_some() || style.width_pct.is_some())
                && !style.properties.contains_key("min-width")
            {
                style.min_width = 0.0;
            }
        }
        "height" => {
            if let Some(pct_str) = val.strip_suffix('%') {
                style.height_pct = pct_str.trim().parse::<f32>().ok();
                style.height = None;
            } else {
                style.height = parse_px_with_viewport(val, style.font_size, viewport_w, viewport_h);
                style.height_pct = None;
            }
            if (style.height.is_some() || style.height_pct.is_some())
                && !style.properties.contains_key("min-height")
            {
                style.min_height = 0.0;
            }
        }
        "min-width" => {
            if let Some(px) = parse_px_with_viewport(val, style.font_size, viewport_w, viewport_h) {
                style.min_width = px;
            }
        }
        "min-height" => {
            if let Some(px) = parse_px_with_viewport(val, style.font_size, viewport_w, viewport_h) {
                style.min_height = px;
            }
        }
        "max-width" => {
            if val.trim().eq_ignore_ascii_case("none") {
                style.max_width = None;
            } else {
                style.max_width =
                    parse_px_with_viewport(val, style.font_size, viewport_w, viewport_h);
            }
        }
        "max-height" => {
            if val.trim().eq_ignore_ascii_case("none") {
                style.max_height = None;
            } else {
                style.max_height =
                    parse_px_with_viewport(val, style.font_size, viewport_w, viewport_h);
            }
        }
        "top" => style.top = parse_px_with_viewport(val, style.font_size, viewport_w, viewport_h),
        "left" => style.left = parse_px_with_viewport(val, style.font_size, viewport_w, viewport_h),
        "font-size" => {
            let parent_size = parent_style.map_or(16., |p| p.font_size);
            let px = match val {
                "inherit" | "unset" => Some(parent_size),
                "initial" | "medium" => Some(16.),
                _ => parse_px_with_viewport(val, parent_size, viewport_w, viewport_h),
            };
            if let Some(px) = px {
                style.font_size = px;
            }
        }
        "font-weight" => {
            let parent = parent_style.map_or_else(|| "400".into(), |p| p.get_property_value(prop));
            let weight = match val {
                "inherit" | "unset" => Some(parent.clone()),
                "initial" => Some("400".into()),
                _ => crate::compute_font_weight(val, &parent),
            };
            if let Some(weight) = weight {
                style.properties.insert(prop.to_owned(), weight);
            }
        }
        "font-family"
        | "font-style"
        | "font-stretch"
        | "font-variant-caps"
        | "line-height"
        | "font-variant-ligatures"
        | "font-variant-numeric"
        | "font-variant-east-asian"
        | "font-variant-alternates"
        | "font-variant-position"
        | "font-variant-emoji"
        | "font-kerning"
        | "font-optical-sizing"
        | "font-feature-settings"
        | "font-variation-settings"
        | "font-language-override"
        | "font-size-adjust" => {
            if matches!(val, "inherit" | "initial" | "unset") {
                let value = if val != "initial"
                    && let Some(parent) = parent_style
                {
                    parent.get_property_value(prop)
                } else {
                    ComputedStyle::default().get_property_value(prop)
                };
                style.properties.insert(prop.to_owned(), value);
            }
        }
        "grid-template-columns" => {
            style.grid_columns = parse_grid_columns_count(val);
        }
        "background" | "background-color" => {
            style.background_color = normalize_css_color(val);
            style.properties.insert(
                "background-color".to_owned(),
                style.background_color.clone(),
            );
        }
        "opacity" => {
            if let Ok(op) = val.trim().parse::<f32>() {
                style.opacity = op.clamp(0.0, 1.0);
            }
        }
        "margin" => {
            let parts: Vec<_> = val.split_whitespace().collect();
            let edges = match parts.as_slice() {
                [all] => [*all; 4],
                [v, h] => [*v, *h, *v, *h],
                [t, h, b] => [*t, *h, *b, *h],
                [t, r, b, l] => [*t, *r, *b, *l],
                _ => return,
            };
            for (name, value) in ["margin-top", "margin-right", "margin-bottom", "margin-left"]
                .into_iter()
                .zip(edges)
            {
                apply_declaration_with_viewport(
                    style,
                    parent_style,
                    name,
                    value,
                    viewport_w,
                    viewport_h,
                );
            }
        }
        "margin-top" => {
            if let Some(px) = if val == "auto" {
                Some(0.0)
            } else {
                parse_px(val, style.font_size)
            } {
                style.margin.top = px;
            }
        }
        "margin-right" => {
            if let Some(px) = if val == "auto" {
                Some(0.0)
            } else {
                parse_px(val, style.font_size)
            } {
                style.margin.right = px;
            }
        }
        "margin-bottom" => {
            if let Some(px) = if val == "auto" {
                Some(0.0)
            } else {
                parse_px(val, style.font_size)
            } {
                style.margin.bottom = px;
            }
        }
        "margin-left" => {
            if let Some(px) = if val == "auto" {
                Some(0.0)
            } else {
                parse_px(val, style.font_size)
            } {
                style.margin.left = px;
            }
        }
        "padding" => {
            if let Some(edges) = parse_box_shorthand(val, style.font_size) {
                style.padding = edges;
            }
        }
        "padding-top" => {
            if let Some(px) = parse_px(val, style.font_size) {
                style.padding.top = px;
            }
        }
        "padding-right" => {
            if let Some(px) = parse_px(val, style.font_size) {
                style.padding.right = px;
            }
        }
        "padding-bottom" => {
            if let Some(px) = parse_px(val, style.font_size) {
                style.padding.bottom = px;
            }
        }
        "padding-left" | "padding-inline-start" => {
            if let Some(px) = parse_px(val, style.font_size) {
                style.padding.left = px;
            }
        }
        "padding-inline-end" => {
            if let Some(px) = parse_px(val, style.font_size) {
                style.padding.right = px;
            }
        }
        "padding-block-start" => {
            if let Some(px) = parse_px(val, style.font_size) {
                style.padding.top = px;
            }
        }
        "padding-block-end" => {
            if let Some(px) = parse_px(val, style.font_size) {
                style.padding.bottom = px;
            }
        }
        "padding-block" => {
            let nums: Vec<f32> = val
                .split_whitespace()
                .filter_map(|p| parse_px(p, style.font_size))
                .collect();
            if let Some(&first) = nums.first() {
                style.padding.top = first;
                style.padding.bottom = nums.get(1).copied().unwrap_or(first);
            }
        }
        "padding-inline" => {
            let nums: Vec<f32> = val
                .split_whitespace()
                .filter_map(|p| parse_px(p, style.font_size))
                .collect();
            if let Some(&first) = nums.first() {
                style.padding.left = first;
                style.padding.right = nums.get(1).copied().unwrap_or(first);
            }
        }
        "margin-block-start" => {
            if let Some(px) = parse_px(val, style.font_size) {
                style.margin.top = px;
            }
        }
        "margin-block-end" => {
            if let Some(px) = parse_px(val, style.font_size) {
                style.margin.bottom = px;
            }
        }
        "margin-inline-start" => {
            if let Some(px) = parse_px(val, style.font_size) {
                style.margin.left = px;
            }
        }
        "margin-inline-end" => {
            if let Some(px) = parse_px(val, style.font_size) {
                style.margin.right = px;
            }
        }
        "margin-block" => {
            let nums: Vec<f32> = val
                .split_whitespace()
                .filter_map(|p| parse_px(p, style.font_size))
                .collect();
            if let Some(&first) = nums.first() {
                style.margin.top = first;
                style.margin.bottom = nums.get(1).copied().unwrap_or(first);
            }
        }
        "margin-inline" => {
            let nums: Vec<f32> = val
                .split_whitespace()
                .filter_map(|p| parse_px(p, style.font_size))
                .collect();
            if let Some(&first) = nums.first() {
                style.margin.left = first;
                style.margin.right = nums.get(1).copied().unwrap_or(first);
            }
        }
        _ => {}
    }
}

fn parse_box_shorthand(val: &str, font_size: f32) -> Option<EdgeSizes> {
    let nums: Vec<f32> = val
        .split_whitespace()
        .filter_map(|part| parse_px(part, font_size))
        .collect();
    match nums.as_slice() {
        [all] => Some(EdgeSizes {
            top: *all,
            right: *all,
            bottom: *all,
            left: *all,
        }),
        [v, h] => Some(EdgeSizes {
            top: *v,
            right: *h,
            bottom: *v,
            left: *h,
        }),
        [t, h, b] => Some(EdgeSizes {
            top: *t,
            right: *h,
            bottom: *b,
            left: *h,
        }),
        [t, r, b, l, ..] => Some(EdgeSizes {
            top: *t,
            right: *r,
            bottom: *b,
            left: *l,
        }),
        [] => None,
    }
}

fn computed_border_width(
    source: &str,
    font_size: f32,
    root_font_size: f32,
    viewport_w: f32,
    viewport_h: f32,
) -> Option<f32> {
    let source = source.to_ascii_lowercase();
    match source.as_str() {
        "thin" => return Some(1.),
        "medium" => return Some(3.),
        "thick" => return Some(5.),
        _ => {}
    }
    crate::font::resolve_css_quantity(
        &source,
        |unit| match unit {
            "px" => Some(1.),
            "em" => Some(f64::from(font_size)),
            "rem" => Some(f64::from(root_font_size)),
            "ex" | "ch" => Some(f64::from(font_size) / 2.),
            "pt" => Some(96. / 72.),
            "pc" => Some(16.),
            "in" => Some(96.),
            "cm" => Some(96. / 2.54),
            "mm" => Some(96. / 25.4),
            "q" => Some(96. / 101.6),
            "vw" => Some(f64::from(viewport_w) / 100.),
            "vh" => Some(f64::from(viewport_h) / 100.),
            "vmin" => Some(f64::from(viewport_w.min(viewport_h)) / 100.),
            "vmax" => Some(f64::from(viewport_w.max(viewport_h)) / 100.),
            _ => None,
        },
        false,
        false,
    )
    .map(|v| v as f32)
    .filter(|v| v.is_finite())
}

fn computed_spacing(
    prop: &str,
    source: &str,
    font_size: f32,
    root_font_size: f32,
    viewport_w: f32,
    viewport_h: f32,
) -> Option<String> {
    let parts = crate::font::tokens(source)?;
    let max = if prop == "border-spacing" { 2 } else { 3 };
    if parts.is_empty() || parts.len() > max {
        return None;
    }
    let mut values = Vec::new();
    let mut hanging = false;
    let mut each_line = false;
    for part in parts {
        let crate::font::Token::Word(word, _) = part else {
            return None;
        };
        let word = word.to_ascii_lowercase();
        if prop == "text-indent" && word == "hanging" {
            if hanging {
                return None;
            }
            hanging = true;
            continue;
        }
        if prop == "text-indent" && word == "each-line" {
            if each_line {
                return None;
            }
            each_line = true;
            continue;
        }
        if prop == "text-indent" && !values.is_empty() {
            return None;
        }
        let scale = |unit: &str| match unit {
            "px" => Some(1.),
            "em" => Some(f64::from(font_size)),
            "rem" => Some(f64::from(root_font_size)),
            "ex" | "ch" => Some(f64::from(font_size) / 2.),
            "pt" => Some(96. / 72.),
            "pc" => Some(16.),
            "in" => Some(96.),
            "cm" => Some(96. / 2.54),
            "mm" => Some(96. / 25.4),
            "q" => Some(96. / 101.6),
            "vw" | "svw" | "lvw" | "dvw" => Some(f64::from(viewport_w) / 100.),
            "vh" | "svh" | "lvh" | "dvh" => Some(f64::from(viewport_h) / 100.),
            "vmin" => Some(f64::from(viewport_w.min(viewport_h)) / 100.),
            "vmax" => Some(f64::from(viewport_w.max(viewport_h)) / 100.),
            "%" if prop == "text-indent" => Some(1.),
            _ => None,
        };
        if prop == "text-indent" && word.contains('%') && word.contains('(') {
            values.push(crate::css_math::computed_length_percentage(&word, scale)?);
        } else {
            let length =
                crate::font::resolve_css_quantity(&word, scale, false, prop == "text-indent")?;
            values.push(if word.contains('%') {
                format!("{length}%")
            } else {
                format!("{length}px")
            });
        }
    }
    if values.is_empty() {
        return None;
    }
    if prop == "border-spacing" && values.len() == 2 && values[0] == values[1] {
        values.pop();
    }
    let mut value = values.join(" ");
    if hanging {
        value.push_str(" hanging");
    }
    if each_line {
        value.push_str(" each-line");
    }
    Some(value)
}

pub fn parse_px(raw: &str, font_size: f32) -> Option<f32> {
    parse_px_with_viewport(raw, font_size, 1280.0, 720.0)
}

pub fn parse_px_with_viewport(
    raw: &str,
    font_size: f32,
    viewport_w: f32,
    viewport_h: f32,
) -> Option<f32> {
    let s = raw.trim().to_ascii_lowercase();
    if s == "0" {
        return Some(0.0);
    }
    if let Some(inner) = s.strip_prefix("calc(").and_then(|r| r.strip_suffix(')')) {
        return eval_simple_math_expr(inner, font_size, viewport_w, viewport_h);
    }
    if let Some(inner) = s.strip_prefix("min(").and_then(|r| r.strip_suffix(')')) {
        let vals: Vec<f32> = inner
            .split(',')
            .filter_map(|p| parse_px_with_viewport(p, font_size, viewport_w, viewport_h))
            .collect();
        return vals.into_iter().reduce(f32::min);
    }
    if let Some(inner) = s.strip_prefix("max(").and_then(|r| r.strip_suffix(')')) {
        let vals: Vec<f32> = inner
            .split(',')
            .filter_map(|p| parse_px_with_viewport(p, font_size, viewport_w, viewport_h))
            .collect();
        return vals.into_iter().reduce(f32::max);
    }
    if let Some(inner) = s.strip_prefix("clamp(").and_then(|r| r.strip_suffix(')')) {
        let vals: Vec<f32> = inner
            .split(',')
            .filter_map(|p| parse_px_with_viewport(p, font_size, viewport_w, viewport_h))
            .collect();
        if vals.len() == 3 {
            return Some(vals[1].max(vals[0]).min(vals[2]));
        }
    }
    if let Some(px) = s.strip_suffix("px") {
        return px.trim().parse::<f32>().ok();
    }
    if let Some(rem) = s.strip_suffix("rem") {
        return rem.trim().parse::<f32>().ok().map(|v| v * 16.0);
    }
    if let Some(em) = s.strip_suffix("em") {
        return em.trim().parse::<f32>().ok().map(|v| v * font_size);
    }
    for suffix in ["dvh", "svh", "lvh", "vh"] {
        if let Some(num) = s.strip_suffix(suffix) {
            return num
                .trim()
                .parse::<f32>()
                .ok()
                .map(|v| v * (viewport_h / 100.0));
        }
    }
    for suffix in ["dvw", "svw", "lvw", "vw"] {
        if let Some(num) = s.strip_suffix(suffix) {
            return num
                .trim()
                .parse::<f32>()
                .ok()
                .map(|v| v * (viewport_w / 100.0));
        }
    }
    s.parse::<f32>().ok()
}

fn eval_simple_math_expr(
    expr: &str,
    font_size: f32,
    viewport_w: f32,
    viewport_h: f32,
) -> Option<f32> {
    if let Some((lhs, rhs)) = expr.split_once(" + ") {
        return Some(
            parse_px_with_viewport(lhs, font_size, viewport_w, viewport_h)?
                + parse_px_with_viewport(rhs, font_size, viewport_w, viewport_h)?,
        );
    }
    if let Some((lhs, rhs)) = expr.split_once(" - ") {
        return Some(
            parse_px_with_viewport(lhs, font_size, viewport_w, viewport_h)?
                - parse_px_with_viewport(rhs, font_size, viewport_w, viewport_h)?,
        );
    }
    if let Some((lhs, rhs)) = expr.split_once('*') {
        let a = parse_px_with_viewport(lhs, font_size, viewport_w, viewport_h)?;
        let b = parse_px_with_viewport(rhs, font_size, viewport_w, viewport_h)?;
        return Some(a * b);
    }
    if let Some((lhs, rhs)) = expr.split_once('/') {
        let a = parse_px_with_viewport(lhs, font_size, viewport_w, viewport_h)?;
        let b = parse_px_with_viewport(rhs, font_size, viewport_w, viewport_h)?;
        if b.abs() > f32::EPSILON {
            return Some(a / b);
        }
    }
    parse_px_with_viewport(expr, font_size, viewport_w, viewport_h)
}

pub fn parse_grid_columns_count(raw: &str) -> usize {
    let s = raw.trim().to_ascii_lowercase();
    if let Some(rest) = s.strip_prefix("repeat(").and_then(|r| r.strip_suffix(')'))
        && let Some((count_str, _track)) = rest.split_once(',')
        && let Ok(c) = count_str.trim().parse::<usize>()
    {
        return c.max(1);
    }
    let count = s.split_whitespace().count();
    count.max(1)
}

pub fn normalize_css_color(raw: &str) -> String {
    let s = raw.trim().to_ascii_lowercase();
    if let Some(hex) = s.strip_prefix('#')
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).unwrap_or(0) * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).unwrap_or(0) * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).unwrap_or(0) * 17;
                return format!("rgb({r}, {g}, {b})");
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).unwrap_or(0);
                let g = u8::from_str_radix(&hex[2..4], 16).unwrap_or(0);
                let b = u8::from_str_radix(&hex[4..6], 16).unwrap_or(0);
                return format!("rgb({r}, {g}, {b})");
            }
            _ => {}
        }
    }
    match s.as_str() {
        "black" => "rgb(0, 0, 0)".to_owned(),
        "white" => "rgb(255, 255, 255)".to_owned(),
        "red" => "rgb(255, 0, 0)".to_owned(),
        "green" => "rgb(0, 128, 0)".to_owned(),
        "blue" => "rgb(0, 0, 255)".to_owned(),
        "transparent" => "rgba(0, 0, 0, 0)".to_owned(),
        _ => agent_browser_dom::computed_css_color(raw).unwrap_or_else(|| raw.trim().to_owned()),
    }
}

fn parse_border_shorthand(val: &str, font_size: f32) -> Option<(f32, Option<String>)> {
    let mut width = None;
    let mut color = None;
    for token in val.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        if matches!(lower.as_str(), "none" | "hidden") {
            return Some((0.0, None));
        }
        if matches!(
            lower.as_str(),
            "solid" | "dashed" | "dotted" | "double" | "groove" | "ridge" | "inset" | "outset"
        ) {
            continue;
        }
        if width.is_none()
            && let Some(px) = parse_px(token, font_size)
        {
            width = Some(px);
            continue;
        }
        color = Some(normalize_css_color(token));
    }
    width.map(|w| (w, color))
}

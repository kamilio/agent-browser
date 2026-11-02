use std::collections::{BTreeMap, BTreeSet};
use crate::StyleProperties;

use agent_browser_dom::selectors::{
    ComplexSelector, SimpleSelector, matches_complex, parse_selector_list,
};
use agent_browser_dom::{DocumentTree, NodeId, NodeKind};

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
        match ascii_lowercase(raw.trim()).as_ref() {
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
    GridLanes,
    InlineGridLanes,
    Table,
    TableCaption,
    TableRow,
    TableCell,
    None,
}

impl Display {
    pub fn parse(raw: &str) -> Option<Self> {
        match ascii_lowercase(raw.trim()).as_ref() {
            "block" | "list-item" => Some(Self::Block),
            "inline" => Some(Self::Inline),
            "inline-block" => Some(Self::InlineBlock),
            "flex" | "inline-flex" => Some(Self::Flex),
            "grid" | "inline-grid" => Some(Self::Grid),
            "grid-lanes" | "block grid-lanes" | "grid-lanes block" => Some(Self::GridLanes),
            "inline-grid-lanes" | "inline grid-lanes" | "grid-lanes inline" => Some(Self::InlineGridLanes),
            "table" => Some(Self::Table),
            "table-caption" => Some(Self::TableCaption),
            "table-row" => Some(Self::TableRow),
            "table-cell" => Some(Self::TableCell),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentVisibility {
    Visible,
    Hidden,
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    Visible,
    Hidden,
    Collapse,
}

impl Visibility {
    pub fn parse(raw: &str) -> Option<Self> {
        match ascii_lowercase(raw.trim()).as_ref() {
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
        match ascii_lowercase(raw.trim()).as_ref() {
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
        match ascii_lowercase(raw.trim()).as_ref() {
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
    fn set(&mut self, side: usize, px: f32) {
        match side {
            0 => self.top = px,
            1 => self.right = px,
            2 => self.bottom = px,
            _ => self.left = px,
        }
    }

    pub fn horizontal(&self) -> f32 {
        self.left + self.right
    }

    pub fn vertical(&self) -> f32 {
        self.top + self.bottom
    }
}

// The cascade keeps percentages for inheritance. Layout fills the used edges once
// it knows the containing block; intrinsic measurements run before that point.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PercentageSpacing {
    mask: u8,
    used: std::sync::OnceLock<(EdgeSizes, EdgeSizes, u8)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum IntrinsicWidth {
    #[default]
    None,
    Min,
    Max,
    Fit,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComputedStyle {
    pub display: Display,
    pub visibility: Visibility,
    pub content_visibility: ContentVisibility,
    pub position: Position,
    pub flex_direction: FlexDirection,
    pub flex_grow: f32,
    pub flex_basis: Option<f32>,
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
    pub auto_margins: [bool; 4], // top, right, bottom, left
    pub padding: EdgeSizes,
    pub border: EdgeSizes,
    pub font_size: f32,
    pub color: String,
    pub background_color: String,
    pub opacity: f32,
    pub properties: StyleProperties,
}

impl Default for ComputedStyle {
    fn default() -> Self {
        Self::with_parent(None)
    }
}

impl ComputedStyle {
    fn with_parent(parent: Option<&Self>) -> Self {
        Self {
            display: Display::Block,
            content_visibility: ContentVisibility::Visible,
            visibility: parent.map_or(Visibility::Visible, |p| p.visibility),
            position: Position::Static,
            flex_direction: FlexDirection::Row,
            flex_grow: 0.0,
            flex_basis: None,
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
            auto_margins: [false; 4],
            padding: EdgeSizes::default(),
            border: EdgeSizes::default(),
            font_size: parent.map_or(16.0, |p| p.font_size),
            color: parent.map_or_else(|| "rgb(0, 0, 0)".to_owned(), |p| p.color.clone()),
            background_color: "rgba(0, 0, 0, 0)".to_owned(),
            opacity: 1.0,
            properties: parent.map_or_else(StyleProperties::default, |p| StyleProperties::inherit(&p.properties)),
        }
    }
}

const TEXT_DECORATION: [(&str, &str); 4] = [
    ("text-decoration-line", "none"),
    ("text-decoration-thickness", "auto"),
    ("text-decoration-style", "solid"),
    ("text-decoration-color", "currentcolor"),
];

const MARGINS: [&str; 4] = ["margin-top", "margin-right", "margin-bottom", "margin-left"];
const PADDINGS: [&str; 4] = ["padding-top", "padding-right", "padding-bottom", "padding-left"];
fn spacing_sides(prop: &str) -> Option<&'static [&'static str]> {
    Some(match prop {
        "margin" => &MARGINS,
        "padding" => &PADDINGS,
        "margin-block" => &["margin-block-start", "margin-block-end"],
        "margin-inline" => &["margin-inline-start", "margin-inline-end"],
        "padding-block" => &["padding-block-start", "padding-block-end"],
        "padding-inline" => &["padding-inline-start", "padding-inline-end"],
        _ => return None,
    })
}

impl ComputedStyle {
    pub(crate) fn has_percentage_spacing(&self) -> bool {
        self.properties.percentage_spacing.is_some()
    }

    pub(crate) fn resolve_percentage_spacing(&self, basis: f32, viewport: (f32, f32)) {
        let Some(percent) = &self.properties.percentage_spacing else { return };
        percent.used.get_or_init(|| {
            let (mut margin, mut padding) = (self.margin, self.padding);
            let mut mask = percent.mask;
            let mut resolved = 0;
            while mask != 0 {
                let i = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                let key = if i < 4 { MARGINS[i] } else { PADDINGS[i - 4] };
                let value = self.properties.get(key).unwrap();
                let px = if value.contains('(') {
                    crate::evaluate_css_length_math(&ascii_lowercase(value), basis, self.font_size, 16., viewport)
                } else {
                    crate::length_dimension(value, Some(basis), self.font_size, 16., viewport)
                };
                if let Some(px) = px {
                    if i < 4 { margin.set(i, px); } else { padding.set(i - 4, px.max(0.)); }
                    resolved |= 1 << i;
                }
            }
            (margin, padding, resolved)
        });
    }

    pub(crate) fn layout_margin(&self) -> EdgeSizes {
        self.properties.percentage_spacing.as_ref().and_then(|p| p.used.get()).map_or(self.margin, |v| v.0)
    }

    pub(crate) fn layout_padding(&self) -> EdgeSizes {
        self.properties.percentage_spacing.as_ref().and_then(|p| p.used.get()).map_or(self.padding, |v| v.1)
    }

    pub(crate) fn finish_spacing(&mut self) {
        if let Some((margin, padding, mask)) = self.properties.percentage_spacing.take().and_then(|p| p.used.into_inner()) {
            self.margin = margin;
            self.padding = padding;
            self.properties.used_spacing = mask;
        }
    }

    fn set_spacing_px(&mut self, slot: usize, px: f32, auto: bool) {
        let side = slot % 4;
        let (edges, px) = if slot < 4 {
            self.auto_margins[side] = auto;
            (&mut self.margin, px)
        } else {
            (&mut self.padding, px.max(0.))
        };
        edges.set(side, px);
    }

    pub(crate) fn outer_size(&self, size: f32, edges: f32) -> f32 {
        if edges == 0.0 {
            return size;
        }
        if self
            .properties
            .get("box-sizing")
            .is_some_and(|v| v == "border-box")
        {
            size.max(edges)
        } else {
            size + edges
        }
    }

    pub(crate) fn clamp_height(&self, height: f32, edges: f32) -> f32 {
        let height = height.max(self.outer_size(self.min_height, edges));
        self.max_height.map_or(height, |h| height.min(self.outer_size(h, edges)))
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

    pub fn is_non_replaced_inline(&self, tag: &str) -> bool {
        self.display == Display::Inline
            && !matches!(
                tag,
                "img"
                    | "svg"
                    | "canvas"
                    | "video"
                    | "audio"
                    | "input"
                    | "select"
                    | "textarea"
                    | "button"
                    | "iframe"
                    | "object"
                    | "embed"
            )
    }

    pub(crate) fn wraps_text(&self) -> bool {
        if let Some(mode) = self.properties.get("text-wrap-mode") { return mode != "nowrap"; }
        !self.properties.get("white-space").is_some_and(|v| matches!(v.as_str(), "pre" | "nowrap"))
    }

    pub(crate) fn has_principal_box(&self) -> bool {
        self.display != Display::None
            && !self
                .properties
                .get("display")
                .is_some_and(|v| v.eq_ignore_ascii_case("contents"))
    }

    pub(crate) fn establishes_containing_block(&self, tag: &str, root: bool, fixed: bool) -> bool {
        if !fixed && self.position != Position::Static {
            return true;
        }
        let p = &self.properties;
        let active = |key| {
            p.get(key).is_some_and(|v| {
                !["none", "initial", "unset", "revert", "revert-layer"]
                    .iter()
                    .any(|keyword| v.eq_ignore_ascii_case(keyword))
            })
        };
        let transformable = !self.is_non_replaced_inline(tag)
            || matches!(self.position, Position::Absolute | Position::Fixed);
        if transformable
            && (["transform", "translate", "rotate", "scale", "perspective"]
                .iter()
                .any(|key| active(key))
                || p.get("transform-style")
                    .is_some_and(|v| v.eq_ignore_ascii_case("preserve-3d"))
                || p.get("contain").is_some_and(|v| {
                    v.to_ascii_lowercase()
                        .split_ascii_whitespace()
                        .any(|c| matches!(c, "layout" | "paint" | "content" | "strict"))
                })
                || p.get("content-visibility").is_some_and(|v| {
                    v.eq_ignore_ascii_case("auto") || v.eq_ignore_ascii_case("hidden")
                }))
        {
            return true;
        }
        // Filters on the document root do not establish a containing block.
        (!root && (active("filter") || active("backdrop-filter")))
            || p.get("will-change").is_some_and(|v| {
                v.to_ascii_lowercase().split(',').any(|p| match p.trim() {
                    "transform" | "translate" | "rotate" | "scale" | "perspective"
                    | "transform-style" | "contain" | "content-visibility" => transformable,
                    "filter" | "backdrop-filter" => !root,
                    "position" => !fixed,
                    _ => false,
                })
            })
    }

    pub fn has_vertical_writing_mode(&self) -> bool {
        self.properties.vertical_writing
    }

    fn physical_property<'a>(&self, name: &'a str) -> &'a str {
        let (horizontal, vertical) = match name {
            "contain-intrinsic-inline-size" => ("contain-intrinsic-width", "contain-intrinsic-height"),
            "contain-intrinsic-block-size" => ("contain-intrinsic-height", "contain-intrinsic-width"),
            "inline-size" => ("width", "height"),
            "block-size" => ("height", "width"),
            "min-inline-size" => ("min-width", "min-height"),
            "min-block-size" => ("min-height", "min-width"),
            "max-inline-size" => ("max-width", "max-height"),
            "max-block-size" => ("max-height", "max-width"),
            "margin-inline-start" | "margin-inline-end" | "margin-block-start" | "margin-block-end"
            | "padding-inline-start" | "padding-inline-end" | "padding-block-start" | "padding-block-end"
            | "inset-inline-start" | "inset-inline-end" | "inset-block-start" | "inset-block-end" => {
                let mode = self.properties.get("writing-mode").map(String::as_str).unwrap_or("horizontal-tb");
                let block = name.contains("-block-");
                let rtl = self.properties.get("direction").is_some_and(|v| v == "rtl");
                let start = if block {
                    match mode { "vertical-rl" | "sideways-rl" => 1, "vertical-lr" | "sideways-lr" => 3, _ => 0 }
                } else if mode == "horizontal-tb" {
                    if rtl { 1 } else { 3 }
                } else if rtl != (mode == "sideways-lr") { 2 } else { 0 };
                let side = if name.ends_with("-end") { (start + 2) % 4 } else { start };
                return if name.starts_with("margin-") { MARGINS[side] } else if name.starts_with("padding-") { PADDINGS[side] } else { ["top", "right", "bottom", "left"][side] };
            }
            _ => return name,
        };
        if self.has_vertical_writing_mode() { vertical } else { horizontal }
    }

    pub fn get_property_value(&self, name: &str) -> String {
        let trimmed = name.trim();
        if trimmed.eq_ignore_ascii_case("background-color") { return self.background_color.clone(); }
        if trimmed.eq_ignore_ascii_case("color") { return self.color.clone(); }
        if trimmed.starts_with("--") {
            return self.properties.get(trimmed).cloned().unwrap_or_default();
        }
        let key = ascii_lowercase(trimmed);
        let key = self.physical_property(canonical_css_property(&key));
        match key {
            "place-self" => {
                let a = self.get_property_value("align-self");
                let j = self.get_property_value("justify-self");
                return if a == j { a } else { format!("{a} {j}") };
            }
            "gap" => {
                let row = self.get_property_value("row-gap");
                let col = self.get_property_value("column-gap");
                return if row == col { row } else { format!("{row} {col}") };
            }
            "contain-intrinsic-size" => {
                let w = self.get_property_value("contain-intrinsic-width");
                let h = self.get_property_value("contain-intrinsic-height");
                return if w == h { w } else { format!("{w} {h}") };
            }
            "contain-intrinsic-height" | "contain-intrinsic-width" => return self.properties.get(key).cloned().unwrap_or_else(|| "none".into()),
            "opacity" => return self.opacity.to_string(),
            "content-visibility" => return match self.content_visibility {
                ContentVisibility::Visible => "visible", ContentVisibility::Auto => "auto", ContentVisibility::Hidden => "hidden",
            }.into(),
            "display" => return match self.display {
                Display::Block => "block".to_owned(),
                Display::Inline => "inline".to_owned(),
                Display::InlineBlock => "inline-block".to_owned(),
                Display::Flex => "flex".to_owned(),
                Display::Grid => "grid".to_owned(),
                Display::GridLanes => "grid-lanes".to_owned(),
                Display::InlineGridLanes => "inline-grid-lanes".to_owned(),
                Display::Table => "table".to_owned(),
                Display::TableCaption => "table-caption".to_owned(),
                Display::TableRow => "table-row".to_owned(),
                Display::TableCell => "table-cell".to_owned(),
                Display::None => "none".to_owned(),
            },
            "text-decoration" => {
                let mut parts = Vec::new();
                for (name, initial) in TEXT_DECORATION {
                    if let Some(v) = self.properties.get(name)
                        && !v.eq_ignore_ascii_case(initial)
                    {
                        parts.push(if name == "text-decoration-color" {
                            normalize_color(v, Some(&self.color))
                        } else {
                            v.clone()
                        });
                    }
                }
                return if parts.is_empty() {
                    "none".into()
                } else {
                    parts.join(" ")
                };
            }
            _ => {}
        }
        if let Some(sides) = spacing_sides(key) {
            let mut values: Vec<_> = sides.iter().map(|name| self.get_property_value(name)).collect();
            if values.len() == 4 && values[3] == values[1] { values.pop(); }
            if values.len() == 3 && values[2] == values[0] { values.pop(); }
            if values.len() == 2 && values[1] == values[0] { values.pop(); }
            return values.join(" ");
        }
        // Without a used box (e.g. display:none), CSSOM still resolves lengths to pixels.
        let dimension = match key {
            "width" => self.width,
            "height" => self.height,
            _ => None,
        };
        if let Some(px) = dimension { return format!("{px}px"); }
        if let Some(val) = self.properties.get(key) {
            if key == "text-decoration-color" {
                return if val.eq_ignore_ascii_case("currentcolor") { self.color.clone() } else { normalize_color(val, Some(&self.color)) };
            }
            // Layout exposes used edges, but inheritance still needs the computed percentage.
            if self.properties.used_spacing == 0 || !MARGINS.iter().chain(&PADDINGS).enumerate()
                .any(|(i, &side)| self.properties.used_spacing & (1 << i) != 0 && side == key) {
                return val.clone();
            }
        }
        match key {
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
            "font-size" => format!("{}px", self.font_size),
            "width" | "height" | "grid-auto-columns" | "grid-auto-rows" => "auto".into(),
            "overflow-x" | "overflow-y" => self
                .properties
                .get("overflow")
                .cloned()
                .unwrap_or_else(|| "visible".to_owned()),
            "padding-top" => format!("{}px", self.padding.top),
            "padding-right" => format!("{}px", self.padding.right),
            "padding-bottom" => format!("{}px", self.padding.bottom),
            "padding-left" => format!("{}px", self.padding.left),
            "margin-top" => format!("{}px", self.margin.top),
            "margin-right" => format!("{}px", self.margin.right),
            "margin-bottom" => format!("{}px", self.margin.bottom),
            "margin-left" => format!("{}px", self.margin.left),
            "min-width" if self.min_width > 0.0 => format!("{}px", self.min_width),
            "min-height" if self.min_height > 0.0 => format!("{}px", self.min_height),
            "accent-color" | "cursor" | "min-width" | "min-height" | "z-index" | "pointer-events"
            | "top" | "right" | "bottom" | "left" | "text-underline-offset" => "auto".into(),
            "align-self" | "justify-self" | "grid-row-start" | "grid-row-end" | "grid-column-start" | "grid-column-end" => "auto".into(),
            "grid-auto-flow" => "row".into(),
            "caret-color" | "outline-color" => self.color.clone(),
            "row-gap" | "column-gap" | "grid-lanes-direction" | "fit-tolerance" => "normal".into(),
            "background-image" | "grid-template-areas" | "grid-template-rows" | "grid-template-columns" | "text-transform" => "none".into(),
            "align-items" | "content" | "justify-content" | "line-height" | "overflow-wrap" => "normal".into(),
            "word-spacing" | "text-indent" => "0px".into(),
            "border-collapse" => "separate".into(),
            "box-sizing" => "content-box".into(),
            "flex-direction" => match self.flex_direction {
                FlexDirection::Row => "row".into(),
                FlexDirection::Column => "column".into(),
            },
            "font-family" => "serif".into(),
            "font-weight" => "400".into(),
            "list-style-type" => "disc".into(),
            "text-align" => "start".into(),
            "overflow" => "visible".to_owned(),
            "text-decoration-line" => "none".to_owned(),
            "text-decoration-style" => "solid".to_owned(),
            "text-decoration-thickness" => "auto".to_owned(),
            "text-decoration-color" => self.color.clone(),
            "caption-side" => "top".to_owned(),
            "writing-mode" => "horizontal-tb".to_owned(),
            "direction" => "ltr".to_owned(),
            "outline-width" | "outline-offset" | "border-width" => "0px".to_owned(),
            "outline-style" | "border-style" | "animation-name" | "transform" | "max-width" | "max-height" | "float" | "clear" => "none".to_owned(),
            _ => String::new(),
        }
    }
}

#[derive(Clone, Debug)]
struct CssRule {
    selector: ComplexSelector,
    declarations: Vec<(String, String, bool)>,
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

#[derive(Debug, Default)]
pub(crate) struct StylesheetIndex {
    rules: Vec<CssRule>,
    by_id: BTreeMap<String, Vec<usize>>,
    by_class: BTreeMap<String, Vec<usize>>,
    by_tag: BTreeMap<String, Vec<usize>>,
    universal: Vec<usize>,
    pseudos: BTreeMap<String, Vec<usize>>,
    has_revert_layer: bool,
    pub(crate) local_class_edits: bool,
}

// Candidate keys can fold ASCII case: the full selector still enforces
// case-sensitive comparisons in standards mode and in non-HTML documents.
pub(crate) fn ascii_lowercase(key: &str) -> std::borrow::Cow<'_, str> {
    if key.bytes().any(|b| b.is_ascii_uppercase()) {
        key.to_ascii_lowercase().into()
    } else {
        key.into()
    }
}

impl StylesheetIndex {
    fn matching_declarations(
        &self,
        tree: &DocumentTree,
        node: &agent_browser_dom::DocumentNode,
        tag: &str,
    ) -> Vec<&(String, String, bool)> {
        // Each bucket is already in rule order. Only a union of buckets needs sorting.
        let mut candidate_indices = std::borrow::Cow::Borrowed(self.universal.as_slice());
        let mut add = |rules| {
            if candidate_indices.is_empty() {
                candidate_indices = std::borrow::Cow::Borrowed(rules);
            } else {
                candidate_indices.to_mut().extend_from_slice(rules);
            }
        };
        if !self.by_tag.is_empty()
            && let Some(tag_rules) = self.by_tag.get(ascii_lowercase(tag).as_ref())
        {
            add(tag_rules.as_slice());
        }
        if !self.by_id.is_empty()
            && let Some(i) = node.attribute_index_ns(None, "id")
            && let Some(rules) = self.by_id.get(ascii_lowercase(&node.attributes[i].1).as_ref())
        {
            add(rules.as_slice());
        }
        if !self.by_class.is_empty()
            && let Some(i) = node.attribute_index_ns(None, "class")
        {
            for cls in node.attributes[i].1.split_ascii_whitespace() {
                if let Some(rules) = self.by_class.get(ascii_lowercase(cls).as_ref()) {
                    add(rules.as_slice());
                }
            }
        }
        if let std::borrow::Cow::Owned(indices) = &mut candidate_indices {
            indices.sort_unstable();
            indices.dedup();
        }

        self.matched_rules(tree, node.id, &candidate_indices)
    }

    fn matched_rules<'a>(
        &'a self, tree: &DocumentTree, id: NodeId, indices: &[usize],
    ) -> Vec<&'a (String, String, bool)> {
        let doc = tree.node_document(id);
        if let [i] = indices && !self.has_revert_layer {
            let rule = &self.rules[*i];
            if !matches_complex(tree, id, doc, &rule.selector) { return Vec::new(); }
            // Within one rule only importance can reorder declarations.
            let mut declarations: Vec<_> = rule.declarations.iter().collect();
            if !declarations.is_sorted_by_key(|d| d.2) {
                declarations.sort_by_key(|d| d.2);
            }
            return declarations;
        }
        // Layer order precedes specificity, and reverses for !important.
        let mut matched = Vec::new();
        for &rule_idx in indices {
            let rule = &self.rules[rule_idx];
            if matches_complex(tree, id, doc, &rule.selector) {
                for decl in &rule.declarations {
                    matched.push((rule.specificity, rule.order, decl, &rule.layer_order));
                }
            }
        }
        matched.sort_by(|a, b| {
            a.2.2
                .cmp(&b.2.2)
                .then_with(|| if a.2.2 { b.3.cmp(a.3) } else { a.3.cmp(b.3) })
                .then_with(|| a.0.cmp(&b.0))
                .then_with(|| a.1.cmp(&b.1))
        });

        if self.has_revert_layer {
            let mut reverted = BTreeSet::new();
            matched.reverse();
            matched.retain(|(_, _, (name, value, _), layer)| {
                let key = (layer.as_slice(), name.as_str());
                if value.eq_ignore_ascii_case("revert-layer") { reverted.insert(key); }
                !reverted.contains(&key)
            });
            matched.reverse();
        }
        matched.into_iter().map(|entry| entry.2).collect()
    }

    fn build(rules: Vec<CssRule>) -> Self {
        let mut index = Self {
            // A class change cannot affect another selector subject when every
            // selector tests only the element's own name and attributes.
            local_class_edits: rules.iter().all(|rule| {
                rule.selector.parts.len() == 1 && rule.selector.parts[0].1.simples.iter().all(|s| {
                    matches!(s, SimpleSelector::Type(_) | SimpleSelector::Id(_) | SimpleSelector::Class(_)
                        | SimpleSelector::ClassPrefix(_) | SimpleSelector::Attribute { .. }
                        | SimpleSelector::Universal | SimpleSelector::NoNamespace | SimpleSelector::PseudoElement(_))
                })
            }),
            has_revert_layer: rules.iter().any(|r| r.declarations.iter().any(|(_, v, _)| v.eq_ignore_ascii_case("revert-layer"))),
            rules,
            ..Self::default()
        };
        for (idx, rule) in index.rules.iter_mut().enumerate() {
            let subject = &mut rule.selector.parts.last_mut().unwrap().1.simples;
            if matches!(subject.last(), Some(SimpleSelector::PseudoElement(_))) {
                let Some(SimpleSelector::PseudoElement(name)) = subject.pop() else { unreachable!() };
                index.pseudos.entry(name).or_default().push(idx);
                continue;
            }
            let mut key = None;
            for simple in &rule.selector.parts.last().unwrap().1.simples {
                match simple {
                    SimpleSelector::Id(id) => {
                        key = Some((&mut index.by_id, id));
                        break;
                    }
                    SimpleSelector::Class(class) => key = Some((&mut index.by_class, class)),
                    SimpleSelector::Type(tag) => key = Some((&mut index.by_tag, tag)),
                    _ => {}
                }
            }
            if let Some((map, name)) = key {
                map.entry(name.to_ascii_lowercase()).or_default().push(idx);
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
    compute_layout_styles(tree, tree.root(), viewport_w, viewport_h, crate::ScreenMetrics::new(viewport_w, viewport_h, 1.)).0
}

pub(crate) fn compute_layout_styles(
    tree: &DocumentTree,
    root: NodeId,
    viewport_w: f32,
    viewport_h: f32,
    screen: crate::ScreenMetrics,
) -> (BTreeMap<NodeId, ComputedStyle>, BTreeSet<String>, StylesheetIndex) {
    let rules = parse_document_sheets(stylesheet_texts(tree, root, viewport_w, viewport_h, screen), viewport_w, viewport_h, screen, coarse_pointer(tree));
    let mut metadata = BTreeSet::new();
    for rule in &rules {
        collect_attribute_dependencies(&rule.selector, &mut metadata);
    }
    let index = StylesheetIndex::build(rules);
    let mut styles = BTreeMap::new();
    compute_node_style_recursive::<false>(tree, root, None, &index, viewport_w, viewport_h, true, &mut styles);
    (styles, metadata, index)
}

// Attribute dependencies include selectors nested in :has(), :is(), and nth-child(of ...).
fn collect_attribute_dependencies(
    selector: &agent_browser_dom::selectors::ComplexSelector,
    names: &mut BTreeSet<String>,
) {
    use agent_browser_dom::selectors::SimpleSelector::*;
    for (_, compound) in &selector.parts {
        for simple in &compound.simples {
            match simple {
                Attribute { name, .. }
                    if name.eq_ignore_ascii_case("style") || name
                        .get(..5)
                        .is_some_and(|s| s.eq_ignore_ascii_case("data-")) =>
                {
                    names.insert(name.to_ascii_lowercase());
                }
                Is(list)
                | Where(list)
                | Not(list)
                | Nth {
                    of_selectors: Some(list),
                    ..
                } => {
                    for s in list {
                        collect_attribute_dependencies(s, names);
                    }
                }
                Has(list) => {
                    for r in list {
                        collect_attribute_dependencies(&r.selector, names);
                    }
                }
                _ => {}
            }
        }
    }
}

/// Parsed author rules affecting focus. DOM edits can change selector matches
/// every frame without changing the stylesheets themselves.
#[derive(Default)]
pub struct FocusStyles {
    sources: Vec<String>,
    media: (u32, u32, bool),
    screen: Option<crate::ScreenMetrics>,
    index: StylesheetIndex,
}

impl FocusStyles {
    pub fn is_rendered(
        &mut self,
        tree: &DocumentTree,
        id: NodeId,
        width: f32,
        height: f32,
    ) -> bool {
        self.is_rendered_on_screen(tree, id, width, height, crate::ScreenMetrics::new(width, height, 1.))
    }

    pub fn is_rendered_on_screen(&mut self, tree: &DocumentTree, id: NodeId, width: f32, height: f32, screen: crate::ScreenMetrics) -> bool {
        let media = (width.to_bits(), height.to_bits(), coarse_pointer(tree));
        let sheets: Vec<_> = stylesheet_texts(tree, tree.root(), width, height, screen).collect();
        if self.screen != Some(screen) || self.media != media
            || !sheets
                .iter()
                .map(|s| s.as_ref())
                .eq(self.sources.iter().map(String::as_str))
        {
            let mut rules =
                parse_document_sheets(sheets.iter().map(|s| s.as_ref()), width, height, screen, media.2);
            rules.retain(|rule| {
                rule.declarations
                    .iter()
                    .any(|(name, _, _)| matches!(name.as_str(), "display" | "visibility"))
            });
            self.index = StylesheetIndex::build(rules);
            self.sources = sheets.into_iter().map(|s| s.into_owned()).collect();
            self.media = media;
            self.screen = Some(screen);
        }
        rendered_for_focus(tree, id, width, height, &self.index)
    }
}

// Reader-view heuristics (such as hiding aria-hidden decorations) do not affect DOM focus.
fn rendered_for_focus(
    tree: &DocumentTree,
    id: NodeId,
    width: f32,
    height: f32,
    index: &StylesheetIndex,
) -> bool {
    let mut ancestors = Vec::new();
    let mut current = Some(id);
    while let Some(n) = current {
        let Ok(node) = tree.get(n) else { return false };
        if node.kind == NodeKind::Element {
            ancestors.push(n);
        }
        current = node.parent;
    }
    let mut inherited = None;
    for n in ancestors.into_iter().rev() {
        let node = tree.get(n).unwrap();
        let tag = node.tag_name.as_str();
        let mut style = default_style_for_tag(tag, inherited.as_ref());
        if node.is_html_element()
            && (node.has_attribute("hidden")
                || (tag == "dialog" && !node.has_attribute("open"))
                || (tag == "input"
                    && node
                        .get_attribute("type")
                        .is_some_and(|t| t.eq_ignore_ascii_case("hidden"))))
        {
            style.display = Display::None;
        }
        let mut important_display = false;
        let mut important_visibility = false;
        for (name, value, important) in index.matching_declarations(tree, node, tag) {
            match name.as_str() {
                "display" => important_display |= important,
                "visibility" => important_visibility |= important,
                _ => continue,
            }
            apply_declaration_with_viewport(
                &mut style,
                inherited.as_ref(),
                name,
                value,
                width,
                height,
            );
        }
        if let Some(inline) = node.get_attribute("style") {
            for (name, value, important) in parse_declarations(inline) {
                if (name == "display" && (!important_display || important))
                    || (name == "visibility" && (!important_visibility || important))
                {
                    apply_declaration_with_viewport(
                        &mut style,
                        inherited.as_ref(),
                        &name,
                        &value,
                        width,
                        height,
                    );
                }
            }
        }
        if style.display == Display::None {
            return false;
        }
        inherited = Some(style);
    }
    inherited.is_some_and(|style| style.visibility == Visibility::Visible)
}

fn stylesheet_texts(tree: &DocumentTree, document: NodeId, width: f32, height: f32, screen: crate::ScreenMetrics) -> impl Iterator<Item = std::borrow::Cow<'_, str>> {
    tree.stylesheet_owners_in(document).into_iter().filter_map(move |id| {
        let style = tree.get(id).ok()?;
        if tree.sheet_media(style).is_some_and(|media| {
            !media.is_empty() && !evaluate_on_screen(media, width, height, screen, coarse_pointer(tree))
        }) { return None; }
        let linked = style.tag_name == "link";
        if linked && tree.is_shadow_child(id) { return None; }
        let mut p = style.parent;
        while let Some(parent) = p {
            if linked && tree.is_shadow_child(parent) { return None; }
            let node = tree.get(parent).ok()?;
            if node.tag_name.eq_ignore_ascii_case("noscript") {
                return None;
            }
            p = node.parent;
        }
        if !linked && style.get_attribute("type").is_some_and(|v| !v.is_empty() && !v.eq_ignore_ascii_case("text/css")) { return None }
        if let Some(edited) = tree.inline_sheet_source(id) { return Some(std::borrow::Cow::Borrowed(edited)) }
        if linked {
            return tree.linked_stylesheet(id).map(std::borrow::Cow::Borrowed);
        }
        if let [child] = style.children.as_slice()
            && let Ok(text) = tree.get(*child)
            && text.kind.is_text()
        {
            return Some(std::borrow::Cow::Borrowed(text.data.as_str()));
        }
        tree.child_text_content(id).ok().map(std::borrow::Cow::Owned)
    })
}

fn coarse_pointer(tree: &DocumentTree) -> bool {
    tree.document_element()
        .ok()
        .flatten()
        .and_then(|id| tree.get(id).ok()?.get_attribute("data-touch-emulation"))
        == Some("true")
}

fn parse_document_sheets<S: AsRef<str>>(
    sheets: impl Iterator<Item = S>,
    width: f32,
    height: f32,
    screen: crate::ScreenMetrics,
    coarse: bool,
) -> Vec<CssRule> {
    let mut rules = Vec::new();
    let mut order = StylesheetOrder::default();
    for sheet in sheets {
        parse_stylesheet_with_pointer(
            sheet.as_ref(),
            &mut order,
            &mut rules,
            (width, height),
            screen, coarse,
            &[],
            0,
        );
    }
    rules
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
    evaluate_on_screen(query, viewport_w, viewport_h, crate::ScreenMetrics::new(viewport_w, viewport_h, 1.), coarse_pointer)
}

fn evaluate_on_screen(query: &str, viewport_w: f32, viewport_h: f32, screen: crate::ScreenMetrics, coarse_pointer: bool) -> bool {
    let viewport = crate::MediaViewport {
        device_pixel_ratio: screen.pixel_ratio,
        width: viewport_w,
        height: viewport_h,
        ..Default::default()
    };
    crate::media::matches(query, &viewport, coarse_pointer, (screen.width, screen.height))
}

fn parse_stylesheet_with_pointer(
    css: &str,
    order: &mut StylesheetOrder,
    out: &mut Vec<CssRule>,
    viewport: (f32, f32),
    screen: crate::ScreenMetrics,
    coarse_pointer: bool,
    layer: &[String],
    nesting: usize,
) {
    if nesting > 64 {
        return;
    }
    let stripped = strip_css_comments(css);
    for (header, body) in sheet_rule_blocks(&stripped) {
        let Some(body) = body else {
            if let Some(names) = layer_prelude(header) {
                for name in names.split(',').filter(|name| !name.trim().is_empty()) {
                    order.register_layer(layer, name);
                }
            }
            continue;
        };

        let matches_group = if let Some(media) = header.strip_prefix("@media") {
            Some(evaluate_on_screen(
                media,
                viewport.0,
                viewport.1,
                screen, coarse_pointer,
            ))
        } else if header
            .get(..9)
            .is_some_and(|name| name.eq_ignore_ascii_case("@supports"))
            && header[9..].starts_with(|c: char| c == '(' || c.is_ascii_whitespace())
        {
            Some(crate::evaluate_css_supports(&header[9..], false))
        } else {
            None
        };
        if let Some(matches) = matches_group {
            if matches {
                parse_stylesheet_with_pointer(
                    body,
                    order,
                    out,
                    viewport,
                    screen, coarse_pointer,
                    layer,
                    nesting + 1,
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
                screen, coarse_pointer,
                &path,
                nesting + 1,
            );
            continue;
        }
        if header.is_empty() || header.starts_with('@') {
            continue;
        }
        let declarations = parse_declarations(body);
        if declarations.is_empty() {
            continue;
        }
        if let Ok(selectors) = parse_selector_list(header) {
            for selector in selectors {
                out.push(CssRule {
                    specificity: selector.specificity(),
                    selector,
                    declarations: declarations.clone(),
                    order: order.rule,
                    layer_order: order.layer_rank(layer),
                });
            }
            order.rule += 1;
        }
    }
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

// A missing body represents an at-rule statement or a malformed trailing prelude.
fn sheet_rule_blocks(stripped: &str) -> impl Iterator<Item = (&str, Option<&str>)> {
    let mut pos = 0usize;
    let bytes = stripped.as_bytes();
    std::iter::from_fn(move || {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= bytes.len() {
            return None;
        }
        let Some((open_idx, delimiter)) = css_rule_boundary(stripped, pos) else {
            let tail = stripped[pos..].trim();
            pos = bytes.len();
            return Some((tail, None));
        };
        let header = stripped[pos..open_idx].trim();
        if delimiter == b';' {
            pos = open_idx + 1;
            return Some((header, None));
        }
        let mut depth = 1usize;
        let mut idx = open_idx + 1;
        let mut quote = None;
        while idx < bytes.len() && depth > 0 {
            if bytes[idx] == b'\\' {
                idx = (idx + 2).min(bytes.len());
                continue;
            }
            if let Some(delimiter) = quote {
                if bytes[idx] == delimiter {
                    quote = None;
                }
            } else if matches!(bytes[idx], b'\'' | b'"') {
                quote = Some(bytes[idx]);
            } else if bytes[idx] == b'{' {
                depth += 1;
            } else if bytes[idx] == b'}' {
                depth -= 1;
            }
            idx += 1;
        }
        let body_end = if depth == 0 { idx - 1 } else { idx };
        let body = &stripped[open_idx + 1..body_end];
        pos = idx;

        Some((header, Some(body)))
    })
}

pub fn cssom_rule_blocks(css: &str) -> Vec<Vec<String>> {
    let stripped = strip_css_comments(css);
    sheet_rule_blocks(&stripped)
        .map(|(head, body)| {
            let mut parts = vec![head.to_owned()];
            if let Some(body) = body {
                parts.push(body.to_owned());
            }
            parts
        })
        .collect()
}

fn css_rule_boundary(css: &str, start: usize) -> Option<(usize, u8)> {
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

fn strip_css_comments(css: &str) -> std::borrow::Cow<'_, str> {
    if !css.contains("/*") {
        return std::borrow::Cow::Borrowed(css);
    }
    let mut out = String::with_capacity(css.len());
    let mut chars = css.chars().peekable();
    let mut quote = None;
    while let Some(c) = chars.next() {
        if c == '\\' {
            out.push(c);
            out.extend(chars.next());
        } else if let Some(delim) = quote {
            out.push(c);
            if c == delim {
                quote = None;
            }
        } else if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            while let Some(nc) = chars.next() {
                if nc == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    break;
                }
            }
        } else {
            if matches!(c, '\'' | '"') {
                quote = Some(c);
            }
            out.push(c);
        }
    }
    out.into()
}

pub(crate) fn lane_direction(value: &str) -> Option<(&str, bool, bool)> {
    let mut words = value.split_ascii_whitespace();
    let axis = words.next()?;
    let (mut fill, mut track) = (false, false);
    match axis {
        "normal" if words.next().is_none() => return Some((axis, false, false)),
        "row" | "column" => {}
        _ => return None,
    }
    for word in words {
        match word {
            "fill-reverse" if !fill => fill = true,
            "track-reverse" if !track => track = true,
            _ => return None,
        }
    }
    Some((axis, fill, track))
}

pub fn parse_declarations(decl_text: &str) -> Vec<(String, String, bool)> {
    parse_declaration_list(decl_text, true)
}

fn parse_declaration_list(decl_text: &str, expand_shorthands: bool) -> Vec<(String, String, bool)> {
    let decl_text = strip_css_comments(decl_text);
    let mut out = Vec::new();
    let mut start = 0;
    let mut append = |end, important: Option<usize>| {
        let begin = start;
        start = end + 1;
        if let Some(b) = important
            && !decl_text[b + 1..end]
                .trim()
                .eq_ignore_ascii_case("important")
        {
            return;
        }
        let Some((name, raw_val)) = decl_text[begin..important.unwrap_or(end)].split_once(':')
        else {
            return;
        };
        let raw_prop = name.trim();
        let prop = if raw_prop.starts_with("--") {
            raw_prop.to_owned()
        } else {
            raw_prop.to_ascii_lowercase()
        };
        let prop = match prop.as_str() {
            "grid-column-gap" | "grid-row-gap" | "grid-gap" => canonical_css_property(&prop).to_owned(),
            _ => prop,
        };
        if !prop.is_empty() {
            let raw = raw_val.trim();
            if matches!(prop.as_str(), "grid-template-columns" | "grid-template-rows" | "grid-auto-columns" | "grid-auto-rows")
                && !crate::supports_css_value(&prop, raw)
            {
                return;
            }
            if let Some(keys) = crate::grid_template::grid_sides(&prop) {
                if let Some(values) = crate::grid_components(&prop, raw) {
                    if expand_shorthands {
                        out.extend(keys.iter().copied().zip(values)
                            .map(|(name, value)| (name.into(), value, important.is_some())));
                    } else if let Some(value) = crate::serialize_grid(&values) {
                        out.push((prop, value, important.is_some()));
                    }
                    return;
                }
                if !crate::supports_css_value(&prop, raw) { return; }
            }
            if matches!(prop.as_str(), "place-self" | "align-self" | "justify-self") {
                if let Some(v) = crate::self_alignment_components(&prop, raw) {
                    if expand_shorthands && prop == "place-self" {
                        out.push(("align-self".into(), v[0].clone(), important.is_some()));
                        out.push((
                            "justify-self".into(),
                            v.last().unwrap().clone(),
                            important.is_some(),
                        ));
                    } else {
                        let value = if v.first() == v.last() {
                            v[0].clone()
                        } else {
                            v.join(" ")
                        };
                        out.push((prop, value, important.is_some()));
                    }
                    return;
                }
                if !crate::supports_css_value(&prop, raw) {
                    return;
                }
            }
            let value = if matches!(prop.as_str(), "grid-row-start" | "grid-column-start" | "grid-row-end" | "grid-column-end") {
                if let Some(line) = crate::grid_line::value(raw,false) { line }
                else if crate::grid_template::wide(raw) {raw.to_ascii_lowercase()}
                else if raw.contains('(') && crate::supports_css_value(&prop,raw) {raw.to_owned()}
                else {return;}
            } else if matches!(prop.as_str(), "color" | "background-color" | "border-top-color" | "border-right-color" | "border-bottom-color" | "border-left-color" | "stop-color") {
                let Some(value) = specified_color(raw) else { return; };
                value
            } else if prop == "grid-auto-flow" {
                if let Some(flow) = crate::grid_template::flow_value(raw) { flow.into() }
                else if crate::supports_css_value(&prop, raw) { if raw.contains('(') { raw.into() } else { raw.to_ascii_lowercase() } }
                else { return; }
            } else if prop == "grid-template-areas" {
                if let Some(value) = crate::grid_template::area_value(raw) {
                    value
                } else if crate::supports_css_value(&prop, raw) {
                    if raw.contains('(') { raw.to_owned() } else { raw.to_ascii_lowercase() }
                } else {
                    return;
                }
            } else if matches!(prop.as_str(), "opacity" | "content-visibility" | "grid-lanes-direction" | "fit-tolerance") {
                let lower = ascii_lowercase(raw);
                if lower.contains("var(") {
                    raw.to_owned()
                } else if matches!(lower.as_ref(), "inherit" | "unset" | "initial" | "revert" | "revert-layer") {
                    lower.into_owned()
                } else if prop == "grid-lanes-direction" {
                    if lane_direction(&lower).is_none() { return; }
                    lower.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
                } else if prop == "fit-tolerance" {
                    if matches!(lower.as_ref(), "normal" | "infinite") { lower.into_owned() }
                    else if let Some(mut v) = crate::spacing_components("padding-top", &lower) { v.remove(0) }
                    else { return; }
                } else if prop == "opacity" {
                    let Some((n, percent)) = crate::opacity_value(raw) else { return; };
                    if raw.contains('(') {
                        format!("calc({n}{})", if percent { "%" } else { "" })
                    } else if percent { (n / 100.).to_string() } else { n.to_string() }
                } else if matches!(lower.as_ref(), "visible" | "hidden" | "auto") { lower.into_owned() } else { return; }
            } else { raw.to_owned() };
            out.push((prop, value, important.is_some()));
        }
    };
    let mut quote = None;
    let mut depth = 0usize;
    let mut escaped = false;
    let mut bang = None;
    for (i, byte) in decl_text.bytes().enumerate() {
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if let Some(end) = quote {
            if byte == end {
                quote = None;
            }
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
    }
    append(decl_text.len(), bang);
    out
}

pub fn serialize_declaration_block(css: &str) -> String {
    let mut out = String::new();
    for (name, value, important) in parse_declaration_list(css, false) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&name);
        out.push_str(": ");
        if value == "0"
            && matches!(
                name.as_str(),
                "width" | "height" | "top" | "right" | "bottom" | "left"
            )
        {
            out.push_str("0px");
        } else {
            out.push_str(&value);
        }
        if important {
            out.push_str(" !important");
        }
        out.push(';');
    }
    out
}

pub(crate) fn compute_node_style_recursive<const LOCAL_EDIT: bool>(
    tree: &DocumentTree,
    node_id: NodeId,
    parent_style: Option<&ComputedStyle>,
    index: &StylesheetIndex,
    viewport_w: f32,
    viewport_h: f32,
    mut check_banner_text: bool,
    out: &mut BTreeMap<NodeId, ComputedStyle>,
) {
    let Ok(node) = tree.get(node_id) else {
        return;
    };

    if node.kind == NodeKind::Element {
        let tag = ascii_lowercase(&node.tag_name);
        if matches!(
            tag.as_ref(),
            "head" | "meta" | "link" | "script" | "style" | "title" | "noscript" | "template"
        ) {
            let mut hidden_style = default_style_for_tag(&tag, parent_style);
            hidden_style.display = Display::None;
            hidden_style
                .properties
                .insert("display".to_owned(), "none".to_owned());
            out.insert(node_id, hidden_style);
            return;
        }

        let style = compute_element_style(tree, node, &tag, parent_style, index, viewport_w, viewport_h, &mut check_banner_text);
        // With only local edits, an identical cascade here gives every
        // descendant the same inheritance and the same matching selectors.
        let mut inherited_unchanged = false;
        if LOCAL_EDIT
            && !node.children.is_empty()
            && let Some(old) = out.get(&node_id)
        {
            if old == &style {
                return;
            }
            inherited_unchanged = (old.display == Display::None)
                == (style.display == Display::None)
                && ComputedStyle::with_parent(Some(old))
                    == ComputedStyle::with_parent(Some(&style));
        }
        for &child in &node.children {
            if inherited_unchanged
                && out
                    .get(&child)
                    .is_some_and(|s| !s.properties.explicit_inheritance)
            {
                continue;
            }
            compute_node_style_recursive::<LOCAL_EDIT>(tree, child, Some(&style), index, viewport_w, viewport_h, check_banner_text, out);
        }
        out.insert(node_id, style);
    } else if !node.children.is_empty() {
        let inherited = parent_style.cloned().unwrap_or_default();
        for &child in &node.children {
            compute_node_style_recursive::<LOCAL_EDIT>(tree, child, Some(&inherited), index, viewport_w, viewport_h, check_banner_text, out);
        }
    }
}

pub(crate) fn compute_element_style(
    tree: &DocumentTree,
    node: &agent_browser_dom::DocumentNode,
    tag: &str,
    parent_style: Option<&ComputedStyle>,
    index: &StylesheetIndex,
    viewport_w: f32,
    viewport_h: f32,
    check_banner_text: &mut bool,
) -> ComputedStyle {
    let mut style = default_style_for_tag(tag, parent_style);
    if tag == "body" && node.is_html_element() {
        style.margin = EdgeSizes { top: 8., right: 8., bottom: 8., left: 8. };
    }
    if let Some(dir) = node.get_attribute("dir").filter(|v| v.eq_ignore_ascii_case("rtl") || v.eq_ignore_ascii_case("ltr")) {
        style.properties.insert("direction".into(), dir.to_ascii_lowercase());
    }

    // Preserve the native controls' UA border boxes; author declarations below override them.
    if matches!(
        tag,
        "button" | "select" | "table" | "input" | "textarea"
    ) {
        style
            .properties
            .insert("box-sizing".into(), "border-box".into());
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
        )
    });
    let is_llm_or_docusaurus_fallback_banner = *check_banner_text && matches!(tag, "blockquote" | "div" | "p")
        && !node.children.is_empty() && node.children.len() <= 6
        && tree.text_content(node.id).is_ok_and(|txt| {
            const MESSAGES: [&str; 2] = [
                "IMPORTANT: To view this page as Markdown",
                "Your Docusaurus site did not load properly.",
            ];
            let text = txt.trim_start();
            let banner = MESSAGES.iter().any(|prefix| text.starts_with(prefix));
            // textContent includes the entire subtree, including messages
            // split over several text nodes. If neither message occurs here,
            // there is no reason to collect descendant text again.
            if !banner && node.children.iter().any(|id| tree.get(*id).is_ok_and(|n| !n.children.is_empty())) {
                *check_banner_text = MESSAGES.iter().any(|prefix| text.contains(prefix));
            }
            banner
        });
    let mut is_suppressed_banner_or_popup =
        is_hidden_wiki_menu || is_llm_or_docusaurus_fallback_banner;
    let mut has_hidden_utility_class = is_suppressed_banner_or_popup;
    if !is_suppressed_banner_or_popup && let Some(cls) = node.get_attribute("class") {
        let mut conditional = false;
        for token in cls.split_whitespace() {
            match token {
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
                | "vp-navbar-dropdown-title-mobile" => {
                    is_suppressed_banner_or_popup = true;
                    has_hidden_utility_class = true;
                    break;
                }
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
                | "w-form-done"
                | "w-form-fail" => has_hidden_utility_class = true,
                "hidden" | "md:hidden" | "lg:hidden" | "xl:hidden" | "d-none" | "u-hidden"
                | "is-hidden" | "invisible" | "modal" => conditional = true,
                _ => {}
            }
        }
        if conditional && !has_hidden_utility_class {
            has_hidden_utility_class = !cls.split_whitespace().any(|t| {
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
        }
    }
    let is_css_toggle_checkbox = tag == "input"
        && node.get_attribute("type").is_some_and(|t| t.eq_ignore_ascii_case("checkbox"))
        && {
            let id_l = node.get_attribute("id").unwrap_or("").to_ascii_lowercase();
            let cls_l = node.get_attribute("class").unwrap_or("").to_ascii_lowercase();
            ["burger", "toggle", "drop", "menu", "nav-trigger", "drawer", "sidebar", "toctree", "vector-", "md-"]
                .iter()
                .any(|kw| id_l.contains(kw) || cls_l.contains(kw))
        };
    let is_unhydrated_template = (node.get_attribute("v-for").is_some()
        || node.get_attribute("ng-repeat").is_some())
        && tree.text_content(node.id).is_ok_and(|t| t.contains("{{"));
    if node.get_attribute("hidden").is_some()
        || node.get_attribute("aria-hidden") == Some("true")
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
    if let Some(parent_id) = node.parent {
        if let Ok(parent_node) = tree.get(parent_id) {
            if parent_node.kind == NodeKind::Element
                && parent_node.tag_name.eq_ignore_ascii_case("details")
                && parent_node.get_attribute("open").is_none()
                && tag != "summary"
            {
                style.display = Display::None;
                style
                    .properties
                    .insert("display".to_owned(), "none".to_owned());
            }
        }
    }

    let matched: Vec<_> = if index.rules.is_empty() { Vec::new() } else {
        index.matching_declarations(tree, node, tag)
    };
    let hidden = node.get_attribute("hidden").is_some()
        || node.get_attribute("aria-hidden") == Some("true")
        || has_hidden_utility_class
        || (tag == "dialog" && node.get_attribute("open").is_none());
    cascade_declarations(&mut style, parent_style, matched, node.get_attribute("style"), hidden, (viewport_w, viewport_h));

    // Canvas dimensions size its bitmap; CSS sizes its box independently.
    if tag != "canvas" && style.width.is_none() && style.width_pct.is_none() {
        if let Some(w_attr) = node.get_attribute("width") {
            if let Some(px) = parse_px_with_viewport(w_attr, style.font_size, viewport_w, viewport_h) {
                style.width = Some(px);
            }
        }
    }
    if tag != "canvas" && style.height.is_none() && style.height_pct.is_none() {
        if let Some(h_attr) = node.get_attribute("height") {
            if let Some(px) = parse_px_with_viewport(h_attr, style.font_size, viewport_w, viewport_h) {
                style.height = Some(px);
            }
        }
    }

    if is_suppressed_banner_or_popup || parent_style.is_some_and(|p| p.display == Display::None) {
        style.display = Display::None;
        style.properties.insert("display".to_owned(), "none".to_owned());
    }

    style
}

fn cascade_declarations(
    style: &mut ComputedStyle, parent_style: Option<&ComputedStyle>,
    matched: Vec<&(String, String, bool)>, inline_css: Option<&str>, hidden: bool,
    (viewport_w, viewport_h): (f32, f32),
) {
    let inline = inline_css.map(parse_declarations).unwrap_or_default();
    let declarations = || matched.iter().copied().chain(inline.iter());

    // Logical and physical sizes compete in the same cascade slot. Resolve the
    // writing mode before either, regardless of their order in the stylesheet.
    let mut important_props = std::collections::BTreeSet::new();
    let mut modes = Vec::new();
    for (prop, value, important) in declarations() {
        // A child can read otherwise non-inherited values through an explicit
        // inherit, including one produced by custom-property substitution.
        style.properties.explicit_inheritance |=
            value.eq_ignore_ascii_case("inherit") || value.contains("var(");
        if matches!(prop.as_str(), "writing-mode" | "direction") {
            modes.push((prop.as_str(), value, *important));
        } else if prop.starts_with("--") && (*important || !important_props.contains(prop.as_str())) {
            style.properties.insert(prop.clone(), value.clone());
            if *important { important_props.insert(prop.as_str()); }
        }
    }
    for (prop, raw, important) in modes {
        if !important && important_props.contains(prop) { continue; }
        let substituted;
        let value = if raw.contains("var(") {
            substituted = resolve_css_variables(raw, style.properties.custom());
            substituted.as_str()
        } else { raw };
        let lower = value.trim().to_ascii_lowercase();
        let initial = if prop == "direction" { "ltr" } else { "horizontal-tb" };
        let inherited = || parent_style.and_then(|p| p.properties.get(prop)).map_or(initial, String::as_str);
        let mode = match lower.as_str() {
            "vertical-rl" | "vertical-lr" | "sideways-rl" | "sideways-lr" | "horizontal-tb" if prop == "writing-mode" => lower.as_str(),
            "ltr" | "rtl" if prop == "direction" => lower.as_str(),
            "initial" => initial,
            "inherit" | "unset" | "revert" => inherited(),
            _ if raw.contains("var(") => inherited(),
            _ => continue,
        };
        style.properties.insert(prop.into(), mode.to_owned());
        if important { important_props.insert(prop); }
    }

    let mut background = None;
    let mut intrinsic_mask = 0u8;
    let mut fit_tolerance = false;
    let mut spacing_mask = 0u8;
    let mut spacing = |style: &mut ComputedStyle, key: &'static str, value: &str| {
        let (base, names) = if key.starts_with("padding-") { (4, PADDINGS) } else { (0, MARGINS) };
        let i = base + names.iter().position(|&s| s == key).unwrap();
        if let Some(px) = value.strip_suffix("px").and_then(crate::css_number) {
            if spacing_mask & (1 << i) != 0 { style.properties.remove_ordinary(key); }
            spacing_mask &= !(1 << i);
            style.set_spacing_px(i, px, false);
            return;
        }
        spacing_mask |= 1 << i;
        style.properties.insert(key.to_owned(), value.to_owned());
    };
    let mut cascade = |style: &mut ComputedStyle, prop, val, important: bool| {
        let val: &str = val;
        let prop = style.physical_property(canonical_css_property(prop));
        if matches!(prop, "writing-mode" | "direction") || prop.starts_with("--") {
            return;
        }
        if !important && important_props.contains(prop) {
            return;
        }
        if prop == "grid-lanes-direction" || prop == "fit-tolerance" {
            let substituted;
            let value = if val.contains("var(") {
                substituted = resolve_css_variables(val, style.properties.custom());
                substituted.trim()
            } else { val };
            let lower = ascii_lowercase(value);
            let computed = match lower.as_ref() {
                "inherit" => parent_style.map_or_else(|| "normal".into(), |p| p.get_property_value(prop)),
                "initial" | "unset" | "revert" | "revert-layer" => "normal".into(),
                v if prop == "grid-lanes-direction" => {
                    let Some((axis,fill,track)) = lane_direction(v) else { return; };
                    format!("{axis}{}{}", if fill { " fill-reverse" } else { "" }, if track { " track-reverse" } else { "" })
                }
                v => v.to_owned(),
            };
            if important { important_props.insert(prop); }
            fit_tolerance |= prop == "fit-tolerance";
            style.properties.insert(prop.into(), computed);
            return;
        }
        if let Some(axis) = prop.strip_prefix("contain-intrinsic-") {
            let (begin, end) = match axis { "size" => (0,2), "width" => (0,1), "height" => (1,2), _ => return };
            let resolved;
            let val = if val.contains("var(") { resolved = resolve_css_variables(val, style.properties.custom()); resolved.as_str() } else { val };
            let lower = ascii_lowercase(val);
            let values = if matches!(lower.as_ref(), "initial" | "unset" | "inherit" | "revert" | "revert-layer") {
                vec![lower.into_owned()]
            } else {
                let Some(parts) = crate::spacing_components(prop, val) else { return; };
                parts
            };
            for i in begin..end {
                let key = ["contain-intrinsic-width", "contain-intrinsic-height"][i];
                if !important && important_props.contains(key) { continue; }
                if important { important_props.insert(key); }
                let value = values.get(i-begin).unwrap_or(&values[0]);
                style.properties.insert(key.into(), value.clone());
                intrinsic_mask |= 1 << i;
            }
            return;
        }
        if prop == "gap" {
            let resolved;
            let value = if val.contains("var(") {
                resolved = resolve_css_variables(val, style.properties.custom());
                resolved.as_str()
            } else { val };
            let Some(parts) = crate::spacing_components(prop, value) else { return; };
            for (name, value) in [("row-gap", &parts[0]), ("column-gap", parts.get(1).unwrap_or(&parts[0]))] {
                if !important && important_props.contains(name) { continue; }
                if important { important_props.insert(name); }
                apply_declaration_with_viewport(style, parent_style, name, value, viewport_w, viewport_h);
            }
            return;
        }
        if matches!(prop, "inset-inline" | "inset-block") {
            let resolved;
            let val = if val.contains("var(") {
                resolved = resolve_css_variables(val, style.properties.custom());
                resolved.as_str()
            } else { val };
            let mut parts = box_components(val);
            let Some(start) = parts.next() else { return };
            let end = parts.next().unwrap_or(start);
            if parts.next().is_some() { return; }
            let keys = if prop == "inset-inline" { ["inset-inline-start", "inset-inline-end"] }
                       else { ["inset-block-start", "inset-block-end"] };
            for (key, value) in keys.into_iter().zip([start, end]) {
                let key = style.physical_property(key);
                if important || !important_props.contains(key) {
                    if important { important_props.insert(key); }
                    apply_declaration_with_viewport(style, parent_style, key, value, viewport_w, viewport_h);
                }
            }
            return;
        }
        if prop.starts_with("margin") || prop.starts_with("padding") {
            if let Some(sides) = spacing_sides(prop) {
                let resolved;
                let val = if val.contains("var(") {
                    resolved = resolve_css_variables(val, style.properties.custom());
                    resolved.as_str()
                } else { val };
                let parsed;
                let values = if val.strip_suffix('%').and_then(crate::css_number)
                    .is_some_and(|n| n >= 0. || prop.starts_with("margin")) {
                    [val; 4]
                } else {
                    let Some(parts) = crate::spacing_components(prop, val) else { return; };
                    parsed = parts;
                    let top = parsed[0].as_str();
                    let right = parsed.get(1).map_or(top, String::as_str);
                    [top, right, parsed.get(2).map_or(top, String::as_str), parsed.get(3).map_or(right, String::as_str)]
                };
                for (side, part) in sides.iter().zip(values) {
                    let key = style.physical_property(side);
                    if !important && important_props.contains(key) { continue; }
                    if important { important_props.insert(key); }
                    spacing(style, key, part);
                }
                return;
            } else if let Some(&key) = MARGINS.iter().chain(PADDINGS.iter()).find(|&&name| name == prop) {
                let resolved;
                let val = if val.contains("var(") {
                    resolved = resolve_css_variables(val, style.properties.custom());
                    resolved.as_str()
                } else { val };
                let Some(parts) = crate::spacing_components(key, val) else { return; };
                if important { important_props.insert(key); }
                spacing(style, key, &parts[0]);
                return;
            }
        }
        if prop == "place-self" {
            let resolved = resolve_css_variables(val, style.properties.custom());
            let parts = crate::self_alignment_components(prop, resolved.trim());
            for (i, key) in ["align-self", "justify-self"].into_iter().enumerate() {
                if important || !important_props.contains(key) {
                    if important {
                        important_props.insert(key);
                    }
                    let val = parts
                        .as_ref()
                        .map_or("auto", |v| v[i.min(v.len() - 1)].as_str());
                    apply_declaration_with_viewport(
                        style,
                        parent_style,
                        key,
                        val,
                        viewport_w,
                        viewport_h,
                    );
                }
            }
            return;
        }
        if let Some(keys) = crate::grid_template::grid_sides(prop) {
            // Only pending variable shorthands reach the cascade unexpanded.
            let value = resolve_css_variables(val, style.properties.custom());
            let parts = crate::grid_components(prop, value.trim());
            for (i, &key) in keys.iter().enumerate() {
                if important || !important_props.contains(key) {
                    if important { important_props.insert(key); }
                    apply_declaration_with_viewport(style, parent_style, key, parts.as_ref().map_or("unset", |v| &v[i]), viewport_w, viewport_h);
                }
            }
            return;
        }
        if prop == "text-decoration" {
            let resolved;
            let value = if val.contains("var(") {
                resolved = resolve_css_variables(val, style.properties.custom());
                resolved.as_str()
            } else {
                val
            };
            // For a single line keyword, the other three properties return to their defaults.
            let mut expanded = if matches!(
                value,
                "none" | "underline" | "overline" | "line-through" | "blink"
            ) {
                None
            } else {
                let Some(parts) = crate::parse_text_decoration_declarations(prop, value) else {
                    return;
                };
                Some(parts.into_iter())
            };
            for (name, initial) in TEXT_DECORATION {
                let part = if let Some(parts) = &mut expanded {
                    parts.next().map(|(longhand, v)| {
                        debug_assert_eq!(longhand, name);
                        v
                    })
                } else {
                    (name == "text-decoration-line" && value != "none").then(|| value.to_owned())
                };
                if !important && important_props.contains(name) {
                    continue;
                }
                if important {
                    important_props.insert(name);
                }
                let part = match part.as_deref() {
                    Some("inherit") => parent_style.map(|p| p.get_property_value(name)),
                    Some("initial" | "unset" | "revert") => None,
                    _ => part,
                };
                if let Some(part) = part
                    && part != initial
                {
                    style.properties.insert(name.to_owned(), part);
                } else {
                    style.properties.remove_ordinary(name);
                }
            }
            return;
        }
        if important {
            important_props.insert(prop);
        }
        if matches!(prop, "background" | "background-color") {
            if prop == "background" {
                let value = resolve_css_variables(val, style.properties.custom());
                style.properties.insert("background".into(), value);
            }
            background = Some(val);
            return;
        }
        apply_declaration_with_viewport(style, parent_style, prop, val, viewport_w, viewport_h);
    };
    for (prop, val, important) in matched {
        cascade(style, prop.as_str(), val.as_str(), *important);
    }

    if hidden
    {
        style.display = Display::None;
        style.properties.insert("display".to_owned(), "none".to_owned());
    }

    // Inline style attribute (only overrides !important stylesheet rules if inline is also !important)
    for (prop, val, important) in &inline {
        cascade(style, prop.as_str(), val.as_str(), *important);
    }

    if fit_tolerance && let Some(value) = style.properties.get("fit-tolerance")
        && !value.contains('%') && let Some(px) = parse_px_with_viewport(value, style.font_size, viewport_w, viewport_h) {
        style.properties.insert("fit-tolerance".into(), format!("{}px", px.max(0.)));
    }
    let force_auto = style.content_visibility == ContentVisibility::Auto;
    if force_auto { intrinsic_mask = 3; }
    while intrinsic_mask != 0 {
        let i = intrinsic_mask.trailing_zeros() as usize;
        intrinsic_mask &= intrinsic_mask - 1;
        let key = ["contain-intrinsic-width","contain-intrinsic-height"][i];
        let value = style.properties.get(key).map_or("none", String::as_str);
        let mut computed = if value == "inherit" {
            parent_style.map_or_else(|| "none".into(), |p| p.get_property_value(key))
        } else {
            let (prefix, size) = value.strip_prefix("auto ").map_or(("", value), |v| ("auto ",v));
            let size = parse_px_with_viewport(size, style.font_size,viewport_w,viewport_h)
                .map_or_else(|| "none".into(), |n| format!("{}px",n.max(0.)));
            format!("{prefix}{size}")
        };
        if force_auto && !computed.starts_with("auto ") {
            computed.insert_str(0, "auto ");
        }
        if computed.starts_with("auto ") { style.properties.remember_axes |= 1 << i; }
        style.properties.insert(key.into(), computed);
    }

    // Font-relative edges use the winning font size, even if it was declared later.
    while spacing_mask != 0 {
        let slot = spacing_mask.trailing_zeros() as usize;
        spacing_mask &= spacing_mask - 1;
        let side = slot % 4;
        let margin = slot < 4;
        let key = if margin { MARGINS[side] } else { PADDINGS[side] };
        let inherited;
        let authored = style.properties.get(key).unwrap();
        let value = match authored.as_str() {
            "inherit" => {
                inherited = parent_style.map_or_else(|| "0px".into(), |p| p.properties.get(key).cloned().unwrap_or_else(|| p.get_property_value(key)));
                inherited.as_str()
            }
            "initial" | "unset" | "revert" | "revert-layer" => "0px",
            value => value,
        };
        if value.contains('%') {
            // Cyclic percentage margins and padding use a zero basis for intrinsic
            // contributions. A calc() expression can still have a length component.
            let intrinsic = if value.contains('(') {
                crate::evaluate_css_length_math(&ascii_lowercase(value), 0., style.font_size, 16., (viewport_w,viewport_h)).unwrap_or(0.)
            } else { 0. };
            if authored != value {
                let value = value.to_owned();
                style.properties.insert(key.into(), value);
            }
            style.properties.percentage_spacing.get_or_insert_with(Default::default).mask |= 1 << slot;
            style.set_spacing_px(slot, intrinsic, false);
            continue;
        }
        let auto = margin && value == "auto";
        if let Some(px) = if auto { Some(0.) } else { parse_px_with_viewport(value, style.font_size, viewport_w, viewport_h) } {
            let px = if margin { px } else { px.max(0.) };
            if auto {
                if authored != "auto" { style.properties.insert(key.into(), "auto".into()); }
            } else {
                style.properties.remove_ordinary(key);
            }
            style.set_spacing_px(slot, px, auto);
        }
    }

    // Resolve the winning background after color, regardless of declaration order.
    if let Some(val) = background {
        let resolved;
        let val = if val.contains("var(") {
            resolved = resolve_css_variables(val, style.properties.custom());
            resolved.as_str()
        } else {
            val
        };
        style.background_color = normalize_color(val.trim(), Some(&style.color));
        style.properties.insert("background-color".into(), style.background_color.clone());
    }

}

impl StylesheetIndex {
    pub(crate) fn has_generated_pseudos(&self) -> bool {
        self.pseudos.contains_key("before") || self.pseudos.contains_key("after")
    }

    pub(crate) fn pseudo_style(
        &self,
        tree: &DocumentTree,
        id: NodeId,
        parent: &ComputedStyle,
        pseudo: &str,
        viewport_w: f32,
        viewport_h: f32,
        only_matched: bool,
    ) -> Option<ComputedStyle> {
        tree.get(id).ok()?;
        let rules = self.pseudos.get(pseudo).map_or(&[][..], Vec::as_slice);
        if only_matched && rules.is_empty() { return None; }
        let mut matched = self.matched_rules(tree, id, rules);
        if only_matched && matched.is_empty() { return None; }
        let mut style = default_style_for_tag("span", Some(parent));
        if pseudo == "marker" {
            // Marker boxes take their display and positioning from the list, not from author rules.
            style.display = if parent
                .properties
                .get("list-style-position")
                .is_some_and(|v| v == "inside")
            {
                Display::Inline
            } else {
                Display::InlineBlock
            };
            style
                .properties
                .insert("unicode-bidi".into(), "isolate".into());
            style
                .properties
                .insert("font-variant-numeric".into(), "tabular-nums".into());
            style
                .properties
                .insert("text-transform".into(), "none".into());
            // CSS Pseudo-Elements §3.2: marker text, generated content, animations
            // and transitions can be styled; box and list properties cannot.
            matched.retain(|(name, _, _)| {
                name.starts_with("--")
                    || name.starts_with("font-")
                    || name.starts_with("animation-")
                    || name.starts_with("transition-")
                    || name.starts_with("white-space-")
                    || name.starts_with("text-emphasis-")
                    || matches!(
                        name.as_str(),
                        "font"
                            | "animation"
                            | "transition"
                            | "line-height"
                            | "white-space"
                            | "color"
                            | "content"
                            | "quotes"
                            | "direction"
                            | "unicode-bidi"
                            | "cursor"
                            | "hyphens"
                            | "letter-spacing"
                            | "line-break"
                            | "overflow-wrap"
                            | "tab-size"
                            | "text-combine-upright"
                            | "text-transform"
                            | "text-decoration-skip-ink"
                            | "text-emphasis"
                            | "text-shadow"
                            | "word-break"
                            | "word-spacing"
                            | "text-wrap"
                            | "text-wrap-mode"
                            | "text-wrap-style"
                    )
            });
        }
        cascade_declarations(
            &mut style,
            Some(parent),
            matched,
            None,
            false,
            (viewport_w, viewport_h),
        );
        Some(style)
    }
}

fn default_style_for_tag(tag: &str, parent_style: Option<&ComputedStyle>) -> ComputedStyle {
    let mut style = ComputedStyle::with_parent(parent_style);
    style.display = match tag {
        "head" | "script" | "style" | "template" | "meta" | "link" | "title" | "noscript" => {
            Display::None
        }
        "span" | "a" | "strong" | "em" | "b" | "i" | "code" | "label" | "small" | "sub"
        | "sup" | "abbr" | "acronym" | "cite" | "dfn" | "kbd" | "mark" | "q" | "s" | "samp"
        | "time" | "tt" | "u" | "var" | "del" | "ins" | "big" | "font" | "bdi" | "bdo"
        | "wbr" | "ruby" | "rt" | "rp" | "iframe" | "canvas" => Display::Inline,
        "button" | "input" | "select" | "textarea" | "img" => Display::InlineBlock,
        "table" => Display::Table,
        "caption" => Display::TableCaption,
        "tr" => Display::TableRow,
        "td" | "th" => Display::TableCell,
        _ => Display::Block,
    };

    match tag {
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
    let mut current = input.trim().to_owned();
    for _ in 0..8 {
        let Some(start) = current.find("var(") else {
            break;
        };
        let rest = &current[start + 4..];
        let mut depth = 1usize;
        let mut end_rel = None;
        for (i, ch) in rest.char_indices() {
            if ch == '(' {
                depth += 1;
            } else if ch == ')' {
                depth -= 1;
                if depth == 0 {
                    end_rel = Some(i);
                    break;
                }
            }
        }
        let Some(end_idx) = end_rel else {
            break;
        };
        let inner = &rest[..end_idx];
        let (var_name, fallback) = match inner.split_once(',') {
            Some((n, fb)) => (n.trim(), Some(fb.trim())),
            None => (inner.trim(), None),
        };
        let replacement = props
            .get(var_name)
            .map(String::as_str)
            .or(fallback)
            .unwrap_or("");
        current = format!(
            "{}{}{}",
            &current[..start],
            replacement,
            &rest[end_idx + 1..]
        );
    }
    current
}

pub fn canonical_css_property(name: &str) -> &str {
    match name {
        "-moz-box-sizing" | "-webkit-box-sizing" => "box-sizing",
        "-moz-hyphens" | "-ms-hyphens" | "-webkit-hyphens" => "hyphens",
        "-webkit-text-decoration" => "text-decoration",
        "-webkit-text-decoration-line" => "text-decoration-line",
        "-webkit-text-decoration-style" => "text-decoration-style",
        "-webkit-text-decoration-color" => "text-decoration-color",
        "grid-column-gap" => "column-gap",
        "grid-row-gap" => "row-gap",
        "grid-gap" => "gap",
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

fn apply_declaration_with_viewport(
    style: &mut ComputedStyle,
    parent_style: Option<&ComputedStyle>,
    prop: &str,
    raw_val: &str,
    viewport_w: f32,
    viewport_h: f32,
) {
    if prop.starts_with("--") {
        style
            .properties
            .insert(prop.to_owned(), raw_val.trim().to_owned());
        return;
    }
    let resolved;
    let val = if raw_val.contains("var(") {
        resolved = resolve_css_variables(raw_val, style.properties.custom());
        if matches!(prop, "grid-template-columns" | "grid-template-rows" | "grid-auto-columns" | "grid-auto-rows")
            && !crate::supports_css_value(prop, resolved.trim())
        {
            if prop.starts_with("grid-auto-") { "auto" } else { "none" }
        } else {
            resolved.trim()
        }
    } else {
        raw_val.trim()
    };
    if matches!(prop, "grid-auto-flow" | "grid-auto-rows" | "grid-auto-columns" | "grid-template-rows" | "grid-template-columns")
        && (val.eq_ignore_ascii_case("inherit") || ["initial", "unset", "revert", "revert-layer"].iter().any(|k| val.eq_ignore_ascii_case(k))) {
        let initial = match prop { "grid-auto-flow" => "row", "grid-auto-rows" | "grid-auto-columns" => "auto", _ => "none" };
        let value = parent_style.filter(|_| val.eq_ignore_ascii_case("inherit")).map_or_else(|| initial.into(), |p| p.get_property_value(prop));
        apply_declaration_with_viewport(style, None, prop, &value, viewport_w, viewport_h);
        return;
    }
    if matches!(prop, "align-self" | "justify-self") {
        let computed = if val.eq_ignore_ascii_case("inherit") {
            parent_style.map_or_else(|| "auto".into(), |p| p.get_property_value(prop))
        } else if crate::grid_template::wide(val) {
            "auto".into()
        } else if raw_val.contains('(') {
            crate::self_alignment_components(prop, val)
                .map_or_else(|| "auto".into(), |mut v| v.remove(0))
        } else {
            val.into()
        };
        let computed = if computed.contains("flex-") {
            computed.replace("flex-", "flow-")
        } else {
            computed
        };
        style.properties.insert(prop.into(), computed);
        return;
    }
    if matches!(prop, "grid-row-start" | "grid-row-end" | "grid-column-start" | "grid-column-end") {
        let line = if val.eq_ignore_ascii_case("inherit") {
            parent_style.map_or_else(|| "auto".into(), |p| p.get_property_value(prop))
        } else if crate::grid_template::wide(val) {
            "auto".into()
        } else if raw_val.contains('(') {
            crate::grid_line::value(val,true).unwrap_or_else(|| "auto".into())
        } else {val.to_owned()};
        style.properties.grid_placement = true;
        style.properties.insert(prop.into(),line);
        return;
    }
    if prop == "grid-auto-flow" && raw_val.contains("var(") {
        style.properties.insert(prop.into(), crate::grid_template::flow_value(val).unwrap_or("row").into());
        return;
    }
    if prop == "grid-template-areas" {
        let computed = if val.eq_ignore_ascii_case("inherit") {
            parent_style.map_or_else(|| "none".into(), |p| p.get_property_value(prop))
        } else if raw_val.contains("var(") {
            crate::grid_template::area_value(val).unwrap_or_else(|| "none".into())
        } else if val.starts_with('"') {
            val.to_owned()
        } else {
            "none".into()
        };
        style.properties.insert(prop.into(), computed);
        return;
    }
    if prop == "color" {
        style.color = if val.eq_ignore_ascii_case("inherit") || val.eq_ignore_ascii_case("currentcolor") {
            parent_style.map_or_else(|| "rgb(0, 0, 0)".to_owned(), |p| p.color.clone())
        } else {
            normalize_color(val, Some(parent_style.map_or("black", |p| p.color.as_str())))
        };
        style.properties.insert(prop.to_owned(), style.color.clone());
        return;
    }
    if val.eq_ignore_ascii_case("stretch")
        && matches!(prop, "width" | "height" | "min-width" | "max-width" | "min-height" | "max-height")
    {
        style.properties.has_stretch_size = true;
    }
    if matches!(prop, "contain" | "container-type") { style.properties.size_containment = true; }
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
                        style, parent_style, name, &value, viewport_w, viewport_h,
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
            if let Some(sides) = box_sides(val) {
                for (name, value) in ["top", "right", "bottom", "left"].into_iter().zip(sides) {
                    apply_declaration_with_viewport(style, parent_style, name, value, viewport_w, viewport_h);
                }
            }
        }
        "outline" => {
            let lower = val.to_ascii_lowercase();
            if lower == "none" || lower == "0" {
                style.properties.insert("outline-width".to_owned(), "0px".to_owned());
                style.properties.insert("outline-style".to_owned(), "none".to_owned());
            } else if let Some((w, col)) = parse_border_shorthand(val, style.font_size) {
                style.properties.insert("outline-width".to_owned(), format!("{w}px"));
                style.properties.insert("outline-style".to_owned(), "solid".to_owned());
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
            style.properties.intrinsic_width = match val {
                "min-content" => IntrinsicWidth::Min,
                "max-content" => IntrinsicWidth::Max,
                "fit-content" => IntrinsicWidth::Fit,
                _ => IntrinsicWidth::None,
            };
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
                style.max_width = parse_px_with_viewport(val, style.font_size, viewport_w, viewport_h);
            }
        }
        "max-height" => {
            if val.trim().eq_ignore_ascii_case("none") {
                style.max_height = None;
            } else {
                style.max_height = parse_px_with_viewport(val, style.font_size, viewport_w, viewport_h);
            }
        }
        "top" => style.top = parse_px_with_viewport(val, style.font_size, viewport_w, viewport_h),
        "left" => style.left = parse_px_with_viewport(val, style.font_size, viewport_w, viewport_h),
        "font" => {
            if let Some(font) = crate::parse_css_font_shorthand(val)
                && crate::font_face::families(&font.font_family).is_some()
            {
                if let Some(px) = parse_px_with_viewport(&font.font_size, style.font_size, viewport_w, viewport_h)
                    .or_else(|| crate::resolve_absolute_font_size_px(&font.font_size)) {
                    style.font_size = px;
                    style.properties.insert("font-family".into(), font.font_family);
                    style.properties.insert("line-height".into(), font.line_height);
                    style.properties.insert("font-weight".into(), font.font_weight);
                    style.properties.insert("font-style".into(), font.font_style);
                }
            }
        }
        "font-size" => {
            if let Some(px) = parse_px_with_viewport(val, style.font_size, viewport_w, viewport_h)
                .or_else(|| crate::resolve_absolute_font_size_px(val)) {
                style.font_size = px;
            }
        }
        "grid-template-columns" | "grid-template-rows" => {
            let bit = if prop == "grid-template-rows" { 2 } else { 1 };
            let subgrid = crate::box_model::subgrid::suffix(val).is_some();
            if subgrid {
                style.properties.subgrid_axes |= bit;
            } else {
                style.properties.subgrid_axes &= !bit;
            }
            if prop == "grid-template-columns" {
                style.grid_columns = if subgrid { 1 } else { parse_grid_columns_count(val) };
            }
        }
        "content-visibility" => {
            style.content_visibility = if val.eq_ignore_ascii_case("hidden") { ContentVisibility::Hidden }
                else if val.eq_ignore_ascii_case("auto") { ContentVisibility::Auto }
                else if val.eq_ignore_ascii_case("inherit") { parent_style.map_or(ContentVisibility::Visible, |p| p.content_visibility) }
                else { ContentVisibility::Visible };
        }
        "opacity" => {
            if val.eq_ignore_ascii_case("inherit") {
                style.opacity = parent_style.map_or(1., |p| p.opacity);
            } else if let Some((n, percent)) = crate::opacity_value(val) {
                style.opacity = (if percent { n / 100. } else { n }).clamp(0., 1.) as f32;
            } else {
                style.opacity = 1.;
            }
        }
        "border-width" => {
            if let Some(edges) = parse_box_shorthand(val, style.font_size) {
                style.border = edges;
            }
        }
        "border" => {
            if let Some((w, col)) = parse_border_shorthand(val, style.font_size) {
                style.border = EdgeSizes {
                    top: w,
                    right: w,
                    bottom: w,
                    left: w,
                };
                if let Some(c) = col {
                    style.properties.insert("border-color".to_owned(), c);
                }
            }
        }
        "border-top" | "border-top-width" => {
            if let Some((w, col)) = parse_border_shorthand(val, style.font_size) {
                style.border.top = w;
                if let Some(c) = col {
                    style.properties.insert("border-color".to_owned(), c);
                }
            }
        }
        "border-right" | "border-right-width" => {
            if let Some((w, col)) = parse_border_shorthand(val, style.font_size) {
                style.border.right = w;
                if let Some(c) = col {
                    style.properties.insert("border-color".to_owned(), c);
                }
            }
        }
        "border-bottom" | "border-bottom-width" => {
            if let Some((w, col)) = parse_border_shorthand(val, style.font_size) {
                style.border.bottom = w;
                if let Some(c) = col {
                    style.properties.insert("border-color".to_owned(), c);
                }
            }
        }
        "border-left" | "border-left-width" => {
            if let Some((w, col)) = parse_border_shorthand(val, style.font_size) {
                style.border.left = w;
                if let Some(c) = col {
                    style.properties.insert("border-color".to_owned(), c);
                }
            }
        }
        _ => {}
    }
}

fn box_components(value: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0;
    value
        .split(move |c: char| {
            if c == '(' {
                depth += 1;
            }
            if c == ')' {
                depth -= 1;
            }
            depth == 0 && c.is_ascii_whitespace()
        })
        .filter(|s| !s.is_empty())
}

pub(crate) fn box_sides(value: &str) -> Option<[&str; 4]> {
    let mut parts = box_components(value);
    let top = parts.next()?;
    let right = parts.next().unwrap_or(top);
    let bottom = parts.next().unwrap_or(top);
    let left = parts.next().unwrap_or(right);
    parts.next().is_none().then_some([top, right, bottom, left])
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

pub fn parse_px(raw: &str, font_size: f32) -> Option<f32> {
    parse_px_with_viewport(raw, font_size, 1280.0, 720.0)
}

pub fn parse_px_with_viewport(
    raw: &str,
    font_size: f32,
    viewport_w: f32,
    viewport_h: f32,
) -> Option<f32> {
    let s = ascii_lowercase(raw.trim());
    if s == "0" {
        return Some(0.);
    }
    let dimension = |token: &str| {
        crate::length_dimension(token, None, font_size, 16., (viewport_w, viewport_h))
    };
    if s.contains('(') {
        crate::evaluate_dimension_math(&s, dimension)
    } else {
        // Unitless HTML dimensions retain their legacy pixel interpretation.
        dimension(&s).or_else(|| s.parse::<f32>().ok().filter(|v| v.is_finite()))
    }
}

pub fn parse_grid_columns_count(raw: &str) -> usize {
    let s = raw.trim().to_ascii_lowercase();
    if let Some(rest) = s.strip_prefix("repeat(").and_then(|r| r.strip_suffix(')')) {
        if let Some((count_str, _track)) = rest.split_once(',') {
            if let Ok(c) = count_str.trim().parse::<usize>() {
                return c.max(1);
            }
        }
    }
    let count = s.split_whitespace().count();
    count.max(1)
}

fn serialize_hex_color(hex: &[u8]) -> Option<String> {
    let (r, g, b, a) = cssparser::color::parse_hash_color(hex).ok()?;
    if a == 1. {
        return Some(format!("rgb({r}, {g}, {b})"));
    }
    let mut result = format!("rgba({r}, {g}, {b}");
    cssparser::color::serialize_color_alpha(&mut result, Some(a), true).ok()?;
    result.push(')');
    Some(result)
}

/// Preserve color keywords and element-dependent expressions in CSSOM.
pub fn specified_color(raw: &str) -> Option<String> {
    use cssparser::{Parser, Token};
    // Hex literals without escapes need no tokenizer or temporary color object.
    if let Some(hex) = raw.strip_prefix('#')
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return serialize_hex_color(hex.as_bytes());
    }
    let raw = strip_css_comments(raw);
    let raw = raw.trim();
    let mut input = Parser::new(raw);
    let token = input.next().ok()?.clone();
    if !input.is_exhausted() {
        // Substitution can turn several tokens into one color at computed-value time.
        return crate::supports_css_value("color", raw).then(|| raw.into());
    }
    match token {
        Token::Ident(ident) => {
            let lower = ascii_lowercase(&ident);
            (matches!(
                lower.as_ref(),
                "transparent"
                    | "currentcolor"
                    | "initial"
                    | "inherit"
                    | "unset"
                    | "revert"
                    | "revert-layer"
            ) || cssparser::color::parse_named_color(&lower).is_ok()
                || agent_browser_dom::system_color(&lower).is_some())
            .then(|| lower.into_owned())
        }
        Token::Hash(hex) | Token::IDHash(hex) => serialize_hex_color(hex.as_bytes()),
        Token::Function(name) => {
            let (_, args) = raw.split_once('(')?;
            match ascii_lowercase(&name).as_ref() {
                "rgb" | "rgba" | "hsl" | "hsla" | "hwb" | "lab" | "oklab" | "lch" | "oklch"
                | "color" => {
                    if crate::relative_color::after_from(args).is_some() || args.contains('(') {
                        return Some(raw.into());
                    }
                    if name.eq_ignore_ascii_case("color")
                        && let Some(channels) = linear_p3_channels(args)
                    {
                        return serialize_linear_p3(channels);
                    }
                    Some(serialize_css_color(parse_absolute_color(raw)?, raw))
                }
                "var" => crate::supports_css_value("color", raw).then(|| raw.into()),
                "env" | "attr" | "if" | "light-dark" | "color-mix" | "color-layers"
                | "contrast-color" | "alpha" => Some(raw.into()),
                _ => None,
            }
        }
        _ => None,
    }
}

// The color crate has no linear Display P3 tag. The coordinates use the
// Display P3 grammar but need its transfer function only when converting for paint.
fn linear_p3_channels(args: &str) -> Option<&str> {
    let (space, channels) = args.trim_start().split_once(char::is_whitespace)?;
    space
        .eq_ignore_ascii_case("display-p3-linear")
        .then(|| channels.strip_suffix(')').unwrap_or(channels))
}

fn serialize_linear_p3(channels: &str) -> Option<String> {
    Some(
        color::parse_color(&format!("color(display-p3 {channels})"))
            .ok()?
            .to_string()
            .replacen("display-p3", "display-p3-linear", 1),
    )
}

pub fn parse_absolute_color(raw: &str) -> Option<color::DynamicColor> {
    parse_color(raw, None)
}

pub fn parse_color(raw: &str, current: Option<&str>) -> Option<color::DynamicColor> {
    color_value(raw, current, 0)
}

pub(super) fn color_value(
    raw: &str,
    current: Option<&str>,
    depth: usize,
) -> Option<color::DynamicColor> {
    let ws = [' ', '\t', '\n', '\r', '\x0c'];
    let mut raw = raw.trim_matches(ws);
    while let Some(comment) = raw.strip_prefix("/*") {
        raw = comment.split_once("*/")?.1.trim_start_matches(ws);
    }
    if raw.eq_ignore_ascii_case("currentcolor") {
        return parse_absolute_color(current?);
    }
    let normalized;
    if let Some((name, args)) = raw.split_once('(') {
        if name.eq_ignore_ascii_case("color")
            && let Some(channels) = linear_p3_channels(args)
        {
            let mut c = color::parse_color(&format!("color(display-p3 {channels})")).ok()?;
            use color::ColorSpace;
            let [r, g, b, _] = c.components;
            c.components[..3].copy_from_slice(&color::Srgb::from_linear_srgb([r, g, b]));
            return Some(c);
        }
        let args = args.strip_suffix(')').unwrap_or(args);
        if let Some(rest) = crate::relative_color::after_from(args) {
            return if depth < 32 { crate::relative_color::parse(name, rest, current, depth + 1) } else { None };
        }
        if name.eq_ignore_ascii_case("color-mix") {
            return if depth < 32 {
                crate::color_mix::mix(args, current, depth + 1)
            } else {
                None
            };
        }
        if args.contains(',') {
            // Legacy RGB channels must use the same units; HSL saturation and
            // lightness require percentages. Neither accepts missing components.
            let mut fields = args.split(',').map(|s| s.trim_matches(ws));
            let channels = [fields.next()?, fields.next()?, fields.next()?];
            if channels
                .iter()
                .copied()
                .chain(fields.next())
                .any(|c| c.eq_ignore_ascii_case("none"))
                || fields.next().is_some()
                || (name.eq_ignore_ascii_case("rgb") || name.eq_ignore_ascii_case("rgba"))
                    && channels[1..]
                        .iter()
                        .any(|c| c.ends_with('%') != channels[0].ends_with('%'))
                || (name.eq_ignore_ascii_case("hsl") || name.eq_ignore_ascii_case("hsla"))
                    && (!channels[1].ends_with('%') || !channels[2].ends_with('%'))
            {
                return None;
            }
        }
        // The color parser requires the first HSL comma immediately after
        // the hue. CSS also closes an unterminated function at end of input.
        if args.contains(',') && args.split(',').any(|s| s.ends_with(ws)) {
            normalized = format!(
                "{name}({})",
                args.split(',')
                    .map(|s| s.trim_matches(ws))
                    .collect::<Vec<_>>()
                    .join(",")
            );
            raw = &normalized;
        } else if !raw.ends_with(')') {
            normalized = format!("{raw})");
            raw = &normalized;
        }
    }
    let (end, mut color) = color::parse_color_prefix(raw).ok().or_else(|| {
        let name = raw.to_ascii_lowercase();
        if name.contains("grey") {
            color::parse_color_prefix(&name.replace("grey", "gray")).ok()
        } else {
            agent_browser_dom::system_color(&name).map(|c| (raw.len(), c.into()))
        }
    })?;
    if end != raw.len() {
        return None;
    }
    if matches!(
        color.cs,
        color::ColorSpaceTag::Lch | color::ColorSpaceTag::Oklch
    ) {
        color.components[2] = color.components[2].rem_euclid(360.0);
        // CSS Color 4 maps 100% LCH chroma to 150; color 0.3 uses 125.
        if color.cs == color::ColorSpaceTag::Lch
            && raw
                .split_once('(')?
                .1
                .split_ascii_whitespace()
                .nth(1)
                .is_some_and(|c| c.ends_with('%'))
        {
            color.components[1] *= 1.2;
        }
    }
    Some(color)
}

// Convert polar sRGB directly in double precision before rounding to bytes:
// e.g. HWB whiteness of 30% is 76.5 and rounds to 77.
pub fn srgb_pixel(color: color::DynamicColor) -> color::Rgba8 {
    use color::ColorSpaceTag::{Hsl, Hwb};
    if !matches!(color.cs, Hsl | Hwb) {
        return color.to_alpha_color::<color::Srgb>().to_rgba8();
    }
    let [h, s, l, alpha] = color.components.map(f64::from);
    let h = h.rem_euclid(360.0) / 30.0;
    let [r, g, b] = [0.0, 8.0, 4.0].map(|n| {
        let k = (n + h) % 12.0;
        let f = (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0);
        let v = if color.cs == Hsl {
            let light = l / 100.0;
            light - (s / 100.0) * light.min(1.0 - light) * f
        } else if s + l >= 100.0 {
            s / (s + l)
        } else {
            (s + (0.5 - 0.5 * f) * (100.0 - s - l)) / 100.0
        };
        (v * 255.0).round() as u8
    });
    color::Rgba8 {
        r,
        g,
        b,
        a: (alpha * 255.0).round() as u8,
    }
}

pub fn normalize_css_color(raw: &str) -> String {
    normalize_color(raw, None)
}

fn normalize_color(raw: &str, current: Option<&str>) -> String {
    if let Some((name, args)) = raw.split_once('(')
        && name.eq_ignore_ascii_case("color")
        && let Some(channels) = linear_p3_channels(args)
        && let Some(value) = serialize_linear_p3(channels)
    {
        return value;
    }
    // Already serialized legacy sRGB needs no conversion for computed style.
    if let Some(channels) = raw.strip_prefix("rgb(").and_then(|s| s.strip_suffix(')')) {
        let mut fields = channels.split(", ");
        let byte = |s: &str| {
            s.len() <= 3
                && (s == "0"
                    || s.as_bytes()
                        .first()
                        .is_some_and(|b| matches!(b, b'1'..=b'9')))
                && s.parse::<u8>().is_ok()
        };
        if (0..3).all(|_| fields.next().is_some_and(byte)) && fields.next().is_none() {
            return raw.into();
        }
    }
    match raw {
        "white" => return "rgb(255, 255, 255)".into(),
        "black" => return "rgb(0, 0, 0)".into(),
        "transparent" => return "rgba(0, 0, 0, 0)".into(),
        _ => {}
    }
    let Some(color) = parse_color(raw, current) else {
        return raw.trim().to_owned();
    };
    serialize_css_color(color, raw)
}

pub fn serialize_css_color(mut color: color::DynamicColor, raw: &str) -> String {
    use color::ColorSpaceTag::{Hsl, Hwb, Srgb};
    let missing = color.flags.missing();
    if !color.flags.named() {
        if matches!(color.cs, Hsl | Hwb) && missing.is_empty() {
            return color.convert(Srgb).to_string();
        }
        if !matches!(color.cs, Hsl | Hwb)
            && !(color.cs == Srgb
                && !raw.contains('(')
                && agent_browser_dom::system_color(&ascii_lowercase(raw)).is_some())
        {
            return color.to_string();
        }
    } else if !matches!(color.cs, Srgb | Hsl | Hwb) {
        return color.to_string();
    }
    if !missing.is_empty() {
        if color.cs == Srgb {
            color.flags.discard_name();
            return color.to_string();
        }
        let mut css = if color.cs == Hsl {
            String::from("hsl(")
        } else {
            String::from("hwb(")
        };
        for (i, v) in color.components.into_iter().enumerate() {
            if i == 3 {
                if v == 1.0 && !missing.contains(i) {
                    break;
                }
                css.push_str(" / ");
            } else if i != 0 {
                css.push(' ');
            }
            if missing.contains(i) {
                css.push_str("none");
            } else {
                css.push_str(&v.to_string());
                if i == 1 || i == 2 {
                    css.push('%');
                }
            }
        }
        css.push(')');
        return css;
    }
    let rgb = srgb_pixel(color);
    let (r, g, b) = (rgb.r, rgb.g, rgb.b);
    let mut a = color.components[3];
    if a == 1.0 {
        format!("rgb({r}, {g}, {b})")
    } else {
        if raw.trim_start().starts_with('#') {
            let percent = (a * 100.0).round() / 100.0;
            a = if (percent * 255.0).round() as u8 == rgb.a {
                percent
            } else {
                (a * 1000.0).round() / 1000.0
            };
        }
        format!("rgba({r}, {g}, {b}, {a})")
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
        if width.is_none() {
            if let Some(px) = parse_px(token, font_size) {
                width = Some(px);
                continue;
            }
        }
        color = Some(normalize_css_color(token));
    }
    width.map(|w| (w, color))
}

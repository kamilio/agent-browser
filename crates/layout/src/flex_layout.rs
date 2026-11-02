//! Flex row sizing and line collection. Measure each subtree once, then lay it out at its
//! assigned width; measuring by repeatedly laying out nested flexes is quadratic.
use std::collections::{BTreeMap, HashMap};

use agent_browser_dom::{DocumentTree, NodeId, NodeKind};

use crate::box_model::{direct_or_control_text_len, intrinsic_element_media_size};
use crate::style::{ComputedStyle, Display, FlexDirection, Position, StylesheetIndex};
use crate::{FlexJustification, FlexLineItemInput, FlexLineResolvedItem, resolve_flex_line_items};

// Natural ratios use content dimensions. An author ratio uses the box
// selected by box-sizing. Both conversions take and return border-box sizes.
#[derive(Clone, Copy)]
pub(crate) struct AspectRatio {
    value: f32,
    border_box: bool,
}

impl AspectRatio {
    fn preferred(style: &ComputedStyle, natural: Option<f32>) -> Option<Self> {
        if let Some(css) = style.properties.get("aspect-ratio") {
            let css = css.trim();
            let ratio = css
                .strip_prefix("auto ")
                .or_else(|| css.strip_suffix(" auto"));
            if (ratio.is_none() || natural.is_none())
                && let Some(value) = crate::parse_media_ratio(ratio.unwrap_or(css))
                    .filter(|v| v.is_finite() && *v > 0.)
            {
                return Some(Self {
                    value,
                    border_box: style
                        .properties
                        .get("box-sizing")
                        .is_some_and(|v| v == "border-box"),
                });
            }
        }
        natural.map(|value| Self {
            value,
            border_box: false,
        })
    }

    pub(crate) fn width(self, h: f32, ew: f32, eh: f32) -> f32 {
        if self.border_box {
            (h * self.value).max(ew)
        } else {
            (h - eh).max(0.) * self.value + ew
        }
    }

    pub(crate) fn height(self, w: f32, ew: f32, eh: f32) -> f32 {
        if self.border_box {
            (w / self.value).max(eh)
        } else {
            (w - ew).max(0.) / self.value + eh
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct IntrinsicWidths {
    // Border-box contributions, using the same eight-pixel text advances as layout.
    pub(crate) min: f32,
    pub(crate) max: f32,
    pub(crate) media: (f32, f32),
    pub(crate) ratio: Option<AspectRatio>,
    pub(crate) control_width: f32,
    pub(crate) grid_column_min: f32,
    pub(crate) placed_items: bool,
    // No descendant or edge can grow an ancestor column, regardless of placement.
    pub(crate) empty_subgrid_width: bool,
}

impl IntrinsicWidths {
    pub(crate) fn shrink_to_fit(self, available: f32) -> f32 {
        self.max.min(available).max(self.min)
    }
}

pub(crate) fn wraps(style: &ComputedStyle) -> bool {
    style
        .properties
        .get("flex-wrap")
        .is_some_and(|value| matches!(value.as_str(), "wrap" | "wrap-reverse"))
}

fn in_flow(style: Option<&ComputedStyle>) -> bool {
    !style.is_some_and(|s| {
        s.display == Display::None || matches!(s.position, Position::Absolute | Position::Fixed)
    })
}

pub(crate) fn measure_intrinsic_widths(
    tree: &DocumentTree,
    root: NodeId,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    text: &BTreeMap<NodeId, crate::font_face::TextMetrics>,
    generated: Option<(&StylesheetIndex, (f32, f32))>,
    generated_heights: &mut HashMap<NodeId, [f32; 2]>,
) -> HashMap<NodeId, IntrinsicWidths> {
    fn measure<const HAS_PSEUDOS: bool>(
        tree: &DocumentTree,
        node: &agent_browser_dom::DocumentNode,
        style: Option<&ComputedStyle>,
        styles: &BTreeMap<NodeId, ComputedStyle>,
        result: &mut HashMap<NodeId, IntrinsicWidths>,
        nowrap: bool,
        height: Option<f32>,
        text: &BTreeMap<NodeId, crate::font_face::TextMetrics>,
        generated: Option<(&StylesheetIndex, (f32, f32))>,
        generated_heights: &mut HashMap<NodeId, [f32; 2]>,
    ) -> IntrinsicWidths {
        let id = node.id;
        if style.is_some_and(|s| s.display == Display::None) {
            return IntrinsicWidths::default();
        }
        let nowrap = style.map_or(nowrap, |s| !s.wraps_text());
        let mut size = IntrinsicWidths::default();
        if node.kind.is_text() {
            if let Some(m) = text.get(&id) {
                size.max = m.width;
                size.min = if nowrap { m.width } else { m.word };
                result.insert(id, size);
                return size;
            }
            size.max = node.data.trim().chars().count() as f32 * 8.0;
            size.min = if nowrap {
                size.max
            } else {
                node.data
                    .split_whitespace()
                    .map(|word| word.chars().count())
                    .max()
                    .unwrap_or(0) as f32
                    * 8.0
            };
        } else {
            let row = style.is_some_and(|s| {
                s.display == Display::Flex
                    && (s.flex_direction == FlexDirection::Row) != s.has_vertical_writing_mode()
            });
            let single_row = style.filter(|s| row && height.is_some() && !wraps(s));
            let auto_column = style.is_some_and(|s| s.display == Display::Grid && s.grid_columns <= 1
                && !s.has_vertical_writing_mode()
                && s.properties.get("grid-template-columns").is_none_or(|v| matches!(v.as_str(), "none" | "auto"))
                && s.properties.get("grid-auto-columns").is_none_or(|v| v == "auto"));
            size.empty_subgrid_width = style.is_some_and(|s| {
                s.properties.subgrid_axes & 1 != 0 && s.display == Display::Grid
                    && !s.has_vertical_writing_mode() && !s.has_percentage_spacing()
                    && s.column_gap == 0. && s.padding.horizontal() + s.border.horizontal() == 0.
                    && s.margin.left == 0. && s.margin.right == 0.
            });
            let mut captions = IntrinsicWidths::default();
            let mut inline_max: f32 = 0.0;
            let pseudo = |pseudo: &str| {
                if !HAS_PSEUDOS { return None; }
                let (stylesheet, (viewport_w, viewport_h)) = generated?;
                let s = stylesheet
                    .pseudo_style(tree, id, style?, pseudo, viewport_w, viewport_h, true)?;
                if matches!(s.position, Position::Absolute | Position::Fixed)
                    || !s.has_principal_box()
                {
                    return None;
                }
                let mut parser = cssparser::Parser::new(s.properties.get("content")?);
                let mut value = String::new();
                while !parser.is_exhausted() {
                    value.push_str(parser.expect_string().ok()?);
                }
                let max = value.trim().chars().count() as f32 * 8.;
                let min = if s.wraps_text() {
                    value
                        .split_whitespace()
                        .map(|w| w.chars().count())
                        .max()
                        .unwrap_or(0) as f32
                        * 8.
                } else {
                    max
                };
                let inline = s.display == Display::Inline;
                let ew = s.padding.horizontal() + s.border.horizontal();
                let (min,max) = if !inline && let Some(w) = s.width {
                    let w = s.outer_size(w, ew) + s.margin.horizontal();
                    (w,w)
                } else { (min + ew + s.margin.horizontal(), max + ew + s.margin.horizontal()) };
                let block_height = if matches!(s.display, Display::Block | Display::Grid | Display::Flex | Display::InlineBlock) {
                    let eh = s.padding.vertical() + s.border.vertical();
                    s.clamp_height(s.outer_size(s.height.unwrap_or(0.), eh), eh) + s.margin.vertical()
                } else { 0. };
                Some((min, max, inline, block_height))
            };
            if let Some((min, max, inline, height)) = pseudo("before") {
                if height != 0. { generated_heights.entry(id).or_default()[0] = height; }
                size.min = min;
                size.max = max;
                if inline {
                    inline_max = max;
                }
            }
            let mut count = 0;
            for &child in &node.children {
                let Ok(child_node) = tree.get(child) else {
                    continue;
                };
                let cs = styles.get(&child);
                let child_height = cs.and_then(|c| {
                    let specified = c
                        .height
                        .or_else(|| c.height_pct.zip(height).map(|(p, h)| h * p / 100.));
                    let stretched = || {
                        single_row
                            .filter(|s| in_flow(cs) && crate::box_model::stretches_row_height(c, s))
                            .and(height)
                    };
                    let edges = c.padding.vertical() + c.border.vertical();
                    specified
                        .map(|h| c.outer_size(h, edges))
                        .or_else(|| stretched().map(|h| h - c.margin.vertical()))
                        .map(|h| (c.clamp_height(h, edges) - edges).max(0.))
                });
                let mut contribution = measure::<HAS_PSEUDOS>(
                    tree,
                    child_node,
                    cs,
                    styles,
                    result,
                    nowrap,
                    child_height,
                    text,
                    generated,
                    generated_heights,
                );
                if !in_flow(cs) {
                    continue;
                }
                if size.empty_subgrid_width {
                    size.empty_subgrid_width = contribution.min == 0. && contribution.max == 0.
                        && cs.is_none_or(|c| !c.has_percentage_spacing() && c.margin.horizontal() == 0.
                            && (c.properties.subgrid_axes == 0 || contribution.empty_subgrid_width));
                }
                // A definite block width contributes its outer size to its parent's
                // min-content width, even when the block itself has no text.
                if !row
                    && let Some(cs) = cs
                    && cs.display == Display::Block
                    && cs.width.is_some()
                {
                    contribution.min = contribution.max;
                }
                size.placed_items |= cs.is_some_and(|c| c.properties.grid_placement || c.properties.subgrid_axes != 0);
                let margin = cs.map_or(0.0, |s| s.margin.horizontal());
                // The implicit auto track can exceed its container. Stretch
                // bounds resolve against the finished track, not during this pass.
                if auto_column && let Some(item) = cs {
                    let mut min = if item.width.is_some() { contribution.max } else { contribution.min };
                    if min + margin > size.grid_column_min
                        && (item.properties.get("min-width").is_some_and(|v| v != "auto")
                            || !matches!(crate::box_model::scroll::overflow_axes(item).0, "visible" | "clip")) {
                        min = item.outer_size(item.min_width, item.padding.horizontal() + item.border.horizontal());
                    }
                    size.grid_column_min = size.grid_column_min.max(min + margin);
                }
                if cs.is_some_and(|s| s.display == Display::TableCaption)
                    && style.is_some_and(|s| s.display == Display::Table)
                {
                    captions.min = captions.min.max(contribution.min + margin);
                    captions.max = captions.max.max(contribution.max + margin);
                    continue;
                }
                if contribution.min == 0.0 && contribution.max == 0.0 {
                    continue;
                }
                if row {
                    if style.is_some_and(wraps) {
                        size.min = size.min.max(contribution.min + margin);
                    } else {
                        size.min += contribution.min + margin;
                    }
                    size.max += contribution.max + margin;
                    count += 1;
                } else {
                    let inline = child_node.kind.is_text()
                        || cs.is_some_and(|s| {
                            matches!(s.display, Display::Inline | Display::InlineBlock)
                        });
                    if inline {
                        inline_max += contribution.max + margin;
                        size.max = size.max.max(inline_max);
                    } else {
                        inline_max = 0.0;
                        size.max = size.max.max(contribution.max + margin);
                    }
                    size.min = size.min.max(contribution.min + margin);
                }
            }
            if let Some((min, max, inline, height)) = pseudo("after") {
                if height != 0. { generated_heights.entry(id).or_default()[1] = height; }
                size.min = size.min.max(min);
                size.max = size.max.max(if inline { inline_max + max } else { max });
            }
            if let Some(s) = style {
                if row && count > 1 {
                    let gap = s.column_gap * (count - 1) as f32;
                    if !wraps(s) {
                        size.min += gap;
                    }
                    size.max += gap;
                }
                size.media = intrinsic_element_media_size(node);
                let natural = (node.tag_name == "canvas" && size.media.0 > 0. && size.media.1 > 0.)
                    .then(|| size.media.0 / size.media.1);
                size.ratio = AspectRatio::preferred(s, natural);
                let media_width = size.ratio.zip(height).map_or(size.media.0, |(r, h)| {
                    let ew = s.padding.horizontal() + s.border.horizontal();
                    let eh = s.padding.vertical() + s.border.vertical();
                    r.width(h + eh, ew, eh) - ew
                });
                size.control_width = direct_or_control_text_len(tree, node) as f32 * 8.;
                let control_width = size.control_width;
                size.min = size.min.max(media_width).max(s.min_width);
                size.max = size.max.max(media_width).max(control_width).max(size.min);
                if nowrap {
                    size.min = size.max;
                }
                if let (Some(w), _) = crate::box_model::contained_content_size(tree, node, s, styles) {
                    size.min = w;
                    size.max = w;
                }
                let edges = s.padding.horizontal() + s.border.horizontal();
                size.min += edges;
                size.max += edges;
                // Percentage widths have an indefinite containing block here.
                if let Some(width) = s.width.map(|w| s.outer_size(w, edges)) {
                    size.min = if s.display == Display::TableCaption {
                        width
                    } else {
                        size.min.min(width)
                    };
                    size.max = width;
                }
                if let Some(max) = s.max_width.map(|w| s.outer_size(w, edges)) {
                    size.min = size.min.min(max);
                    size.max = size.max.min(max);
                }
                size.min = size.min.max(s.outer_size(s.min_width, edges));
                size.min = size.min.max(captions.min);
                size.max = size.max.max(size.min).max(captions.max);
            }
        }
        size.empty_subgrid_width &= size.min == 0. && size.max == 0.;
        result.insert(id, size);
        size
    }
    let mut result = HashMap::with_capacity(styles.len());
    if let Ok(node) = tree.get(root) {
        let measure = if generated.is_some() { measure::<true> } else { measure::<false> };
        measure(
            tree,
            node,
            styles.get(&root),
            styles,
            &mut result,
            false,
            None,
            text,
            generated,
            generated_heights,
        );
    }
    result
}

pub(crate) fn ordered_items(
    tree: &DocumentTree,
    id: NodeId,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    mut out_of_flow: impl FnMut(NodeId),
) -> Vec<NodeId> {
    let Ok(node) = tree.get(id) else {
        return Vec::new();
    };
    let mut has_order = false;
    let mut children: Vec<_> = node
        .children
        .iter()
        .copied()
        .filter(|child| {
            let style = styles.get(child);
            if !in_flow(style) {
                out_of_flow(*child);
                return false;
            }
            has_order |= style.is_some_and(|s| s.properties.contains_key("order"));
            tree.get(*child).is_ok_and(|n| {
                n.kind == NodeKind::Element || (n.kind.is_text() && !n.data.trim().is_empty())
            })
        })
        .collect();
    if has_order {
        children.sort_by_key(|child| {
            styles
                .get(child)
                .and_then(|s| s.properties.get("order"))
                .and_then(|v| v.parse::<i32>().ok())
                .unwrap_or(0)
        });
    }
    children
}

pub(crate) fn resolve_rows(
    children: &[NodeId],
    style: &ComputedStyle,
    width: f32,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    intrinsic: &HashMap<NodeId, IntrinsicWidths>,
    reverse: bool,
    gap: f32,
) -> Vec<Vec<FlexLineResolvedItem>> {
    let inputs: Vec<_> = children
        .iter()
        .map(|child| {
            let size = intrinsic.get(child).copied().unwrap_or_default();
            let Some(cs) = styles.get(child) else {
                return FlexLineItemInput {
                    base_size: size.max as f64,
                    min_size: size.min as f64,
                    max_size: None,
                    grow: 0.0,
                    shrink: 1.0,
                    border_padding: 0.0,
                    margin_start: Some(0.0),
                    margin_end: Some(0.0),
                };
            };
            let edges = cs.layout_padding().horizontal() + cs.border.horizontal();
            let specified = cs
                .width
                .or_else(|| cs.width_pct.map(|pct| width * pct / 100.0))
                .map(|w| cs.outer_size(w, edges));
            let basis = cs
                .properties
                .get("flex-basis")
                .and_then(|value| value.strip_suffix('%'))
                .and_then(|pct| pct.parse::<f32>().ok())
                .map(|pct| width * pct / 100.0)
                .or(cs.flex_basis)
                .map(|w| cs.outer_size(w, edges));
            let automatic_min = specified.map_or(size.min, |w| size.min.min(w));
            let scrollable = cs
                .properties
                .get("overflow-x")
                .or_else(|| cs.properties.get("overflow"))
                .is_some_and(|v| matches!(v.as_str(), "hidden" | "auto" | "scroll"));
            let min = if cs.properties.get("min-width").is_some_and(|v| v != "auto") || scrollable {
                cs.outer_size(cs.min_width, edges)
            } else {
                automatic_min.max(cs.outer_size(cs.min_width, edges))
            };
            let left = (!cs.auto_margins[3]).then_some(cs.layout_margin().left as f64);
            let right = (!cs.auto_margins[1]).then_some(cs.layout_margin().right as f64);
            FlexLineItemInput {
                // Flex bases are content sizes; padding/borders never shrink away.
                base_size: (basis.or(specified).unwrap_or(size.max) - edges).max(0.0) as f64,
                min_size: (min - edges).max(0.0) as f64,
                max_size: cs
                    .max_width
                    .map(|max| (cs.outer_size(max, edges) - edges).max(0.0) as f64),
                grow: cs.flex_grow as f64,
                shrink: cs
                    .properties
                    .get("flex-shrink")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(1.0),
                border_padding: edges as f64,
                margin_start: if reverse {right} else {left},
                margin_end: if reverse {left} else {right},
            }
        })
        .collect();
    resolve_lines(&inputs, style, width, gap, true, reverse)
}

pub(crate) fn resolve_lines(
    inputs: &[FlexLineItemInput],
    style: &ComputedStyle,
    main_size: f32,
    gap: f32,
    horizontal: bool,
    reverse: bool,
) -> Vec<Vec<FlexLineResolvedItem>> {
    let raw = style
        .properties
        .get("justify-content")
        .map_or("normal", String::as_str);
    let align = raw
        .trim_start_matches("safe ")
        .trim_start_matches("unsafe ");
    let flipped = || {
        style
            .properties
            .get("flex-direction")
            .is_some_and(|d| d.ends_with("-reverse"))
    };
    let safe_start_at_end = (raw.starts_with("safe ")
        || matches!(align, "space-around" | "space-evenly" | "space-between"))
    .then(flipped);
    let justify = match align {
        "center" => FlexJustification::Center,
        "flex-end" => FlexJustification::FlexEnd,
        v @ ("left" | "right") if horizontal => {
            if reverse == (v == "left") {
                FlexJustification::FlexEnd
            } else {
                FlexJustification::FlexStart
            }
        }
        v @ ("start" | "left" | "right" | "end") => {
            if flipped() != (v == "end") {
                FlexJustification::FlexEnd
            } else {
                FlexJustification::FlexStart
            }
        }
        "space-between" => FlexJustification::SpaceBetween,
        "space-around" => FlexJustification::SpaceAround,
        "space-evenly" => FlexJustification::SpaceEvenly,
        _ => FlexJustification::FlexStart,
    };
    // Collect lines using hypothetical outer sizes before flexing, as in the
    // TypeScript reference. Shrinking all items first would suppress wrapping.
    let line = |start: usize, end: usize| {
        let mut items = resolve_items(&inputs[start..end], main_size, gap, justify, safe_start_at_end);
        if start != 0 {
            for item in &mut items { item.index += start; }
        }
        items
    };
    if inputs.is_empty() {
        return Vec::new();
    }
    if !wraps(style) {
        return vec![line(0, inputs.len())];
    }
    let mut lines = Vec::new();
    let mut start = 0;
    let mut occupied = 0.0;
    for (index, item) in inputs.iter().enumerate() {
        let outer = item
            .base_size
            .min(item.max_size.unwrap_or(f64::INFINITY))
            .max(item.min_size)
            .max(0.0)
            + item.border_padding
            + item.margin_start.unwrap_or(0.0)
            + item.margin_end.unwrap_or(0.0);
        let candidate = occupied + if index > start { gap as f64 } else { 0.0 } + outer;
        if index > start && candidate > main_size as f64 {
            lines.push(line(start, index));
            start = index;
            occupied = outer;
        } else {
            occupied = candidate;
        }
    }
    lines.push(line(start, inputs.len()));
    lines
}

fn resolve_items(
    inputs: &[FlexLineItemInput],
    width: f32,
    gap: f32,
    justify: FlexJustification,
    safe_start_at_end: Option<bool>,
) -> Vec<FlexLineResolvedItem> {
    let resolved = resolve_flex_line_items(inputs, width as f64, gap as f64, justify);
    match resolved {
        Ok(mut line) => {
            // Safe overflow falls back to logical start, even when the main
            // axis (and therefore the solver's coordinate system) is reversed.
            if let Some(end) = safe_start_at_end
                && line.remaining_free_space < 0.
            {
                let desired = if end { line.remaining_free_space } else { 0. };
                if let Some(first) = line.items.first() {
                    let delta = desired - (first.main_offset - first.margin_start);
                    if delta != 0. {
                        for item in &mut line.items {
                            item.main_offset += delta;
                        }
                    }
                }
            }
            line.items
        }
        Err(_) => {
            // Retain visible content on resource exhaustion, without retrying
            // an unbounded redistribution or dropping the entire container.
            let mut offset = 0.0;
            inputs
                .iter()
                .enumerate()
                .map(|(index, input)| {
                    let content_size = input
                        .base_size
                        .min(input.max_size.unwrap_or(f64::INFINITY))
                        .max(input.min_size);
                    let border_box_size = content_size + input.border_padding;
                    let margin_start = input.margin_start.unwrap_or(0.0);
                    let margin_end = input.margin_end.unwrap_or(0.0);
                    let outer_size = border_box_size + margin_start + margin_end;
                    let item = FlexLineResolvedItem {
                        index,
                        content_size,
                        border_box_size,
                        outer_size,
                        margin_start,
                        margin_end,
                        main_offset: offset + margin_start,
                    };
                    offset += outer_size + gap as f64;
                    item
                })
                .collect()
        }
    }
}

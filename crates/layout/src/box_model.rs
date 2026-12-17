use std::collections::{BTreeMap, BTreeSet};

use agent_browser_dom::{DocumentTree, NodeId, NodeKind};

use crate::flex_layout::{IntrinsicWidths, measure_intrinsic_widths, resolve_rows, wraps};
use crate::style::{ComputedStyle, Display, FlexDirection, Position, compute_styles_with_viewport};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    pub fn center(&self) -> (f32, f32) {
        (self.x + self.width * 0.5, self.y + self.height * 0.5)
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        self.width > 0.0
            && self.height > 0.0
            && x >= self.x
            && x <= self.right()
            && y >= self.y
            && y <= self.bottom()
    }
}

#[derive(Clone, Debug)]
pub struct LayoutTree {
    pub viewport_width: f32,
    pub viewport_height: f32,
    pub styles: BTreeMap<NodeId, ComputedStyle>,
    pub boxes: BTreeMap<NodeId, Rect>,
    paint_order: Vec<NodeId>,
    // Transparent subtrees retain geometry and hit targets but produce no paint.
    pub(crate) transparent: BTreeSet<NodeId>,
    untranslated_boxes: BTreeMap<NodeId, Rect>,
    // Caption margin-box heights outside each table grid, relative to its wrapper.
    table_captions: BTreeMap<NodeId, (f32, f32)>,
}

fn resolve_padding_pct_factor(raw: &str) -> Option<f32> {
    let s = raw.trim().to_ascii_lowercase();
    if let Some(num) = s.strip_suffix('%')
        && let Ok(v) = num.trim().parse::<f32>()
    {
        return Some((v / 100.0).max(0.0));
    }
    if let Some(inner) = s.strip_prefix("calc(").and_then(|r| r.strip_suffix(')')) {
        let clean = inner.replace(' ', "");
        if let Some(ratio_str) = clean
            .strip_suffix("*100%")
            .or_else(|| clean.strip_prefix("100%*"))
            && let Some((num_s, den_s)) = ratio_str.split_once('/')
            && let (Ok(n), Ok(d)) = (
                num_s.trim_matches(|c| c == '(' || c == ')').parse::<f32>(),
                den_s.trim_matches(|c| c == '(' || c == ')').parse::<f32>(),
            )
            && d.abs() > f32::EPSILON
        {
            return Some((n / d).max(0.0));
        }
    }
    None
}

fn clamp_subtree_to_rect(
    tree: &DocumentTree,
    node_id: NodeId,
    bounds: Rect,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    boxes: &mut BTreeMap<NodeId, Rect>,
) {
    if let Ok(node) = tree.get(node_id) {
        for &child in &node.children {
            if styles
                .get(&child)
                .is_some_and(|cs| cs.position == Position::Fixed)
            {
                continue;
            }
            if let Some(r) = boxes.get_mut(&child)
                && (r.width > 0.0 || r.height > 0.0)
            {
                let x1 = r.x.clamp(bounds.x, bounds.right());
                let y1 = r.y.clamp(bounds.y, bounds.bottom());
                let x2 = r.right().clamp(bounds.x, bounds.right());
                let y2 = r.bottom().clamp(bounds.y, bounds.bottom());
                *r = Rect {
                    x: x1,
                    y: y1,
                    width: (x2 - x1).max(0.0),
                    height: (y2 - y1).max(0.0),
                };
            }
            clamp_subtree_to_rect(tree, child, bounds, styles, boxes);
        }
    }
}

fn shift_subtree(
    tree: &DocumentTree,
    node_id: NodeId,
    dx: f32,
    dy: f32,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    boxes: &mut BTreeMap<NodeId, Rect>,
    is_root: bool,
) {
    if !is_root
        && let Some(cs) = styles.get(&node_id)
        && cs.position == Position::Fixed
    {
        return;
    }
    if let Some(r) = boxes.get_mut(&node_id) {
        r.x += dx;
        r.y += dy;
    }
    if let Ok(node) = tree.get(node_id) {
        for &child in &node.children {
            shift_subtree(tree, child, dx, dy, styles, boxes, false);
        }
    }
}

impl LayoutTree {
    pub fn compute(tree: &DocumentTree, viewport_width: f32, viewport_height: f32) -> Self {
        let styles = compute_styles_with_viewport(tree, viewport_width, viewport_height);
        // Ordinary block flow never consumes intrinsic-width contributions.
        // Other formatting contexts and positioned boxes can shrink to fit.
        let intrinsic = if styles.values().any(|style| {
            !matches!(style.display, Display::Block | Display::None)
                || matches!(style.position, Position::Absolute | Position::Fixed)
        }) {
            measure_intrinsic_widths(tree, &styles)
        } else {
            BTreeMap::new()
        };
        let mut boxes = BTreeMap::new();
        let mut paint_order = Vec::new();
        let mut table_captions = BTreeMap::new();
        let root = tree.root();

        layout_node(
            tree,
            root,
            0.0,
            0.0,
            viewport_width,
            None,
            &intrinsic,
            &styles,
            &mut boxes,
            &mut paint_order,
            &mut table_captions,
        );

        for &node_id in &paint_order {
            let Some(style) = styles.get(&node_id) else {
                continue;
            };
            if style.position == Position::Fixed {
                let rect = boxes.get(&node_id).copied().unwrap_or_default();
                let mut dx = 0.0f32;
                let mut dy = 0.0f32;
                if style.left.is_none()
                    && let Some(r) = style
                        .properties
                        .get("right")
                        .and_then(|v| v.trim().strip_suffix("px").or(Some(v.trim())))
                        .and_then(|v| v.trim().parse::<f32>().ok())
                {
                    let target_x = (viewport_width - rect.width - r).max(0.0);
                    dx = target_x - rect.x;
                }
                if style.top.is_none()
                    && let Some(b) = style
                        .properties
                        .get("bottom")
                        .and_then(|v| v.trim().strip_suffix("px").or(Some(v.trim())))
                        .and_then(|v| v.trim().parse::<f32>().ok())
                {
                    let target_y = (viewport_height - rect.height - b).max(0.0);
                    dy = target_y - rect.y;
                }
                if dx.abs() > 0.01 || dy.abs() > 0.01 {
                    shift_subtree(tree, node_id, dx, dy, &styles, &mut boxes, true);
                }
            }
        }

        let untranslated_boxes = crate::translation::apply_translations(
            tree,
            &styles,
            &mut boxes,
            viewport_width,
            viewport_height,
        );
        let mut transparent = BTreeSet::new();
        let paint_order = stacking_paint_order(tree, &styles, &mut transparent);

        Self {
            viewport_width,
            viewport_height,
            styles,
            boxes,
            paint_order,
            transparent,
            table_captions,
            untranslated_boxes,
        }
    }

    pub fn style_of(&self, node_id: NodeId) -> Option<&ComputedStyle> {
        self.styles.get(&node_id)
    }

    pub fn rect_of(&self, node_id: NodeId) -> Rect {
        self.boxes.get(&node_id).copied().unwrap_or_default()
    }

    /// The table grid paints separately from its caption-containing wrapper.
    pub fn paint_rect_of(&self, node_id: NodeId) -> Rect {
        let mut rect = self.rect_of(node_id);
        if let Some(&(top, bottom)) = self.table_captions.get(&node_id) {
            rect.y += top;
            rect.height = (rect.height - top - bottom).max(0.);
        }
        rect
    }

    /// Original layout coordinates, before CSS translations. Used by offset APIs.
    pub fn untranslated_rect_of(&self, node_id: NodeId) -> Rect {
        self.untranslated_boxes
            .get(&node_id)
            .copied()
            .unwrap_or_else(|| self.rect_of(node_id))
    }

    /// Transforms layout boxes into DIP viewport coordinates accounting for root scroll,
    /// visualViewport offset/scale, and browser zoom factor.
    #[allow(clippy::too_many_arguments)]
    pub fn transform_for_viewport(
        &mut self,
        tree: &DocumentTree,
        scroll_x: f32,
        scroll_y: f32,
        vv_offset_x: f32,
        vv_offset_y: f32,
        factor: f32,
        viewport_w: f32,
        viewport_h: f32,
    ) {
        let f = if factor.is_finite() && factor > 0.0 {
            factor
        } else {
            1.0
        };
        for (top, bottom) in self.table_captions.values_mut() {
            *top *= f;
            *bottom *= f;
        }
        for (&node_id, rect) in self.boxes.iter_mut() {
            let tag = tree
                .get(node_id)
                .ok()
                .map(|n| n.tag_name.as_str())
                .unwrap_or("");
            if matches!(tag, "html" | "body") {
                rect.x = 0.0;
                rect.y = 0.0;
                rect.width = rect.width.max(viewport_w);
                rect.height = rect.height.max(viewport_h);
                continue;
            }
            let is_fixed = self
                .styles
                .get(&node_id)
                .is_some_and(|s| s.position == Position::Fixed);
            let css_x = if is_fixed { rect.x } else { rect.x - scroll_x };
            let css_y = if is_fixed { rect.y } else { rect.y - scroll_y };
            rect.x = (css_x - vv_offset_x) * f;
            rect.y = (css_y - vv_offset_y) * f;
            rect.width *= f;
            rect.height *= f;
        }
    }

    pub fn is_visible(&self, node_id: NodeId) -> bool {
        let Some(style) = self.styles.get(&node_id) else {
            return false;
        };
        if !style.is_visible() || self.transparent.contains(&node_id) {
            return false;
        }
        let rect = self.rect_of(node_id);
        rect.width > 0.0 && rect.height > 0.0
    }

    pub fn paint_order(&self) -> &[NodeId] {
        &self.paint_order
    }

    pub fn element_from_point(&self, x: f32, y: f32) -> Option<NodeId> {
        self.paint_order.iter().rev().copied().find(|&node_id| {
            let Some(style) = self.styles.get(&node_id) else {
                return false;
            };
            if style.display == Display::None
                || style.visibility != crate::Visibility::Visible
                || style.properties.get("pointer-events").is_some_and(|value| {
                    crate::parse_pointer_events(value) == Some(crate::PointerEventsStyle::None)
                })
            {
                return false;
            }
            // Hit testing covers the CSS pixel beginning at the supplied point.
            // Keep fractional leading edges and exclusive trailing edges, as
            // opposed to testing containment of a single mathematical point.
            let rect = self.paint_rect_of(node_id);
            rect.width > 0.0
                && rect.height > 0.0
                && x + 1.0 > rect.x
                && y + 1.0 > rect.y
                && x < rect.right()
                && y < rect.bottom()
        })
    }
}

// A context's background precedes every descendant context. Sibling context
// order is decided before comparing descendants, so a large child z-index can
// never escape its containing context. Text uses the same order for painting.
fn stacking_paint_order(
    tree: &DocumentTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    transparent: &mut BTreeSet<NodeId>,
) -> Vec<NodeId> {
    // Without non-root stacking contexts, paint order is simply DOM order.
    // Avoid allocating and sorting a context key for every node on such pages.
    if !styles.values().any(|style| {
        style.properties.contains_key("z-index")
            || matches!(style.position, Position::Fixed | Position::Sticky)
            || style.opacity < 1.0
            || style
                .properties
                .get("transform")
                .is_some_and(|value| value != "none")
            || style
                .properties
                .get("isolation")
                .is_some_and(|value| value == "isolate")
    }) {
        let mut order = Vec::new();
        let mut pending = vec![tree.root()];
        while let Some(id) = pending.pop() {
            let Ok(node) = tree.get(id) else { continue };
            if node.kind == NodeKind::Element {
                if !styles.get(&id).is_some_and(ComputedStyle::is_visible) {
                    continue;
                }
                order.push(id);
            } else if node.kind.is_text() {
                order.push(id);
            }
            if node.tag_name != "canvas" {
                pending.extend(node.children.iter().rev().copied());
            }
        }
        return order;
    }
    let mut pending = vec![(tree.root(), Vec::<(i32, usize)>::new(), false)];
    let mut entries = Vec::new();
    let mut tree_order = 0usize;
    while let Some((id, mut context, mut hidden)) = pending.pop() {
        let Ok(node) = tree.get(id) else { continue };
        let index = tree_order;
        tree_order += 1;
        if node.kind == NodeKind::Element {
            let Some(style) = styles.get(&id) else {
                continue;
            };
            if style.display == Display::None || style.visibility != crate::Visibility::Visible {
                continue;
            }
            hidden |= style.opacity <= 0.0;
            let z = style
                .properties
                .get("z-index")
                .and_then(|value| value.trim().parse::<i32>().ok());
            let flex_or_grid_item = node
                .parent
                .and_then(|parent| styles.get(&parent))
                .is_some_and(|parent| matches!(parent.display, Display::Flex | Display::Grid));
            let positioned_z =
                z.is_some() && (style.position != Position::Static || flex_or_grid_item);
            let creates_context = node.tag_name == "html"
                || positioned_z
                || matches!(style.position, Position::Fixed | Position::Sticky)
                || style.opacity < 1.0
                || style
                    .properties
                    .get("transform")
                    .is_some_and(|value| value != "none")
                || style
                    .properties
                    .get("isolation")
                    .is_some_and(|value| value == "isolate");
            let mut key;
            if creates_context {
                context.push((if positioned_z { z.unwrap() } else { 0 }, index));
                key = context.clone();
                key.push((i32::MIN, 0));
            } else {
                key = context.clone();
                key.push((0, index));
            }
            entries.push((key, id));
        } else if node.kind.is_text() {
            let mut key = context.clone();
            key.push((0, index));
            entries.push((key, id));
        }
        if hidden {
            transparent.insert(id);
        }
        if node.tag_name == "canvas" {
            continue;
        }
        for &child in node.children.iter().rev() {
            pending.push((child, context.clone(), hidden));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries.into_iter().map(|(_, id)| id).collect()
}

fn flex_cross_offset(
    child: Option<&ComputedStyle>,
    parent: &ComputedStyle,
    height: f32,
    line_height: f32,
    reverse: bool,
) -> f32 {
    let align = child
        .and_then(|s| s.properties.get("align-self"))
        .filter(|value| value.as_str() != "auto")
        .or_else(|| parent.properties.get("align-items"))
        .map_or("stretch", String::as_str);
    let free = line_height - height - child.map_or(0.0, |s| s.margin.vertical());
    match align {
        "center" => free / 2.0,
        "end" => free,
        "start" => 0.0,
        "flex-end" => {
            if reverse {
                0.0
            } else {
                free
            }
        }
        _ => {
            if reverse {
                free
            } else {
                0.0
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn layout_table(
    tree: &DocumentTree,
    table: NodeId,
    children: &[NodeId],
    style: &ComputedStyle,
    origin: (f32, f32),
    available_width: f32,
    definite_width: bool,
    intrinsic: &BTreeMap<NodeId, IntrinsicWidths>,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    boxes: &mut BTreeMap<NodeId, Rect>,
    paint_order: &mut Vec<NodeId>,
    table_captions: &mut BTreeMap<NodeId, (f32, f32)>,
) -> Option<(f32, f32, (f32, f32))> {
    use crate::{TableColumnContribution, TableRowContribution, TableVerticalAlign};
    let structure = crate::table_structure::TableStructure::new(tree, table, children, styles);
    let groups = &structure.groups;
    let captions = &structure.captions;
    let grid = crate::place_table_cells(groups).ok()?;
    let mut spacing = style
        .properties
        .get("border-spacing")
        .into_iter()
        .flat_map(|value| value.split_whitespace())
        .filter_map(|value| value.strip_suffix("px")?.parse::<f32>().ok());
    let mut horizontal = spacing.next().unwrap_or(0.);
    let mut vertical = spacing.next().unwrap_or(horizontal);
    if style
        .properties
        .get("border-collapse")
        .is_some_and(|value| value.eq_ignore_ascii_case("collapse"))
    {
        horizontal = 0.;
        vertical = 0.;
    }
    let columns: Vec<_> = grid
        .cells
        .iter()
        .map(|cell| {
            let id = NodeId(cell.id as u64);
            let span = cell.col_end - cell.col_start;
            let gaps = horizontal * (span - 1) as f32;
            if let Some(anonymous) = structure.anonymous_cells.get(&id) {
                let size = anonymous.intrinsic_widths(tree, styles, intrinsic);
                return TableColumnContribution {
                    column: cell.col_start,
                    span,
                    min_content: (size.min - gaps).max(0.),
                    max_content: (size.max - gaps).max(0.),
                };
            }
            let size = intrinsic.get(&id).copied().unwrap_or_default();
            let cs = &styles[&id];
            let edges = if cs.border_box {
                0.
            } else {
                cs.padding.horizontal() + cs.border.horizontal()
            };
            let specified = cs.width.map_or(0., |width| width + edges);
            TableColumnContribution {
                column: cell.col_start,
                span,
                min_content: (size.min.max(specified) - gaps).max(0.),
                max_content: (size.max.max(specified) - gaps).max(0.),
            }
        })
        .collect();
    let preferred = crate::compute_table_column_sizing(grid.column_count, &columns, 0., horizontal);
    let width = if definite_width {
        available_width.max(preferred.min_content_width)
    } else {
        available_width
            .min(preferred.max_content_width)
            .max(preferred.min_content_width)
    };
    let caption_min = captions
        .iter()
        .map(|id| {
            let cs = &styles[id];
            let edges = if cs.border_box {
                0.
            } else {
                cs.padding.horizontal() + cs.border.horizontal()
            };
            intrinsic
                .get(id)
                .copied()
                .unwrap_or_default()
                .min
                .max(
                    cs.width
                        .map(|width| width.min(cs.max_width.unwrap_or(f32::INFINITY)))
                        .unwrap_or(0.)
                        + edges,
                )
                .max(cs.min_width + edges)
                + cs.margin.horizontal()
        })
        .fold(0., f32::max);
    let width = width.max(caption_min - style.padding.horizontal() - style.border.horizontal());
    let columns =
        crate::compute_table_column_sizing(grid.column_count, &columns, width, horizontal);
    let grid_width = if grid.column_count == 0 {
        width
    } else {
        columns.used_width
    };
    let wrapper_width = grid_width + style.padding.horizontal() + style.border.horizontal();
    let is_bottom = |id: &NodeId| {
        styles[id]
            .properties
            .get("caption-side")
            .is_some_and(|value| value.eq_ignore_ascii_case("bottom"))
    };
    let mut top_height = 0.;
    for &caption in captions.iter().filter(|id| !is_bottom(id)) {
        let rect = layout_node(
            tree,
            caption,
            origin.0 - style.padding.left - style.border.left,
            origin.1 - style.padding.top - style.border.top + top_height,
            wrapper_width,
            None,
            intrinsic,
            styles,
            boxes,
            paint_order,
            table_captions,
        );
        top_height += styles[&caption].margin.top + rect.height + styles[&caption].margin.bottom;
    }
    let origin = (origin.0, origin.1 + top_height);
    let mut heights = Vec::new();
    for group in groups {
        if group.id != 0 {
            paint_order.push(NodeId(group.id as u64));
        }
        paint_order.extend(
            group
                .rows
                .iter()
                .filter(|row| row.id != 0)
                .map(|row| NodeId(row.id as u64)),
        );
    }
    let rtl = style
        .properties
        .get("direction")
        .is_some_and(|value| value.eq_ignore_ascii_case("rtl"));
    for cell in &grid.cells {
        let id = NodeId(cell.id as u64);
        let width = columns.sizes[cell.col_start..cell.col_end]
            .iter()
            .sum::<f32>()
            + horizontal * (cell.col_end - cell.col_start - 1) as f32;
        let x = if rtl {
            columns.used_width - columns.offsets[cell.col_start] - width
        } else {
            columns.offsets[cell.col_start]
        };
        if let Some(anonymous) = structure.anonymous_cells.get(&id) {
            let cs = crate::style::default_style_for_tag("", styles.get(&anonymous.parent));
            let (_, bottom) = layout_flow_children(
                tree,
                anonymous.parent,
                anonymous.children,
                &cs,
                origin.0 + x,
                origin.1,
                width,
                rtl,
                intrinsic,
                styles,
                boxes,
                paint_order,
                table_captions,
            );
            // Margins cannot collapse through an anonymous table cell.
            let bottom = anonymous
                .children
                .iter()
                .filter_map(|id| {
                    let style = styles.get(id)?;
                    if style.display == Display::None
                        || matches!(style.position, Position::Absolute | Position::Fixed)
                    {
                        return None;
                    }
                    Some(boxes.get(id)?.bottom() + style.margin.bottom)
                })
                .fold(bottom, f32::max);
            heights.push(TableRowContribution {
                id: cell.id,
                row: cell.row_start,
                span: 1,
                height: (bottom - origin.1).max(0.),
                baseline: None,
                vertical_align: TableVerticalAlign::Baseline,
            });
            continue;
        }
        let rect = layout_node(
            tree,
            id,
            origin.0 + x,
            origin.1,
            width,
            Some(width),
            intrinsic,
            styles,
            boxes,
            paint_order,
            table_captions,
        );
        let cs = &styles[&id];
        let edges = if cs
            .properties
            .get("box-sizing")
            .is_some_and(|value| value.eq_ignore_ascii_case("border-box"))
        {
            0.
        } else {
            cs.padding.vertical() + cs.border.vertical()
        };
        let vertical_align = match cs.properties.get("vertical-align").map(String::as_str) {
            Some("top") => TableVerticalAlign::Top,
            Some("bottom") => TableVerticalAlign::Bottom,
            Some("baseline") => TableVerticalAlign::Baseline,
            _ => TableVerticalAlign::Middle,
        };
        heights.push(TableRowContribution {
            id: cell.id,
            row: cell.row_start,
            span: cell.row_end - cell.row_start,
            height: rect
                .height
                .max(cs.height.map_or(0., |height| height + edges)),
            baseline: None,
            vertical_align,
        });
    }
    let rows = crate::compute_table_row_sizing(
        grid.row_count,
        &heights,
        vertical,
        style
            .height
            .map(|height| height.max(style.min_height))
            .or((style.min_height > 0.).then_some(style.min_height))
            .map(|height| {
                if style
                    .properties
                    .get("box-sizing")
                    .is_some_and(|value| value.eq_ignore_ascii_case("content-box"))
                {
                    height
                } else {
                    (height - style.padding.vertical() - style.border.vertical()).max(0.)
                }
            }),
    );
    for (cell, sizing) in grid.cells.iter().zip(&rows.cells) {
        let id = NodeId(cell.id as u64);
        if let Some(anonymous) = structure.anonymous_cells.get(&id) {
            for &child in anonymous.children {
                shift_subtree(
                    tree,
                    child,
                    0.,
                    rows.offsets[cell.row_start] + sizing.offset,
                    styles,
                    boxes,
                    true,
                );
            }
            continue;
        }
        shift_subtree(
            tree,
            id,
            0.,
            rows.offsets[cell.row_start],
            styles,
            boxes,
            true,
        );
        boxes.get_mut(&id)?.height = sizing.area_height;
        if sizing.offset != 0. {
            for &child in &tree.get(id).ok()?.children {
                shift_subtree(tree, child, 0., sizing.offset, styles, boxes, false);
            }
        }
    }
    let mut first_row = 0;
    for group in groups {
        let count = group
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                index
                    + row
                        .cells
                        .iter()
                        .map(|cell| cell.row_span.max(1))
                        .max()
                        .unwrap_or(1)
            })
            .max()
            .unwrap_or(0)
            .max(group.rows.len());
        for (index, row) in group.rows.iter().enumerate() {
            if row.id == 0 {
                continue;
            }
            boxes.insert(
                NodeId(row.id as u64),
                Rect {
                    x: origin.0 + horizontal,
                    y: origin.1 + rows.offsets[first_row + index],
                    width: (columns.used_width - 2. * horizontal).max(0.),
                    height: rows.sizes[first_row + index],
                },
            );
        }
        if group.id != 0 {
            let height = rows.sizes[first_row..first_row + count].iter().sum::<f32>()
                + vertical * count.saturating_sub(1) as f32;
            boxes.insert(
                NodeId(group.id as u64),
                Rect {
                    x: origin.0 + horizontal,
                    y: origin.1 + rows.offsets.get(first_row).copied().unwrap_or(0.),
                    width: (columns.used_width - 2. * horizontal).max(0.),
                    height,
                },
            );
        }
        first_row += count;
    }
    let mut bottom_height = 0.;
    for &caption in captions.iter().filter(|id| is_bottom(id)) {
        let rect = layout_node(
            tree,
            caption,
            origin.0 - style.padding.left - style.border.left,
            origin.1
                + rows.used_height
                + style.padding.bottom
                + style.border.bottom
                + bottom_height,
            wrapper_width,
            None,
            intrinsic,
            styles,
            boxes,
            paint_order,
            table_captions,
        );
        bottom_height += styles[&caption].margin.top + rect.height + styles[&caption].margin.bottom;
    }
    Some((
        grid_width,
        rows.used_height + top_height + bottom_height,
        (top_height, bottom_height),
    ))
}

#[allow(clippy::too_many_arguments)]
fn layout_node(
    tree: &DocumentTree,
    node_id: NodeId,
    origin_x: f32,
    origin_y: f32,
    available_width: f32,
    resolved_width: Option<f32>,
    intrinsic: &BTreeMap<NodeId, IntrinsicWidths>,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    boxes: &mut BTreeMap<NodeId, Rect>,
    paint_order: &mut Vec<NodeId>,
    table_captions: &mut BTreeMap<NodeId, (f32, f32)>,
) -> Rect {
    let Ok(node) = tree.get(node_id) else {
        return Rect::default();
    };

    match &node.kind {
        NodeKind::Document | NodeKind::Fragment => {
            let mut cursor_y = origin_y;
            let mut max_w: f32 = 0.0;
            for &child in &node.children {
                let r = layout_node(
                    tree,
                    child,
                    origin_x,
                    cursor_y,
                    available_width,
                    None,
                    intrinsic,
                    styles,
                    boxes,
                    paint_order,
                    table_captions,
                );
                cursor_y = cursor_y.max(r.bottom());
                max_w = max_w.max(r.width);
            }
            let rect = Rect {
                x: origin_x,
                y: origin_y,
                width: max_w.max(available_width),
                height: (cursor_y - origin_y).max(0.0),
            };
            boxes.insert(node_id, rect);
            rect
        }
        NodeKind::Text | NodeKind::CData => {
            let trimmed = node.data.trim();
            if trimmed.is_empty() {
                let r = Rect {
                    x: origin_x,
                    y: origin_y,
                    width: 0.0,
                    height: 0.0,
                };
                boxes.insert(node_id, r);
                return r;
            }
            let chars = trimmed.chars().count() as f32;
            let raw_w = chars * 8.0;
            let mut is_nowrap = false;
            let mut cur_parent = node.parent;
            while let Some(pid) = cur_parent {
                if let Some(ps) = styles.get(&pid)
                    && let Some(ws) = ps.properties.get("white-space")
                {
                    is_nowrap = ws.trim().eq_ignore_ascii_case("nowrap")
                        || ws.trim().eq_ignore_ascii_case("pre");
                    break;
                }
                cur_parent = tree.get(pid).ok().and_then(|n| n.parent);
            }
            let width = resolved_width.unwrap_or_else(|| raw_w.min(available_width.max(64.0)));
            let lines = if is_nowrap {
                1.0
            } else {
                (raw_w / width.max(1.0)).ceil().max(1.0)
            };
            let parent_fs = node
                .parent
                .and_then(|pid| styles.get(&pid))
                .map_or(16.0, |ps| ps.font_size);
            let line_h = (parent_fs * 1.1).clamp(12.0, 16.0);
            let rect = Rect {
                x: origin_x,
                y: origin_y,
                width,
                height: lines * line_h,
            };
            boxes.insert(node_id, rect);
            rect
        }
        NodeKind::Element => {
            // Canvas fallback remains in the DOM but generates no child boxes.
            let children = if node.tag_name == "canvas" {
                &[][..]
            } else {
                node.children.as_slice()
            };
            let default_style;
            let style = match styles.get(&node_id) {
                Some(style) => style,
                None => {
                    default_style = ComputedStyle::default();
                    &default_style
                }
            };
            if style.display == Display::None || style.has_zero_scale_transform() {
                let r = Rect::default();
                boxes.insert(node_id, r);
                return r;
            }

            paint_order.push(node_id);

            let intrinsic_text_len = direct_or_control_text_len(tree, node_id) as f32;
            let intrinsic_content_w = (intrinsic_text_len * 8.0).max(style.min_width);

            let left_offset = style.left.or_else(|| {
                style
                    .properties
                    .get("left")
                    .and_then(|v| v.trim().strip_suffix('%'))
                    .and_then(|v| v.trim().parse::<f32>().ok())
                    .map(|pct| available_width * (pct / 100.0))
            });
            let right_offset = style.properties.get("right").and_then(|v| {
                let t = v.trim();
                if let Some(pct_str) = t.strip_suffix('%') {
                    pct_str
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .map(|pct| available_width * (pct / 100.0))
                } else {
                    t.strip_suffix("px")
                        .or(Some(t))
                        .and_then(|s| s.trim().parse::<f32>().ok())
                }
            });
            let content_box_dimensions = !style.border_box;
            let dimension_edges = if content_box_dimensions {
                style.padding.horizontal() + style.border.horizontal()
            } else {
                0.
            };
            let min_width = (style.min_width + dimension_edges)
                .max(style.padding.horizontal() + style.border.horizontal());
            let max_width = style.max_width.map(|width| width + dimension_edges);
            let vertical_edges = if content_box_dimensions {
                style.padding.vertical() + style.border.vertical()
            } else {
                0.
            };
            let min_height = (style.min_height + vertical_edges)
                .max(style.padding.vertical() + style.border.vertical());
            let max_height = style.max_height.map(|height| height + vertical_edges);
            let explicit_w = resolved_width
                .or(style.width.map(|width| width + dimension_edges))
                .or_else(|| {
                    style
                        .width_pct
                        .map(|pct| available_width * (pct / 100.0) + dimension_edges)
                })
                .or_else(|| {
                    if !matches!(style.position, Position::Absolute | Position::Fixed) {
                        return None;
                    }
                    let available = (available_width
                        - left_offset.unwrap_or(0.0)
                        - right_offset.unwrap_or(0.0)
                        - style.margin.horizontal())
                    .max(0.0);
                    Some(if left_offset.is_some() && right_offset.is_some() {
                        available
                    } else {
                        intrinsic
                            .get(&node_id)
                            .copied()
                            .unwrap_or_default()
                            .shrink_to_fit(available)
                    })
                });

            let has_in_flow_block_child = style.display == Display::Inline
                && children.iter().any(|&cid| {
                    styles.get(&cid).is_some_and(|cs| {
                        !matches!(cs.position, Position::Absolute | Position::Fixed)
                            && matches!(
                                cs.display,
                                Display::Block | Display::Flex | Display::Grid | Display::Table
                            )
                    })
                });
            let mut content_avail_w = explicit_w
                .unwrap_or_else(|| match style.display {
                    Display::Inline | Display::InlineBlock | Display::TableCell
                        if !has_in_flow_block_child =>
                    {
                        intrinsic
                            .get(&node_id)
                            .copied()
                            .unwrap_or_default()
                            .shrink_to_fit((available_width - style.margin.horizontal()).max(0.0))
                            .max(intrinsic_content_w)
                            .max(style.padding.horizontal() + 16.0)
                    }
                    _ => (available_width - style.margin.horizontal()).max(min_width),
                })
                .max(min_width);
            if let Some(mw) = max_width.filter(|_| resolved_width.is_none()) {
                content_avail_w = content_avail_w.min(mw.max(min_width));
            }

            let is_rtl = style
                .properties
                .get("direction")
                .is_some_and(|d| d.trim().eq_ignore_ascii_case("rtl"))
                || node
                    .parent
                    .and_then(|pid| styles.get(&pid))
                    .and_then(|ps| ps.properties.get("direction"))
                    .is_some_and(|d| d.trim().eq_ignore_ascii_case("rtl"));
            let rtl_overflow_shift = if is_rtl && content_avail_w > available_width {
                available_width - content_avail_w
            } else {
                0.0
            };

            let auto_left = style
                .properties
                .get("margin-left")
                .is_some_and(|v| v == "auto");
            let auto_right = style
                .properties
                .get("margin-right")
                .is_some_and(|v| v == "auto");
            let block_margins =
                matches!(
                    style.display,
                    Display::Block
                        | Display::Flex
                        | Display::Grid
                        | Display::Table
                        | Display::TableCaption
                ) && !matches!(style.position, Position::Absolute | Position::Fixed)
                    && !node
                        .parent
                        .and_then(|id| styles.get(&id))
                        .is_some_and(|s| matches!(s.display, Display::Flex | Display::Grid));
            let margin_left = if block_margins && (auto_left || auto_right) {
                // The layout engine has already resolved this border-box width.
                crate::resolve_block_width(crate::BlockWidthInput {
                    containing_width: available_width,
                    specified_width: Some(content_avail_w),
                    min_width: None,
                    max_width: None,
                    padding_left: 0.0,
                    padding_right: 0.0,
                    border_left: 0.0,
                    border_right: 0.0,
                    margin_left: (!auto_left).then_some(style.margin.left),
                    margin_right: (!auto_right).then_some(style.margin.right),
                    border_box: true,
                    rtl: is_rtl,
                })
                .margin_left
            } else {
                style.margin.left + rtl_overflow_shift
            };

            let box_x = match style.position {
                Position::Absolute => {
                    if let Some(l) = left_offset {
                        origin_x + l
                    } else if let Some(r) = right_offset {
                        origin_x + available_width - content_avail_w - r
                    } else {
                        origin_x
                    }
                }
                Position::Fixed => {
                    if let Some(l) = left_offset {
                        l
                    } else if let Some(r) = right_offset {
                        available_width - content_avail_w - r
                    } else {
                        origin_x
                    }
                }
                Position::Relative => origin_x + margin_left + left_offset.unwrap_or(0.0),
                _ => origin_x + margin_left,
            };
            let box_y = match style.position {
                Position::Absolute => origin_y + style.top.unwrap_or(0.0),
                Position::Fixed => style.top.unwrap_or(origin_y),
                Position::Relative => origin_y + style.margin.top + style.top.unwrap_or(0.0),
                _ => origin_y + style.margin.top,
            };

            let pad_top = style
                .properties
                .get("padding-top")
                .and_then(|v| resolve_padding_pct_factor(v))
                .map(|f| content_avail_w * f)
                .unwrap_or(style.padding.top);
            let pad_bottom = style
                .properties
                .get("padding-bottom")
                .and_then(|v| resolve_padding_pct_factor(v))
                .map(|f| content_avail_w * f)
                .unwrap_or(style.padding.bottom);
            let inner_x = box_x + style.padding.left + style.border.left;
            let inner_y = box_y + pad_top + style.border.top;
            let inner_avail_w =
                (content_avail_w - style.padding.horizontal() - style.border.horizontal()).max(0.0);

            let mut children_max_right = inner_x;
            let mut children_max_bottom = inner_y;

            if style.display == Display::Table
                && let Some((width, height, caption_heights)) = layout_table(
                    tree,
                    node_id,
                    children,
                    style,
                    (inner_x, inner_y),
                    inner_avail_w,
                    explicit_w.is_some(),
                    intrinsic,
                    styles,
                    boxes,
                    paint_order,
                    table_captions,
                )
            {
                if caption_heights != (0., 0.) {
                    table_captions.insert(node_id, caption_heights);
                }
                children_max_right = inner_x + width;
                children_max_bottom = inner_y + height;
            } else if !children.is_empty()
                && style.display == Display::Flex
                && style.flex_direction == FlexDirection::Row
            {
                let lines = resolve_rows(tree, node_id, style, inner_avail_w, styles, intrinsic);
                for &child in children {
                    let cs = styles.get(&child);
                    if cs
                        .is_some_and(|s| matches!(s.position, Position::Absolute | Position::Fixed))
                    {
                        layout_node(
                            tree,
                            child,
                            inner_x,
                            inner_y,
                            inner_avail_w,
                            None,
                            intrinsic,
                            styles,
                            boxes,
                            paint_order,
                            table_captions,
                        );
                    }
                }
                let mut line_geometry = Vec::with_capacity(lines.len());
                let mut line_y = inner_y;
                for items in &lines {
                    let mut height: f32 = 0.0;
                    for (child, item) in items {
                        let cs = styles.get(child);
                        let margin_left = cs.map_or(0.0, |s| s.margin.left);
                        let rect = layout_node(
                            tree,
                            *child,
                            inner_x + item.main_offset as f32 - margin_left,
                            line_y,
                            inner_avail_w,
                            Some(item.border_box_size as f32),
                            intrinsic,
                            styles,
                            boxes,
                            paint_order,
                            table_captions,
                        );
                        children_max_right = children_max_right.max(rect.right());
                        height = height.max(rect.height + cs.map_or(0.0, |s| s.margin.vertical()));
                    }
                    line_geometry.push((line_y, height));
                    line_y += height + style.row_gap;
                }
                let natural_height = if lines.is_empty() {
                    0.0
                } else {
                    line_y - inner_y - style.row_gap
                };
                children_max_bottom = inner_y + natural_height;
                let edges = style.padding.vertical() + style.border.vertical();
                let cross_size = style
                    .height
                    .map(|h| h + vertical_edges - edges)
                    .unwrap_or(natural_height)
                    .max(min_height - edges)
                    .max(0.0);
                let free = cross_size - natural_height;
                let count = lines.len() as f32;
                let mut cursor = 0.0;
                let mut extra_gap = 0.0;
                let mut extra_height = 0.0;
                if !wraps(style) && lines.len() == 1 {
                    extra_height = free;
                } else if count > 0.0 {
                    match style
                        .properties
                        .get("align-content")
                        .map(String::as_str)
                        .unwrap_or("stretch")
                    {
                        "center" => cursor = free / 2.0,
                        "end" | "flex-end" => cursor = free,
                        "space-between" if count > 1.0 => extra_gap = free.max(0.0) / (count - 1.0),
                        "space-around" => {
                            extra_gap = free.max(0.0) / count;
                            cursor = extra_gap / 2.0;
                        }
                        "space-evenly" => {
                            extra_gap = free.max(0.0) / (count + 1.0);
                            cursor = extra_gap;
                        }
                        "normal" | "stretch" => extra_height = free.max(0.0) / count,
                        _ => {}
                    }
                }
                let reverse = style
                    .properties
                    .get("flex-wrap")
                    .is_some_and(|v| v == "wrap-reverse");
                for (items, (original_y, height)) in lines.iter().zip(line_geometry) {
                    let height = height + extra_height;
                    let target_y = inner_y
                        + if reverse {
                            cross_size - cursor - height
                        } else {
                            cursor
                        };
                    for (child, _) in items {
                        let rect = boxes.get(child).copied().unwrap_or_default();
                        let dy = target_y - original_y
                            + flex_cross_offset(
                                styles.get(child),
                                style,
                                rect.height,
                                height,
                                reverse,
                            );
                        if dy != 0.0 {
                            shift_subtree(tree, *child, 0.0, dy, styles, boxes, true);
                        }
                    }
                    cursor += height + style.row_gap + extra_gap;
                }
                // Out-of-flow children use the entire container's cross-axis
                // static position, independently of how many lines were collected.
                for child in children {
                    let Some(cs) = styles.get(child) else {
                        continue;
                    };
                    if cs.display == Display::None
                        || !matches!(cs.position, Position::Absolute | Position::Fixed)
                        || cs.top.is_some()
                        || cs.properties.get("bottom").is_some_and(|v| v != "auto")
                    {
                        continue;
                    }
                    let rect = boxes.get(child).copied().unwrap_or_default();
                    let dy = flex_cross_offset(Some(cs), style, rect.height, cross_size, reverse);
                    if dy != 0.0 {
                        shift_subtree(tree, *child, 0.0, dy, styles, boxes, true);
                    }
                }
            } else if style.display == Display::TableRow {
                let mut cur_x = inner_x;
                for &child in children {
                    let child_pos = styles.get(&child).map_or(Position::Static, |s| s.position);
                    let is_out_of_flow = matches!(child_pos, Position::Absolute | Position::Fixed);
                    let child_rect = layout_node(
                        tree,
                        child,
                        if is_out_of_flow { inner_x } else { cur_x },
                        inner_y,
                        inner_avail_w,
                        None,
                        intrinsic,
                        styles,
                        boxes,
                        paint_order,
                        table_captions,
                    );
                    if !is_out_of_flow && (child_rect.width > 0.0 || child_rect.height > 0.0) {
                        cur_x = child_rect.right() + style.gap;
                        children_max_right = children_max_right.max(child_rect.right());
                        children_max_bottom = children_max_bottom.max(child_rect.bottom());
                    }
                }
            } else if style.display == Display::Grid {
                let in_flow_children = children
                    .iter()
                    .filter(|&&child| {
                        tree.get(child)
                            .ok()
                            .is_some_and(|n| n.kind == NodeKind::Element)
                            && styles.get(&child).is_none_or(|s| {
                                s.display != Display::None
                                    && !matches!(s.position, Position::Absolute | Position::Fixed)
                            })
                    })
                    .count();
                let cols = if style.grid_columns >= 6
                    && in_flow_children > 0
                    && in_flow_children < style.grid_columns
                {
                    in_flow_children
                } else {
                    style.grid_columns.max(1)
                };
                let total_gap = style.column_gap * ((cols.saturating_sub(1)) as f32);
                let col_w = ((inner_avail_w - total_gap) / (cols as f32)).max(32.0);
                let cell_avail_w = col_w;
                let mut col_idx = 0usize;
                let mut row_y = inner_y;
                let mut row_h = 0.0f32;
                for &child in children {
                    let is_elem = tree
                        .get(child)
                        .ok()
                        .is_some_and(|n| n.kind == NodeKind::Element);
                    if !is_elem {
                        continue;
                    }
                    let cs_opt = styles.get(&child);
                    if cs_opt.is_some_and(|s| s.display == Display::None) {
                        boxes.insert(child, Rect::default());
                        continue;
                    }
                    let is_oof = cs_opt.is_some_and(|s| {
                        matches!(s.position, Position::Absolute | Position::Fixed)
                    });
                    let cell_x = if is_oof {
                        inner_x
                    } else {
                        inner_x + (col_idx as f32) * (col_w + style.column_gap)
                    };
                    let child_rect = layout_node(
                        tree,
                        child,
                        cell_x,
                        if is_oof { inner_y } else { row_y },
                        cell_avail_w,
                        None,
                        intrinsic,
                        styles,
                        boxes,
                        paint_order,
                        table_captions,
                    );
                    if !is_oof && (child_rect.width > 0.0 || child_rect.height > 0.0) {
                        row_h = row_h.max(child_rect.height);
                        children_max_right = children_max_right.max(child_rect.right());
                        children_max_bottom = children_max_bottom.max(child_rect.bottom());
                        col_idx += 1;
                        if col_idx >= cols {
                            col_idx = 0;
                            row_y += row_h + style.row_gap;
                            row_h = 0.0;
                        }
                    }
                }
            } else {
                (children_max_right, children_max_bottom) = layout_flow_children(
                    tree,
                    node_id,
                    children,
                    style,
                    inner_x,
                    inner_y,
                    inner_avail_w,
                    is_rtl,
                    intrinsic,
                    styles,
                    boxes,
                    paint_order,
                    table_captions,
                );
            }

            let (raw_media_w, raw_media_h) = intrinsic_element_media_size(tree, node);
            let mut intrinsic_media_w = if style.width_pct.is_some()
                && matches!(style.position, Position::Absolute | Position::Fixed)
            {
                0.0
            } else {
                raw_media_w
            };
            let mut intrinsic_media_h = if style.height_pct.is_some()
                && matches!(style.position, Position::Absolute | Position::Fixed)
            {
                0.0
            } else {
                raw_media_h
            };
            if intrinsic_media_w > 0.0 && intrinsic_media_h > 0.0 {
                if let Some(ew) = explicit_w
                    && style.height.is_none()
                    && style.height_pct.is_none()
                {
                    let avail_w =
                        (ew - style.padding.horizontal() - style.border.horizontal()).max(0.0);
                    intrinsic_media_h *= avail_w / intrinsic_media_w;
                } else if let Some(eh) = style.height
                    && explicit_w.is_none()
                    && style.width_pct.is_none()
                {
                    let avail_h =
                        (eh + vertical_edges - style.padding.vertical() - style.border.vertical())
                            .max(0.0);
                    intrinsic_media_w *= avail_h / intrinsic_media_h;
                }
            }
            let content_h = (children_max_bottom - inner_y).max(intrinsic_media_h).max(
                if intrinsic_text_len > 0.0 {
                    style.font_size * 1.1
                } else {
                    0.0
                },
            );
            let mut total_h = style
                .height
                .map(|height| {
                    height
                        + if content_box_dimensions {
                            pad_top + pad_bottom + style.border.vertical()
                        } else {
                            0.
                        }
                })
                .unwrap_or(content_h + pad_top + pad_bottom + style.border.vertical())
                .max(min_height);
            if let Some(mh) = max_height {
                total_h = total_h.min(mh.max(min_height));
            }
            if style.display == Display::Table {
                total_h = total_h.max(content_h + pad_top + pad_bottom + style.border.vertical());
            }

            let content_w = (children_max_right - inner_x)
                .max(intrinsic_media_w)
                .max(intrinsic_content_w);
            let mut total_w = explicit_w
                .filter(|_| style.display != Display::Table)
                .unwrap_or_else(|| {
                    if intrinsic_media_w > 0.0 {
                        intrinsic_media_w + style.padding.horizontal() + style.border.horizontal()
                    } else {
                        match style.display {
                            Display::Table => {
                                content_w + style.padding.horizontal() + style.border.horizontal()
                            }
                            Display::Inline | Display::InlineBlock | Display::TableCell
                                if !has_in_flow_block_child =>
                            {
                                content_w + style.padding.horizontal() + style.border.horizontal()
                            }
                            _ => content_avail_w,
                        }
                    }
                })
                .max(min_width);
            let max_w_px = max_width.or_else(|| {
                style
                    .properties
                    .get("max-width")
                    .and_then(|v| v.trim().strip_suffix('%'))
                    .and_then(|n| n.trim().parse::<f32>().ok())
                    .map(|pct| {
                        (available_width - style.margin.horizontal()).max(0.0) * (pct / 100.0)
                    })
            });
            if let Some(mw) = max_w_px.filter(|_| resolved_width.is_none()) {
                if intrinsic_media_w > 0.0
                    && intrinsic_media_h > 0.0
                    && !style
                        .properties
                        .get("height")
                        .is_some_and(|h| !h.trim().eq_ignore_ascii_case("auto"))
                    && style.height_pct.is_none()
                    && total_w > mw
                {
                    let clamped_media_w =
                        (mw - style.padding.horizontal() - style.border.horizontal()).max(0.0);
                    let scaled_h = intrinsic_media_h * (clamped_media_w / intrinsic_media_w);
                    total_h =
                        (scaled_h + pad_top + pad_bottom + style.border.vertical()).max(min_height);
                    if let Some(mh) = max_height {
                        total_h = total_h.min(mh.max(min_height));
                    }
                }
                total_w = total_w.min(mw.max(min_width));
            }

            // Resolve percentage heights now that the parent height is known.
            // Widths were resolved against the content box during child layout.
            for &child in children {
                let mut pct_top_dy = 0.0;
                if let Some(cs) = styles.get(&child)
                    && cs.display != Display::None
                {
                    if let Some(cr) = boxes.get_mut(&child)
                        && let Some(hp) = cs.height_pct
                    {
                        cr.height = total_h * (hp / 100.0);
                    }
                    if cs.top.is_none()
                        && matches!(cs.position, Position::Absolute | Position::Relative)
                        && let Some(raw_top) = cs.properties.get("top")
                        && let Some(pct_str) = raw_top.trim().strip_suffix('%')
                        && let Ok(top_pct) = pct_str.trim().parse::<f32>()
                    {
                        pct_top_dy = total_h * (top_pct / 100.0);
                    }
                }
                if pct_top_dy.abs() > 0.01 {
                    shift_subtree(tree, child, 0.0, pct_top_dy, styles, boxes, true);
                }
            }

            // If this is a flex column container with explicit height, distribute remaining height to flex-grow children
            if style.display == Display::Flex && style.flex_direction == FlexDirection::Column {
                let used_h = (children_max_bottom - inner_y).max(0.0);
                let avail_inner_h =
                    (total_h - style.padding.vertical() - style.border.vertical()).max(0.0);
                if avail_inner_h > used_h {
                    let extra_h = avail_inner_h - used_h;
                    let mut grew = false;
                    for &child in children {
                        let Some(cs) = styles.get(&child) else {
                            continue;
                        };
                        if cs.display == Display::None
                            || matches!(cs.position, Position::Absolute | Position::Fixed)
                        {
                            continue;
                        }
                        if grew {
                            if let Some(cr) = boxes.get_mut(&child) {
                                cr.y += extra_h;
                            }
                        } else if cs.flex_grow > 0.0 {
                            grew = true;
                            let mut new_child_h = 0.0;
                            let mut new_child_w = 0.0;
                            if let Some(cr) = boxes.get_mut(&child) {
                                cr.height += extra_h;
                                new_child_h = cr.height;
                                new_child_w = cr.width;
                            }
                            if let Ok(cnode) = tree.get(child) {
                                for &gc in &cnode.children {
                                    if let Some(gcs) = styles.get(&gc)
                                        && gcs.display != Display::None
                                        && let Some(hp) = gcs.height_pct
                                        && let Some(gcr) = boxes.get_mut(&gc)
                                    {
                                        gcr.height = new_child_h * (hp / 100.0);
                                        if let Some(wp) = gcs.width_pct {
                                            gcr.width = new_child_w * (wp / 100.0);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            let mut box_x = box_x;
            if style.display == Display::Table && block_margins && (auto_left || auto_right) {
                let used = crate::resolve_block_width(crate::BlockWidthInput {
                    containing_width: available_width,
                    specified_width: Some(total_w),
                    min_width: None,
                    max_width: None,
                    padding_left: 0.,
                    padding_right: 0.,
                    border_left: 0.,
                    border_right: 0.,
                    margin_left: (!auto_left).then_some(style.margin.left),
                    margin_right: (!auto_right).then_some(style.margin.right),
                    border_box: true,
                    rtl: is_rtl,
                });
                let dx = used.margin_left - margin_left;
                for &child in children {
                    shift_subtree(tree, child, dx, 0., styles, boxes, false);
                }
                box_x += dx;
            }
            let rect = Rect {
                x: box_x,
                y: box_y,
                width: total_w,
                height: total_h,
            };
            let clips_box = !matches!(node.tag_name.to_ascii_lowercase().as_str(), "html" | "body")
                && ["overflow", "overflow-x", "overflow-y"].iter().any(|k| {
                    style.properties.get(k).is_some_and(|v| {
                        v.split_whitespace().any(|tok| {
                            tok.eq_ignore_ascii_case("hidden") || tok.eq_ignore_ascii_case("clip")
                        })
                    })
                });
            if node.tag_name.eq_ignore_ascii_case("svg") || clips_box {
                clamp_subtree_to_rect(tree, node_id, rect, styles, boxes);
            }
            boxes.insert(node_id, rect);
            rect
        }
        _ => {
            let r = Rect::default();
            boxes.insert(node_id, r);
            r
        }
    }
}

pub(crate) fn direct_or_control_text_len(tree: &DocumentTree, node_id: NodeId) -> usize {
    let Ok(node) = tree.get(node_id) else {
        return 0;
    };
    if node.kind != NodeKind::Element {
        return 0;
    }
    let tag = node.tag_name.to_ascii_lowercase();
    if matches!(tag.as_str(), "input" | "textarea" | "button" | "select") {
        let val = tree.control_value(node_id).unwrap_or_default();
        if !val.is_empty() {
            return val.chars().count();
        }
        if let Some(ph) = node.get_attribute("placeholder") {
            return ph.chars().count();
        }
        if let Ok(txt) = tree.text_content(node_id) {
            return txt.trim().chars().count();
        }
    }
    0
}

pub(crate) fn intrinsic_element_media_size(
    tree: &DocumentTree,
    node: &agent_browser_dom::DocumentNode,
) -> (f32, f32) {
    if node.tag_name == "img" {
        let attr_w = node
            .get_attribute("width")
            .or_else(|| node.get_attribute("data-natural-width"))
            .and_then(|v| v.trim_end_matches("px").trim().parse::<f32>().ok());
        let attr_h = node
            .get_attribute("height")
            .or_else(|| node.get_attribute("data-natural-height"))
            .and_then(|v| v.trim_end_matches("px").trim().parse::<f32>().ok());
        if let (Some(w), Some(h)) = (attr_w, attr_h) {
            return (w, h);
        }
        if let Some(src_url) = node.get_attribute("src")
            && src_url.starts_with("data:")
            && let Ok(decoded) = crate::image_decoder::decode_data_url_image(src_url)
        {
            return (
                attr_w.unwrap_or(decoded.width as f32),
                attr_h.unwrap_or(decoded.height as f32),
            );
        }
        return (attr_w.unwrap_or(0.0), attr_h.unwrap_or(0.0));
    }
    if node.tag_name == "canvas" {
        if let Some(bitmap) = tree.canvas_placeholder(node.id) {
            return (bitmap.width as f32, bitmap.height as f32);
        }
        let w = node
            .get_attribute("width")
            .and_then(|v| v.trim_end_matches("px").trim().parse::<f32>().ok())
            .unwrap_or(300.0);
        let h = node
            .get_attribute("height")
            .and_then(|v| v.trim_end_matches("px").trim().parse::<f32>().ok())
            .unwrap_or(150.0);
        return (w, h);
    }
    (0.0, 0.0)
}

#[allow(clippy::too_many_arguments)]
fn layout_flow_children(
    tree: &DocumentTree,
    parent: NodeId,
    children: &[NodeId],
    style: &ComputedStyle,
    inner_x: f32,
    inner_y: f32,
    inner_avail_w: f32,
    is_rtl: bool,
    intrinsic: &BTreeMap<NodeId, IntrinsicWidths>,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    boxes: &mut BTreeMap<NodeId, Rect>,
    paint_order: &mut Vec<NodeId>,
    table_captions: &mut BTreeMap<NodeId, (f32, f32)>,
) -> (f32, f32) {
    let mut children_max_right = inner_x;
    let mut children_max_bottom = inner_y;
    // Flow layout: inline/inline-block children share lines until wrap; block children stack vertically
    let center_blocks = style
        .properties
        .get("text-align")
        .is_some_and(|value| value == "-webkit-center");
    let indent = if style.display == Display::Inline {
        None
    } else {
        style
            .properties
            .get("text-indent")
            .and_then(|value| crate::parse_css_text_indent(value, style.font_size, inner_avail_w))
    };
    let first_indent = indent
        .filter(|value| !value.hanging)
        .map_or(0., |value| value.size_px);
    let continued_indent = indent
        .filter(|value| value.hanging)
        .map_or(0., |value| value.size_px);
    let mut line_x = inner_x + first_indent;
    let mut line_y = inner_y;
    let mut line_height: f32 = 0.0;
    let mut pending_space = false;

    let table_part = |display| {
        matches!(
            display,
            Display::TableRow
                | Display::TableCell
                | Display::TableCaption
                | Display::TableRowGroup
                | Display::TableHeaderGroup
                | Display::TableFooterGroup
        )
    };
    let mut index = 0;
    while index < children.len() {
        let child = children[index];
        index += 1;
        let child_style = styles.get(&child);
        if tree
            .get(child)
            .is_ok_and(|n| !n.kind.is_text() && n.kind != NodeKind::Element)
            || styles
                .get(&child)
                .is_some_and(|s| s.display == Display::None)
        {
            continue;
        }
        let child_pos = child_style.map_or(Position::Static, |s| s.position);
        let is_out_of_flow = matches!(child_pos, Position::Absolute | Position::Fixed);
        if !is_out_of_flow && child_style.is_some_and(|s| table_part(s.display)) {
            let start = index - 1;
            while index < children.len() {
                let next = children[index];
                if crate::table_structure::ignored(tree, next, styles)
                    || styles.get(&next).is_some_and(|s| {
                        table_part(s.display)
                            && !matches!(s.position, Position::Absolute | Position::Fixed)
                    })
                {
                    index += 1;
                } else {
                    break;
                }
            }
            let table_y = line_y + line_height;
            if let Some((width, height)) = layout_anonymous_table(
                tree,
                parent,
                &children[start..index],
                style,
                (inner_x, table_y),
                inner_avail_w,
                is_rtl,
                intrinsic,
                styles,
                boxes,
                paint_order,
                table_captions,
            ) {
                children_max_right =
                    children_max_right.max(inner_x + if is_rtl { inner_avail_w } else { width });
                line_y = table_y + height;
                children_max_bottom = children_max_bottom.max(line_y);
                line_x = inner_x + first_indent;
                line_height = 0.;
                pending_space = false;
                continue;
            }
            // Keep the ordinary fallback if table slot limits were exceeded.
            index = start + 1;
        }
        if !is_out_of_flow
            && tree.get(child).is_ok_and(|node| node.tag_name == "br")
            && styles
                .get(&child)
                .is_none_or(|style| style.display != Display::None)
        {
            boxes.insert(
                child,
                Rect {
                    x: line_x,
                    y: line_y,
                    width: 0.,
                    height: line_height,
                },
            );
            line_y += line_height.max(style.font_size * 1.2);
            line_height = 0.;
            pending_space = false;
            line_x = inner_x
                + if indent.is_some_and(|value| value.each_line) {
                    first_indent
                } else {
                    continued_indent
                };
            continue;
        }
        let is_inline_like = !is_out_of_flow
            && style.display != Display::Flex
            && match tree.get(child).ok().map(|n| &n.kind) {
                Some(NodeKind::Text | NodeKind::CData) => true,
                Some(NodeKind::Element) => child_style.is_some_and(|s| {
                    let child_has_block = s.display == Display::Inline
                        && tree.get(child).ok().is_some_and(|cn| {
                            cn.tag_name != "canvas"
                                && cn.children.iter().any(|&gc| {
                                    styles.get(&gc).is_some_and(|gcs| {
                                        !matches!(
                                            gcs.position,
                                            Position::Absolute | Position::Fixed
                                        ) && matches!(
                                            gcs.display,
                                            Display::Block
                                                | Display::Flex
                                                | Display::Grid
                                                | Display::Table
                                        )
                                    })
                                })
                        });
                    !child_has_block
                        && matches!(
                            s.display,
                            Display::Inline | Display::InlineBlock | Display::TableCell
                        )
                }),
                _ => false,
            };

        if is_inline_like {
            let text = tree
                .get(child)
                .ok()
                .filter(|node| node.kind.is_text())
                .map(|node| node.data.as_str());
            if let Some(text) = text {
                pending_space |= text.starts_with(char::is_whitespace);
                if text.trim().is_empty() {
                    boxes.insert(child, Rect::default());
                    continue;
                }
            }
            if pending_space && line_height > 0. {
                line_x += 4.;
            }
            pending_space = text.is_some_and(|text| text.ends_with(char::is_whitespace));
            let r = layout_node(
                tree,
                child,
                line_x,
                line_y,
                (inner_avail_w - (line_x - inner_x)).max(64.0),
                None,
                intrinsic,
                styles,
                boxes,
                paint_order,
                table_captions,
            );
            if r.width > 0.0 || r.height > 0.0 {
                let child_margin_bottom = child_style.map_or(0.0, |s| s.margin.bottom);
                let child_margin_right = child_style.map_or(0.0, |s| s.margin.right);
                if line_height > 0. && (line_x - inner_x) + r.width > inner_avail_w {
                    // Wrap to next line
                    line_y += line_height.max(20.0);
                    line_x = inner_x + continued_indent;
                    line_height = 0.0;
                    let wrapped = layout_node(
                        tree,
                        child,
                        line_x,
                        line_y,
                        inner_avail_w,
                        None,
                        intrinsic,
                        styles,
                        boxes,
                        paint_order,
                        table_captions,
                    );
                    line_x = wrapped.right() + child_margin_right;
                    line_height =
                        line_height.max((wrapped.bottom() - line_y) + child_margin_bottom);
                    children_max_right = children_max_right.max(wrapped.right());
                    children_max_bottom =
                        children_max_bottom.max(wrapped.bottom() + child_margin_bottom);
                } else {
                    line_x = r.right() + child_margin_right;
                    line_height = line_height.max((r.bottom() - line_y) + child_margin_bottom);
                    children_max_right = children_max_right.max(r.right());
                    children_max_bottom = children_max_bottom.max(r.bottom() + child_margin_bottom);
                }
            }
            if is_rtl && style.display != Display::Inline {
                let rect = boxes.get(&child).copied().unwrap_or_default();
                let dx = 2. * inner_x + inner_avail_w - rect.right() - rect.x;
                shift_subtree(tree, child, dx, 0., styles, boxes, true);
                children_max_right = children_max_right.max(rect.right() + dx);
            }
        } else {
            if !is_out_of_flow {
                pending_space = false;
            }
            if !is_out_of_flow && line_height > 0.0 {
                line_y += line_height;
                line_x = inner_x + first_indent;
                line_height = 0.0;
            }
            let mut r = layout_node(
                tree,
                child,
                inner_x,
                if is_out_of_flow { inner_y } else { line_y },
                inner_avail_w,
                None,
                intrinsic,
                styles,
                boxes,
                paint_order,
                table_captions,
            );
            if center_blocks
                && !is_out_of_flow
                && let Some(cs) = child_style
                && matches!(
                    cs.display,
                    Display::Block | Display::Flex | Display::Grid | Display::Table
                )
                && !["margin-left", "margin-right"]
                    .iter()
                    .any(|name| cs.properties.get(name).is_some_and(|value| value == "auto"))
            {
                // Legacy caption alignment centers a block's margin box.
                // Explicit auto margins retain ordinary block alignment.
                let dx = inner_x
                    + cs.margin.left
                    + (inner_avail_w - r.width - cs.margin.horizontal()).max(0.) / 2.
                    - r.x;
                shift_subtree(tree, child, dx, 0., styles, boxes, true);
                r.x += dx;
            }
            if !matches!(child_pos, Position::Absolute | Position::Fixed)
                && (r.width > 0.0 || r.height > 0.0)
            {
                let child_margin_bottom = child_style.map_or(0.0, |s| s.margin.bottom);
                line_y = r.bottom() + child_margin_bottom + style.gap;
                line_x = inner_x + first_indent;
                children_max_right = children_max_right.max(r.right());
                children_max_bottom = children_max_bottom.max(r.bottom());
            }
        }
    }
    (children_max_right, children_max_bottom)
}

// Keep table-only style and sizing temporaries out of the recursive ordinary-flow
// frame: deep block trees must not pay a table frame at every DOM level.
#[allow(clippy::too_many_arguments)]
fn layout_anonymous_table(
    tree: &DocumentTree,
    parent: NodeId,
    children: &[NodeId],
    parent_style: &ComputedStyle,
    origin: (f32, f32),
    available_width: f32,
    rtl: bool,
    intrinsic: &BTreeMap<NodeId, IntrinsicWidths>,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    boxes: &mut BTreeMap<NodeId, Rect>,
    paint_order: &mut Vec<NodeId>,
    table_captions: &mut BTreeMap<NodeId, (f32, f32)>,
) -> Option<(f32, f32)> {
    let style = crate::style::default_style_for_tag("table", Some(parent_style));
    let (width, height, _) = layout_table(
        tree,
        parent,
        children,
        &style,
        origin,
        available_width,
        false,
        intrinsic,
        styles,
        boxes,
        paint_order,
        table_captions,
    )?;
    if rtl {
        for &id in children {
            shift_subtree(tree, id, available_width - width, 0., styles, boxes, true);
        }
    }
    Some((width, height))
}

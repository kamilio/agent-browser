mod grid;
mod positioned;
mod scroll;

use std::collections::BTreeMap;

use agent_browser_dom::{DocumentTree, NodeId, NodeKind};

use crate::flex_layout::{IntrinsicWidths, measure_intrinsic_widths, resolve_rows, wraps};
use crate::style::{ComputedStyle, Display, FlexDirection, Position, compute_layout_styles};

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
    attribute_dependencies: std::collections::BTreeSet<String>,
    stylesheet: std::sync::Arc<crate::style::StylesheetIndex>,
    paint_order: Vec<NodeId>,
    scroll_sizes: BTreeMap<NodeId, (f32, f32)>,
    scroll_offsets: BTreeMap<NodeId, (f32, f32)>,
    // Each clipped descendant links directly to its nearest clipping ancestor.
    scroll_parents: BTreeMap<NodeId, NodeId>,
    scroll_clips: BTreeMap<NodeId, scroll::ScrollClip>,
    scroll_revision: u64,
    scroll_scale: f32,
    viewport_fixed: std::collections::BTreeSet<NodeId>,
    offset_origins: BTreeMap<NodeId, (Option<NodeId>, f32, f32)>,
    caption_heights: BTreeMap<NodeId, (f32, f32)>,
    columns: BTreeMap<NodeId, grid::Columns>,
    untranslated_boxes: BTreeMap<NodeId, Rect>,
}

struct LayoutPass {
    text: BTreeMap<NodeId, crate::font_face::TextMetrics>,
    viewport: (f32, f32),
    has_percentage_spacing: bool,
    columns: BTreeMap<NodeId, grid::Columns>,
    caption_heights: BTreeMap<NodeId, (f32, f32)>,
}

fn shift_subtree(
    tree: &DocumentTree,
    node_id: NodeId,
    dx: f32,
    dy: f32,
    boxes: &mut BTreeMap<NodeId, Rect>,
) {
    if let Some(r) = boxes.get_mut(&node_id) {
        r.x += dx;
        r.y += dy;
    }
    if let Ok(node) = tree.get(node_id) {
        for &child in &node.children {
            shift_subtree(tree, child, dx, dy, boxes);
        }
    }
}

impl LayoutTree {
    pub fn compute(tree: &DocumentTree, viewport_width: f32, viewport_height: f32) -> Self {
        Self::compute_document(tree, tree.root(), viewport_width, viewport_height)
    }

    pub fn compute_document(tree: &DocumentTree, root: NodeId, viewport_width: f32, viewport_height: f32) -> Self {
        Self::compute_document_on_screen(tree, root, viewport_width, viewport_height,
            crate::ScreenMetrics::new(viewport_width, viewport_height, 1.))
    }

    pub fn compute_document_on_screen(tree: &DocumentTree, root: NodeId, viewport_width: f32, viewport_height: f32, screen: crate::ScreenMetrics) -> Self {
        Self::compute_with_fonts(tree,root,viewport_width,viewport_height,screen,&BTreeMap::new())
    }

    pub fn compute_with_fonts(tree: &DocumentTree, root: NodeId, viewport_width: f32, viewport_height: f32, screen: crate::ScreenMetrics, fonts: &BTreeMap<u32,crate::font_face::LoadedFont>) -> Self {
        let (mut styles, attribute_dependencies, stylesheet) =
            compute_layout_styles(tree, root, viewport_width, viewport_height, screen);
        let text = crate::font_face::text_metrics(tree,&styles,fonts);
        let intrinsic = measure_intrinsic_widths(tree, root, &styles, &text);
        let mut boxes = BTreeMap::new();
        let mut positioned_nodes = Vec::new();

        let percentage_nodes: Vec<_> = styles.iter().filter(|(_, s)| s.has_percentage_spacing())
            .map(|(&id, _)| id).collect();
        let mut pass = LayoutPass {
            text,
            viewport: (viewport_width, viewport_height), has_percentage_spacing: !percentage_nodes.is_empty(),
            columns: BTreeMap::new(), caption_heights: BTreeMap::new(),
        };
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
            &mut positioned_nodes,
            &mut pass,
        );

        // Nested positioned boxes are discovered while laying out their parents.
        let viewport = Rect {
            width: viewport_width,
            height: viewport_height,
            ..Rect::default()
        };
        let mut next = 0;
        while let Some(&id) = positioned_nodes.get(next) {
            next += 1;
            positioned::layout_positioned(
                tree,
                id,
                viewport,
                &intrinsic,
                &styles,
                &mut boxes,
                &mut positioned_nodes,
                &mut pass,
            );
        }

        for id in percentage_nodes {
            styles.get_mut(&id).unwrap().finish_spacing();
        }
        let untranslated_boxes = crate::translation::apply_translations(
            tree,
            root,
            &styles,
            &mut boxes,
            viewport_width,
            viewport_height,
        );
        let mut scroll_parents = BTreeMap::new();
        let mut scroll_clips = BTreeMap::new();
        let mut viewport_fixed = Default::default();
        let paint_order = stacking_paint_order(tree, root, &styles, &mut scroll_parents, &mut scroll_clips, &mut viewport_fixed);

        Self {
            viewport_width,
            viewport_height,
            styles,
            boxes,
            paint_order,
            untranslated_boxes,
            scroll_sizes: BTreeMap::new(),
            scroll_offsets: BTreeMap::new(),
            scroll_parents,
            scroll_scale: 1.,
            scroll_clips,
            scroll_revision: 1,
            viewport_fixed,
            offset_origins: BTreeMap::new(),
            caption_heights: pass.caption_heights,
            columns: pass.columns,
            attribute_dependencies,
            stylesheet: std::sync::Arc::new(stylesheet),
        }
    }

    pub fn ignores_attribute_write(&self, name: &str) -> bool {
        name.starts_with("data-")
            && !name.bytes().any(|c| c.is_ascii_uppercase())
            && !self.attribute_dependencies.contains(name)
            && ![
                "data-natural-width",
                "data-natural-height",
                "data-touch-emulation",
            ]
            .iter()
            .any(|key| name.eq_ignore_ascii_case(key))
    }

    /// Recompute only the size when the sole edit since layout was this node's
    /// inline style. Attribute selectors could change the parent cascade, and
    /// flex/grid items can be resized by their container even with explicit sizes.
    pub fn size_after_inline_edit(
        &self,
        tree: &DocumentTree,
        id: NodeId,
    ) -> Option<(ComputedStyle, (f32, f32))> {
        if self.attribute_dependencies.contains("style") || !self.boxes.contains_key(&id) {
            return None;
        }
        let node = tree.get(id).ok()?;
        let parent = self.styles.get(&node.parent?)?;
        if parent.display != Display::Block || self.styles.get(&id)?.display == Display::None {
            return None;
        }
        let style = crate::style::compute_element_style(
            tree, node, &node.tag_name.to_ascii_lowercase(), Some(parent), &self.stylesheet,
            self.viewport_width, self.viewport_height,
        );
        if style.has_percentage_spacing() || style.display != Display::Block || style.width_pct.is_some() || style.height_pct.is_some() {
            return None;
        }
        let ew = style.padding.horizontal() + style.border.horizontal();
        let eh = style.padding.vertical() + style.border.vertical();
        let width = style.outer_size(style.width?, ew).max(style.outer_size(style.min_width, ew));
        let width = style.max_width.map_or(width, |w| width.min(style.outer_size(w, ew)));
        let height = style.clamp_height(style.outer_size(style.height?, eh), eh);
        Some((style, (width, height)))
    }

    pub fn pseudo_style(&self, tree: &DocumentTree, id: NodeId, pseudo: &str) -> Option<ComputedStyle> {
        self.stylesheet.pseudo_style(tree, id, self.style_of(id)?, pseudo, self.viewport_width, self.viewport_height)
    }

    pub fn style_of(&self, node_id: NodeId) -> Option<&ComputedStyle> {
        self.styles.get(&node_id)
    }

    pub fn resolved_grid_columns(&self, id: NodeId) -> Option<String> {
        self.columns.get(&id).map(grid::Columns::css_text)
    }

    pub fn rect_of(&self, node_id: NodeId) -> Rect {
        let rect = self.boxes.get(&node_id).copied().unwrap_or_default();
        self.scroll_geometry(node_id, rect).0
    }

    pub fn client_rect(&self, id: NodeId) -> Option<Rect> {
        self.boxes
            .get(&id)
            .map(|&r| self.scroll_geometry(id, r).0)
            .filter(|_| self.styles.get(&id).is_some_and(|s| s.has_principal_box()))
    }

    pub fn is_viewport_fixed(&self, id: NodeId) -> bool {
        self.viewport_fixed.contains(&id)
    }

    /// The table background and borders belong to the grid inside the caption margins.
    pub fn grid_or_border_rect(&self, id: NodeId, mut rect: Rect) -> Rect {
        if let Some(&(top, bottom)) = self.caption_heights.get(&id) {
            rect.y += top;
            rect.height -= top + bottom;
        }
        rect
    }

    fn offset_parent(&self, tree: &DocumentTree, id: NodeId) -> Option<NodeId> {
        let node = tree.get(id).ok()?;
        let style = self.styles.get(&id)?;
        if !self.boxes.contains_key(&id)
            || !style.has_principal_box()
            || (node.is_html_element() && node.tag_name == "body")
        {
            return None;
        }

        let fixed = style.position == Position::Fixed;
        let mut parent = node.parent;
        let mut child_style = style;
        while let Some(pid) = parent {
            let ancestor = tree.get(pid).ok()?;
            let s = self.styles.get(&pid)?;
            if s.has_principal_box() {
                if !fixed
                    && (ancestor.is_html_element()
                        && (ancestor.tag_name == "body"
                            || style.position == Position::Static
                                && matches!(ancestor.tag_name.as_str(), "table" | "td" | "th"))
                        || child_style.properties.get("zoom").is_some_and(|v| {
                            let zoom = v
                                .strip_suffix('%')
                                .and_then(|n| n.parse::<f32>().ok())
                                .map(|n| n / 100.)
                                .or_else(|| v.parse().ok())
                                .unwrap_or(1.);
                            zoom.is_finite() && zoom > 0. && zoom != 1.
                        }))
                {
                    return Some(pid);
                }
                if s.establishes_containing_block(
                    &ancestor.tag_name,
                    ancestor.parent == Some(tree.node_document(pid)),
                    fixed,
                ) {
                    return Some(pid);
                }
            }
            child_style = s;
            parent = ancestor.parent;
        }
        None
    }

    pub fn offset_origin(&mut self, tree: &DocumentTree, id: NodeId) -> (Option<NodeId>, f32, f32) {
        if let Some(&origin) = self.offset_origins.get(&id) {
            return origin;
        }
        let parent = self.offset_parent(tree, id);
        let r = self.offset_border_box(id);
        let (x, y) = if let Some(parent) = parent {
            let p = self.untranslated_rect_of(parent);
            let s = &self.styles[&parent];
            // The table wrapper has no border; its grid is painted inside it.
            let border = if s.display == Display::Table {
                Default::default()
            } else {
                s.border
            };
            (r.x - p.x - border.left, r.y - p.y - border.top)
        } else if tree
            .get(id)
            .is_ok_and(|n| n.is_html_element() && n.tag_name == "body")
        {
            (0., 0.)
        } else {
            (r.x, r.y)
        };
        let origin = (parent, x, y);
        // A layout is replaced whenever geometry or the associated document changes.
        if self.boxes.contains_key(&id) {
            self.offset_origins.insert(id, origin);
        }
        origin
    }

    pub fn offset_border_box(&self, id: NodeId) -> Rect {
        if self.styles.get(&id).is_some_and(|s| !s.has_principal_box()) {
            Rect::default()
        } else {
            self.untranslated_rect_of(id)
        }
    }

    /// CSSOM client metrics: padding-box dimensions and its inset from the
    /// border edge, in untransformed CSS pixels. Scrollbars currently overlay content.
    pub fn client_box(&self, tree: &DocumentTree, id: NodeId) -> Rect {
        let (Some(style), Ok(node)) = (self.styles.get(&id), tree.get(id)) else {
            return Rect::default();
        };
        if style.display == Display::None || style.is_non_replaced_inline(&node.tag_name) {
            return Rect::default();
        }
        let rect = self.untranslated_rect_of(id);
        // Tables expose the wrapper's edges; its border is zero.
        let mut inset = if style.display == Display::Table {
            Default::default()
        } else {
            style.border
        };
        if node.is_html_element() && node.tag_name == "input" {
            let ty = node.get_attribute("type").unwrap_or("text");
            if ["text", "search", "email", "url", "tel", "password"]
                .iter()
                .any(|t| ty.eq_ignore_ascii_case(t))
            {
                // Single-line editors clip at the content edge along their inline axis.
                if style.has_vertical_writing_mode() {
                    inset.top += style.padding.top;
                    inset.bottom += style.padding.bottom;
                } else {
                    inset.left += style.padding.left;
                    inset.right += style.padding.right;
                }
            }
        }
        let doc = tree.node_document(id);
        let viewport = if node.parent == Some(doc) || node.tag_name == "body" {
            let mode = if doc == tree.root() {
                tree.mode()
            } else {
                tree.parsed_document_mode(doc)
            };
            if mode == agent_browser_dom::DocumentMode::Quirks {
                node.tag_name == "body" && tree.document_body(doc).ok().flatten() == Some(id)
            } else {
                node.parent == Some(doc) && tree.document_element_in(doc).ok().flatten() == Some(id)
            }
        } else {
            false
        };
        Rect {
            x: inset.left,
            y: inset.top,
            width: if viewport {
                self.viewport_width
            } else {
                (rect.width - inset.horizontal()).max(0.)
            },
            height: if viewport {
                self.viewport_height
            } else {
                (rect.height - inset.vertical()).max(0.)
            },
        }
    }

    /// Original layout coordinates, before CSS translations. Used by offset APIs.
    pub fn untranslated_rect_of(&self, node_id: NodeId) -> Rect {
        self.untranslated_boxes
            .get(&node_id)
            .copied()
            .or_else(|| self.boxes.get(&node_id).copied()).unwrap_or_default()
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
        self.scroll_scale *= f;
        self.scroll_revision += 1;
        self.offset_origins.clear();
        for (top, bottom) in self.caption_heights.values_mut() {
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
            let is_fixed = self.viewport_fixed.contains(&node_id);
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
        if !style.is_visible() {
            return false;
        }
        self.boxes.get(&node_id).is_some_and(|r| r.width > 0. && r.height > 0.)
    }

    pub fn paint_order(&self) -> &[NodeId] {
        &self.paint_order
    }

    pub fn element_from_point(&self, x: f32, y: f32) -> Option<NodeId> {
        self.elements_from_point(x, y, 0., 0.).next()
    }

    pub fn elements_from_point(
        &self,
        x: f32,
        y: f32,
        scroll_x: f32,
        scroll_y: f32,
    ) -> impl Iterator<Item = NodeId> + '_ {
        self.paint_order.iter().rev().copied().filter(move |id| {
            let Some(rect) = self.boxes.get(id) else {
                return false;
            };
            // Most pointer moves miss most boxes. Reject them before looking up
            // style or clip ancestors when no scroll offset can move a box.
            if self.scroll_offsets.is_empty() && scroll_x == 0. && scroll_y == 0.
                && (x < rect.x || y < rect.y || x >= rect.right() || y >= rect.bottom()) {
                return false;
            }
            let Some(style) = self.styles.get(id) else {
                return false;
            };
            let (px, py) = if (scroll_x != 0. || scroll_y != 0.) && self.is_viewport_fixed(*id) {
                (x, y)
            } else {
                (x + scroll_x, y + scroll_y)
            };
            let (rect, clip) = self.scroll_geometry(*id, *rect);
            px >= clip[0] && py >= clip[1] && px < clip[2] && py < clip[3] && rect.width > 0.
                && rect.height > 0.
                && px >= rect.x
                && px < rect.right()
                && py >= rect.y
                && py < rect.bottom()
                && style.is_visible()
                && !style.properties.get("pointer-events").is_some_and(|value| {
                    crate::parse_pointer_events(value) == Some(crate::PointerEventsStyle::None)
                })
        })
    }
}

// A context's background precedes every descendant context. Sibling context
// order is decided before comparing descendants, so a large child z-index can
// never escape its containing context. Text uses the same order for painting.
fn stacking_paint_order(
    tree: &DocumentTree,
    root: NodeId,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    scroll_parents: &mut BTreeMap<NodeId, NodeId>,
    scroll_clips: &mut BTreeMap<NodeId, scroll::ScrollClip>,
    viewport_fixed: &mut std::collections::BTreeSet<NodeId>,
) -> Vec<NodeId> {
    let mut pending = vec![(root, Vec::<(i64, usize)>::new(), None, None, false)];
    let mut entries = Vec::new();
    let mut tree_order = 0usize;
    while let Some((id, mut context, mut positioned_group, mut port, mut fixed)) = pending.pop() {
        let Ok(node) = tree.get(id) else { continue };
        let index = tree_order;
        tree_order += 1;
        if node.kind == NodeKind::Element {
            let Some(style) = styles.get(&id) else {
                continue;
            };
            if !style.is_visible() {
                continue;
            }
            if style.position == Position::Fixed || port.is_some() && style.position == Position::Absolute {
                let cb = scroll::containing_block(tree, styles, id, style.position == Position::Fixed);
                if style.position == Position::Fixed {
                    fixed = cb.is_none_or(|cb| viewport_fixed.contains(&cb));
                }
                port = cb.and_then(|cb| {
                    if scroll_clips.contains_key(&cb) { Some(cb) }
                    else { scroll_parents.get(&cb).copied() }
                });
            }
            if let Some(parent) = port { scroll_parents.insert(id, parent); }
            if !node.children.is_empty() && scroll::clips_children(tree, id, style) {
                scroll_clips.insert(id, Default::default());
                port = Some(id);
            }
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
                // In-flow content occupies level 0; positioned auto and z-index:0
                // share the following level, in tree order.
                let z = if positioned_z { i64::from(z.unwrap()) } else { 0 };
                context.push((if z < 0 { z } else { z + 1 }, index));
                positioned_group = None;
                key = context.clone();
                key.push((i64::MIN, 0));
            } else {
                // A positioned auto box paints its in-flow subtree together, but
                // descendant stacking contexts still belong to the real parent.
                if style.position != Position::Static { positioned_group = Some(index); }
                key = context.clone();
                if let Some(group) = positioned_group { key.push((1, group)); }
                key.push((0, index));
            }
            entries.push((key, id));
        } else if node.kind.is_text() {
            if let Some(parent) = port { scroll_parents.insert(id, parent); }
            if fixed { viewport_fixed.insert(id); }
            if let Some(group) = positioned_group { context.push((1, group)); }
            context.push((0, index));
            entries.push((context, id));
            continue;
        }
        if fixed { viewport_fixed.insert(id); }
        if let Some((&first, rest)) = node.children.split_first() {
            for &child in rest.iter().rev() {
                pending.push((child, context.clone(), positioned_group, port, fixed));
            }
            pending.push((first, context, positioned_group, port, fixed));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries.into_iter().map(|(_, id)| id).collect()
}

fn flex_alignment<'a>(child: Option<&'a ComputedStyle>, parent: &'a ComputedStyle) -> &'a str {
    child
        .and_then(|s| s.properties.get("align-self"))
        .filter(|value| value.as_str() != "auto")
        .or_else(|| parent.properties.get("align-items"))
        .map_or("stretch", String::as_str)
}

fn flex_cross_offset(
    child: Option<&ComputedStyle>,
    parent: &ComputedStyle,
    height: f32,
    line_height: f32,
    reverse: bool,
) -> f32 {
    let free = line_height - height - child.map_or(0.0, |s| s.layout_margin().vertical());
    if let Some(s) = child {
        match (s.auto_margins[0], s.auto_margins[2]) {
            (true, true) => return free.max(0.0) / 2.0,
            (true, false) => return free.max(0.0),
            (false, true) => return 0.0,
            _ => {}
        }
    }
    match flex_alignment(child, parent) {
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

fn resolve_child_spacing(styles: &BTreeMap<NodeId, ComputedStyle>, id: NodeId, basis: f32, viewport: (f32, f32)) {
    if let Some(s) = styles.get(&id)
        && s.has_percentage_spacing() && s.has_principal_box()
        && !matches!(s.position, Position::Absolute | Position::Fixed) {
        s.resolve_percentage_spacing(basis, viewport);
    }
}

#[allow(clippy::too_many_arguments)]
fn layout_node(
    tree: &DocumentTree,
    node_id: NodeId,
    origin_x: f32,
    origin_y: f32,
    available_width: f32,
    assigned: Option<(f32, Option<f32>)>,
    intrinsic: &BTreeMap<NodeId, IntrinsicWidths>,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    boxes: &mut BTreeMap<NodeId, Rect>,
    positioned_nodes: &mut Vec<NodeId>,
    pass: &mut LayoutPass,
) -> Rect {
    let Ok(node) = tree.get(node_id) else {
        return Rect::default();
    };

    let resolved_width = assigned.map(|(w, _)| w);
    match &node.kind {
        NodeKind::Document | NodeKind::Fragment => {
            if pass.has_percentage_spacing {
                let viewport = pass.viewport;
                for &child in &node.children { resolve_child_spacing(styles, child, available_width, viewport); }
            }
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
                    positioned_nodes,
                    pass,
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
            let measured = pass.text.get(&node_id);
            let raw_w = measured.map_or_else(|| trimmed.chars().count() as f32 * 8.0, |m| m.width);
            let parent_style = node.parent.and_then(|id| styles.get(&id));
            let is_nowrap = parent_style.is_some_and(|s| !s.wraps_text());
            let width = resolved_width.unwrap_or_else(|| if is_nowrap { raw_w } else { raw_w.min(available_width.max(64.0)) });
            let lines = if is_nowrap {
                1.0
            } else {
                (raw_w / width.max(1.0)).ceil().max(1.0)
            };
            let parent_fs = parent_style.map_or(16., |s| s.font_size);
            let line_h = measured.map_or_else(|| (parent_fs * 1.1).clamp(12.0, 16.0), |m| m.line);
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
            let style = &styles[&node_id];
            if style.display == Display::None {
                let r = Rect::default();
                boxes.insert(node_id, r);
                return r;
            }

            if assigned.is_none() && matches!(style.position, Position::Absolute | Position::Fixed)
            {
                let anchor = Rect {
                    x: origin_x,
                    y: origin_y,
                    ..Rect::default()
                };
                if boxes.insert(node_id, anchor).is_none() {
                    positioned_nodes.push(node_id);
                }
                return anchor;
            }

            let padding = style.layout_padding();
            let margin = style.layout_margin();
            let intrinsic_text_len = direct_or_control_text_len(tree, node) as f32;
            let intrinsic_content_w = (intrinsic_text_len * 8.0).max(style.min_width);

            let edges_w = padding.horizontal() + style.border.horizontal();
            let edges_h = padding.vertical() + style.border.vertical();
            let min_w = style.outer_size(style.min_width, edges_w);
            let max_w = style.max_width.map(|w| style.outer_size(w, edges_w));
            let explicit_w = resolved_width
                .or_else(|| {
                    style
                        .width
                        .or_else(|| style.width_pct.map(|pct| available_width * (pct / 100.0)))
                        .map(|w| style.outer_size(w, edges_w))
                });

            let mut content_avail_w = explicit_w
                .unwrap_or_else(|| match style.display {
                    Display::Inline | Display::InlineBlock | Display::TableCell => {
                        if style.display == Display::InlineBlock && !node.children.is_empty() || !pass.text.is_empty() && node.children.iter().any(|c| pass.text.contains_key(c)) {
                            intrinsic[&node_id].shrink_to_fit((available_width - margin.horizontal()).max(0.))
                        } else { intrinsic_content_w.max(padding.horizontal() + 16.0) }
                    }
                    _ => (available_width - margin.horizontal()).max(style.min_width),
                })
                .max(min_w);
            if let Some(mw) = max_w.filter(|_| resolved_width.is_none()) {
                content_avail_w = content_avail_w.min(mw);
            }

            let caption = |id: &NodeId| {
                styles.get(id).filter(|s| {
                    s.display == Display::TableCaption
                        && !matches!(s.position, Position::Absolute | Position::Fixed)
                })
            };
            let captioned_table = style.display == Display::Table
                && node.children.iter().any(|child| caption(child).is_some());
            if captioned_table {
                let widths = intrinsic[&node_id];
                content_avail_w = if explicit_w.is_some() {
                    content_avail_w.max(widths.min)
                } else {
                    widths.shrink_to_fit(content_avail_w)
                };
            }

            let is_rtl = style.properties.get("direction").is_some_and(|d| d == "rtl");
            let box_x = match style.position {
                Position::Absolute | Position::Fixed => origin_x,
                Position::Relative => origin_x + margin.left + style.left.unwrap_or(0.0),
                _ => origin_x + margin.left,
            };
            let box_y = match style.position {
                Position::Absolute | Position::Fixed => origin_y,
                Position::Relative => origin_y + margin.top + style.top.unwrap_or(0.0),
                _ => origin_y + margin.top,
            };

            let inner_avail_w = (content_avail_w - edges_w).max(0.);
            if pass.has_percentage_spacing && (style.display != Display::Grid || style.has_vertical_writing_mode()) {
                let viewport = pass.viewport;
                let basis = if style.has_vertical_writing_mode() {
                    assigned.and_then(|(_, h)| h)
                        .or_else(|| style.height.map(|h| style.outer_size(h, edges_h)))
                        .map(|h| (style.clamp_height(h, edges_h) - edges_h).max(0.))
                } else { Some(inner_avail_w) };
                if let Some(basis) = basis {
                    for &child in &node.children { resolve_child_spacing(styles, child, basis, viewport); }
                }
            }
            let layout_captions =
                |bottom: bool,
                 y: f32,
                 boxes: &mut BTreeMap<NodeId, Rect>,
                 positioned_nodes: &mut Vec<NodeId>,
                 pass: &mut LayoutPass| {
                    let mut height = 0.0;
                    for &child in &node.children {
                        let Some(cs) = caption(&child) else { continue };
                        if cs
                            .properties
                            .get("caption-side")
                            .is_some_and(|v| v.eq_ignore_ascii_case("bottom"))
                            != bottom
                        {
                            continue;
                        }
                        let r = layout_node(
                            tree,
                            child,
                            box_x,
                            y + height,
                            content_avail_w,
                            None,
                            intrinsic,
                            styles,
                            boxes,
                            positioned_nodes,
                            pass,
                        );
                        height += r.height + cs.layout_margin().vertical();
                    }
                    height
                };
            let top_captions = if captioned_table {
                layout_captions(false, box_y, boxes, positioned_nodes, pass)
            } else {
                0.0
            };
            let inner_x = box_x + padding.left + style.border.left;
            let inner_y = box_y + top_captions + padding.top + style.border.top;

            let mut children_max_right = inner_x;
            let mut children_max_bottom = inner_y;

            if style.display == Display::Flex && style.flex_direction == FlexDirection::Row {
                let lines = resolve_rows(tree, node_id, style, inner_avail_w, styles, intrinsic);
                for &child in &node.children {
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
                            positioned_nodes,
                            pass,
                        );
                    }
                }
                let edges = padding.vertical() + style.border.vertical();
                let definite_cross = assigned.and_then(|(_, h)| h)
                    .or_else(|| style.height.map(|h| style.outer_size(h, edges)))
                    .map(|h| (style.clamp_height(h, edges) - edges).max(0.0));
                // With one unwrapped line its cross size is already known. Lay out
                // stretched children at that size so their descendants see it too.
                let single_line_cross = definite_cross.filter(|_| !wraps(style));
                let mut line_geometry = Vec::with_capacity(lines.len());
                let mut line_y = inner_y;
                for items in &lines {
                    let mut height: f32 = 0.0;
                    for (child, item) in items {
                        let cs = styles.get(child);
                        let margin_left = cs.map_or(0.0, |s| s.layout_margin().left);
                        let stretch = single_line_cross.and_then(|h| {
                            let cs = cs?;
                            (cs.height.is_none() && cs.height_pct.is_none()
                                && cs.properties.get("height").is_none_or(|v| v == "auto")
                                && !cs.auto_margins[0] && !cs.auto_margins[2]
                                && matches!(flex_alignment(Some(cs), style), "stretch" | "normal"))
                                .then(|| (h - cs.layout_margin().vertical()).max(0.0))
                        });
                        let rect = layout_node(
                            tree,
                            *child,
                            inner_x + item.main_offset as f32 - margin_left,
                            line_y,
                            inner_avail_w,
                            Some((item.border_box_size as f32, stretch)),
                            intrinsic,
                            styles,
                            boxes,
                            positioned_nodes,
                            pass,
                        );
                        children_max_right = children_max_right.max(rect.right());
                        height = height.max(rect.height + cs.map_or(0.0, |s| s.layout_margin().vertical()));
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
                let cross_size = definite_cross.unwrap_or_else(||
                    (style.clamp_height(natural_height + edges, edges) - edges).max(0.0));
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
                            shift_subtree(tree, *child, 0.0, dy, boxes);
                        }
                    }
                    cursor += height + style.row_gap + extra_gap;
                }
            } else if style.display == Display::TableRow {
                let mut cur_x = inner_x;
                for &child in &node.children {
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
                        positioned_nodes,
                        pass,
                    );
                    if !is_out_of_flow && (child_rect.width > 0.0 || child_rect.height > 0.0) {
                        cur_x = child_rect.right() + style.gap;
                        children_max_right = children_max_right.max(child_rect.right());
                        children_max_bottom = children_max_bottom.max(child_rect.bottom());
                    }
                }
            } else if style.display == Display::Grid {
                let vertical = style.has_vertical_writing_mode();
                let columns = style.properties.get("grid-template-columns")
                    .filter(|_| !vertical)
                    .and_then(|raw| grid::resolve(raw, inner_avail_w, style.column_gap, style.font_size, pass.viewport));
                let cols = columns.as_ref().map_or(style.grid_columns.max(1), |c| c.tracks.len());
                let equal_width = ((inner_avail_w - style.column_gap * (cols - 1) as f32) / cols as f32).max(32.);
                let justify_items = style.properties.get("justify-items").map_or("normal", String::as_str);
                let mut col_idx = 0usize;
                let mut row_y = inner_y;
                let mut row_h = 0.0f32;
                for &child in &node.children {
                    let Some(cs) = styles.get(&child) else { continue };
                    if cs.display == Display::None {
                        boxes.insert(child, Rect::default());
                        continue;
                    }
                    let is_oof = matches!(cs.position, Position::Absolute | Position::Fixed);
                    let (offset, area_width, cell_avail_w, next_col) = if let Some(c) = &columns {
                        let (start, end) = c.area(cs, col_idx);
                        let first = &c.tracks[start];
                        let last = &c.tracks[end - 1];
                        let width = (last.offset + last.size - first.offset) as f32;
                        (first.offset as f32, width, width, end)
                    } else {
                        (col_idx as f32 * (equal_width + style.column_gap), equal_width,
                            if cols >= 3 { equal_width.max(200.) } else { equal_width }, col_idx + 1)
                    };
                    let cell_x = if is_oof { inner_x } else if !vertical && is_rtl { inner_x + inner_avail_w - offset - area_width } else { inner_x + offset };
                    if pass.has_percentage_spacing && !vertical && !is_oof && cs.has_percentage_spacing() && cs.has_principal_box() {
                        cs.resolve_percentage_spacing(area_width, pass.viewport);
                    }
                    let margins = cs.layout_margin();
                    let align = cs.properties.get("justify-self")
                        .filter(|v| *v != "auto").map_or(justify_items, String::as_str);
                    let safe = align.starts_with("safe ");
                    let align = align.trim_start_matches("unsafe ").trim_start_matches("safe ");
                    let assigned = (!is_oof && !vertical && cs.width.is_none() && cs.width_pct.is_none()
                        && !matches!(align, "normal" | "stretch" | "legacy"))
                        .then(|| (intrinsic[&child].shrink_to_fit((cell_avail_w - margins.horizontal()).max(0.)), None));
                    let mut child_rect = layout_node(
                        tree,
                        child,
                        cell_x,
                        if is_oof { inner_y } else { row_y },
                        cell_avail_w,
                        assigned,
                        intrinsic,
                        styles,
                        boxes,
                        positioned_nodes,
                        pass,
                    );
                    if !is_oof {
                        if !vertical && (is_rtl || align != "normal" || cs.auto_margins[3]) {
                            let dx = grid::justify_offset(cs, area_width - margins.horizontal() - child_rect.width, align, safe, is_rtl);
                            if dx != 0. {
                                shift_subtree(tree, child, dx, 0., boxes);
                                child_rect.x += dx;
                            }
                        }
                        let outer_height = child_rect.height + margins.vertical();
                        row_h = row_h.max(outer_height);
                        children_max_right = children_max_right.max(child_rect.right());
                        children_max_bottom = children_max_bottom.max(row_y + outer_height);
                        col_idx = next_col;
                        if col_idx >= cols {
                            col_idx = 0;
                            row_y += row_h + style.row_gap;
                            row_h = 0.0;
                        }
                    }
                }
                if let Some(columns) = columns { pass.columns.insert(node_id, columns); }
            } else {
                // Flow layout: inline/inline-block children share lines until wrap; block children stack vertically
                let mut line_x = inner_x;
                let mut line_y = inner_y;
                // A float has no place in the hypothetical normal flow for an absolute sibling.
                let mut static_block_y = inner_y;
                let vertical_block = style.display != Display::Flex && style.has_vertical_writing_mode();
                let align_from_right = if style.display == Display::Flex {
                    style.flex_direction == FlexDirection::Column && scroll::scroll_direction(style).0
                } else { is_rtl };
                let mut block_advance = 0.;
                let mut pending_space = false;
                let mut line_height: f32 = 0.0;

                for &child in &node.children {
                    let child_pos = styles.get(&child).map_or(Position::Static, |s| s.position);
                    let is_out_of_flow = matches!(child_pos, Position::Absolute | Position::Fixed);
                    if captioned_table && caption(&child).is_some() {
                        continue;
                    }
                    let child_node = tree.get(child).ok();
                    let is_inline_like = !is_out_of_flow && match child_node.map(|n| &n.kind) {
                        Some(NodeKind::Text | NodeKind::CData) => true,
                        Some(NodeKind::Element) => styles.get(&child).is_some_and(|s| {
                            matches!(
                                s.display,
                                Display::Inline | Display::InlineBlock | Display::TableCell
                            )
                        }),
                        _ => false,
                    };

                    if is_inline_like {
                        let text = child_node.filter(|n| n.kind.is_text()).map(|n| n.data.as_str());
                        if text.is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_whitespace())) {
                            pending_space = true;
                        } else {
                            if line_height > 0. && (pending_space || text.is_some_and(|s| s.starts_with(char::is_whitespace))) {
                                line_x += style.font_size * 0.25;
                            }
                            pending_space = text.is_some_and(|s| s.ends_with(char::is_whitespace));
                        }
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
                            positioned_nodes,
                            pass,
                        );
                        if r.width > 0.0 || r.height > 0.0 {
                            let margin = styles.get(&child).map(|s| s.layout_margin()).unwrap_or_default();
                            let child_margin_bottom = margin.bottom;
                            let child_margin_right = margin.right;
                            if line_x > inner_x && (line_x - inner_x) + r.width > inner_avail_w
                                && style.wraps_text() {
                                // Wrap to next line
                                line_y += line_height.max(20.0);
                                line_x = inner_x;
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
                                    positioned_nodes,
                                    pass,
                                );
                                line_x = wrapped.right() + child_margin_right;
                                line_height = line_height.max((wrapped.bottom() - line_y) + child_margin_bottom);
                                children_max_right = children_max_right.max(wrapped.right());
                                children_max_bottom = children_max_bottom.max(wrapped.bottom() + child_margin_bottom);
                            } else {
                                line_x = r.right() + child_margin_right;
                                line_height = line_height.max((r.bottom() - line_y) + child_margin_bottom);
                                children_max_right = children_max_right.max(r.right());
                                children_max_bottom = children_max_bottom.max(r.bottom() + child_margin_bottom);
                            }
                        }
                    } else {
                        if !is_out_of_flow && line_height > 0.0 {
                            pending_space = false;
                            line_y += line_height;
                            line_x = inner_x;
                            line_height = 0.0;
                        }
                        let mut r = layout_node(
                            tree,
                            child,
                            inner_x,
                            if is_out_of_flow && line_height == 0. { static_block_y } else { line_y + line_height },
                            inner_avail_w,
                            None,
                            intrinsic,
                            styles,
                            boxes,
                            positioned_nodes,
                            pass,
                        );
                        if !matches!(child_pos, Position::Absolute | Position::Fixed)
                            && (r.width > 0.0 || r.height > 0.0)
                        {
                            if vertical_block {
                                let margins = styles.get(&child).map(|s| s.layout_margin()).unwrap_or_default();
                                let (rx, ry) = scroll::scroll_direction(style);
                                let dx = if rx { inner_avail_w - block_advance - r.width - margins.horizontal() } else { block_advance };
                                let inline_size = assigned.and_then(|(_, h)| h).or_else(|| style.height.map(|h| style.outer_size(h, edges_h)));
                                let dy = inner_y - line_y + if ry { inline_size.map_or(0., |h| (h - edges_h).max(0.) - r.height - margins.vertical()) } else { 0. };
                                shift_subtree(tree, child, dx, dy, boxes);
                                r.x += dx;
                                r.y += dy;
                                block_advance += r.width + margins.horizontal();
                            } else if align_from_right {
                                let margins = styles.get(&child).map(|s| s.layout_margin()).unwrap_or_default();
                                let dx = inner_avail_w - r.width - margins.horizontal();
                                if dx != 0. {
                                    shift_subtree(tree, child, dx, 0., boxes);
                                    r.x += dx;
                                }
                            }
                            let child_margin_bottom =
                                styles.get(&child).map_or(0.0, |s| s.layout_margin().bottom);
                            line_y = r.bottom() + child_margin_bottom + style.gap;
                            if !styles.get(&child).and_then(|s| s.properties.get("float"))
                                .is_some_and(|v| matches!(v.as_str(), "left" | "right" | "inline-start" | "inline-end")) {
                                static_block_y = line_y;
                            }
                            children_max_right = children_max_right.max(r.right());
                            let keeps_end_margin = child_margin_bottom != 0. && (
                                padding.bottom > 0. || style.border.bottom > 0.
                                || matches!(style.display, Display::Flex | Display::InlineBlock)
                                || style.properties.get("display").is_some_and(|v| v == "flow-root")
                                || !matches!(scroll::overflow_axes(style).1, "visible" | "clip")
                            );
                            let bottom = r.bottom() + if keeps_end_margin { child_margin_bottom } else { 0. };
                            children_max_bottom = children_max_bottom.max(bottom);
                        }
                    }
                }
            }

            let (raw_media_w, raw_media_h) = intrinsic_element_media_size(node);
            let intrinsic_media_w = if style.width_pct.is_some() && matches!(style.position, Position::Absolute | Position::Fixed) { 0.0 } else { raw_media_w };
            let intrinsic_media_h = if style.height_pct.is_some() && matches!(style.position, Position::Absolute | Position::Fixed) { 0.0 } else { raw_media_h };
            let content_h = (children_max_bottom - inner_y).max(intrinsic_media_h).max(
                if intrinsic_text_len > 0.0 {
                    style.font_size * 1.1
                } else {
                    0.0
                },
            );
            let total_h = assigned.and_then(|(_, h)| h)
                .or_else(|| style.height.map(|h| style.outer_size(h, edges_h)))
                .unwrap_or(content_h + padding.vertical() + style.border.vertical());
            let total_h = style.clamp_height(total_h, edges_h);

            let content_w = (children_max_right - inner_x)
                .max(intrinsic_media_w)
                .max(intrinsic_content_w);
            let mut total_w = explicit_w
                .unwrap_or_else(|| {
                    if intrinsic_media_w > 0.0 {
                        intrinsic_media_w + padding.horizontal() + style.border.horizontal()
                    } else {
                        match style.display {
                            Display::InlineBlock if !node.children.is_empty() => content_avail_w,
                            Display::Inline | Display::InlineBlock | Display::TableCell => {
                                content_w + padding.horizontal() + style.border.horizontal()
                            }
                            _ => content_avail_w,
                        }
                    }
                })
                .max(min_w);
            if let Some(mw) = max_w.filter(|_| resolved_width.is_none()) {
                total_w = total_w.min(mw);
            }

            let total_h = if captioned_table {
                total_w = content_avail_w;
                total_h.max(content_h + edges_h)
            } else {
                total_h
            };

            // Resolve percentage heights now that the parent height is known.
            // Widths were resolved against the content box during child layout.
            for &child in &node.children {
                if let Some(cs) = styles.get(&child) {
                    if cs.display != Display::None && !(captioned_table && caption(&child).is_some()) {
                        if let Some(cr) = boxes.get_mut(&child) {
                            if let Some(hp) = cs.height_pct {
                                cr.height = cs.outer_size(
                                    (total_h - edges_h).max(0.0) * (hp / 100.0),
                                    cs.layout_padding().vertical() + cs.border.vertical(),
                                );
                            }
                        }
                    }
                }
            }

            // If this is a flex column container with explicit height, distribute remaining height to flex-grow children
            if style.display == Display::Flex && style.flex_direction == FlexDirection::Column {
                let used_h = (children_max_bottom - inner_y).max(0.0);
                let avail_inner_h = (total_h - padding.vertical() - style.border.vertical()).max(0.0);
                if avail_inner_h > used_h {
                    let extra_h = avail_inner_h - used_h;
                    let mut grew = false;
                    for &child in &node.children {
                        let Some(cs) = styles.get(&child) else { continue; };
                        if cs.display == Display::None || matches!(cs.position, Position::Absolute | Position::Fixed) {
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
                                    if let Some(gcs) = styles.get(&gc) {
                                        if gcs.display != Display::None {
                                            if let Some(hp) = gcs.height_pct {
                                                if let Some(gcr) = boxes.get_mut(&gc) {
                                                    gcr.height = gcs.outer_size(
                                                        (new_child_h
                                                            - cs.layout_padding().vertical()
                                                            - cs.border.vertical())
                                                        .max(0.0)
                                                            * (hp / 100.0),
                                                        gcs.layout_padding().vertical()
                                                            + gcs.border.vertical(),
                                                    );
                                                    if let Some(wp) = gcs.width_pct {
                                                        gcr.width = gcs.outer_size(
                                                            (new_child_w
                                                                - cs.layout_padding().horizontal()
                                                                - cs.border.horizontal())
                                                            .max(0.0)
                                                                * (wp / 100.0),
                                                            gcs.layout_padding().horizontal()
                                                                + gcs.border.horizontal(),
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if !style.has_vertical_writing_mode() && style.properties.get("flex-direction").is_some_and(|d| d == "column-reverse") {
                    let mut end = inner_y + avail_inner_h;
                    for &child in &node.children {
                        let Some(cs) = styles.get(&child) else { continue };
                        if cs.display == Display::None || matches!(cs.position, Position::Absolute | Position::Fixed) { continue; }
                        let Some(r) = boxes.get(&child).copied() else { continue };
                        let margin = cs.layout_margin();
                        let y = end - margin.bottom - r.height;
                        end = y - margin.top - style.row_gap;
                        let relative_y = if cs.position == Position::Relative { cs.top.unwrap_or(0.) } else { 0. };
                        shift_subtree(tree, child, 0., y + relative_y - r.y, boxes);
                    }
                }
            }

            let bottom_captions = if captioned_table {
                layout_captions(
                    true,
                    box_y + top_captions + total_h,
                    boxes,
                    positioned_nodes,
                    pass,
                )
            } else {
                0.0
            };
            if top_captions != 0.0 || bottom_captions != 0.0 {
                pass.caption_heights.insert(node_id, (top_captions, bottom_captions));
            }
            let rect = Rect {
                x: box_x,
                y: box_y,
                width: total_w,
                height: total_h + top_captions + bottom_captions,
            };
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

pub(crate) fn direct_or_control_text_len(tree: &DocumentTree, node: &agent_browser_dom::DocumentNode) -> usize {
    if ["input", "textarea", "button", "select"].iter().any(|tag| node.tag_name.eq_ignore_ascii_case(tag)) {
        let node_id = node.id;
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

pub(crate) fn intrinsic_element_media_size(node: &agent_browser_dom::DocumentNode) -> (f32, f32) {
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
    if matches!(node.tag_name.as_str(), "canvas" | "iframe") {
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

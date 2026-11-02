mod flex_column;
mod flex_row;
mod flow;
mod grid;
mod positioned;
pub(crate) mod scroll;

use std::collections::{BTreeMap, HashMap};

use agent_browser_dom::{DocumentTree, NodeId, NodeKind};

use crate::flex_layout::{IntrinsicWidths, measure_intrinsic_widths, resolve_rows, wraps};
use crate::style::{ComputedStyle, ContentVisibility, Display, FlexDirection, Position, compute_layout_styles};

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
    has_percentage_spacing: bool,
    remember_nodes: Vec<NodeId>,
    visibility_scroll: (f32, f32),
    stylesheet: std::sync::Arc<crate::style::StylesheetIndex>,
    paint_order: Vec<NodeId>,
    hit_order: Option<Vec<NodeId>>,
    scroll_sizes: BTreeMap<NodeId, scroll::ScrollArea>,
    scroll_offsets: BTreeMap<NodeId, (f32, f32)>,
    // Each clipped descendant links directly to its nearest clipping ancestor.
    scroll_parents: BTreeMap<NodeId, NodeId>,
    scroll_clips: BTreeMap<NodeId, scroll::ScrollClip>,
    scroll_revision: u64,
    scroll_scale: f32,
    viewport_fixed: std::collections::BTreeSet<NodeId>,
    offset_origins: BTreeMap<NodeId, (Option<NodeId>, f32, f32)>,
    caption_heights: BTreeMap<NodeId, (f32, f32)>,
    columns: BTreeMap<NodeId, std::sync::Arc<grid::Columns>>,
    untranslated_boxes: BTreeMap<NodeId, Rect>,
}

// Natural sizes are valid only within this layout pass, at the same available
// width. A grid item's used width can differ from the width of its grid area.
#[derive(Clone, Copy)]
struct IntrinsicHeight {
    available: f32,
    width: f32,
    height: f32,
    content: f32,
}

struct LayoutPass {
    generated_heights: HashMap<NodeId, [f32; 2]>,
    text: BTreeMap<NodeId, crate::font_face::TextMetrics>,
    viewport: (f32, f32),
    intrinsic_heights: BTreeMap<NodeId, IntrinsicHeight>,
    measuring_item: Option<NodeId>,
    indefinite_height: Option<NodeId>,
    measured_lines: BTreeMap<NodeId, flex_row::MeasuredLines>,
    tracks: grid::TrackCache,
    percentage_height_ancestors: std::collections::BTreeSet<NodeId>,
    has_percentage_spacing: bool,
    columns: BTreeMap<NodeId, std::sync::Arc<grid::Columns>>,
    caption_heights: BTreeMap<NodeId, (f32, f32)>,
}

fn non_atomic_inline(
    node: &agent_browser_dom::DocumentNode,
    style: &ComputedStyle,
    styles: &BTreeMap<NodeId, ComputedStyle>,
) -> bool {
    style.is_non_replaced_inline(&node.tag_name)
        && !matches!(style.position, Position::Absolute | Position::Fixed)
        && !style
            .properties
            .get("float")
            .is_some_and(|v| matches!(v.as_str(), "left" | "right" | "inline-start" | "inline-end"))
        && !node
            .parent
            .and_then(|p| styles.get(&p))
            .is_some_and(|p| matches!(p.display, Display::Flex | Display::Grid))
}

fn can_skip_contents(
    node: &agent_browser_dom::DocumentNode,
    style: &ComputedStyle,
    styles: &BTreeMap<NodeId, ComputedStyle>,
) -> bool {
    style.has_principal_box()
        && !matches!(
            style.display,
            Display::Table | Display::TableRow | Display::TableCell
        )
        && !non_atomic_inline(node, style, styles)
}

#[inline]
pub(crate) fn contained_content_size(
    tree: &DocumentTree,
    node: &agent_browser_dom::DocumentNode,
    style: &ComputedStyle,
    styles: &BTreeMap<NodeId, ComputedStyle>,
) -> (Option<f32>, Option<f32>) {
    let skipped =
        style.properties.skips_auto || style.content_visibility == ContentVisibility::Hidden;
    if (!skipped && !style.properties.size_containment) || !can_skip_contents(node, style, styles) {
        return (None, None);
    }
    let mut both = skipped;
    let mut inline = false;
    for key in ["contain", "container-type"] {
        if let Some(v) = style.properties.get(key) {
            for token in v.split_ascii_whitespace() {
                both |= token.eq_ignore_ascii_case("size")
                    || key == "contain" && token.eq_ignore_ascii_case("strict");
                inline |= token.eq_ignore_ascii_case("inline-size");
            }
        }
    }
    let size = |axis: usize, key| {
        if skipped
            && style.properties.remember_axes & (1 << axis) != 0
            && let Some(sizes) = tree.remembered_sizes.get(&node.id)
            && let Some(px) = sizes[axis ^ usize::from(style.has_vertical_writing_mode())]
        {
            return px;
        }
        style
            .properties
            .get(key)
            .and_then(|v| {
                v.split_ascii_whitespace()
                    .last()?
                    .strip_suffix("px")?
                    .parse::<f32>()
                    .ok()
            })
            .unwrap_or(0.)
    };
    let vertical = inline && style.has_vertical_writing_mode();
    (
        (both || inline && !vertical).then(|| size(0, "contain-intrinsic-width")),
        (both || vertical).then(|| size(1, "contain-intrinsic-height")),
    )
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

    pub fn compute_with_fonts(
        tree: &DocumentTree,
        root: NodeId,
        viewport_width: f32,
        viewport_height: f32,
        screen: crate::ScreenMetrics,
        fonts: &BTreeMap<u32, crate::font_face::LoadedFont>,
    ) -> Self {
        let (styles, attribute_dependencies, stylesheet) =
            compute_layout_styles(tree, root, viewport_width, viewport_height, screen);
        Self::from_styles(
            tree,
            root,
            viewport_width,
            viewport_height,
            fonts,
            styles,
            attribute_dependencies,
            std::sync::Arc::new(stylesheet),
        )
    }

    /// The caller has verified that the only change since layout was this
    /// element's style attribute in the main document, at unchanged viewport and screen dimensions.
    pub fn after_inline_edit(
        mut self,
        tree: &DocumentTree,
        id: NodeId,
        fonts: &BTreeMap<u32, crate::font_face::LoadedFont>,
    ) -> Option<Self> {
        if self.attribute_dependencies.contains("style")
            || self.has_percentage_spacing
            || !self.styles.contains_key(&id)
        {
            return None;
        }
        let parent = tree.get(id).ok()?.parent?;
        let parent_style = self.styles.get(&parent)?.clone();
        crate::style::compute_node_style_recursive::<true>(
            tree,
            id,
            Some(&parent_style),
            &self.stylesheet,
            self.viewport_width,
            self.viewport_height,
            true,
            &mut self.styles,
        );
        Some(Self::from_styles(
            tree,
            tree.root(),
            self.viewport_width,
            self.viewport_height,
            fonts,
            self.styles,
            self.attribute_dependencies,
            self.stylesheet,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn from_styles(
        tree: &DocumentTree,
        root: NodeId,
        viewport_width: f32,
        viewport_height: f32,
        fonts: &BTreeMap<u32, crate::font_face::LoadedFont>,
        styles: BTreeMap<NodeId, ComputedStyle>,
        attribute_dependencies: std::collections::BTreeSet<String>,
        stylesheet: std::sync::Arc<crate::style::StylesheetIndex>,
    ) -> Self {
        let mut layout = Self::layout_contents(
            tree,
            root,
            viewport_width,
            viewport_height,
            fonts,
            styles,
            attribute_dependencies,
            stylesheet,
        );
        layout.update_auto_visibility(tree, root, fonts, (0., 0.));
        layout
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_contents(
        tree: &DocumentTree, root: NodeId, viewport_width: f32, viewport_height: f32,
        fonts: &BTreeMap<u32, crate::font_face::LoadedFont>, mut styles: BTreeMap<NodeId, ComputedStyle>,
        attribute_dependencies: std::collections::BTreeSet<String>, stylesheet: std::sync::Arc<crate::style::StylesheetIndex>,
    ) -> Self {
        let text = crate::font_face::text_metrics(tree,&styles,fonts);
        let mut generated_heights = HashMap::new();
        let intrinsic = measure_intrinsic_widths(tree, root, &styles, &text,
            stylesheet.has_generated_pseudos().then_some((&stylesheet, (viewport_width, viewport_height))), &mut generated_heights);
        let mut boxes = BTreeMap::new();
        let mut positioned_nodes = Vec::new();

        let mut remember_nodes = Vec::new();
        let mut percentage_nodes = Vec::new();
        let mut percentage_height_ancestors = std::collections::BTreeSet::new();
        for (&id, s) in &styles {
            if s.properties.remember_axes != 0 { remember_nodes.push(id); }
            if s.has_percentage_spacing() { percentage_nodes.push(id); }
            if s.height_pct.is_some() {
                let mut parent = tree.get(id).ok().and_then(|n| n.parent);
                while let Some(id) = parent {
                    if !percentage_height_ancestors.insert(id) { break; }
                    parent = tree.get(id).ok().and_then(|n| n.parent);
                }
            }
        }
        let mut pass = LayoutPass {
            generated_heights,
            text,
            viewport: (viewport_width, viewport_height), has_percentage_spacing: !percentage_nodes.is_empty(),
            columns: BTreeMap::new(), caption_heights: BTreeMap::new(), intrinsic_heights: BTreeMap::new(), measuring_item: None, indefinite_height: None, measured_lines: BTreeMap::new(), tracks: Default::default(), percentage_height_ancestors,
        };
        layout_node(
            tree,
            root,
            0.0,
            0.0,
            viewport_width,
            None,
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
        let untranslated_boxes = if styles.values().any(|s| s.properties.contains_key("transform")) {
            crate::translation::apply_translations(tree, root, &styles, &mut boxes, viewport_width, viewport_height)
        } else {
            BTreeMap::new()
        };
        let mut scroll_parents = BTreeMap::new();
        let mut scroll_clips = BTreeMap::new();
        let mut viewport_fixed = Default::default();
        let (paint_order, hit_order) = stacking_paint_order(tree, root, &styles, &mut scroll_parents, &mut scroll_clips, &mut viewport_fixed);

        Self {
            viewport_width,
            viewport_height,
            styles,
            boxes,
            paint_order,
            hit_order,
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
            stylesheet,
            has_percentage_spacing: pass.has_percentage_spacing,
            remember_nodes,
            visibility_scroll: (0., 0.),
        }
    }

    /// Scrolling can change the size of a skipped box, moving later siblings.
    /// Check the new geometry after reflow. A box whose own replacement size
    /// would toggle it back only changes state once per update.
    pub fn update_auto_visibility(
        &mut self,
        tree: &DocumentTree,
        root: NodeId,
        fonts: &BTreeMap<u32, crate::font_face::LoadedFont>,
        viewport_scroll: (f32, f32),
    ) -> bool {
        let mut changed = std::collections::BTreeSet::new();
        loop {
            let mut reflow = false;
            for &id in &self.remember_nodes {
                let style = &self.styles[&id];
                if style.content_visibility != ContentVisibility::Auto
                    || changed.contains(&id)
                    || !tree
                        .get(id)
                        .is_ok_and(|n| can_skip_contents(n, style, &self.styles))
                {
                    continue;
                }
                let skipped = self.auto_skipped(tree, id, viewport_scroll);
                if style.properties.skips_auto != skipped {
                    self.styles.get_mut(&id).unwrap().properties.skips_auto = skipped;
                    changed.insert(id);
                    reflow = true;
                }
            }
            if !reflow {
                self.visibility_scroll = viewport_scroll;
                return !changed.is_empty();
            }
            let offsets = std::mem::take(&mut self.scroll_offsets);
            // Published styles contain used percentage edges. A replacement box
            // changes the percentage basis, so resolve those edges afresh.
            let styles = if self.has_percentage_spacing {
                let mut styles = BTreeMap::new();
                crate::style::compute_node_style_recursive::<false>(
                    tree,
                    root,
                    None,
                    &self.stylesheet,
                    self.viewport_width,
                    self.viewport_height,
                    true,
                    &mut styles,
                );
                for &id in &self.remember_nodes {
                    if let Some(style) = styles.get_mut(&id) {
                        style.properties.skips_auto = self.styles[&id].properties.skips_auto;
                    }
                }
                styles
            } else {
                std::mem::take(&mut self.styles)
            };
            *self = Self::layout_contents(
                tree,
                root,
                self.viewport_width,
                self.viewport_height,
                fonts,
                styles,
                std::mem::take(&mut self.attribute_dependencies),
                self.stylesheet.clone(),
            );
            for (id, offset) in offsets {
                self.set_scroll_offset(tree, id, offset);
            }
        }
    }

    /// Clear an axis as soon as a generated box loses its auto keyword. A box
    /// temporarily suppressed by display:none keeps its previous size.
    pub fn forget_intrinsic_sizes(&self, tree: &mut DocumentTree) {
        tree.remembered_sizes.retain(|id, sizes| {
            if self.boxes.contains_key(id)
                && let Some(style) = self.styles.get(id)
                && style.has_principal_box()
            {
                let vertical = usize::from(style.has_vertical_writing_mode());
                for axis in 0..2 {
                    if style.properties.remember_axes & (1 << axis) == 0 {
                        sizes[axis ^ vertical] = None;
                    }
                }
            }
            sizes.iter().any(Option::is_some)
        });
    }

    pub fn remember_intrinsic_sizes(&self, tree: &mut DocumentTree) {
        for &id in &self.remember_nodes {
            let s = &self.styles[&id];
            if !self.boxes.contains_key(&id)
                || !tree
                    .get(id)
                    .is_ok_and(|n| can_skip_contents(n, s, &self.styles))
            {
                continue;
            }
            let mut ancestor = Some(id);
            while let Some(a) = ancestor {
                if self.styles.get(&a).is_some_and(|s| {
                    s.content_visibility == ContentVisibility::Hidden || s.properties.skips_auto
                }) && tree
                    .get(a)
                    .is_ok_and(|n| can_skip_contents(n, &self.styles[&a], &self.styles))
                {
                    break;
                }
                ancestor = tree.flat_parent(a);
            }
            if ancestor.is_some() {
                continue;
            }
            let r = self.grid_or_border_rect(id, self.untranslated_rect_of(id));
            let padding = s.layout_padding();
            let size = [
                (r.width - padding.horizontal() - s.border.horizontal()).max(0.),
                (r.height - padding.vertical() - s.border.vertical()).max(0.),
            ];
            let remembered = tree.remembered_sizes.entry(id).or_default();
            for (axis, px) in size.into_iter().enumerate() {
                if s.properties.remember_axes & (1 << axis) != 0 {
                    remembered[axis ^ usize::from(s.has_vertical_writing_mode())] = Some(px);
                }
            }
        }
    }

    fn auto_skipped(&self, tree: &DocumentTree, id: NodeId, scroll: (f32, f32)) -> bool {
        let Some(&rect) = self.boxes.get(&id) else {
            return false;
        };
        let (r, clip) = self.scroll_geometry(id, rect);
        let (x, y) = if self.is_viewport_fixed(id) {
            (0., 0.)
        } else {
            scroll
        };
        (r.right() < x.max(clip[0])
            || r.x > (x + self.viewport_width).min(clip[2])
            || r.bottom() < y.max(clip[1])
            || r.y > (y + self.viewport_height).min(clip[3]))
            && !tree.focused_element().is_some_and(|f| tree.contains(id, f))
            && !tree
                .target_element()
                .ok()
                .flatten()
                .is_some_and(|f| tree.contains(id, f))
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
            self.viewport_width, self.viewport_height, &mut true,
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
        self.stylesheet.pseudo_style(tree, id, self.style_of(id)?, pseudo, self.viewport_width, self.viewport_height, false)
    }

    pub fn style_of(&self, node_id: NodeId) -> Option<&ComputedStyle> {
        self.styles.get(&node_id)
    }

    pub fn resolved_grid_columns(&self, id: NodeId) -> Option<String> {
        self.columns.get(&id).map(|c| c.css_text())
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

    pub fn check_visibility(
        &self,
        tree: &DocumentTree,
        id: NodeId,
        opacity: bool,
        mut visibility: bool,
        auto: bool,
        scroll: (f32, f32),
    ) -> bool {
        if !self.boxes.contains_key(&id)
            || !self.styles.get(&id).is_some_and(|s| s.has_principal_box())
        {
            return false;
        }
        let mut current = id;
        loop {
            let Ok(node) = tree.get(current) else {
                return false;
            };
            if node.kind == NodeKind::Document {
                return true;
            }
            let Some(s) = self.styles.get(&current) else {
                return false;
            };
            if s.display == Display::None || opacity && s.opacity == 0. {
                return false;
            }
            // Visibility is inherited through slots, but descendants may restore it.
            if visibility && let Some(value) = s.properties.get("visibility") {
                match crate::style::Visibility::parse(value) {
                    Some(crate::style::Visibility::Hidden | crate::style::Visibility::Collapse) => {
                        return false;
                    }
                    Some(crate::style::Visibility::Visible) => visibility = false,
                    None if value.eq_ignore_ascii_case("initial") => visibility = false,
                    _ => {}
                }
            }
            if current != id
                && s.content_visibility != ContentVisibility::Visible
                && can_skip_contents(node, s, &self.styles)
            {
                if s.content_visibility == ContentVisibility::Hidden {
                    return false;
                }
                if auto && s.content_visibility == ContentVisibility::Auto
                    && (if scroll == self.visibility_scroll { s.properties.skips_auto } else { self.auto_skipped(tree, current, scroll) }) {
                    return false;
                }
            }
            let Some(parent) = tree.flat_parent(current) else {
                return false;
            };
            if let Ok(p) = tree.get(parent)
                && p.tag_name == "details"
                && p.is_html_element()
                && p.get_attribute("open").is_none()
                && p.children.iter().copied().find(|child| {
                    tree.get(*child)
                        .is_ok_and(|c| c.is_html_element() && c.tag_name == "summary")
                }) != Some(current)
            {
                return false;
            }
            current = parent;
        }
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
            let origin = (p.x + border.left, p.y + border.top);
            // If body is merely the fallback offsetParent, measure from the
            // initial containing block. A containing block uses its padding edge.
            if origin != (0., 0.) && tree.get(parent).is_ok_and(|n| n.is_html_element()
                && n.tag_name == "body" && !s.establishes_containing_block("body", false, false)) {
                (r.x, r.y)
            } else {
                (r.x - origin.0, r.y - origin.1)
            }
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

    /// CSSOM exposes the used width/height for HTML elements that generate a sized box.
    pub fn resolved_css_dimension(&self, tree: &DocumentTree, id: NodeId, width: bool) -> Option<f32> {
        let node = tree.get(id).ok()?;
        let s = self.styles.get(&id)?;
        if !node.is_html_element() || !s.has_principal_box() || !self.boxes.contains_key(&id) {
            return None;
        }
        if non_atomic_inline(node, s, &self.styles) {
            return None;
        }
        let r = self.grid_or_border_rect(id, self.untranslated_rect_of(id));
        let size = if width { r.width } else { r.height };
        if s.properties.get("box-sizing").is_some_and(|v| v == "border-box") { return Some(size); }
        let edges = if width { s.layout_padding().horizontal() + s.border.horizontal() }
            else { s.layout_padding().vertical() + s.border.vertical() };
        Some((size - edges).max(0.))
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
        self.hit_order.as_ref().unwrap_or(&self.paint_order).iter().rev().copied().filter(move |id| {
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
                && style.visibility == crate::style::Visibility::Visible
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
) -> (Vec<NodeId>, Option<Vec<NodeId>>) {
    // Each stacking context orders only its own members. Descendant contexts
    // sit at one position in their parent and paint immediately after their box.
    struct Entry {
        level: i64,
        order: usize,
        id: NodeId,
        children: Option<usize>,
        transparent: bool,
        visible: bool,
    }
    let mut contexts: Vec<Vec<Entry>> = vec![Vec::new()];
    let mut pending = vec![(root, 0usize, None, None, false, true)];
    let mut has_transparent = false;
    let mut tree_order = 0usize;
    while let Some((id, mut context, mut positioned_group, mut port, mut fixed, mut visible)) = pending.pop() {
        let Ok(node) = tree.get(id) else { continue };
        let index = tree_order;
        tree_order += 1;
        if node.kind == NodeKind::Element {
            let Some(style) = styles.get(&id) else {
                continue;
            };
            if style.display == Display::None { continue; }
            visible = style.visibility == crate::style::Visibility::Visible;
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
            let positioned_z = z.is_some() && (style.position != Position::Static || node
                .parent
                .and_then(|parent| styles.get(&parent))
                .is_some_and(|parent| matches!(parent.display, Display::Flex | Display::Grid)));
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
            if creates_context {
                let z = if positioned_z { i64::from(z.unwrap()) } else { 0 };
                let new = contexts.len();
                has_transparent |= style.opacity == 0.;
                contexts[context].push(Entry {
                    level: if z < 0 { z } else { z + 1 }, order: index, id, children: Some(new), transparent: style.opacity == 0., visible,
                });
                contexts.push(Vec::new());
                context = new;
                positioned_group = None;
            } else {
                // Positioned auto boxes group their in-flow descendants, while
                // descendant stacking contexts still belong to the real parent.
                if style.position != Position::Static { positioned_group = Some(index); }
                contexts[context].push(Entry {
                    level: i64::from(positioned_group.is_some()), order: positioned_group.unwrap_or(index),
                    id, children: None, transparent: false, visible,
                });
            }
            if (style.content_visibility == ContentVisibility::Hidden || style.properties.skips_auto) && can_skip_contents(node, style, styles) {
                if fixed { viewport_fixed.insert(id); }
                continue;
            }
        } else if node.kind.is_text() {
            if let Some(parent) = port { scroll_parents.insert(id, parent); }
            if fixed { viewport_fixed.insert(id); }
            contexts[context].push(Entry {
                level: i64::from(positioned_group.is_some()), order: positioned_group.unwrap_or(index),
                id, children: None, transparent: false, visible,
            });
            continue;
        }
        if fixed { viewport_fixed.insert(id); }
        for &child in node.children.iter().rev() {
            pending.push((child, context, positioned_group, port, fixed, visible));
        }
    }
    for members in &mut contexts {
        // Stable ordering within a positioned group is DOM traversal order.
        members.sort_by_key(|e| (e.level, e.order));
    }
    let mut result = Vec::with_capacity(tree_order);
    let mut hit = has_transparent.then(|| Vec::with_capacity(tree_order));
    let mut stack = vec![(contexts[0].iter(), true)];
    while let Some((members, paints)) = stack.last_mut() {
        if let Some(entry) = members.next() {
            let paints = *paints && !entry.transparent;
            if entry.visible {
                if paints { result.push(entry.id); }
                if let Some(hit) = &mut hit { hit.push(entry.id); }
            }
            if let Some(child) = entry.children { stack.push((contexts[child].iter(), paints)); }
        } else {
            stack.pop();
        }
    }
    (result, hit)
}

fn item_alignment<'a>(child: Option<&'a ComputedStyle>, parent: &'a ComputedStyle) -> &'a str {
    child
        .and_then(|s| s.properties.get("align-self"))
        .filter(|value| value.as_str() != "auto")
        .or_else(|| parent.properties.get("align-items"))
        .map_or("normal", String::as_str)
}

pub(crate) fn stretches_row_height(child: &ComputedStyle, parent: &ComputedStyle) -> bool {
    match child.properties.get("height").map(String::as_str) {
        Some("stretch") => true,
        Some("auto") | None => !child.auto_margins[0] && !child.auto_margins[2]
            && matches!(item_alignment(Some(child), parent), "normal" | "stretch"),
        _ => false,
    }
}

fn flex_cross_offset(
    child: Option<&ComputedStyle>,
    parent: &ComputedStyle,
    free: f32,
    horizontal: bool,
    reverse: bool,
) -> f32 {
    if free == 0. {
        return 0.;
    }
    if let Some(s) = child {
        let (start, end) = if horizontal { (3, 1) } else { (0, 2) };
        match (s.auto_margins[start], s.auto_margins[end]) {
            (true, true) => return free.max(0.) / 2.,
            (true, false) => return free.max(0.),
            (false, true) => return 0.,
            _ => {}
        }
    }
    let align = item_alignment(child, parent);
    let wrap_reverse = || {
        parent
            .properties
            .get("flex-wrap")
            .is_some_and(|v| v == "wrap-reverse")
    };
    let align = if free < 0. && align.starts_with("safe ") {
        "start"
    } else {
        align
            .trim_start_matches("safe ")
            .trim_start_matches("unsafe ")
    };
    let high = match align {
        "center" => return free / 2.,
        "end" | "start" => reverse ^ wrap_reverse() ^ (align == "end"),
        "flex-end" => !reverse,
        _ => reverse,
    };
    if high { free } else { 0. }
}

// Cross-axis offset of the first line, distance between lines and additional line size.
fn flex_line_spacing(style: &ComputedStyle, count: usize, free: f32, gap: f32) -> (f32, f32, f32) {
    if count == 0 {
        return (0., gap, 0.);
    }
    if free == 0. || !wraps(style) {
        return (0., gap, free);
    }
    let n = count as f32;
    let raw = style
        .properties
        .get("align-content")
        .map_or("stretch", String::as_str);
    let align = raw
        .trim_start_matches("safe ")
        .trim_start_matches("unsafe ");
    let align = if free < 0.
        && (raw.starts_with("safe ")
            || matches!(align, "space-around" | "space-evenly" | "space-between"))
    {
        "start"
    } else {
        align
    };
    match align {
        "center" => (free / 2., gap, 0.),
        value @ ("start" | "end") => {
            let reversed = style
                .properties
                .get("flex-wrap")
                .is_some_and(|v| v == "wrap-reverse");
            (
                if reversed != (value == "end") {
                    free
                } else {
                    0.
                },
                gap,
                0.,
            )
        }
        "flex-end" => (free, gap, 0.),
        "space-between" if count > 1 => (0., gap + free.max(0.) / (n - 1.), 0.),
        "space-around" => {
            let space = free.max(0.) / n;
            (space / 2., gap + space, 0.)
        }
        "space-evenly" => {
            let space = free.max(0.) / (n + 1.);
            (space, gap + space, 0.)
        }
        "normal" | "stretch" => (0., gap, free.max(0.) / n),
        _ => (0., gap, 0.),
    }
}

fn resolve_child_spacing(styles: &BTreeMap<NodeId, ComputedStyle>, id: NodeId, basis: f32, viewport: (f32, f32)) {
    if let Some(s) = styles.get(&id)
        && s.has_percentage_spacing() && s.has_principal_box()
        && !matches!(s.position, Position::Absolute | Position::Fixed) {
        s.resolve_percentage_spacing(basis, viewport);
    }
}

// Block-axis margins that could collapse through a containing block edge
// are ignored for stretch sizing, regardless of intervening siblings.
fn stretch_margins(
    tree: &DocumentTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    node: &agent_browser_dom::DocumentNode,
    style: &ComputedStyle,
    vertical: bool,
) -> f32 {
    let margin = style.layout_margin();
    let (mut start, mut end) = if vertical {
        (margin.top, margin.bottom)
    } else {
        (margin.left, margin.right)
    };
    if let Some(parent) = node.parent.and_then(|p| tree.get(p).ok())
        && let Some(cb) = styles.get(&parent.id)
        && cb.has_vertical_writing_mode() != vertical
        && !flow::flow_root(cb)
        && !matches!(cb.position, Position::Absolute | Position::Fixed)
        && cb.properties.get("float").is_none_or(|f| f == "none")
        && !matches!(style.position, Position::Absolute | Position::Fixed)
        && style.properties.get("float").is_none_or(|f| f == "none")
        && parent.parent.and_then(|p| styles.get(&p)).is_some_and(|s|
            !matches!(s.display, Display::Flex | Display::Grid)
            && s.has_vertical_writing_mode() == cb.has_vertical_writing_mode())
    {
        let pad = cb.layout_padding();
        if if vertical { pad.top + cb.border.top == 0. } else { pad.left + cb.border.left == 0. } {
            start = 0.;
        }
        if if vertical { pad.bottom + cb.border.bottom == 0. } else { pad.right + cb.border.right == 0. } {
            end = 0.;
        }
    }
    start + end
}

#[allow(clippy::too_many_arguments)]
fn layout_node(
    tree: &DocumentTree,
    node_id: NodeId,
    origin_x: f32,
    origin_y: f32,
    available_width: f32,
    available_height: Option<f32>,
    assigned: Option<(f32, Option<f32>)>,
    intrinsic: &HashMap<NodeId, IntrinsicWidths>,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    boxes: &mut BTreeMap<NodeId, Rect>,
    positioned_nodes: &mut Vec<NodeId>,
    pass: &mut LayoutPass,
) -> (Rect, f32) {
    let Ok(node) = tree.get(node_id) else {
        return (Rect::default(), 0.);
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
                let (r, _) = layout_node(
                    tree,
                    child,
                    origin_x,
                    cursor_y,
                    available_width,
                    None,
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
            (rect, rect.height)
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
                return (r, 0.);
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
            (rect, rect.height)
        }
        NodeKind::Element => {
            let style = &styles[&node_id];
            if style.display == Display::None {
                let r = Rect::default();
                boxes.insert(node_id, r);
                return (r, 0.);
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
                return (anchor, 0.);
            }

            let padding = style.layout_padding();
            let margin = style.layout_margin();
            let sizes = intrinsic[&node_id];
            let (contained_w, contained_h) = contained_content_size(tree, node, style, styles);
            let intrinsic_content_w = sizes.control_width.max(style.min_width);

            let edges_w = padding.horizontal() + style.border.horizontal();
            let edges_h = padding.vertical() + style.border.vertical();
            let mut min_w = style.outer_size(style.min_width, edges_w);
            let mut max_w = style.max_width.map(|w| style.outer_size(w, edges_w));
            let mut min_h = style.outer_size(style.min_height, edges_h);
            let mut max_h = style.max_height.map(|h| style.outer_size(h, edges_h));
            let mut stretch_w = None;
            let mut stretch_h = None;
            if style.properties.has_stretch_size
                && !non_atomic_inline(node, style, styles) {
                let has = |k| style.properties.get(k).is_some_and(|v| v.eq_ignore_ascii_case("stretch"));
                let w = || (available_width - stretch_margins(tree, styles, node, style, false)).max(edges_w);
                let h = || available_height.map(|h| (h - stretch_margins(tree, styles, node, style, true)).max(edges_h));
                if has("width") { stretch_w = Some(w()); }
                if has("height") { stretch_h = h(); }
                if has("min-width") { min_w = w(); }
                if has("max-width") { max_w = Some(w()); }
                if has("min-height") { min_h = h().unwrap_or(edges_h); }
                if has("max-height") { max_h = h(); }
            }
            let max_w = max_w.map(|w| w.max(min_w));
            let clamp_height = |h: f32| max_h.map_or(h, |v| h.min(v)).max(min_h);
            let definite = assigned.and_then(|(_, h)| h).or_else(|| style.height
                .or_else(|| style.height_pct.zip(available_height).map(|(p,h)| p * h / 100.))
                .map(|h| style.outer_size(h, edges_h))).or(stretch_h);
            let child_basis = definite.or_else(|| contained_h.map(|h| h + edges_h)).filter(|_| pass.indefinite_height != Some(node_id));
            let ratio = sizes.ratio;
            let explicit_w = resolved_width
                .or_else(|| {
                    style
                        .width
                        .or_else(|| style.width_pct.map(|pct| available_width * (pct / 100.0)))
                        .map(|w| style.outer_size(w, edges_w))
                }).or(stretch_w)
                .or_else(|| contained_w.filter(|_| style.display == Display::InlineBlock || matches!(node.tag_name.as_str(),"img"|"canvas"|"iframe"|"video"))
                    .map(|w| w + edges_w))
                .or_else(|| ratio.zip(child_basis).map(|(r, h)| {
                    let w = r.width(clamp_height(h), edges_w, edges_h);
                    if sizes.min > w && style.properties.get("min-width").is_none_or(|v| v == "auto")
                        && matches!(scroll::specified_overflow_axes(style).0, "visible" | "clip") {
                        w.max(sizes.min)
                    } else { w }
                }))
                .or_else(|| match style.properties.intrinsic_width {
                    crate::style::IntrinsicWidth::Min => Some(sizes.min),
                    crate::style::IntrinsicWidth::Max => Some(sizes.max),
                    crate::style::IntrinsicWidth::Fit => Some(sizes.shrink_to_fit((available_width - margin.horizontal()).max(0.))),
                    _ => None,
                })
                .or_else(|| {
                    // With two auto sizes, transfer block-axis constraints through
                    // the ratio before applying constraints on the inline axis.
                    let r = ratio.filter(|_| node.tag_name == "canvas")?;
                    let w = sizes.media.0 + edges_w;
                    let min = r.width(style.outer_size(style.min_height, edges_h), edges_w, edges_h);
                    let max = style.max_height.map_or(f32::INFINITY, |h| r.width(style.outer_size(h, edges_h), edges_w, edges_h));
                    Some(w.min(max).max(min))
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

            // A definite width transfers through the preferred ratio before
            // laying out percentage-height descendants.
            let child_basis = child_basis.or_else(|| {
                let r = ratio?;
                (explicit_w.is_some() && pass.indefinite_height != Some(node_id))
                    .then(|| r.height(content_avail_w, edges_w, edges_h))
            });
            let content_height = child_basis.map(|h| (clamp_height(h) - edges_h).max(0.));
            let inner_avail_w = (content_avail_w - edges_w).max(0.);
            if pass.has_percentage_spacing && (style.display != Display::Grid || style.has_vertical_writing_mode()) {
                let viewport = pass.viewport;
                let basis = if style.has_vertical_writing_mode() {
                    content_height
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
                        let (r, _) = layout_node(
                            tree,
                            child,
                            box_x,
                            y + height,
                            content_avail_w,
                            None,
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

            let [before, after] = if pass.generated_heights.is_empty() { [0.; 2] } else { pass.generated_heights.get(&node_id).copied().unwrap_or_default() };
            let vertical_main = style.display == Display::Flex && (style.flex_direction == FlexDirection::Column) != style.has_vertical_writing_mode();
            if vertical_main {
                let (right, height) = flex_column::layout(tree, node_id, style, inner_x, inner_y + before, inner_avail_w, child_basis, intrinsic, styles, boxes, positioned_nodes, pass);
                children_max_right = right;
                children_max_bottom = inner_y + before + height + after;
            } else if style.display == Display::Flex {
                let (right, height) = flex_row::layout(tree, node_id, style, inner_x, inner_y, inner_avail_w, child_basis, intrinsic, styles, boxes, positioned_nodes, pass);
                children_max_right = right;
                children_max_bottom = inner_y + height.max(before).max(after);
            } else if style.display == Display::TableRow {
                let mut cur_x = inner_x;
                for &child in &node.children {
                    let child_pos = styles.get(&child).map_or(Position::Static, |s| s.position);
                    let is_out_of_flow = matches!(child_pos, Position::Absolute | Position::Fixed);
                    let (child_rect, _) = layout_node(
                        tree,
                        child,
                        if is_out_of_flow { inner_x } else { cur_x },
                        inner_y,
                        inner_avail_w,
                        None,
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
                let measuring = pass.measuring_item == Some(node_id);
                let columns = style.properties.get("grid-template-columns").filter(|_| !vertical)
                    .and_then(|raw| pass.tracks.resolve(raw, inner_avail_w, style.column_gap, style.font_size, pass.viewport));
                let cols = columns.as_ref().map_or(style.grid_columns.max(1), |c| c.tracks.len());
                let equal_width = ((inner_avail_w - style.column_gap * (cols - 1) as f32) / cols as f32)
                    .max(32.).max(sizes.grid_column_min);
                let justify_items = style.properties.get("justify-items").map_or("normal", String::as_str);
                let mut col_idx = 0usize;
                let mut row_y = inner_y;
                let mut row_h = 0.0f32;
                let mut stretch = Vec::new();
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
                    let cell_x = if is_oof { inner_x - padding.left } else if !vertical && is_rtl { inner_x + inner_avail_w - offset - area_width } else { inner_x + offset };
                    if pass.has_percentage_spacing && !vertical && !is_oof && cs.has_percentage_spacing() && cs.has_principal_box() {
                        cs.resolve_percentage_spacing(area_width, pass.viewport);
                    }
                    let margins = cs.layout_margin();
                    let align = cs.properties.get("justify-self")
                        .filter(|v| *v != "auto").map_or(justify_items, String::as_str);
                    let safe = align.starts_with("safe ");
                    let align = align.trim_start_matches("unsafe ").trim_start_matches("safe ");
                    let auto_width = !is_oof && !vertical && cs.width.is_none() && cs.width_pct.is_none();
                    let room = (cell_avail_w - margins.horizontal()).max(0.);
                    let assigned = if auto_width && !matches!(align, "normal" | "stretch" | "legacy") {
                        Some((intrinsic[&child].shrink_to_fit(room), None))
                    } else if auto_width && matches!(cs.display, Display::Inline | Display::InlineBlock)
                        && !cs.auto_margins[1] && !cs.auto_margins[3]
                        && (align == "stretch" || !matches!(tree.get(child).unwrap().tag_name.as_str(),
                            "img" | "canvas" | "video" | "audio" | "iframe" | "input" | "object" | "embed" | "svg"))
                    {
                        // An in-flow inline grid item is blockified. Its automatic
                        // width fills the track under normal/stretch alignment.
                        let edges = cs.layout_padding().horizontal() + cs.border.horizontal();
                        let w = room.min(cs.max_width.map_or(f32::INFINITY, |v| cs.outer_size(v, edges)))
                            .max(cs.outer_size(cs.min_width, edges));
                        Some((w, None))
                    } else { None };
                    let stretchable = !is_oof && !vertical && cs.height.is_none() && cs.height_pct.is_none()
                        && !cs.auto_margins[0] && !cs.auto_margins[2]
                        && cs.properties.get("height").is_none_or(|v| v == "auto")
                        && match item_alignment(Some(cs), style) {
                            "stretch" => true,
                            "normal" => !matches!(tree.get(child).unwrap().tag_name.as_str(),
                                "img" | "canvas" | "video" | "iframe" | "svg" | "object" | "embed"),
                            _ => false,
                        };
                    let nested = stretchable && (cs.display == Display::Grid && !cs.has_vertical_writing_mode()
                        || cs.display == Display::Flex && (cs.flex_direction == FlexDirection::Row) != cs.has_vertical_writing_mode());
                    let cached = pass.intrinsic_heights.get(&child).filter(|m| m.available == cell_avail_w).copied();
                    let (mut child_rect, content) = if let Some(m) = cached {
                        let relative = cs.position == Position::Relative;
                        let dx = margins.left + if relative { cs.left.unwrap_or(0.) } else { 0. };
                        let dy = margins.top + if relative { cs.top.unwrap_or(0.) } else { 0. };
                        (Rect {x: cell_x + dx, y: row_y + dy, width: m.width, height: m.height}, m.content)
                    } else if measuring && !is_oof && cs.display != Display::Table && let Some(h) = cs.height {
                        // The width is already assigned to the measured grid.
                        // Only this item's outer height can affect its row.
                        let edges = cs.layout_padding().vertical() + cs.border.vertical();
                        (Rect { height: cs.clamp_height(cs.outer_size(h, edges), edges), ..Rect::default() }, 0.)
                    } else {
                        let previous = pass.measuring_item;
                        if nested { pass.measuring_item = Some(child); }
                        let measured = layout_node(
                            tree, child, cell_x, if is_oof { inner_y - padding.top } else { row_y }, cell_avail_w,
                            None,
                            assigned, intrinsic, styles, boxes, positioned_nodes, pass,
                        );
                        pass.measuring_item = previous;
                        measured
                    };
                    if !is_oof {
                        let mut origin_x = cell_x;
                        if !measuring && !vertical && (is_rtl || align != "normal" || cs.auto_margins[3]) {
                            let dx = grid::justify_offset(cs, area_width - margins.horizontal() - child_rect.width, align, safe, is_rtl);
                            if dx != 0. {
                                if cached.is_none() { shift_subtree(tree, child, dx, 0., boxes); }
                                origin_x += dx;
                                child_rect.x += dx;
                            }
                        }
                        if stretchable {
                            let natural = IntrinsicHeight {available: cell_avail_w, width: child_rect.width, height: child_rect.height, content};
                            if (measuring || nested) && cached.is_none() {
                                pass.intrinsic_heights.insert(child, natural);
                            }
                            if !measuring {
                                stretch.push(grid::StretchItem {
                                    id: child, origin: (origin_x, row_y), cached: cached.is_some() || nested, natural,
                                });
                            }
                        }
                        let outer_height = child_rect.height + margins.vertical();
                        row_h = row_h.max(outer_height);
                        children_max_right = children_max_right.max(child_rect.right());
                        children_max_bottom = children_max_bottom.max(row_y + outer_height);
                        col_idx = next_col;
                        if col_idx >= cols {
                            col_idx = 0;
                            grid::stretch_row(&mut stretch, row_h, tree, intrinsic, styles, boxes, positioned_nodes, pass);
                            row_y += row_h + style.row_gap;
                            row_h = 0.0;
                        }
                    }
                }
                grid::stretch_row(&mut stretch, row_h, tree, intrinsic, styles, boxes, positioned_nodes, pass);
                if let Some(columns) = columns { pass.columns.insert(node_id, columns); }
                else { pass.columns.remove(&node_id); }
            } else {
                // In normal flow a block ::before precedes the first child and
                // ::after follows the last. Both contribute to the host's auto height.
                children_max_bottom += before;
                if !node.children.is_empty() {
                    (children_max_right, children_max_bottom) = flow::layout(tree, node, style,
                        inner_x, children_max_bottom, inner_avail_w, content_height, captioned_table,
                        is_rtl, intrinsic, styles, boxes, positioned_nodes, pass);
                }
                children_max_bottom += after;
            }

            let (raw_media_w, raw_media_h) = sizes.media;
            let intrinsic_media_w = if style.width_pct.is_some() && matches!(style.position, Position::Absolute | Position::Fixed) { 0.0 } else { raw_media_w };
            let intrinsic_media_h = if let Some(r) = ratio && definite.is_none() {
                r.height(content_avail_w, edges_w, edges_h) - edges_h
            } else if style.height_pct.is_some() && matches!(style.position, Position::Absolute | Position::Fixed) { 0.0 } else { raw_media_h };
            let content_h = (children_max_bottom - inner_y).max(intrinsic_media_h).max(
                if sizes.control_width > 0.0 {
                    style.font_size * 1.1
                } else {
                    0.0
                },
            );
            let auto_h = if ratio.is_some() && definite.is_none()
                && (style.properties.get("min-height").is_some_and(|v| v != "auto")
                    || !matches!(scroll::specified_overflow_axes(style).1, "visible" | "clip")) {
                intrinsic_media_h
            } else { content_h };
            let total_h = definite.unwrap_or(contained_h.unwrap_or(auto_h) + edges_h);
            let total_h = clamp_height(total_h);

            let content_w = (children_max_right - inner_x)
                .max(intrinsic_media_w)
                .max(intrinsic_content_w);
            let mut total_w = explicit_w
                .unwrap_or_else(|| {
                    if intrinsic_media_w > 0.0 || node.tag_name == "canvas" {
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
            if matches!(style.display, Display::Grid | Display::Table | Display::TableRow) && child_basis.is_some() && pass.percentage_height_ancestors.contains(&node_id) {
                for &child in &node.children {
                    if let Some(cs) = styles.get(&child)
                        && let Some(hp) = cs.height_pct
                        && cs.display != Display::None
                        && !(captioned_table && caption(&child).is_some())
                        && let Some(cr) = boxes.get_mut(&child)
                    {
                        cr.height = cs.outer_size(
                            (total_h - edges_h).max(0.) * (hp / 100.),
                            cs.layout_padding().vertical() + cs.border.vertical(),
                        );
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
            (rect, content_h)
        }
        _ => {
            let r = Rect::default();
            boxes.insert(node_id, r);
            (r, r.height)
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
    if node.tag_name == "canvas" {
        let (w,h) = agent_browser_dom::resolve_canvas_intrinsic_size(node.get_attribute("width"), node.get_attribute("height"));
        return (w as f32, h as f32);
    }
    if node.tag_name == "iframe" {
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

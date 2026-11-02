use super::*;

// Siblings share both the accumulated scroll offset and the intersection of
// their ancestor clips. A scroll or viewport transform invalidates both.
#[derive(Clone, Debug, Default)]
pub(super) struct ScrollClip {
    revision: std::cell::Cell<u64>,
    offset: std::cell::Cell<(f32, f32)>,
    bounds: std::cell::Cell<[f32; 4]>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ScrollArea {
    size: (f32, f32),
    // Signed maximum offsets, including reverse flow and non-scrolling axes.
    limit: (f32, f32),
}

// CSS Overflow: a descendant's border box can protrude beyond a negative
// end margin. Only the container's own items extend its end padding.
impl LayoutTree {
    pub fn scroll_size(&mut self, tree: &DocumentTree, id: NodeId) -> (f32, f32) {
        self.scroll_area(tree, id).size
    }

    fn scroll_area(&mut self, tree: &DocumentTree, id: NodeId) -> ScrollArea {
        if let Some(&size) = self.scroll_sizes.get(&id) {
            return size;
        }
        let (Some(style), Ok(node), Some(rect)) =
            (self.styles.get(&id), tree.get(id), self.boxes.get(&id))
        else {
            return ScrollArea::default();
        };
        if !style.has_principal_box() {
            return ScrollArea::default();
        }
        let client = self.client_box(tree, id);
        let padding = style.layout_padding();
        let left = rect.x + style.border.left;
        let top = rect.y + style.border.top;
        let (mut width, mut height) = (client.width, client.height);
        let (reverse_x, reverse_y) = scroll_direction(style);
        let (ox, oy) = overflow_axes(style);
        let scrollable_x = matches!(ox, "scroll" | "hidden" | "auto" | "overlay");
        let scrollable_y = matches!(oy, "scroll" | "hidden" | "auto" | "overlay");
        let layout_rect = self.untranslated_rect_of(id);
        let mut stack: Vec<_> = node
            .children
            .iter()
            .map(|&child| (child, true, true, true))
            .collect();
        while let Some((child, direct, x, y)) = stack.pop() {
            let Ok(n) = tree.get(child) else { continue };
            let Some(r) = self.boxes.get(&child) else {
                continue;
            };
            let has_area = r.width > 0. && r.height > 0.;
            let cs = self.styles.get(&child);
            if cs.is_some_and(|s| s.display == Display::None) {
                continue;
            }
            let positioned = cs
                .map(|s| s.position)
                .filter(|p| matches!(p, Position::Absolute | Position::Fixed));
            if let Some(pos) = positioned
                && !containing_block(tree, &self.styles, child, pos == Position::Fixed)
                    .is_some_and(|cb| tree.contains(id, cb))
            {
                continue;
            }
            // The painted border contributes independently of the in-flow margin
            // box. Relative positioning and transforms don't move that margin box.
            let reachable = (if reverse_x {
                r.x <= left + client.width
            } else {
                r.right() >= left
            }) && (if reverse_y {
                r.y <= top + client.height
            } else {
                r.bottom() >= top
            });
            if x && has_area && reachable {
                width = width.max(if reverse_x {
                    left + client.width - r.x
                } else {
                    r.right() - left
                });
            }
            if y && has_area && reachable {
                height = height.max(if reverse_y {
                    top + client.height - r.y
                } else {
                    r.bottom() - top
                });
            }
            if direct && positioned.is_none() && (!n.kind.is_text() || has_area) {
                let mut flow = self.untranslated_rect_of(child);
                flow.x -= layout_rect.x + style.border.left;
                flow.y -= layout_rect.y + style.border.top;
                let margin = cs.map(|s| s.layout_margin()).unwrap_or_default();
                if let Some(s) = cs.filter(|s| s.position == Position::Relative) {
                    flow.x -= s.left.unwrap_or(0.);
                    flow.y -= s.top.unwrap_or(0.);
                }
                if x {
                    let (edge, end_margin, end_padding) = if reverse_x {
                        (client.width - flow.x, margin.left, padding.left)
                    } else {
                        (flow.right(), margin.right, padding.right)
                    };
                    let end = if scrollable_x {
                        end_margin
                    } else {
                        end_margin.min(0.)
                    };
                    width = width.max(edge + end + end_padding);
                }
                if y {
                    let (edge, end_margin, end_padding) = if reverse_y {
                        (client.height - flow.y, margin.top, padding.top)
                    } else {
                        (flow.bottom(), margin.bottom, padding.bottom)
                    };
                    let end = if scrollable_y {
                        end_margin
                    } else {
                        end_margin.min(0.)
                    };
                    height = height.max(edge + end + end_padding);
                }
            }
            let (ox, oy) = cs.map(overflow_axes).unwrap_or(("visible", "visible"));
            let (x, y) = (x && ox == "visible", y && oy == "visible");
            if x || y {
                stack.extend(n.children.iter().map(|&c| (c, false, x, y)));
            }
        }
        let limit = |extent: f32, client: f32, enabled, reverse| {
            let limit = if enabled { (extent - client).max(0.) } else { 0. };
            if reverse { -limit } else { limit }
        };
        let area = ScrollArea {
            size: (width, height),
            limit: (limit(width, client.width, scrollable_x, reverse_x), limit(height, client.height, scrollable_y, reverse_y)),
        };
        self.scroll_sizes.insert(id, area);
        area
    }

    pub fn scroll_offset(&self, id: NodeId) -> (f32, f32) {
        self.scroll_offsets.get(&id).copied().unwrap_or_default()
    }

    pub fn set_scroll_offset(
        &mut self,
        tree: &DocumentTree,
        id: NodeId,
        (x, y): (f32, f32),
    ) -> (f32, f32) {
        let limits = if (x, y) == (0., 0.) {
            (0., 0.)
        } else if let Some(area) = self.scroll_sizes.get(&id) {
            area.limit
        } else if self.styles.get(&id).is_some_and(|s| {
            let (ox, oy) = overflow_axes(s);
            x != 0. && !matches!(ox, "visible" | "clip")
                || y != 0. && !matches!(oy, "visible" | "clip")
        }) {
            self.scroll_area(tree, id).limit
        } else {
            (0., 0.)
        };
        let value = (
            x.clamp(limits.0.min(0.), limits.0.max(0.)),
            y.clamp(limits.1.min(0.), limits.1.max(0.)),
        );
        if self.scroll_offset(id) == value {
            return value;
        }
        self.scroll_revision += 1;
        if value == (0., 0.) {
            self.scroll_offsets.remove(&id);
        } else {
            self.scroll_offsets.insert(id, value);
        }
        value
    }

    pub(crate) fn scroll_geometry(&self, mut id: NodeId, mut rect: Rect) -> (Rect, [f32; 4]) {
        let mut clip = [
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
            f32::INFINITY,
            f32::INFINITY,
        ];
        let Some(cache) = self
            .scroll_parents
            .get(&id)
            .and_then(|port| self.scroll_clips.get(port))
        else {
            return (rect, clip);
        };
        if cache.revision.get() == self.scroll_revision {
            let (x, y) = cache.offset.get();
            rect.x -= x;
            rect.y -= y;
            return (rect, cache.bounds.get());
        }
        let mut offset = (0., 0.);
        while let Some(&port) = self.scroll_parents.get(&id) {
            let style = &self.styles[&port];
            let Some(r) = self.boxes.get(&port) else {
                break;
            };
            let f = self.scroll_scale;
            let (x, y) = self.scroll_offset(port);
            offset.0 += x * f;
            offset.1 += y * f;
            clip[0] -= x * f;
            clip[2] -= x * f;
            clip[1] -= y * f;
            clip[3] -= y * f;
            let (ox, oy) = overflow_axes(style);
            if ox != "visible" {
                clip[0] = clip[0].max(r.x + style.border.left * f);
                clip[2] = clip[2].min(r.right() - style.border.right * f);
            }
            if oy != "visible" {
                clip[1] = clip[1].max(r.y + style.border.top * f);
                clip[3] = clip[3].min(r.bottom() - style.border.bottom * f);
            }
            id = port;
        }
        cache.revision.set(self.scroll_revision);
        cache.offset.set(offset);
        cache.bounds.set(clip);
        rect.x -= offset.0;
        rect.y -= offset.1;
        (rect, clip)
    }


}

pub(super) fn writing_direction(s: &ComputedStyle) -> (bool, bool) {
    let mode = s
        .properties
        .get("writing-mode")
        .map_or("horizontal-tb", String::as_str);
    let rtl = s.properties.get("direction").is_some_and(|d| d == "rtl");
    let vertical = s.has_vertical_writing_mode();
    let x = if vertical { mode.ends_with("-rl") } else { rtl };
    let y = vertical && (rtl != (mode == "sideways-lr"));
    (x, y)
}

pub(super) fn scroll_direction(s: &ComputedStyle) -> (bool, bool) {
    let (mut x, mut y) = writing_direction(s);
    if s.display == Display::Flex {
        let main_y = (s.flex_direction == FlexDirection::Row) == s.has_vertical_writing_mode();
        let rev = s
            .properties
            .get("flex-direction")
            .is_some_and(|v| v.ends_with("-reverse"));
        let wrap = s
            .properties
            .get("flex-wrap")
            .is_some_and(|v| v == "wrap-reverse");
        x ^= if main_y { wrap } else { rev };
        y ^= if main_y { rev } else { wrap };
    }
    (x, y)
}

pub(super) fn specified_overflow_axes(s: &ComputedStyle) -> (&str, &str) {
    if !s.properties.has_overflow { return ("visible", "visible"); }
    let mut shorthand = s
        .properties
        .get("overflow")
        .map_or("visible", String::as_str)
        .split_ascii_whitespace();
    let first = shorthand.next().unwrap_or("visible");
    let x = s.properties.get("overflow-x").map_or(first, String::as_str);
    let y = s
        .properties
        .get("overflow-y")
        .map_or(shorthand.next().unwrap_or(first), String::as_str);
    (x,y)
}

pub(crate) fn overflow_axes(s: &ComputedStyle) -> (&str, &str) {
    let (x,y) = specified_overflow_axes(s);
    let compute = |a, b| {
        if !matches!(b, "visible" | "clip") {
            match a {
                "visible" => "auto",
                "clip" => "hidden",
                _ => a,
            }
        } else {
            a
        }
    };
    (compute(x, y), compute(y, x))
}

pub(super) fn clips_children(tree: &DocumentTree, id: NodeId, style: &ComputedStyle) -> bool {
    let (x, y) = overflow_axes(style);
    if x == "visible" && y == "visible" {
        return false;
    }
    tree.get(id).is_ok_and(|n| {
        style.has_principal_box()
            && !style.is_non_replaced_inline(&n.tag_name)
            && !(n.is_html_element() && n.tag_name == "html")
    })
}

pub(super) fn containing_block(
    tree: &DocumentTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    id: NodeId,
    fixed: bool,
) -> Option<NodeId> {
    let mut parent = tree.get(id).ok()?.parent;
    while let Some(p) = parent {
        let node = tree.get(p).ok()?;
        if styles.get(&p).is_some_and(|s| {
            s.has_principal_box()
                && s.establishes_containing_block(
                    &node.tag_name,
                    node.parent == Some(tree.node_document(p)),
                    fixed,
                )
        }) {
            return Some(p);
        }
        parent = node.parent;
    }
    None
}

use std::collections::BTreeMap;

use agent_browser_dom::{DocumentTree, NodeId, NodeKind};

use crate::style::{ComputedStyle, Display, FlexDirection, Position, compute_styles};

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
}

impl LayoutTree {
    pub fn compute(tree: &DocumentTree, viewport_width: f32, viewport_height: f32) -> Self {
        let styles = compute_styles(tree);
        let mut boxes = BTreeMap::new();
        let mut paint_order = Vec::new();
        let root = tree.root();

        layout_node(
            tree,
            root,
            0.0,
            0.0,
            viewport_width,
            &styles,
            &mut boxes,
            &mut paint_order,
        );

        Self {
            viewport_width,
            viewport_height,
            styles,
            boxes,
            paint_order,
        }
    }

    pub fn style_of(&self, node_id: NodeId) -> Option<&ComputedStyle> {
        self.styles.get(&node_id)
    }

    pub fn rect_of(&self, node_id: NodeId) -> Rect {
        self.boxes.get(&node_id).copied().unwrap_or_default()
    }

    pub fn is_visible(&self, node_id: NodeId) -> bool {
        let Some(style) = self.styles.get(&node_id) else {
            return false;
        };
        if !style.is_visible() {
            return false;
        }
        let rect = self.rect_of(node_id);
        rect.width > 0.0 && rect.height > 0.0
    }

    pub fn element_from_point(&self, x: f32, y: f32) -> Option<NodeId> {
        for &node_id in self.paint_order.iter().rev() {
            if !self.is_visible(node_id) {
                continue;
            }
            if let Some(style) = self.styles.get(&node_id) {
                if style.properties.get("pointer-events").is_some_and(|v| {
                    crate::parse_pointer_events(v) == Some(crate::PointerEventsStyle::None)
                }) {
                    continue;
                }
            }
            if self.rect_of(node_id).contains(x, y) {
                return Some(node_id);
            }
        }
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn layout_node(
    tree: &DocumentTree,
    node_id: NodeId,
    origin_x: f32,
    origin_y: f32,
    available_width: f32,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    boxes: &mut BTreeMap<NodeId, Rect>,
    paint_order: &mut Vec<NodeId>,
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
                    styles,
                    boxes,
                    paint_order,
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
        NodeKind::Text => {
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
            let width = raw_w.min(available_width.max(64.0));
            let lines = (raw_w / width.max(1.0)).ceil().max(1.0);
            let rect = Rect {
                x: origin_x,
                y: origin_y,
                width,
                height: lines * 20.0,
            };
            boxes.insert(node_id, rect);
            rect
        }
        NodeKind::Element => {
            let style = styles.get(&node_id).cloned().unwrap_or_default();
            if style.display == Display::None {
                let r = Rect::default();
                boxes.insert(node_id, r);
                return r;
            }

            paint_order.push(node_id);

            let box_x = match style.position {
                Position::Absolute | Position::Fixed => style.left.unwrap_or(origin_x),
                Position::Relative => origin_x + style.margin.left + style.left.unwrap_or(0.0),
                _ => origin_x + style.margin.left,
            };
            let box_y = match style.position {
                Position::Absolute | Position::Fixed => style.top.unwrap_or(origin_y),
                Position::Relative => origin_y + style.margin.top + style.top.unwrap_or(0.0),
                _ => origin_y + style.margin.top,
            };

            let intrinsic_text_len = direct_or_control_text_len(tree, node_id) as f32;
            let intrinsic_content_w = (intrinsic_text_len * 8.0).max(style.min_width);

            let content_avail_w = style
                .width
                .unwrap_or_else(|| match style.display {
                    Display::Inline | Display::InlineBlock | Display::TableCell => {
                        intrinsic_content_w.max(style.padding.horizontal() + 16.0)
                    }
                    _ => (available_width - style.margin.horizontal()).max(style.min_width),
                })
                .max(style.min_width);

            let inner_x = box_x + style.padding.left + style.border.left;
            let inner_y = box_y + style.padding.top + style.border.top;
            let inner_avail_w =
                (content_avail_w - style.padding.horizontal() - style.border.horizontal()).max(0.0);

            let mut children_max_right = inner_x;
            let mut children_max_bottom = inner_y;

            if (style.display == Display::Flex && style.flex_direction == FlexDirection::Row)
                || style.display == Display::TableRow
            {
                let mut cur_x = inner_x;
                for &child in &node.children {
                    let child_rect = layout_node(
                        tree,
                        child,
                        cur_x,
                        inner_y,
                        inner_avail_w,
                        styles,
                        boxes,
                        paint_order,
                    );
                    if child_rect.width > 0.0 || child_rect.height > 0.0 {
                        cur_x = child_rect.right() + style.gap;
                        children_max_right = children_max_right.max(child_rect.right());
                        children_max_bottom = children_max_bottom.max(child_rect.bottom());
                    }
                }
            } else if style.display == Display::Grid {
                let cols = style.grid_columns.max(1);
                let total_gap = style.gap * ((cols.saturating_sub(1)) as f32);
                let col_w = ((inner_avail_w - total_gap) / (cols as f32)).max(32.0);
                let mut col_idx = 0usize;
                let mut row_y = inner_y;
                let mut row_h = 0.0f32;
                for &child in &node.children {
                    let is_elem = tree
                        .get(child)
                        .ok()
                        .is_some_and(|n| n.kind == NodeKind::Element);
                    if !is_elem {
                        continue;
                    }
                    let cell_x = inner_x + (col_idx as f32) * (col_w + style.gap);
                    let child_rect = layout_node(
                        tree,
                        child,
                        cell_x,
                        row_y,
                        col_w,
                        styles,
                        boxes,
                        paint_order,
                    );
                    row_h = row_h.max(child_rect.height);
                    children_max_right = children_max_right.max(child_rect.right());
                    children_max_bottom = children_max_bottom.max(child_rect.bottom());
                    col_idx += 1;
                    if col_idx >= cols {
                        col_idx = 0;
                        row_y += row_h + style.gap;
                        row_h = 0.0;
                    }
                }
            } else {
                // Flow layout: inline/inline-block children share lines until wrap; block children stack vertically
                let mut line_x = inner_x;
                let mut line_y = inner_y;
                let mut line_height: f32 = 0.0;

                for &child in &node.children {
                    let is_inline_like = match tree.get(child).ok().map(|n| &n.kind) {
                        Some(NodeKind::Text) => true,
                        Some(NodeKind::Element) => styles.get(&child).is_some_and(|s| {
                            matches!(
                                s.display,
                                Display::Inline | Display::InlineBlock | Display::TableCell
                            )
                        }),
                        _ => false,
                    };

                    if is_inline_like {
                        let r = layout_node(
                            tree,
                            child,
                            line_x,
                            line_y,
                            (inner_avail_w - (line_x - inner_x)).max(64.0),
                            styles,
                            boxes,
                            paint_order,
                        );
                        if r.width > 0.0 || r.height > 0.0 {
                            if line_x > inner_x && (line_x - inner_x) + r.width > inner_avail_w {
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
                                    styles,
                                    boxes,
                                    paint_order,
                                );
                                line_x = wrapped.right() + 4.0;
                                line_height = line_height.max(wrapped.height);
                                children_max_right = children_max_right.max(wrapped.right());
                                children_max_bottom = children_max_bottom.max(wrapped.bottom());
                            } else {
                                line_x = r.right() + 4.0;
                                line_height = line_height.max(r.height);
                                children_max_right = children_max_right.max(r.right());
                                children_max_bottom = children_max_bottom.max(r.bottom());
                            }
                        }
                    } else {
                        if line_height > 0.0 {
                            line_y += line_height;
                            line_x = inner_x;
                            line_height = 0.0;
                        }
                        let r = layout_node(
                            tree,
                            child,
                            inner_x,
                            line_y,
                            inner_avail_w,
                            styles,
                            boxes,
                            paint_order,
                        );
                        let child_pos = styles.get(&child).map_or(Position::Static, |s| s.position);
                        if !matches!(child_pos, Position::Absolute | Position::Fixed)
                            && (r.width > 0.0 || r.height > 0.0)
                        {
                            let child_margin_bottom =
                                styles.get(&child).map_or(0.0, |s| s.margin.bottom);
                            line_y = r.bottom() + child_margin_bottom + style.gap;
                            children_max_right = children_max_right.max(r.right());
                            children_max_bottom = children_max_bottom.max(r.bottom());
                        }
                    }
                }
            }

            let (intrinsic_media_w, intrinsic_media_h) = intrinsic_element_media_size(node);
            let content_h = (children_max_bottom - inner_y).max(intrinsic_media_h).max(
                if intrinsic_text_len > 0.0 {
                    style.font_size * 1.25
                } else {
                    0.0
                },
            );
            let total_h = style
                .height
                .unwrap_or(content_h + style.padding.vertical() + style.border.vertical())
                .max(style.min_height);

            let content_w = (children_max_right - inner_x)
                .max(intrinsic_media_w)
                .max(intrinsic_content_w);
            let total_w = style
                .width
                .unwrap_or_else(|| {
                    if intrinsic_media_w > 0.0 {
                        intrinsic_media_w + style.padding.horizontal() + style.border.horizontal()
                    } else {
                        match style.display {
                            Display::Inline | Display::InlineBlock | Display::TableCell => {
                                content_w + style.padding.horizontal() + style.border.horizontal()
                            }
                            _ => content_avail_w,
                        }
                    }
                })
                .max(style.min_width);

            let rect = Rect {
                x: box_x,
                y: box_y,
                width: total_w,
                height: total_h,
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

fn direct_or_control_text_len(tree: &DocumentTree, node_id: NodeId) -> usize {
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

fn intrinsic_element_media_size(node: &agent_browser_dom::DocumentNode) -> (f32, f32) {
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

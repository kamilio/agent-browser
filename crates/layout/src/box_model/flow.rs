use super::*;
use crate::{
    FloatClear, FloatContainingBlock, FloatLayoutContext, FloatPlacementRequest, FloatSide,
};

fn float_side(value: &str, rtl: bool) -> Option<FloatSide> {
    match value {
        "left" => Some(FloatSide::Left),
        "right" => Some(FloatSide::Right),
        "inline-start" | "inline-end" => Some(if (value == "inline-end") != rtl {
            FloatSide::Right
        } else {
            FloatSide::Left
        }),
        _ => None,
    }
}

fn float_clear(style: &ComputedStyle, rtl: bool) -> FloatClear {
    match style.properties.get("clear").map(String::as_str) {
        Some("both") => FloatClear::Both,
        Some(v) => match float_side(v, rtl) {
            Some(FloatSide::Left) => FloatClear::Left,
            Some(FloatSide::Right) => FloatClear::Right,
            None => FloatClear::None,
        },
        None => FloatClear::None,
    }
}

// Find the open interval on this line. A line too narrow for its next
// unbreakable item retries at the first exclusion that ends below it.
fn float_line_room(
    floats: &FloatLayoutContext,
    x: f32,
    width: f32,
    y: f32,
    min: f32,
) -> (f32, f32, f32) {
    let cb = FloatContainingBlock {
        left: x.into(),
        right: (x + width).into(),
        top: y.into(),
    };
    let (left, right, top) = floats.available(cb, y.into(), min.into());
    (left as f32, right as f32, top as f32)
}

pub(super) fn flow_root(style: &ComputedStyle) -> bool {
    matches!(
        style.display,
        Display::Flex
            | Display::Grid
            | Display::GridLanes
            | Display::InlineGridLanes
            | Display::Table
            | Display::InlineBlock
            | Display::TableCell
            | Display::TableCaption
    ) || style
        .properties
        .get("display")
        .is_some_and(|v| v == "flow-root")
        || !matches!(scroll::overflow_axes(style).1, "visible" | "clip")
}

// A float encountered partway through a line can move earlier inline boxes.
// Apply all remaining offsets together when the line is finished.
fn finish_line(
    tree: &DocumentTree,
    boxes: &mut BTreeMap<NodeId, Rect>,
    items: &mut Vec<(NodeId, f32)>,
    offset: f32,
) {
    for (child, placed) in items.drain(..) {
        if offset != placed {
            shift_subtree(tree, child, offset - placed, 0., boxes);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn layout(
    tree: &DocumentTree,
    node: &agent_browser_dom::DocumentNode,
    style: &ComputedStyle,
    inner_x: f32,
    inner_y: f32,
    inner_avail_w: f32,
    content_height: Option<f32>,
    captioned_table: bool,
    is_rtl: bool,
    intrinsic: &HashMap<NodeId, IntrinsicWidths>,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    boxes: &mut BTreeMap<NodeId, Rect>,
    positioned_nodes: &mut Vec<NodeId>,
    pass: &mut LayoutPass,
) -> (f32, f32) {
    let mut children_max_right = inner_x;
    let mut children_max_bottom = inner_y;
    // Flow layout: inline/inline-block children share lines until wrap; block children stack vertically
    let mut line_x = inner_x;
    let mut line_y = inner_y;
    // A float has no place in the hypothetical normal flow for an absolute sibling.
    let mut static_block_y = inner_y;
    let mut floats: Option<Box<FloatLayoutContext>> = None;
    let vertical_block = style.has_vertical_writing_mode();
    let mut block_advance = 0.;
    let mut pending_space = false;
    let mut line_height: f32 = 0.0;

    let align = if style.display == Display::Inline {
        0.
    } else {
        match style.properties.get("text-align").map(String::as_str) {
            Some("right") => 1.,
            Some("center") => 0.5,
            Some("end") if !is_rtl => 1.,
            None | Some("start") if is_rtl => 1.,
            _ => 0.,
        }
    };
    let mut line_start = 0;
    let mut inline_boxes = Vec::new();
    let mut float_offset = 0.;
    let mut right_edge = inner_x + inner_avail_w;
    for (index, &child) in node.children.iter().enumerate() {
        let child_style = styles.get(&child);
        let child_pos = child_style.map_or(Position::Static, |s| s.position);
        let is_out_of_flow = matches!(child_pos, Position::Absolute | Position::Fixed);
        if captioned_table
            && !is_out_of_flow
            && child_style.is_some_and(|s| s.display == Display::TableCaption)
        {
            continue;
        }
        let child_node = tree.get(child).ok();
        if !is_out_of_flow
            && !vertical_block
            && let Some(cs) = child_style
            && cs.display != Display::None
            && let Some(side) = cs.properties.get("float").and_then(|v| {
                float_side(
                    v,
                    cs.properties.get("direction").is_some_and(|d| d == "rtl"),
                )
            })
        {
            let margins = cs.layout_margin();
            let edges = cs.layout_padding().horizontal() + cs.border.horizontal();
            let mut width = cs
                .width
                .or_else(|| cs.width_pct.map(|v| inner_avail_w * v / 100.))
                .map(|v| cs.outer_size(v, edges))
                .unwrap_or_else(|| {
                    intrinsic[&child].shrink_to_fit((inner_avail_w - margins.horizontal()).max(0.))
                })
                .min(
                    cs.max_width
                        .map_or(f32::INFINITY, |v| cs.outer_size(v, edges)),
                )
                .max(cs.outer_size(cs.min_width, edges));
            if cs.display == Display::Table {
                width = width.max(intrinsic[&child].min);
            }
            if floats.is_none() && line_height > 0. && align == 0. {
                for &id in &node.children[line_start..index] {
                    if !styles
                        .get(&id)
                        .is_some_and(|s| matches!(s.position, Position::Absolute | Position::Fixed))
                    {
                        inline_boxes.push((id, 0.));
                    }
                }
            }
            let ctx = floats.get_or_insert_with(Box::default);
            let mut request = FloatPlacementRequest {
                id: ctx.entries.len() as u32,
                side,
                clear: float_clear(
                    cs,
                    cs.properties.get("direction").is_some_and(|d| d == "rtl"),
                ),
                containing_block: FloatContainingBlock {
                    left: inner_x.into(),
                    right: (inner_x + inner_avail_w).into(),
                    top: inner_y.into(),
                },
                minimum_top: line_y.into(),
                width: (width + margins.horizontal()).max(0.).into(),
                height: 0.,
            };
            let mut band = ctx.float_band(&request);
            if line_height > 0. && band.2 == f64::from(line_y) {
                if f64::from(line_x) + request.width > band.1 {
                    request.minimum_top = (line_y + line_height).into();
                    band = ctx.float_band(&request);
                } else if side == FloatSide::Left {
                    float_offset += request.width as f32;
                    line_x += request.width as f32;
                } else {
                    right_edge = (band.1 - request.width) as f32;
                }
            }
            let x = if side == FloatSide::Left {
                band.0
            } else {
                band.1 - request.width
            };
            let (r, _) = layout_node(
                tree,
                child,
                x as f32,
                band.2 as f32,
                inner_avail_w,
                content_height,
                Some((width, None)),
                intrinsic,
                styles,
                boxes,
                positioned_nodes,
                pass,
            );
            request.height = (r.height + margins.vertical()).max(0.).into();
            ctx.record(request, band);
            children_max_right = children_max_right.max(r.right());
            continue;
        }
        let is_inline_like = !is_out_of_flow
            && match child_node.map(|n| &n.kind) {
                Some(NodeKind::Text | NodeKind::CData) => true,
                Some(NodeKind::Element) => child_style.is_some_and(|s| {
                    matches!(
                        s.display,
                        Display::Inline | Display::InlineBlock | Display::InlineGridLanes | Display::TableCell
                    )
                        || s.properties.get("display").is_some_and(|v| {
                            matches!(v.as_str(), "inline-grid" | "inline-flex" | "inline-table")
                        })
                }),
                _ => false,
            };

        if vertical_block && (is_inline_like || child_node.is_some_and(|n| n.tag_name == "br")) {
            if child_node.is_some_and(|n| n.tag_name == "br") {
                block_advance += line_height;
                line_height = 0.;
                line_x = inner_x;
                pending_space = false;
                boxes.insert(
                    child,
                    Rect {
                        x: inner_x,
                        y: inner_y,
                        ..Rect::default()
                    },
                );
                continue;
            }
            let text = child_node
                .filter(|n| n.kind.is_text())
                .map(|n| n.data.as_str());
            if text.is_some_and(|s| s.bytes().all(|b| b.is_ascii_whitespace())) {
                pending_space = true;
                boxes.insert(
                    child,
                    Rect {
                        x: inner_x,
                        y: inner_y,
                        ..Rect::default()
                    },
                );
                continue;
            }
            if line_height > 0.
                && (pending_space || text.is_some_and(|s| s.starts_with(char::is_whitespace)))
            {
                line_x += style.font_size * 0.25;
            }
            pending_space = text.is_some_and(|s| s.ends_with(char::is_whitespace));
            let margin = child_style.map(|s| s.layout_margin()).unwrap_or_default();
            let (mut r, _) = layout_node(
                tree,
                child,
                inner_x,
                inner_y,
                inner_avail_w,
                content_height,
                None,
                intrinsic,
                styles,
                boxes,
                positioned_nodes,
                pass,
            );
            let inline_size = r.height + margin.vertical();
            let block_size = r.width + margin.horizontal();
            if line_height > 0.
                && style.wraps_text()
                && content_height.is_some_and(|h| line_x - inner_x + inline_size > h)
            {
                block_advance += line_height;
                line_height = 0.;
                line_x = inner_x;
            }
            let (rx, ry) = scroll::writing_direction(style);
            let dx = if rx {
                inner_avail_w - block_advance - block_size
            } else {
                block_advance
            };
            let dy = if ry {
                content_height.unwrap_or(inline_size) - (line_x - inner_x) - inline_size
            } else {
                line_x - inner_x
            };
            shift_subtree(tree, child, dx, dy, boxes);
            r.x += dx;
            r.y += dy;
            line_x += inline_size;
            line_height = line_height.max(block_size);
            children_max_right = children_max_right.max(r.right() + margin.right);
            children_max_bottom = children_max_bottom.max(r.bottom() + margin.bottom);
        } else if is_inline_like {
            let text = child_node
                .filter(|n| n.kind.is_text())
                .map(|n| n.data.as_str());
            if text.is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_whitespace())) {
                pending_space = true;
            } else {
                if line_height > 0.
                    && (pending_space || text.is_some_and(|s| s.starts_with(char::is_whitespace)))
                {
                    line_x += style.font_size * 0.25;
                }
                pending_space = text.is_some_and(|s| s.ends_with(char::is_whitespace));
            }
            let mut line_left = inner_x;
            let mut line_right = inner_x + inner_avail_w;
            let min = if let Some(ctx) = &floats {
                let min = child_style
                    .and_then(|s| {
                        s.width
                            .or_else(|| s.width_pct.map(|p| inner_avail_w * p / 100.))
                            .map(|w| {
                                s.outer_size(
                                    w,
                                    s.layout_padding().horizontal() + s.border.horizontal(),
                                ) + s.layout_margin().horizontal()
                            })
                    })
                    .unwrap_or_else(|| intrinsic.get(&child).map_or(0., |v| v.min));
                let (left, right, y) = float_line_room(ctx, inner_x, inner_avail_w, line_y, min);
                line_left = left;
                line_right = right;
                if y != line_y {
                    finish_line(
                        tree,
                        boxes,
                        &mut inline_boxes,
                        float_offset + (right_edge - line_x) * align,
                    );
                    float_offset = 0.;
                    line_start = index;
                    line_x = left;
                    line_height = 0.;
                    line_y = y;
                }
                line_x = line_x.max(left);
                min
            } else {
                0.
            };
            let (r, _) = layout_node(
                tree,
                child,
                line_x,
                line_y,
                if floats.is_some() {
                    (line_right - line_x).max(0.)
                } else {
                    (inner_avail_w - (line_x - inner_x)).max(64.0)
                },
                content_height,
                None,
                intrinsic,
                styles,
                boxes,
                positioned_nodes,
                pass,
            );
            if r.width > 0.0 || r.height > 0.0 {
                let margin = child_style.map(|s| s.layout_margin()).unwrap_or_default();
                let child_margin_bottom = margin.bottom;
                let child_margin_right = margin.right;
                if line_x > line_left && line_x + r.width > line_right && style.wraps_text() {
                    // Wrap to next line
                    finish_line(
                        tree,
                        boxes,
                        &mut inline_boxes,
                        float_offset + (right_edge - line_x) * align,
                    );
                    float_offset = 0.;
                    line_start = index;
                    line_y += line_height.max(20.0);
                    if let Some(ctx) = &floats {
                        (line_left, line_right, line_y) =
                            float_line_room(ctx, inner_x, inner_avail_w, line_y, min);
                    }
                    line_x = line_left;
                    line_height = 0.0;
                    let (wrapped, _) = layout_node(
                        tree,
                        child,
                        line_x,
                        line_y,
                        (line_right - line_left).max(0.),
                        content_height,
                        None,
                        intrinsic,
                        styles,
                        boxes,
                        positioned_nodes,
                        pass,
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
                if floats.is_some() || align != 0. {
                    inline_boxes.push((child, float_offset));
                }
            }
            right_edge = line_right;
        } else {
            if !is_out_of_flow && line_height > 0.0 {
                finish_line(
                    tree,
                    boxes,
                    &mut inline_boxes,
                    float_offset + (right_edge - line_x) * align,
                );
                float_offset = 0.;
                pending_space = false;
                if vertical_block {
                    block_advance += line_height;
                } else {
                    line_y += line_height;
                }
                line_x = inner_x;
                line_height = 0.0;
            }
            if !is_out_of_flow {
                line_start = index + 1;
            }
            let mut block_x = inner_x;
            let mut block_width = inner_avail_w;
            let mut block_assigned = None;
            if !is_out_of_flow && let (Some(ctx), Some(cs)) = (&floats, child_style) {
                line_y = ctx.cleared_top(float_clear(cs, is_rtl), line_y.into()) as f32;
                if flow_root(cs) {
                    let margins = cs.layout_margin().horizontal();
                    let edges = cs.layout_padding().horizontal() + cs.border.horizontal();
                    let width = cs
                        .width
                        .or_else(|| cs.width_pct.map(|v| inner_avail_w * v / 100.))
                        .map(|v| cs.outer_size(v, edges));
                    let min = width.unwrap_or(cs.outer_size(cs.min_width, edges)) + margins;
                    let (left, right, y) =
                        float_line_room(ctx, inner_x, inner_avail_w, line_y, min);
                    block_x = left;
                    block_width = (right - left).max(0.);
                    line_y = y;
                    // Percentages use the containing block, even when
                    // this independent formatting context avoids a float.
                    if cs.width_pct.is_some() {
                        block_assigned = width.map(|w| (w, None));
                    }
                }
            }
            let (mut r, _) = layout_node(
                tree,
                child,
                block_x,
                if is_out_of_flow && line_height == 0. {
                    static_block_y
                } else {
                    line_y + line_height
                },
                block_width,
                content_height,
                block_assigned,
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
                    let margins = child_style.map(|s| s.layout_margin()).unwrap_or_default();
                    let (rx, ry) = scroll::scroll_direction(style);
                    let dx = if rx {
                        inner_avail_w - block_advance - r.width - margins.horizontal()
                    } else {
                        block_advance
                    };
                    let dy = inner_y - line_y
                        + if ry {
                            content_height.map_or(0., |h| {
                                h - r.height - margins.vertical()
                            })
                        } else {
                            0.
                        };
                    shift_subtree(tree, child, dx, dy, boxes);
                    r.x += dx;
                    r.y += dy;
                    block_advance += r.width + margins.horizontal();
                } else if is_rtl {
                    let margins = child_style.map(|s| s.layout_margin()).unwrap_or_default();
                    let dx = block_width - r.width - margins.horizontal();
                    if dx != 0. {
                        shift_subtree(tree, child, dx, 0., boxes);
                        r.x += dx;
                    }
                }
                let child_margin_bottom = child_style.map_or(0., |s| s.layout_margin().bottom);
                line_y = r.bottom() + child_margin_bottom + style.gap;
                if !vertical_block
                    || !child_style
                        .and_then(|s| s.properties.get("float"))
                        .is_some_and(|v| {
                            matches!(v.as_str(), "left" | "right" | "inline-start" | "inline-end")
                        })
                {
                    static_block_y = line_y;
                }
                children_max_right = children_max_right.max(r.right());
                let keeps_end_margin = child_margin_bottom != 0.
                    && (style.layout_padding().bottom > 0.
                        || style.border.bottom > 0.
                        || matches!(style.display, Display::Flex | Display::InlineBlock)
                        || style
                            .properties
                            .get("display")
                            .is_some_and(|v| v == "flow-root")
                        || !matches!(scroll::overflow_axes(style).1, "visible" | "clip"));
                let bottom = r.bottom()
                    + if keeps_end_margin {
                        child_margin_bottom
                    } else {
                        0.
                    };
                children_max_bottom = children_max_bottom.max(bottom);
            }
        }
    }
    finish_line(
        tree,
        boxes,
        &mut inline_boxes,
        float_offset + (right_edge - line_x) * align,
    );
    if let Some(ctx) = floats {
        // Only a formatting context root encloses its floating children.
        let encloses = node.parent.is_some_and(|p| {
            tree.get(p).is_ok_and(|n| n.kind == NodeKind::Document)
                || styles
                    .get(&p)
                    .is_some_and(|s| matches!(s.display, Display::Grid | Display::Flex | Display::GridLanes | Display::InlineGridLanes))
        }) || flow_root(style)
            || matches!(style.position, Position::Absolute | Position::Fixed)
            || style
                .properties
                .get("float")
                .and_then(|v| float_side(v, is_rtl))
                .is_some();
        if encloses {
            children_max_bottom = children_max_bottom
                .max(ctx.left_bottom.unwrap_or(0.) as f32)
                .max(ctx.right_bottom.unwrap_or(0.) as f32);
        }
    }
    (children_max_right, children_max_bottom)
}

//! Lay out out-of-flow descendants once the containing padding box is known.
use super::{Rect, layout_node, shift_subtree};
use crate::flex_layout::IntrinsicWidths;
use crate::style::{ComputedStyle, Display, FlexDirection, Position};
use agent_browser_dom::{DocumentTree, NodeId};
use std::collections::BTreeMap;

fn flex_static_offset(
    parent: &ComputedStyle,
    child: &ComputedStyle,
    vertical: bool,
    free: f32,
) -> f32 {
    let writing_start_at_end = |s: &ComputedStyle| {
        let mode = s
            .properties
            .get("writing-mode")
            .map(String::as_str)
            .unwrap_or("horizontal-tb");
        let rtl = s.properties.get("direction").is_some_and(|v| v == "rtl");
        if vertical == s.has_vertical_writing_mode() {
            rtl ^ (mode == "sideways-lr")
        } else {
            !vertical && matches!(mode, "vertical-rl" | "sideways-rl")
        }
    };
    let inline = vertical == parent.has_vertical_writing_mode();
    let main = inline == (parent.flex_direction == FlexDirection::Row);
    let start = writing_start_at_end(parent);
    let reverse = if main {
        parent
            .properties
            .get("flex-direction")
            .is_some_and(|v| v.ends_with("-reverse"))
    } else {
        parent
            .properties
            .get("flex-wrap")
            .is_some_and(|v| v == "wrap-reverse")
    };
    let flex_start = start ^ reverse;
    let value = if main {
        parent.properties.get("justify-content")
    } else {
        child
            .properties
            .get("align-self")
            .filter(|v| v.as_str() != "auto")
            .or_else(|| parent.properties.get("align-items"))
    }
    .map(String::as_str)
    .unwrap_or("normal");
    let end = match value {
        "center" | "space-around" | "space-evenly" => return free * 0.5,
        "start" | "baseline" | "first baseline" => start,
        "end" | "last baseline" => !start,
        "self-start" => writing_start_at_end(child),
        "self-end" => !writing_start_at_end(child),
        "flex-end" => !flex_start,
        "left" if main && (!vertical || inline) => false,
        "right" if main && (!vertical || inline) => true,
        "left" | "right" if main => start,
        _ => flex_start,
    };
    if end { free } else { 0. }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn layout_positioned(
    tree: &DocumentTree,
    id: NodeId,
    viewport: Rect,
    intrinsic: &BTreeMap<NodeId, IntrinsicWidths>,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    boxes: &mut BTreeMap<NodeId, Rect>,
    positioned_nodes: &mut Vec<NodeId>,
    caption_heights: &mut BTreeMap<NodeId, (f32, f32)>,
) {
    let node = tree.get(id).unwrap();
    let style = &styles[&id];
    let mut cb = viewport;
    let mut cb_vertical = false;
    let mut parent = node.parent;
    while let Some(pid) = parent {
        let Some(s) = styles.get(&pid) else { break };
        let ancestor = tree.get(pid).unwrap();
        if s.has_principal_box()
            && s.establishes_containing_block(
                &ancestor.tag_name,
                ancestor.parent == Some(tree.node_document(pid)),
                style.position == Position::Fixed,
            )
        {
            let r = boxes[&pid];
            let (top, bottom) = caption_heights.get(&pid).copied().unwrap_or_default();
            cb_vertical = s.has_vertical_writing_mode();
            cb = Rect {
                x: r.x + s.border.left,
                y: r.y + top + s.border.top,
                width: (r.width - s.border.horizontal()).max(0.),
                height: (r.height - top - bottom - s.border.vertical()).max(0.),
            };
            break;
        }
        parent = ancestor.parent;
    }
    let length = |raw: &str, basis: f32| {
        if let Some(percent) = raw.strip_suffix('%') {
            Some(percent.parse::<f32>().ok()? * basis / 100.)
        } else {
            crate::style::parse_px_with_viewport(
                raw,
                style.font_size,
                viewport.width,
                viewport.height,
            )
        }
    };
    let inset = |key, basis| style.properties.get(key).and_then(|v| length(v, basis));
    let (left, right) = (inset("left", cb.width), inset("right", cb.width));
    let (top, bottom) = (inset("top", cb.height), inset("bottom", cb.height));
    let shorthand = style
        .properties
        .get("margin")
        .and_then(|v| crate::style::box_sides(v));
    let margins = ["margin-top", "margin-right", "margin-bottom", "margin-left"];
    let [mt, mr, mb, ml] = std::array::from_fn(|i| {
        let raw = style
            .properties
            .get(margins[i])
            .map(String::as_str)
            .or_else(|| shorthand.map(|sides| sides[i]));
        match raw {
            Some(v) if v.eq_ignore_ascii_case("auto") => None,
            Some(v) => Some(length(v, cb.width).unwrap_or(0.)),
            None => Some(
                [
                    style.margin.top,
                    style.margin.right,
                    style.margin.bottom,
                    style.margin.left,
                ][i],
            ),
        }
    });
    let ew = style.border.horizontal() + style.padding.horizontal();
    let eh = style.border.vertical() + style.padding.vertical();
    let replaced = matches!(
        node.tag_name.as_str(),
        "img" | "canvas" | "video" | "audio" | "iframe" | "input" | "object" | "embed" | "svg"
    );
    let stretches = |vertical| {
        let key = if vertical != cb_vertical {
            "align-self"
        } else {
            "justify-self"
        };
        !replaced
            && style.display != Display::Table
            && style
                .properties
                .get(key)
                .is_none_or(|v| matches!(v.as_str(), "auto" | "normal" | "stretch"))
    };
    let room =
        (cb.width - left.unwrap_or(0.) - right.unwrap_or(0.) - ml.unwrap_or(0.) - mr.unwrap_or(0.))
            .max(0.);
    let mut width = style
        .width
        .or_else(|| style.width_pct.map(|p| cb.width * p / 100.))
        .map(|w| style.outer_size(w, ew))
        .unwrap_or_else(|| {
            if left.is_some() && right.is_some() && stretches(false) {
                room.max(ew)
            } else {
                intrinsic[&id].shrink_to_fit(room)
            }
        });
    if let Some(max) = style.max_width {
        width = width.min(style.outer_size(max, ew));
    }
    width = width.max(style.outer_size(style.min_width, ew));
    let height = style
        .height
        .or_else(|| style.height_pct.map(|p| cb.height * p / 100.))
        .map(|h| style.outer_size(h, eh))
        .or_else(|| {
            stretches(true).then_some(
                (cb.height - top? - bottom? - mt.unwrap_or(0.) - mb.unwrap_or(0.)).max(eh),
            )
        })
        .map(|h| style.clamp_height(h, eh));

    let axis = |vertical: bool, size: f32| {
        let (start, end, basis, m1, m2) = if vertical {
            (top, bottom, cb.height, mt, mb)
        } else {
            (left, right, cb.width, ml, mr)
        };
        if start.is_none() && end.is_none() {
            return None;
        }
        crate::resolve_out_of_flow_axis(
            start.map(f64::from),
            end.map(f64::from),
            size.into(),
            basis.into(),
            m1.map(f64::from),
            m2.map(f64::from),
            vertical,
        )
        .ok()
        .map(|s| s.offset as f32)
    };
    let anchor = boxes[&id];
    let x = axis(false, width).map_or(anchor.x + ml.unwrap_or(0.), |dx| cb.x + dx);
    let y = axis(true, height.unwrap_or(0.)).map_or(anchor.y + mt.unwrap_or(0.), |dy| cb.y + dy);
    let r = layout_node(
        tree,
        id,
        x,
        y,
        cb.width,
        Some((width, height)),
        intrinsic,
        styles,
        boxes,
        positioned_nodes,
        caption_heights,
    );
    let flex_parent = node
        .parent
        .and_then(|pid| styles.get(&pid).map(|p| (pid, p)))
        .filter(|(_, p)| p.display == Display::Flex);
    let static_axis = |vertical: bool| {
        let (pid, p) = flex_parent?;
        let cb = boxes[&pid];
        let (edge, free) = if vertical {
            (
                cb.y + p.border.top + p.padding.top + mt.unwrap_or(0.),
                cb.height
                    - p.padding.vertical()
                    - p.border.vertical()
                    - r.height
                    - mt.unwrap_or(0.)
                    - mb.unwrap_or(0.),
            )
        } else {
            (
                cb.x + p.border.left + p.padding.left + ml.unwrap_or(0.),
                cb.width
                    - p.padding.horizontal()
                    - p.border.horizontal()
                    - r.width
                    - ml.unwrap_or(0.)
                    - mr.unwrap_or(0.),
            )
        };
        Some(edge + flex_static_offset(p, style, vertical, free))
    };
    let dx = if left.is_none() && right.is_none() {
        static_axis(false).map_or(0., |value| value - x)
    } else if r.width != width {
        axis(false, r.width).map_or(0., |offset| cb.x + offset - x)
    } else {
        0.
    };
    let dy = if top.is_none() && bottom.is_none() {
        static_axis(true).map_or(0., |value| value - y)
    } else if Some(r.height) != height {
        axis(true, r.height).map_or(0., |offset| cb.y + offset - y)
    } else {
        0.
    };
    if dx != 0. || dy != 0. {
        shift_subtree(tree, id, dx, dy, boxes);
    }
}

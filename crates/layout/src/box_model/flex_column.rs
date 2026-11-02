//! Flex layout with a vertical main axis. A flex item's base size and content
//! minimum are measured at its available width, before distributing space.
use super::*;
use crate::FlexLineItemInput;
use crate::flex_layout::resolve_lines;

#[allow(clippy::too_many_arguments)]
pub(super) fn layout(
    tree: &DocumentTree,
    id: NodeId,
    parent: &ComputedStyle,
    x: f32,
    y: f32,
    width: f32,
    definite_height: Option<f32>,
    intrinsic: &HashMap<NodeId, IntrinsicWidths>,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    boxes: &mut BTreeMap<NodeId, Rect>,
    positioned: &mut Vec<NodeId>,
    pass: &mut LayoutPass,
) -> (f32, f32) {
    let edges = parent.layout_padding().vertical() + parent.border.vertical();
    let definite = definite_height.map(|h| (parent.clamp_height(h, edges) - edges).max(0.));
    let (cross_reverse, reverse) = scroll::scroll_direction(parent);
    let row = parent.flex_direction == FlexDirection::Row;
    let (gap, cross_gap) = if row {
        (parent.column_gap, parent.row_gap)
    } else {
        (parent.row_gap, parent.column_gap)
    };
    let children = crate::flex_layout::ordered_items(tree, id, styles, |child| {
        layout_node(
            tree, child, x, y, width, None, None, intrinsic, styles, boxes, positioned, pass,
        );
    });
    let cross_width = |child: NodeId, available: f32, stretch: bool| {
        let Some(cs) = styles.get(&child) else {
            return intrinsic[&child].shrink_to_fit(available);
        };
        let edges = cs.layout_padding().horizontal() + cs.border.horizontal();
        let room = (available - cs.layout_margin().horizontal()).max(0.);
        let w = cs
            .width
            .or_else(|| cs.width_pct.map(|pct| width * pct / 100.))
            .map(|w| cs.outer_size(w, edges))
            .unwrap_or_else(|| {
                if stretch
                    && !cs.auto_margins[1]
                    && !cs.auto_margins[3]
                    && matches!(item_alignment(Some(cs), parent), "stretch" | "normal")
                {
                    room
                } else {
                    intrinsic[&child].shrink_to_fit(room)
                }
            });
        w.min(
            cs.max_width
                .map_or(f32::INFINITY, |v| cs.outer_size(v, edges)),
        )
        .max(cs.outer_size(cs.min_width, edges))
    };
    let mut inputs = Vec::with_capacity(children.len());
    let mut measured = Vec::with_capacity(children.len());
    let wraps = wraps(parent);
    let mut natural = gap * children.len().saturating_sub(1) as f32;
    for &child in &children {
        let cs = styles.get(&child);
        let m = cs.map(|s| s.layout_margin()).unwrap_or_default();
        let e = cs.map_or(0., |s| s.layout_padding().vertical() + s.border.vertical());
        let item_w = cross_width(child, width, !wraps);
        let size = cs.and_then(|s| {
            s.height
                .or_else(|| s.height_pct.zip(definite).map(|(p, h)| p * h / 100.))
                .map(|v| s.outer_size(v, e) - e)
        });
        let basis = cs.and_then(|s| {
            let percent = s
                .properties
                .get("flex-basis")
                .and_then(|v| v.strip_suffix('%'))
                .and_then(|v| v.parse::<f32>().ok());
            let basis = if let Some(p) = percent {
                definite.map(|h| h * p / 100.)
            } else {
                s.flex_basis
            };
            basis.map(|v| s.outer_size(v, e) - e).or_else(|| {
                if s.properties.get("flex-basis").is_none_or(|v| v == "auto") {
                    size
                } else {
                    None
                }
            })
        });
        let intrinsic_min = cs
            .and_then(|s| s.properties.get("min-height"))
            .is_some_and(|v| matches!(v.as_str(), "min-content" | "max-content"));
        let auto_min = cs.is_none_or(|s| {
            s.properties.get("min-height").is_none_or(|v| v == "auto")
                && matches!(scroll::overflow_axes(s).1, "visible" | "clip")
        });
        let shrink = cs
            .and_then(|s| s.properties.get("flex-shrink"))
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(1.);
        let explicit_min = cs.map_or(0., |s| s.outer_size(s.min_height, e) - e);
        // A specified height caps the auto minimum. When it cannot change the
        // result (e.g. a non-shrinking fixed-height row), lay out the item once.
        let needs_min = intrinsic_min
            || auto_min
                && size.is_none_or(|v| {
                    v > explicit_min && (shrink != 0. || basis.is_none_or(|b| b < v))
                });
        let mut laid_out = None;
        let content = if basis.is_some() && !needs_min {
            0.
        } else if let Some(s) = cs
            && tree.get(child).is_ok_and(|n| n.children.is_empty())
        {
            let intrinsic = intrinsic[&child];
            let media_height = intrinsic.ratio.map_or(intrinsic.media.1, |ratio| {
                ratio.height(item_w, s.layout_padding().horizontal() + s.border.horizontal(), e) - e
            });
            media_height.max(if intrinsic.control_width > 0. {
                s.font_size * 1.1
            } else {
                0.
            })
        } else if let Some(m) = pass
            .intrinsic_heights
            .get(&child)
            .filter(|m| m.available == item_w)
        {
            m.content
        } else {
            // Content contributions are measured before flexing; the specified
            // main size is not a percentage basis for descendants at this point.
            let previous = pass.indefinite_height.replace(child);
            let (r, h) = layout_node(
                tree,
                child,
                x,
                y,
                width,
                None,
                Some((item_w, None)),
                intrinsic,
                styles,
                boxes,
                positioned,
                pass,
            );
            pass.indefinite_height = previous;
            pass.intrinsic_heights.insert(
                child,
                IntrinsicHeight {
                    available: item_w,
                    width: r.width,
                    height: r.height,
                    content: h,
                },
            );
            laid_out = Some(r);
            h
        };
        let min = if intrinsic_min {
            content
        } else if auto_min {
            size.map_or(content, |v| content.min(v))
        } else {
            0.
        };
        let min = min.max(explicit_min);
        let max = cs.and_then(|s| s.max_height.map(|v| s.outer_size(v, e) - e));
        let base = basis.unwrap_or(content);
        let mt = (!cs.is_some_and(|s| s.auto_margins[0])).then_some(m.top as f64);
        let mb = (!cs.is_some_and(|s| s.auto_margins[2])).then_some(m.bottom as f64);
        natural += base.min(max.unwrap_or(f32::INFINITY)).max(min) + e + m.vertical();
        inputs.push(FlexLineItemInput {
            base_size: base as f64,
            min_size: min as f64,
            max_size: max.map(f64::from),
            grow: cs.map_or(0., |s| f64::from(s.flex_grow)),
            shrink,
            margin_start: if reverse { mb } else { mt },
            margin_end: if reverse { mt } else { mb },
            border_padding: e as f64,
        });
        measured.push((laid_out, item_w, m.horizontal(), basis.is_some() || definite.is_some() || cs.is_some_and(|s| s.has_vertical_writing_mode()) || parent.has_vertical_writing_mode()));
    }
    let height = definite.unwrap_or_else(|| {
        // The anonymous content box of an auto-height fieldset does not inherit
        // the fieldset's min-height. The outer fieldset still applies it.
        if tree
            .get(id)
            .is_ok_and(|n| n.is_html_element() && n.tag_name == "fieldset")
        {
            natural.max(0.)
        } else {
            (parent.clamp_height(natural + edges, edges) - edges).max(0.)
        }
    });
    let lines = resolve_lines(&inputs, parent, height, gap, false, reverse);
    let mut line_widths = Vec::new();
    let mut total = 0.;
    if wraps {
        for line in &lines {
            let w = line
                .iter()
                .map(|i| {
                    let (_, w, margin, _) = measured[i.index];
                    w + margin
                })
                .fold(0., f32::max);
            line_widths.push(w);
            total += w;
        }
    }
    let free = width - total - cross_gap * lines.len().saturating_sub(1) as f32;
    let (mut offset, line_gap, expand) = flex_line_spacing(parent, lines.len(), free, cross_gap);
    let mut right = x;
    for (index, items) in lines.into_iter().enumerate() {
        let line_width = if wraps {
            line_widths[index] + expand
        } else {
            width
        };
        let line_x = x + if cross_reverse {
            width - offset - line_width
        } else {
            offset
        };
        for item in items {
            let child = children[item.index];
            let cs = styles.get(&child);
            let m = cs.map(|s| s.layout_margin()).unwrap_or_default();
            let (prior_box, item_w, _, definite_item) = measured[item.index];
            let w = if wraps {
                cross_width(child, line_width, true)
            } else {
                item_w
            };
            let free = line_width - m.horizontal() - w;
            let dx = flex_cross_offset(cs, parent, free, true, cross_reverse);
            let h = item.border_box_size as f32;
            let pos = item.main_offset as f32;
            let target_x = line_x + dx;
            let target_y = y + if reverse { height - pos - h } else { pos } - m.top;
            let r = if let Some(mut r) = prior_box.filter(|r| {
                r.width == w && r.height == h && !pass.percentage_height_ancestors.contains(&child)
            }) {
                if target_x != x || target_y != y {
                    shift_subtree(tree, child, target_x - x, target_y - y, boxes);
                    r.x += target_x - x;
                }
                r
            } else {
                let previous = pass.indefinite_height;
                if !definite_item { pass.indefinite_height = Some(child); }
                let r = layout_node(
                    tree,
                    child,
                    target_x,
                    target_y,
                    line_width,
                    None,
                    Some((w, Some(h))),
                    intrinsic,
                    styles,
                    boxes,
                    positioned,
                    pass,
                )
                .0;
                pass.indefinite_height = previous;
                r
            };
            right = right.max(r.right());
        }
        offset += line_width + line_gap;
    }
    (right, natural.max(0.))
}

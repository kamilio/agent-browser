//! Resolve horizontal flex lines at their natural heights, then lay out each
//! item at the cross size assigned to its line.
use super::*;

// Move the measured lines into the final pass if their available width holds.
// Percentage heights and out-of-flow anchors require a fresh pass.
pub(super) struct MeasuredLines {
    width: f32,
    children: Vec<NodeId>,
    lines: Vec<Vec<crate::FlexLineResolvedItem>>,
    heights: Vec<f32>,
    natural: f32,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn layout(
    tree: &DocumentTree,
    id: NodeId,
    style: &ComputedStyle,
    x: f32,
    y: f32,
    width: f32,
    definite: Option<f32>,
    intrinsic: &BTreeMap<NodeId, IntrinsicWidths>,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    boxes: &mut BTreeMap<NodeId, Rect>,
    positioned: &mut Vec<NodeId>,
    pass: &mut LayoutPass,
) -> (f32, f32) {
    let (reverse_x, reverse_y) = scroll::scroll_direction(style);
    let (gap, cross_gap) = if style.flex_direction == FlexDirection::Row {
        (style.column_gap, style.row_gap)
    } else {
        (style.row_gap, style.column_gap)
    };
    let previous = pass.measured_lines.remove(&id).filter(|r| r.width == width);
    let reused = previous.is_some();
    let mut has_anchors = false;
    let (children, lines, mut heights, mut natural) = if let Some(r) = previous {
        (r.children, r.lines, r.heights, r.natural)
    } else {
        let children = crate::flex_layout::ordered_items(tree, id, styles, |child| {
            has_anchors = true;
            layout_node(
                tree, child, x, y, width, None, intrinsic, styles, boxes, positioned, pass,
            );
        });
        let lines = resolve_rows(&children, style, width, styles, intrinsic, reverse_x, gap);
        let gaps = cross_gap * lines.len().saturating_sub(1) as f32;
        (children, lines, Vec::new(), gaps)
    };
    let edges = style.layout_padding().vertical() + style.border.vertical();
    let definite = definite.map(|h| (style.clamp_height(h, edges) - edges).max(0.));
    let single = definite.filter(|_| !wraps(style));
    let item_x = |i: &crate::FlexLineResolvedItem, margin: f32| {
        x + if reverse_x {
            width - (i.main_offset + i.border_box_size) as f32
        } else {
            i.main_offset as f32
        } - margin
    };
    let specified = |s: &ComputedStyle| {
        s.height
            .or_else(|| s.height_pct.zip(definite).map(|(p, h)| h * p / 100.))
            .map(|h| s.outer_size(h, s.layout_padding().vertical() + s.border.vertical()))
    };
    let mut measured = Vec::new();
    if single.is_some() {
        natural = 0.;
    }
    if single.is_none() && !reused {
        for items in &lines {
            let mut height: f32 = 0.;
            for item in items {
                let child = children[item.index];
                let cs = styles.get(&child);
                let m = cs.map(|s| s.layout_margin()).unwrap_or_default();
                let w = item.border_box_size as f32;
                let fixed = cs.filter(|s| s.display != Display::Table).and_then(|s| {
                    specified(s).map(|h| {
                        s.clamp_height(h, s.layout_padding().vertical() + s.border.vertical())
                    })
                });
                let h = if let Some(h) = fixed {
                    h
                } else if let Some(m) = pass
                    .intrinsic_heights
                    .get(&child)
                    .filter(|m| m.available == w)
                {
                    m.height
                } else {
                    // For a nested row, obtaining its natural height only needs
                    // its line heights. Place its descendants once, at final size.
                    let row = cs.is_some_and(|s| {
                        s.display == Display::Flex
                            && (s.flex_direction == FlexDirection::Row)
                                != s.has_vertical_writing_mode()
                    });
                    let previous = pass.measuring_item;
                    if row {
                        pass.measuring_item = Some(child);
                    }
                    let (r, content) = layout_node(
                        tree,
                        child,
                        item_x(item, m.left),
                        y,
                        width,
                        Some((w, None)),
                        intrinsic,
                        styles,
                        boxes,
                        positioned,
                        pass,
                    );
                    pass.measuring_item = previous;
                    if (!row || !pass.measured_lines.contains_key(&child))
                        && tree.get(child).is_ok_and(|n| !n.children.is_empty())
                    {
                        pass.intrinsic_heights.insert(
                            child,
                            IntrinsicHeight {
                                available: w,
                                width: r.width,
                                height: r.height,
                                content,
                            },
                        );
                    }
                    if !row {
                        measured.resize(item.index + 1, None);
                        measured[item.index] = Some(r);
                    }
                    r.height
                };
                height = height.max(h + m.vertical());
            }
            heights.push(height);
            natural += height;
        }
    }
    if pass.measuring_item == Some(id) && single.is_none() {
        if !has_anchors && !pass.percentage_height_ancestors.contains(&id) {
            pass.measured_lines.insert(
                id,
                MeasuredLines {
                    width,
                    children,
                    lines,
                    heights,
                    natural,
                },
            );
        }
        return (x + width, natural);
    }
    let cross =
        definite.unwrap_or_else(|| (style.clamp_height(natural + edges, edges) - edges).max(0.));
    let (mut cursor, line_gap, extra) =
        flex_line_spacing(style, lines.len(), cross - natural, cross_gap);
    let mut right = x;
    for (index, items) in lines.iter().enumerate() {
        let height = single.unwrap_or_else(|| {
            if extra > 0. && index + 1 == heights.len() {
                cross - cursor
            } else {
                heights[index] + extra
            }
        });
        let line_y = y + if reverse_y {
            cross - cursor - height
        } else {
            cursor
        };
        for item in items {
            let child = children[item.index];
            let cs = styles.get(&child);
            let m = cs.map(|s| s.layout_margin()).unwrap_or_default();
            let assigned = cs.and_then(|s| {
                specified(s).or_else(|| {
                    (s.properties.get("height").is_none_or(|v| v == "auto")
                        && !s.auto_margins[0]
                        && !s.auto_margins[2]
                        && matches!(item_alignment(Some(s), style), "normal" | "stretch"))
                    .then(|| (height - m.vertical()).max(0.))
                })
            });
            let prior = measured.get(item.index).copied().flatten();
            let (rect, base_y) = if let Some(r) = prior.filter(|r| {
                assigned.is_none_or(|h| {
                    r.height == h && !pass.percentage_height_ancestors.contains(&child)
                })
            }) {
                (r, y)
            } else {
                (
                    layout_node(
                        tree,
                        child,
                        item_x(item, m.left),
                        line_y,
                        width,
                        Some((item.border_box_size as f32, assigned)),
                        intrinsic,
                        styles,
                        boxes,
                        positioned,
                        pass,
                    )
                    .0,
                    line_y,
                )
            };
            if single.is_some() {
                natural = natural.max(rect.height + m.vertical());
            }
            right = right.max(rect.right());
            let dy = line_y - base_y
                + flex_cross_offset(
                    cs,
                    style,
                    height - rect.height - m.vertical(),
                    false,
                    reverse_y,
                );
            if dy != 0. {
                shift_subtree(tree, child, 0., dy, boxes);
            }
        }
        cursor += height + line_gap;
    }
    (right, natural)
}

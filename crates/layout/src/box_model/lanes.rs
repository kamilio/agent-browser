//! Grid lanes size tracks in one axis and pack items against the running
//! ends of those tracks in the other axis.
use super::*;
use crate::{GRID_TRACK_MAX_TRACKS, GridResolvedTrack};
use grid::Breadth;

pub(super) fn rows(s: &ComputedStyle) -> bool {
    let value = s
        .properties
        .get("grid-lanes-direction")
        .map(String::as_str)
        .unwrap_or("normal");
    match value.split_ascii_whitespace().next() {
        Some("row") => true,
        Some("column") => false,
        _ => {
            s.properties
                .get("grid-template-rows")
                .is_some_and(|v| v != "none")
                && s.properties
                    .get("grid-template-columns")
                    .is_none_or(|v| v == "none")
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn layout(
    tree: &DocumentTree,
    id: NodeId,
    s: &ComputedStyle,
    x: f32,
    y: f32,
    width: f32,
    height: Option<f32>,
    intrinsic: &HashMap<NodeId, IntrinsicWidths>,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    boxes: &mut BTreeMap<NodeId, Rect>,
    positioned: &mut Vec<NodeId>,
    pass: &mut LayoutPass,
) -> (f32, f32) {
    let rows = rows(s);
    let horizontal = rows == s.has_vertical_writing_mode(); // direction of grid lines' offsets
    let track_space = if horizontal { Some(width) } else { height };
    let fill_space = if horizontal { height } else { Some(width) };
    let template = if rows {
        "grid-template-rows"
    } else {
        "grid-template-columns"
    };
    let (gap, step_gap) = if rows {
        (s.row_gap, s.column_gap)
    } else {
        (s.column_gap, s.row_gap)
    };
    let (mut tracks, mut lines, fit) = s
        .properties
        .get(template)
        .and_then(|v| grid::template_tracks(v, track_space, gap, s.font_size, pass.viewport))
        .unwrap_or_default();
    let inherited = if s.properties.subgrid_axes != 0 {
        pass.subgrids.get(&(id, rows)).cloned()
    } else {
        None
    };
    if let Some(c) = &inherited {
        tracks = c
            .tracks
            .iter()
            .map(|t| grid::Track {
                min: Breadth::Length(t.size as f32),
                max: Breadth::Length(t.size as f32),
            })
            .collect();
        lines = c.lines.clone();
    }
    let mut placement_lines = std::borrow::Cow::Borrowed(lines.as_slice());
    if let Some(v) = s
        .properties
        .get("grid-template-areas")
        .filter(|v| v.as_str() != "none")
    {
        let n = grid::area_lines(v, rows, placement_lines.to_mut()).unwrap_or(0);
        if n > tracks.len() && inherited.is_none() {
            grid::extend_implicit(
                &mut tracks,
                &mut [],
                0,
                n,
                s.properties.get(if rows {
                    "grid-auto-rows"
                } else {
                    "grid-auto-columns"
                }),
                track_space,
                gap,
                s.font_size,
                pass.viewport,
            );
        }
    }
    let explicit = tracks.len();
    let mut first = 0isize;
    let mut end = explicit as isize;
    let children = crate::flex_layout::ordered_items(tree, id, styles, |child| {
        layout_node(
            tree, child, x, y, width, height, None, intrinsic, styles, boxes, positioned, pass,
        );
    });
    let mut items = Vec::with_capacity(children.len());
    for child in children {
        let (start, span) = grid::placement(styles.get(&child), rows, explicit, &placement_lines);
        first = first.min(start.unwrap_or(0));
        end = end.max(start.unwrap_or(0) + span as isize);
        items.push((child, start, span, None));
    }
    if inherited.is_some() {
        first = 0;
        end = explicit as isize;
    }
    if end == first {
        if rows {
            pass.rows.remove(&id);
        } else {
            pass.columns.remove(&id);
        }
        return (x, y);
    }
    let count = ((end - first) as usize).clamp(1, GRID_TRACK_MAX_TRACKS);
    grid::extend_implicit(
        &mut tracks,
        &mut lines,
        first,
        count,
        s.properties.get(if rows {
            "grid-auto-rows"
        } else {
            "grid-auto-columns"
        }),
        track_space,
        gap,
        s.font_size,
        pass.viewport,
    );
    let intrinsic_tracks = tracks
        .iter()
        .any(|t| !matches!((t.min, t.max), (Breadth::Length(_), Breadth::Length(_))));
    let mut contributions = vec![[0f32; 3]; count]; // automatic minimum, min-content, max-content
    let mut occupied = vec![false; count];
    let mut spans = Vec::new();
    let mut auto_span = 0usize;
    for (child, start, span, measured) in &mut items {
        *span = (*span).min(count);
        *start = start.map(|i| (i - first).clamp(0, (count - *span) as isize));
        if !fit.is_empty() {
            if let Some(i) = *start {
                occupied[i as usize..i as usize + *span].fill(true);
            } else {
                auto_span = auto_span.saturating_add(*span);
            }
        }
        if !intrinsic_tracks {
            continue;
        }
        let cs = styles.get(child);
        let margin = cs.map_or_else(Default::default, ComputedStyle::layout_margin);
        let contribution = if horizontal {
            intrinsic[child].max + margin.horizontal()
        } else if let Some(cs) = cs
            && let Some(h) = cs.height
        {
            let edges = cs.border.vertical() + cs.layout_padding().vertical();
            cs.clamp_height(cs.outer_size(h, edges), edges) + margin.vertical()
        } else {
            let w = intrinsic[child].shrink_to_fit((width - margin.horizontal()).max(0.));
            let (r, _) = layout_node(
                tree,
                *child,
                x,
                y,
                width,
                height,
                Some((w, None)),
                intrinsic,
                styles,
                boxes,
                positioned,
                pass,
            );
            *measured = Some(r);
            r.height + margin.vertical()
        };
        let (lo, hi) = start.map_or((0, count), |i| (i as usize, i as usize + *span));
        if start.is_some()
            && cs.is_some_and(|v| v.properties.subgrid_axes != 0)
            && super::subgrid::contributions(
                tree,
                *child,
                s,
                rows,
                &lines,
                (lo, hi),
                gap,
                styles,
                pass.viewport,
                &|id, cs| {
                    if horizontal {
                        Some(grid::column_contribution(cs, intrinsic[&id]))
                    } else {
                        grid::row_contribution(id, cs, boxes, pass)
                    }
                },
                &mut spans,
            )
        {
            continue;
        }
        let min_content = if horizontal && cs.is_none_or(|s| s.width.is_none()) {
            intrinsic[child].min + margin.horizontal()
        } else {
            contribution
        };
        let minimum = cs
            .and_then(|s| {
                if (horizontal && s.width.is_some()) || (!horizontal && s.height.is_some()) {
                    return None;
                }
                let (key, edges, margins, used) = if horizontal {
                    (
                        "min-width",
                        s.layout_padding().horizontal() + s.border.horizontal(),
                        margin.horizontal(),
                        s.min_width,
                    )
                } else {
                    (
                        "min-height",
                        s.layout_padding().vertical() + s.border.vertical(),
                        margin.vertical(),
                        s.min_height,
                    )
                };
                let value = s.properties.get(key)?;
                if value == "auto" {
                    return None;
                }
                let n = if value.contains('%') {
                    crate::evaluate_css_length_math(value, 0., s.font_size, 16., pass.viewport)
                        .unwrap_or(0.)
                } else {
                    used
                };
                Some(s.outer_size(n, edges) + margins)
            })
            .unwrap_or(min_content);
        if *span > 1 && start.is_some() {
            spans.push((lo, hi, [minimum, min_content, contribution]));
            continue;
        }
        for c in &mut contributions[lo..hi] {
            for (v, part) in c.iter_mut().zip([minimum, min_content, contribution]) {
                *v = v.max(((part - gap * (*span - 1) as f32) / *span as f32).max(0.));
            }
        }
    }
    grid::distribute_spans(&mut contributions, &mut spans, &tracks, gap);
    // Empty auto-fit tracks collapse together with their adjacent gutters.
    let direction = s
        .properties
        .get("grid-lanes-direction")
        .map(String::as_str)
        .unwrap_or("normal");
    let backwards = direction.contains("track-reverse");
    // The automatic spans reserve a contiguous range from the flow start,
    // even where that range overlaps an explicitly positioned item.
    let reserved = auto_span.min(count);
    if backwards {
        occupied[count - reserved..].fill(true);
    } else {
        occupied[..reserved].fill(true);
    }
    let collapsed: Vec<_> = (0..count)
        .map(|i| !occupied[i] && i >= (-first) as usize && fit.contains(&(i - (-first) as usize)))
        .collect();
    let content_align = s
        .properties
        .get(if rows {
            "align-content"
        } else {
            "justify-content"
        })
        .map(String::as_str)
        .unwrap_or("normal");
    let flow_align = |v| match v {
        "flow-start" if backwards => "end",
        "flow-end" if backwards => "start",
        "flow-start" => "start",
        "flow-end" => "end",
        _ => v,
    };
    let resolved = inherited.as_ref().map_or_else(
        || {
            grid::size_tracks(
                &tracks,
                &contributions,
                &collapsed,
                track_space,
                gap,
                flow_align(content_align),
            )
        },
        |c| c.tracks.clone(),
    );
    let total = |t: &GridResolvedTrack| (t.offset + t.size) as f32;
    let extent = total(resolved.last().unwrap());
    let (rx, ry) = scroll::scroll_direction(s);
    let reverse_track = if horizontal { rx } else { ry };
    let reverse_fill = (if horizontal { ry } else { rx }) ^ direction.contains("fill-reverse");
    let tolerance = match s.properties.get("fit-tolerance").map(String::as_str) {
        Some("infinite") => f32::INFINITY,
        Some(v) if v != "normal" => crate::length_dimension(
            v,
            Some(track_space.unwrap_or(extent)),
            s.font_size,
            16.,
            pass.viewport,
        )
        .or_else(|| {
            crate::evaluate_css_length_math(
                v,
                track_space.unwrap_or(extent),
                s.font_size,
                16.,
                pass.viewport,
            )
        })
        .unwrap_or(0.)
        .max(0.),
        _ => s.font_size,
    };
    // Collapsed tracks cannot participate in a placement window, even with infinite tolerance.
    let mut ends: Vec<_> = collapsed
        .iter()
        .map(|&empty| if empty { f32::INFINITY } else { 0. })
        .collect();
    let mut windows = Vec::new();
    let mut highest = std::collections::VecDeque::<usize>::new();
    let mut cursor = if backwards { count - 1 } else { 0 };
    let mut flip = Vec::new();
    let mut max_end = 0f32;
    for (child, fixed, span, measured) in items {
        let cs = styles.get(&child);
        let (start, run) = if let Some(i) = fixed {
            let i = i as usize;
            (i, ends[i..i + span].iter().copied().fold(0., f32::max))
        } else {
            // Scan overlapping spans once; each endpoint enters and leaves the deque once.
            let runs = if span == 1 {
                &ends
            } else {
                windows.clear();
                highest.clear();
                for (i, &end) in ends.iter().enumerate() {
                    if i >= span && highest.front() == Some(&(i - span)) {
                        highest.pop_front();
                    }
                    while highest.back().is_some_and(|&j| ends[j] <= end) {
                        highest.pop_back();
                    }
                    highest.push_back(i);
                    if i + 1 >= span {
                        windows.push(ends[highest[0]]);
                    }
                }
                &windows
            };
            let threshold = runs.iter().copied().fold(f32::INFINITY, f32::min) + tolerance;
            // At least the first (last for reverse) span tracks were reserved before auto-fit collapse.
            let start = (0..count)
                .find_map(|j| {
                    let i = if backwards {
                        ((cursor + count - j) % count + 1).checked_sub(span)?
                    } else {
                        (cursor + j) % count
                    };
                    runs.get(i)
                        .filter(|n| n.is_finite() && **n <= threshold)
                        .map(|_| i)
                })
                .expect("auto-placed span has a reserved window");
            (start, runs[start])
        };
        cursor = if backwards {
            (start + count - 1) % count
        } else {
            (start + span) % count
        };
        let offset = resolved[start].offset as f32;
        let area = total(&resolved[start + span - 1]) - offset;
        let pos = if reverse_track {
            track_space.unwrap_or(extent) - offset - area
        } else {
            offset
        };
        let (cw, ch) = if horizontal {
            (area, height)
        } else {
            (width, Some(area))
        };
        if let Some(cs) = cs
            && cs.has_percentage_spacing()
        {
            cs.resolve_percentage_spacing(
                if cs.has_vertical_writing_mode() {
                    ch.unwrap_or(0.)
                } else {
                    cw
                },
                pass.viewport,
            );
        }
        if let Some(cs) = cs
            && cs.properties.subgrid_axes != 0
        {
            super::subgrid::inherit(
                pass,
                child,
                cs,
                s,
                rows,
                &resolved,
                &lines,
                (start, start + span),
            );
        }
        let m = cs.map_or_else(Default::default, ComputedStyle::layout_margin);
        let room = (cw - m.horizontal()).max(0.);
        let align = cs
            .and_then(|c| {
                c.properties.get(if horizontal {
                    "justify-self"
                } else {
                    "align-self"
                })
            })
            .filter(|v| v.as_str() != "auto")
            .or_else(|| {
                s.properties.get(if horizontal {
                    "justify-items"
                } else {
                    "align-items"
                })
            })
            .map(String::as_str)
            .unwrap_or("normal");
        let stretch = matches!(align, "normal" | "stretch");
        let mut w = intrinsic[&child].shrink_to_fit(room);
        let mut h = None;
        if let Some(cs) = cs {
            let edges = cs.layout_padding().horizontal() + cs.border.horizontal();
            w = if let Some(spec) = cs.width.or_else(|| cs.width_pct.map(|p| cw * p / 100.)) {
                cs.outer_size(spec, edges)
            } else if horizontal
                && stretch
                && cs.properties.get("width").is_none_or(|v| v == "auto")
            {
                room
            } else {
                w
            };
            w = w
                .min(
                    cs.max_width
                        .map_or(f32::INFINITY, |n| cs.outer_size(n, edges)),
                )
                .max(cs.outer_size(cs.min_width, edges));
            if !horizontal
                && stretch
                && cs.height.is_none()
                && cs.height_pct.is_none()
                && cs.properties.get("height").is_none_or(|v| v == "auto")
            {
                h = Some(
                    (area - m.vertical())
                        .max(cs.layout_padding().vertical() + cs.border.vertical()),
                );
            }
        }
        let (cx, cy) = if horizontal {
            (x + pos, y + run)
        } else {
            (x + run, y + pos)
        };
        let r = if cs.is_none_or(|s| s.properties.subgrid_axes == 0)
            && let Some(r) = measured
            && r.width == w
            && h.is_none_or(|h| h == r.height)
            && !pass.percentage_height_ancestors.contains(&child)
        {
            shift_subtree(tree, child, cx - x, cy - y, boxes);
            r
        } else {
            layout_node(
                tree,
                child,
                cx,
                cy,
                cw,
                ch,
                Some((w, h)),
                intrinsic,
                styles,
                boxes,
                positioned,
                pass,
            )
            .0
        };
        let outer = if horizontal {
            r.height + m.vertical()
        } else {
            r.width + m.horizontal()
        };
        let cross = if horizontal {
            r.width + m.horizontal()
        } else {
            r.height + m.vertical()
        };
        let free = area - cross;
        let delta = match flow_align(align) {
            "center" => free / 2.,
            "end" | "flex-end" if !reverse_track => free,
            "start" | "flex-start" | "normal" | "stretch" if reverse_track => free,
            _ => 0.,
        };
        if delta != 0. {
            shift_subtree(
                tree,
                child,
                if horizontal { delta } else { 0. },
                if horizontal { 0. } else { delta },
                boxes,
            );
        }
        max_end = max_end.max(run + outer);
        ends[start..start + span].fill((run + (outer + step_gap).max(0.)).min(f32::MAX));
        if reverse_fill {
            flip.push((child, run, outer));
        }
    }
    for (child, run, outer) in flip {
        let d = fill_space.unwrap_or(max_end) - 2. * run - outer;
        shift_subtree(
            tree,
            child,
            if horizontal { 0. } else { d },
            if horizontal { d } else { 0. },
            boxes,
        );
    }
    let used = grid::Columns {
        subgrid: inherited.is_some(),
        tracks: resolved,
        lines,
    };
    if rows {
        pass.rows.insert(id, used);
    } else {
        pass.columns.insert(id, std::sync::Arc::new(used));
    }
    if horizontal {
        (x + extent, y + max_end)
    } else {
        (x + max_end, y + extent)
    }
}

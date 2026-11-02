//! A subgrid uses only the parent tracks covered by its grid area. Its
//! own gutters straddle the same grid lines as the parent's gutters.
use super::{grid::Columns, *};
use std::sync::Arc;

pub(crate) fn suffix(value: &str) -> Option<&str> {
    let tail = value.get(7..)?;
    (value[..7].eq_ignore_ascii_case("subgrid")
        && (tail.is_empty() || tail.starts_with('[') || tail.starts_with(char::is_whitespace)))
    .then(|| tail.trim())
}

// Local line-name sets, one per line in the used subgrid. Truncate repetitions
// before allocating: an authored repeat count can be much larger than the span.
pub(crate) fn names(value: &str, count: usize) -> Option<Vec<&str>> {
    use cssparser::{ParseError, Parser};

    fn group<'a>(p: &mut Parser<'a>) -> Result<&'a str, ParseError<()>> {
        p.expect_square_bracket_block()?;
        p.parse_nested_block(|p| {
            let start = p.position();
            while !p.is_exhausted() {
                let ident = p.expect_ident()?;
                if [
                    "span",
                    "auto",
                    "default",
                    "initial",
                    "inherit",
                    "unset",
                    "revert",
                    "revert-layer",
                    "revert-rule",
                ]
                .iter()
                .any(|v| ident.eq_ignore_ascii_case(v))
                {
                    return Err(ParseError::custom(()));
                }
            }
            Ok(p.slice_from(start).trim())
        })
    }
    let mut p = Parser::new(suffix(value)?);
    let mut lines = Vec::new();
    let mut fill = None;
    while !p.is_exhausted() {
        if let Ok(line) = p.try_parse(group) {
            if lines.len() < count {
                lines.push(line);
            }
        } else {
            p.expect_function_matching("repeat").ok()?;
            let (repeats, groups) = p
                .parse_nested_block(|p| {
                    let repeats = if p
                        .try_parse(|p| p.expect_ident_matching("auto-fill"))
                        .is_ok()
                    {
                        None
                    } else {
                        let n = p.expect_integer()?;
                        if n < 1 {
                            return Err(ParseError::custom(()));
                        }
                        Some(n as usize)
                    };
                    p.expect_comma()?;
                    let mut groups = vec![group(p)?];
                    while !p.is_exhausted() {
                        groups.push(group(p)?);
                    }
                    Ok((repeats, groups))
                })
                .ok()?;
            if let Some(n) = repeats {
                let len = (count - lines.len()).min(n.saturating_mul(groups.len()));
                lines.extend(groups.iter().copied().cycle().take(len));
            } else if fill.replace((lines.len(), groups)).is_some() {
                return None;
            }
        }
    }
    if let Some((at, groups)) = fill {
        let len = (count - lines.len()) / groups.len() * groups.len();
        lines.splice(at..at, groups.iter().copied().cycle().take(len));
    }
    lines.resize(count, "");
    Some(lines)
}

fn axis(
    child: &ComputedStyle,
    parent: &ComputedStyle,
    parent_rows: bool,
) -> Option<(bool, bool, bool, bool)> {
    if child.properties.subgrid_axes == 0
        || !matches!(
            child.display,
            Display::Grid | Display::GridLanes | Display::InlineGridLanes
        )
    {
        return None;
    }
    let horizontal = parent_rows == parent.has_vertical_writing_mode();
    let rows = horizontal == child.has_vertical_writing_mode();
    if child.properties.subgrid_axes & (1 << usize::from(rows)) == 0
        || matches!(child.display, Display::GridLanes | Display::InlineGridLanes)
            && lanes::rows(child) != rows
    {
        return None;
    }
    if child.properties.size_containment
        && (child.properties.get("contain").is_some_and(|s| {
            s.split_ascii_whitespace()
                .any(|t| matches!(t, "content" | "strict" | "layout" | "paint"))
        }) || child.properties.get("container-type").is_some_and(|s| {
            s.split_ascii_whitespace()
                .any(|t| matches!(t, "size" | "inline-size"))
        }))
    {
        return None;
    }
    let (px, py) = scroll::scroll_direction(parent);
    let (cx, cy) = scroll::scroll_direction(child);
    let reversed = if horizontal { px != cx } else { py != cy };
    Some((horizontal, rows, reversed, if horizontal { px } else { py }))
}

fn line_names(
    child: &ComputedStyle,
    parent: &ComputedStyle,
    parent_rows: bool,
    rows: bool,
    reversed: bool,
    lines: Option<&[(usize, Arc<str>)]>,
    (a, b): (usize, usize),
) -> Vec<(usize, Arc<str>)> {
    // Automatic placement in lanes cannot depend on the names at the eventual
    // position. The subgrid still uses the track sizes and its own line names.
    let mut parent_names = std::borrow::Cow::Borrowed(lines.unwrap_or_default());
    if lines.is_some()
        && let Some(raw) = parent
            .properties
            .get("grid-template-areas")
            .filter(|v| v.as_str() != "none")
    {
        grid::area_lines(raw, parent_rows, None, parent_names.to_mut());
    }
    let mut used_names: Vec<_> = parent_names
        .iter()
        .filter(|(i, _)| *i >= a && *i <= b)
        .map(|(i, n)| (if reversed { b - i } else { i - a }, n.clone()))
        .collect();
    let raw = child
        .properties
        .get(if rows {
            "grid-template-rows"
        } else {
            "grid-template-columns"
        })
        .unwrap();
    if raw.len() > 7
        && let Some(local) = names(raw, b - a + 1)
    {
        used_names.extend(
            local
                .into_iter()
                .enumerate()
                .filter(|(_, n)| !n.is_empty())
                .map(|(i, n)| (i, Arc::from(n))),
        );
    }
    used_names.sort_by_key(|n| n.0);
    used_names
}

fn edges(child: &ComputedStyle, horizontal: bool, back: bool) -> (f32, f32) {
    let pad = child.layout_padding();
    let m = child.layout_margin();
    let border = child.border;
    let (mut leading, mut trailing) = if horizontal {
        (
            pad.left + m.left + border.left,
            pad.right + m.right + border.right,
        )
    } else {
        (
            pad.top + m.top + border.top,
            pad.bottom + m.bottom + border.bottom,
        )
    };
    if back {
        std::mem::swap(&mut leading, &mut trailing);
    }
    (leading, trailing)
}

pub(super) fn inherit(
    pass: &mut LayoutPass,
    id: NodeId,
    child: &ComputedStyle,
    parent: &ComputedStyle,
    parent_rows: bool,
    tracks: &[crate::GridResolvedTrack],
    lines: Option<&[(usize, Arc<str>)]>,
    (a, b): (usize, usize),
) -> bool {
    let Some((horizontal, rows, reversed, back)) = axis(child, parent, parent_rows) else {
        return false;
    };
    let (leading, trailing) = edges(child, horizontal, back);
    let gap = child
        .properties
        .get(if rows { "row-gap" } else { "column-gap" })
        .filter(|v| v.as_str() != "normal")
        .map(|_| {
            f64::from(if rows {
                child.row_gap
            } else {
                child.column_gap
            })
        });
    let used_names = line_names(child, parent, parent_rows, rows, reversed, lines, (a, b));
    let parent = &tracks[a..b];
    let extent = parent.last().unwrap().offset + parent.last().unwrap().size - parent[0].offset;
    let mut used = Vec::with_capacity(b - a);
    let mut start = leading as f64;
    for (i, t) in parent.iter().enumerate() {
        let end = t.offset + t.size - parent[0].offset;
        let (right, next) = if let Some(n) = parent.get(i + 1) {
            let actual = n.offset - t.offset - t.size;
            let half = (gap.unwrap_or(actual) - actual) * 0.5;
            (end - half, n.offset - parent[0].offset + half)
        } else {
            (extent - trailing as f64, 0.)
        };
        let limit = (extent - trailing as f64).max(leading as f64);
        let from = start.clamp(leading as f64, limit);
        let right = right.clamp(leading as f64, limit);
        used.push(crate::GridResolvedTrack {
            offset: if reversed {
                extent - trailing as f64 - right
            } else {
                from - leading as f64
            },
            size: (right - from).max(0.),
        });
        start = next;
    }
    if reversed {
        used.reverse();
    }
    pass.subgrids.insert(
        (id, rows),
        Arc::new(Columns {
            tracks: used,
            lines: used_names,
            subgrid: true,
        }),
    );
    true
}

// A subgrid's items contribute to the ancestor tracks they occupy. At its
// outside edges include the host's decoration; at internal edges include the
// difference between its gutter and the ancestor gutter on that side.
pub(super) fn contributions(
    tree: &DocumentTree,
    id: NodeId,
    parent: &ComputedStyle,
    parent_rows: bool,
    lines: Option<&[(usize, Arc<str>)]>,
    (a, b): (usize, usize),
    gap: f32,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    viewport: (f32, f32),
    measure: &impl Fn(NodeId, &ComputedStyle) -> Option<[f32; 3]>,
    out: &mut Vec<(usize, usize, [f32; 3])>,
) -> bool {
    let child = &styles[&id];
    let Some((horizontal, rows, reversed, back)) = axis(child, parent, parent_rows) else {
        return false;
    };
    if child.display != Display::Grid {
        return false;
    }
    let count = b - a;
    let mut names = line_names(child, parent, parent_rows, rows, reversed, lines, (a, b));
    let areas = child
        .properties
        .get("grid-template-areas")
        .filter(|v| v.as_str() != "none");
    if let Some(raw) = areas {
        grid::area_lines(raw, rows, Some(count), &mut names);
    }
    let children = &tree.get(id).unwrap().children;
    // With no fixed parent position the children contribute to every lane.
    // Only their span and their relationship to the subgrid edges matter.
    let plan = lines.is_some().then(|| {
        let (key, other_gap) = if rows {
            ("grid-template-columns", child.column_gap)
        } else {
            ("grid-template-rows", child.row_gap)
        };
        let (mut other_count, mut other_names) = child
            .properties
            .get(key)
            .and_then(|v| grid::template_tracks(v, None, other_gap, child.font_size, viewport))
            .map(|(t, n, _)| (t.len(), n))
            .unwrap_or_default();
        if let Some(raw) = areas {
            other_count =
                other_count.max(grid::area_lines(raw, !rows, None, &mut other_names).unwrap_or(0));
        }
        let (explicit, axes) = if rows {
            (
                [count, other_count],
                [names.as_slice(), other_names.as_slice()],
            )
        } else {
            (
                [other_count, count],
                [other_names.as_slice(), names.as_slice()],
            )
        };
        grid_placement::place(children, child, explicit, axes, styles)
    });
    let (gap_key, local_gap) = if rows {
        ("row-gap", child.row_gap)
    } else {
        ("column-gap", child.column_gap)
    };
    let local_gap = if child.properties.get(gap_key).is_none_or(|v| v == "normal") {
        gap
    } else {
        local_gap
    };
    let half = (local_gap - gap) * 0.5;
    let (lead, trail) = edges(child, horizontal, back);
    let begin = out.len();
    for &item in children {
        let (line, span, auto_item) = if let Some(plan) = &plan {
            let Some(area) = plan.area(item) else {
                continue;
            };
            let ((lo, hi), first) = if rows {
                (area.row, plan.first_row)
            } else {
                (area.column, plan.first_column)
            };
            (lo as isize + first, hi - lo, false)
        } else {
            let Some(cs) = styles.get(&item) else {
                continue;
            };
            if cs.display == Display::None
                || matches!(cs.position, Position::Absolute | Position::Fixed)
            {
                continue;
            }
            let (start, span) = grid::placement(Some(cs), rows, count, &names);
            (start.unwrap_or(0), span, start.is_none())
        };
        let lo = line.clamp(0, count as isize - 1) as usize;
        let hi = (line + span as isize).clamp(lo as isize + 1, count as isize) as usize;
        let start = out.len();
        if styles[&item].properties.subgrid_axes == 0
            || !contributions(
                tree,
                item,
                child,
                rows,
                Some(&names),
                (lo, hi),
                local_gap,
                styles,
                viewport,
                measure,
                out,
            )
        {
            let Some(parts) = measure(item, &styles[&item]) else {
                out.truncate(begin);
                return false;
            };
            out.push((lo, hi, parts));
        }
        for (l, r, parts) in &mut out[start..] {
            (*l, *r) = if reversed {
                (b - *r, b - *l)
            } else {
                (a + *l, a + *r)
            };
            let extra = if auto_item && *r - *l < count {
                let outside = lead.max(trail) + half;
                if *r - *l + 1 < count {
                    outside.max(2. * half)
                } else {
                    outside
                }
            } else {
                (if *l == a { lead } else { half }) + (if *r == b { trail } else { half })
            };
            for n in parts {
                *n += extra;
            }
        }
    }
    if count == 1 {
        out.push((a, b, [lead + trail; 3]));
    } else {
        if lead != 0. {
            out.push((a, a + 1, [lead; 3]));
        }
        if trail != 0. {
            out.push((b - 1, b, [trail; 3]));
        }
    }
    true
}

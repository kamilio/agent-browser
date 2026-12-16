//! Grid layout and track sizing shared with grid lanes.
use super::{
    BTreeMap, ComputedStyle, DocumentTree, HashMap, IntrinsicHeight, IntrinsicWidths, LayoutPass,
    NodeId, Rect,
};
use crate::{GRID_TRACK_MAX_TRACKS, GridResolvedTrack, GridTrackDefinition, resolve_grid_tracks};
use std::fmt::Write;

#[derive(Clone, Debug)]
pub(super) struct Columns {
    pub tracks: Vec<GridResolvedTrack>,
    pub(super) subgrid: bool,
    pub(super) lines: Vec<(usize, std::sync::Arc<str>)>,
}

impl Columns {
    fn area(&self, (a, b): (usize, usize), reverse: bool, space: Option<f32>) -> (f32, f32) {
        let low = self.tracks[a].offset;
        let last = &self.tracks[b - 1];
        let high = last.offset + last.size;
        let offset = if reverse {
            space
                .map(f64::from)
                .unwrap_or_else(|| self.tracks.last().map_or(0., |t| t.offset + t.size))
                - high
        } else {
            low
        };
        (offset as f32, (high - low) as f32)
    }
    pub fn css_text(&self) -> String {
        let mut text = String::new();
        let mut lines = self.lines.iter().peekable();
        for i in 0..=self.tracks.len() {
            if lines.peek().is_some_and(|(line, _)| *line == i) {
                text.push('[');
                while let Some((_, names)) = lines.next_if(|(line, _)| *line == i) {
                    text.push_str(names);
                    text.push(' ');
                }
                text.pop();
                text.push_str("] ");
            }
            if let Some(track) = self.tracks.get(i) {
                write!(text, "{}px ", track.size as f32).unwrap();
            }
        }
        text.pop();
        text
    }
}

#[derive(Clone, Copy)]
pub(super) struct RowItem {
    pub id: NodeId,
    pub origin: (f32, f32),
    pub natural: IntrinsicHeight,
    pub cached: bool,
    pub stretch: bool,
    pub move_only: bool,
    last_baseline_alone: bool,
    baseline_shim: Option<f32>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finish_row(
    items: &[RowItem],
    parent: &ComputedStyle,
    dy: f32,
    row_height: f32,
    tree: &DocumentTree,
    intrinsic: &HashMap<NodeId, IntrinsicWidths>,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    boxes: &mut BTreeMap<NodeId, Rect>,
    positioned: &mut Vec<NodeId>,
    pass: &mut LayoutPass,
) {
    for &RowItem {
        id,
        origin,
        natural,
        cached,
        stretch,
        move_only,
        last_baseline_alone,
        baseline_shim,
    } in items
    {
        if move_only {
            if dy != 0. {
                super::shift_subtree(tree, id, 0., dy, boxes);
            }
            continue;
        }
        let style = &styles[&id];
        let edges = style.layout_padding().vertical() + style.border.vertical();
        let height = if stretch {
            style.clamp_height(
                (row_height - style.layout_margin().vertical()).max(0.),
                edges,
            )
        } else if let Some(p) = style.height_pct {
            style.clamp_height(style.outer_size(row_height * p / 100., edges), edges)
        } else {
            natural.height
        };
        let free = row_height - height - style.layout_margin().vertical();
        let dy = dy
            + if let Some(shim) = baseline_shim {
                if alignment(style, parent, false) == "last baseline" {
                    free - shim
                } else {
                    shim
                }
            } else if last_baseline_alone && !style.auto_margins[0] && !style.auto_margins[2] {
                // Grid block-axis layout here is horizontal-tb. A last baseline
                // with no other participant falls back to safe self-end.
                if style.has_vertical_writing_mode() && super::scroll::writing_direction(style).1 {
                    0.
                } else {
                    free.max(0.)
                }
            } else {
                let vertical = parent.has_vertical_writing_mode();
                alignment_offset(
                    style,
                    free,
                    baseline_fallback(alignment(style, parent, vertical)),
                    false,
                    vertical && super::scroll::writing_direction(parent).1,
                )
            };
        // An unchanged border box still becomes a definite containing block
        // for percentage heights once the grid has sized its track.
        if cached
            || height != natural.height
            || (stretch || style.height_pct.is_some())
                && pass.percentage_height_ancestors.contains(&id)
        {
            if !cached && !tree.get(id).unwrap().children.is_empty() {
                pass.intrinsic_heights.insert(id, natural);
            }
            super::layout_node(
                tree,
                id,
                origin.0,
                origin.1 + dy,
                natural.available,
                Some(row_height),
                Some((natural.width, Some(height))),
                intrinsic,
                styles,
                boxes,
                positioned,
                pass,
            );
        } else if dy != 0. {
            super::shift_subtree(tree, id, 0., dy, boxes);
        }
    }
}

// Resolve a logical alignment against the physical axis being laid out.
pub(super) fn alignment<'a>(
    child: &'a ComputedStyle,
    parent: &'a ComputedStyle,
    inline: bool,
) -> &'a str {
    if inline {
        child
            .properties
            .get("justify-self")
            .filter(|v| v.as_str() != "auto")
            .or_else(|| parent.properties.get("justify-items"))
            .map_or("normal", String::as_str)
    } else {
        super::item_alignment(Some(child), parent)
    }
}

// Positional fallback for baseline alignment.
pub(super) fn baseline_fallback(value: &str) -> &str {
    match value {
        "baseline" | "first baseline" => "self-start",
        "last baseline" => "self-end",
        v => v,
    }
}

pub(super) fn alignment_offset(
    style: &ComputedStyle,
    free: f32,
    align: &str,
    horizontal: bool,
    reverse: bool,
) -> f32 {
    if free == 0. {
        return 0.;
    }
    let (a, b) = if horizontal { (3, 1) } else { (0, 2) };
    match (style.auto_margins[a], style.auto_margins[b]) {
        (true, true) => return free.max(0.) / 2.,
        (true, false) => return free.max(0.),
        (false, true) => return 0.,
        _ => {}
    }
    let align = if free < 0. && align.starts_with("safe ") {
        "start"
    } else {
        align
            .trim_start_matches("safe ")
            .trim_start_matches("unsafe ")
    };
    let high = match align {
        "center" => return free / 2.,
        "left" if horizontal => false,
        "right" if horizontal => true,
        "self-start" | "self-end" => {
            let (x, y) = super::scroll::writing_direction(style);
            (if horizontal { x } else { y }) ^ (align == "self-end")
        }
        "end" | "flex-end" | "flow-end" => !reverse,
        _ => reverse,
    };
    if high { free } else { 0. }
}

// A grid template can be shared by many elements in one page. Viewport units
// are constant for the pass; available width, gap and font size can vary.
pub(super) type TrackCache = BTreeMap<String, ([u32; 3], CachedTemplate)>;

type ParsedTemplate = (
    Vec<Track>,
    Vec<(usize, std::sync::Arc<str>)>,
    std::ops::Range<usize>,
);

pub(super) enum CachedTemplate {
    Resolved(std::sync::Arc<Columns>),
    // Different items may size identical definitions differently.
    Parsed(ParsedTemplate),
}

fn simple_track_sizes(tracks: &[Track], width: f32, gap: f32) -> Option<Vec<GridResolvedTrack>> {
    let definitions: Vec<_> = tracks
        .iter()
        .map(|t| match (t.min, t.max) {
            (Breadth::Length(a), Breadth::Length(b)) if a == b => {
                Some(GridTrackDefinition::Fixed(a.into()))
            }
            (Breadth::Auto, Breadth::Flex(n)) => Some(GridTrackDefinition::Flex(n.into())),
            _ => None,
        })
        .collect::<Option<_>>()?;
    resolve_grid_tracks(&definitions, width.into(), gap.into()).ok()
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Breadth {
    Length(f32),
    Auto,
    Min,
    Max,
    Flex(f32),
    Fit(f32),
}
#[derive(Clone, Copy)]
pub(super) struct Track {
    pub min: Breadth,
    pub max: Breadth,
}
impl Track {
    pub const AUTO: Self = Self {
        min: Breadth::Auto,
        max: Breadth::Auto,
    };
    pub fn definite(self) -> Option<f32> {
        match (self.min, self.max) {
            (Breadth::Length(a), Breadth::Length(b)) => Some(a.max(b)),
            (_, Breadth::Length(b)) | (Breadth::Length(b), _) => Some(b),
            _ => None,
        }
    }
}

pub(super) fn template_tracks(
    template: &str,
    space: Option<f32>,
    gap: f32,
    font: f32,
    viewport: (f32, f32),
) -> Option<ParsedTemplate> {
    template_tracks_with_repeat(template, space, gap, font, viewport, None)
}

pub(super) fn template_tracks_with_repeat(
    template: &str,
    space: Option<f32>,
    gap: f32,
    font: f32,
    viewport: (f32, f32),
    intrinsic: Option<
        &mut dyn FnMut(
            &[Track],
            std::ops::Range<usize>,
            &[(usize, std::sync::Arc<str>)],
        ) -> Vec<f32>,
    >,
) -> Option<ParsedTemplate> {
    let width = space.unwrap_or(0.);
    let mut tracks = Vec::new();
    let mut lines = Vec::new();
    let length = |value: &str| {
        if value.contains('(') {
            crate::evaluate_css_length_math(value, width, font, 16., viewport).map(|v| v.max(0.))
        } else if let Some(percent) = value.strip_suffix('%') {
            Some((crate::css_number(percent)? as f64 * f64::from(width) / 100.) as f32)
        } else if crate::css_number(value) == Some(0.) {
            Some(0.)
        } else {
            crate::length_dimension(value, Some(width), font, 16., viewport)
        }
    };
    let parse_track = |token: &str| {
        let breadth = |v: &str| {
            Some(match v.trim() {
                "auto" => Breadth::Auto,
                "min-content" => Breadth::Min,
                "max-content" => Breadth::Max,
                v if v.ends_with("fr") => {
                    Breadth::Flex(crate::css_number(v.strip_suffix("fr")?).filter(|n| *n >= 0.)?)
                }
                v if space.is_none() && v.contains('%') => Breadth::Auto,
                v => Breadth::Length(length(v).filter(|n| n.is_finite() && *n >= 0.)?),
            })
        };
        if let Some(body) = token
            .strip_prefix("minmax(")
            .and_then(|v| v.strip_suffix(')'))
        {
            let (a, b) = body.split_once(',')?;
            let min = breadth(a)?;
            if matches!(min, Breadth::Flex(_)) {
                return None;
            }
            return Some(Track {
                min,
                max: breadth(b)?,
            });
        }
        if let Some(body) = token
            .strip_prefix("fit-content(")
            .and_then(|v| v.strip_suffix(')'))
        {
            let max = if space.is_none() && body.contains('%') {
                Breadth::Max
            } else {
                Breadth::Fit(length(body.trim())?.max(0.))
            };
            return Some(Track {
                min: Breadth::Auto,
                max,
            });
        }
        let max = breadth(token)?;
        Some(Track {
            min: if matches!(max, Breadth::Flex(_)) {
                Breadth::Auto
            } else {
                max
            },
            max,
        })
    };
    fn append(
        mut text: &str,
        parse: &impl Fn(&str) -> Option<Track>,
        repeat_allowed: bool,
        tracks: &mut Vec<Track>,
        lines: &mut Vec<(usize, std::sync::Arc<str>)>,
        auto: &mut Option<(std::ops::Range<usize>, usize, usize, bool)>,
    ) -> Option<()> {
        let start = tracks.len();
        let mut after_names = false;
        while !text.trim_start().is_empty() {
            text = text.trim_start();
            if let Some(rest) = text.strip_prefix('[') {
                let (names, tail) = rest.split_once(']')?;
                if after_names || names.contains('[') {
                    return None;
                }
                let names = names.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
                if !names.is_empty() {
                    lines.push((tracks.len(), names.into()));
                }
                after_names = true;
                text = tail;
                continue;
            }
            after_names = false;
            let mut depth = 0usize;
            let mut end = text.len();
            for (i, ch) in text.char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => depth = depth.checked_sub(1)?,
                    _ if depth == 0 && (ch.is_ascii_whitespace() || ch == '[') => {
                        end = i;
                        break;
                    }
                    _ => {}
                }
            }
            if depth != 0 {
                return None;
            }
            let token = &text[..end];
            text = &text[end..];
            if let Some(body) = token
                .get(..7)
                .filter(|s| s.eq_ignore_ascii_case("repeat("))
                .and_then(|_| token[7..].strip_suffix(')'))
            {
                if !repeat_allowed {
                    return None;
                }
                let (count, pattern) = body.split_once(',')?;
                let repeat = count.trim();
                let automatic = matches!(repeat, "auto-fill" | "auto-fit");
                if automatic && auto.is_some() {
                    return None;
                }
                let count = if automatic {
                    1
                } else {
                    repeat.parse::<usize>().ok()?
                };
                if !(1..=GRID_TRACK_MAX_TRACKS).contains(&count) {
                    return None;
                }
                let first = tracks.len();
                let first_line = lines.len();
                append(pattern, parse, false, tracks, lines, auto)?;
                let n = tracks.len() - first;
                if first + count * n > GRID_TRACK_MAX_TRACKS {
                    return None;
                }
                let last_line = lines.len();
                if automatic {
                    *auto = Some((
                        first..first + n,
                        first_line,
                        last_line,
                        repeat == "auto-fit",
                    ));
                }
                for k in 1..count {
                    tracks.extend_from_within(first..first + n);
                    for j in first_line..last_line {
                        lines.push((lines[j].0 + k * n, lines[j].1.clone()));
                    }
                }
            } else {
                if tracks.len() == GRID_TRACK_MAX_TRACKS {
                    return None;
                }
                let track = parse(&crate::style::ascii_lowercase(token))?;
                tracks.push(track);
            }
        }
        (tracks.len() > start).then_some(())
    }
    if template.len() > 4096 {
        return None;
    }
    let mut auto = None;
    append(
        template,
        &parse_track,
        true,
        &mut tracks,
        &mut lines,
        &mut auto,
    )?;
    let mut fit = 0..0;
    if let Some((range, first_line, last_line, collapse)) = auto {
        let n = range.len();
        let hypothetical = intrinsic
            .filter(|_| space.is_some() && tracks.iter().any(|t| t.definite().is_none()))
            .map(|measure| measure(&tracks, range.clone(), &lines));
        // Apply the same one-pixel floor to every copy, including the first.
        let mut used = gap * (tracks.len() - 1) as f32;
        let mut step = gap * n as f32;
        for (i, track) in tracks.iter().enumerate() {
            let mut size = track
                .definite()
                .unwrap_or_else(|| hypothetical.as_ref().map_or(0., |v| v[i]));
            if range.contains(&i) {
                size = size.max(1.);
                step += size;
            }
            used += size;
        }
        let extra = space
            .map_or(0, |s| ((s - used) / step).floor().max(0.) as usize)
            .min((GRID_TRACK_MAX_TRACKS - tracks.len()) / n);
        if collapse {
            fit = range.start..range.end + extra * n;
        }
        if extra > 0 {
            let pattern = tracks[range.clone()].to_vec();
            tracks.splice(
                range.end..range.end,
                (0..extra).flat_map(|_| pattern.iter().copied()),
            );
            let names = lines[first_line..last_line].to_vec();
            for (idx, _) in &mut lines[last_line..] {
                *idx += extra * n;
            }
            lines.splice(
                last_line..last_line,
                (1..=extra).flat_map(|k| names.iter().map(move |(i, v)| (i + k * n, v.clone()))),
            );
        }
    }
    Some((tracks, lines, fit))
}

// Resolve track minima first. Distribute available space up to growth limits,
// then size flexible tracks and stretch any remaining auto tracks.
pub(super) fn size_tracks(
    tracks: &[Track],
    contributions: &[[f32; 3]],
    collapsed: &[bool],
    space: Option<f32>,
    gap: f32,
    align: &str,
) -> Vec<GridResolvedTrack> {
    let mut base = Vec::with_capacity(tracks.len());
    let mut limits = Vec::with_capacity(tracks.len());
    let mut flex = 0.;
    for ((t, c), &empty) in tracks.iter().zip(contributions).zip(collapsed) {
        if empty {
            base.push(0.);
            limits.push(0.);
            continue;
        }
        let n = match t.min {
            Breadth::Length(n) => n,
            Breadth::Min => c[1],
            Breadth::Max => c[2],
            _ => c[0],
        };
        base.push(n);
        let max = match t.max {
            Breadth::Length(n) => n,
            Breadth::Min => c[1],
            Breadth::Fit(n) => n.min(c[2]),
            Breadth::Flex(fr) => {
                flex += fr;
                n
            }
            _ => c[2],
        };
        limits.push(max.max(n));
    }
    let gaps = gap * (collapsed.iter().filter(|v| !**v).count().saturating_sub(1)) as f32;
    if let Some(space) = space {
        let mut free = (space - gaps - base.iter().sum::<f32>()).max(0.);
        // Water-fill all growing tracks without iterating once per distinct limit.
        let mut caps: Vec<_> = limits
            .iter()
            .zip(&base)
            .map(|(max, min)| max - min)
            .filter(|d| *d > 0.)
            .collect();
        caps.sort_unstable_by(f32::total_cmp);
        let mut level = 0.;
        for (i, &cap) in caps.iter().enumerate() {
            let active = (caps.len() - i) as f32;
            let used = free.min((cap - level) * active);
            level += used / active;
            free -= used;
            if free <= 0. {
                break;
            }
        }
        for (n, limit) in base.iter_mut().zip(&limits) {
            *n = (*n + level).min(*limit);
        }
        if free > 0. && flex > 0. {
            let mut available = space - gaps;
            let mut flexible = Vec::new();
            for (i, t) in tracks.iter().enumerate() {
                if let Breadth::Flex(fr) = t.max
                    && !collapsed[i]
                    && fr > 0.
                {
                    flexible.push((base[i] / fr, i, fr));
                } else {
                    available -= base[i];
                }
            }
            flexible.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
            for (min_fr, i, fr) in flexible {
                let unit = available / flex.max(1.);
                if min_fr > unit {
                    available -= base[i];
                    flex -= fr;
                } else {
                    base[i] = fr * unit;
                }
            }
            free = (space - gaps - base.iter().sum::<f32>()).max(0.);
        }
        if free > 0. && matches!(align, "stretch" | "normal") {
            let autos = tracks
                .iter()
                .zip(collapsed)
                .filter(|(t, e)| !**e && t.max == Breadth::Auto)
                .count();
            if autos > 0 {
                for (i, t) in tracks.iter().enumerate() {
                    if !collapsed[i] && t.max == Breadth::Auto {
                        base[i] += free / autos as f32;
                    }
                }
            }
        }
    } else {
        let fraction = tracks
            .iter()
            .zip(contributions)
            .filter_map(|(t, c)| {
                if let Breadth::Flex(fr) = t.max {
                    Some(c[2] / fr.max(1.))
                } else {
                    None
                }
            })
            .fold(0., f32::max);
        for (i, t) in tracks.iter().enumerate() {
            base[i] = if let Breadth::Flex(fr) = t.max {
                base[i].max(fr * fraction)
            } else {
                limits[i]
            };
        }
    }
    let free = space.map_or(0., |s| s - gaps - base.iter().sum::<f32>());
    let active = collapsed.iter().filter(|v| !**v).count();
    let (mut pos, spacing) = match align {
        "center" => (free / 2., gap),
        "end" | "flex-end" => (free, gap),
        "space-between" if active > 1 && free > 0. => (0., gap + free / (active - 1) as f32),
        "space-around" if active > 0 && free > 0. => {
            (free / (2 * active) as f32, gap + free / active as f32)
        }
        "space-evenly" if free > 0. => {
            (free / (active + 1) as f32, gap + free / (active + 1) as f32)
        }
        _ => (0., gap),
    };
    let mut seen = false;
    base.into_iter()
        .zip(collapsed)
        .map(|(n, &empty)| {
            if !empty && seen {
                pos += spacing;
            }
            seen |= !empty;
            let t = GridResolvedTrack {
                offset: pos as f64,
                size: n as f64,
            };
            pos += n;
            t
        })
        .collect()
}

pub(super) fn resolve_rows(
    s: &ComputedStyle,
    height: Option<f32>,
    rows: impl ExactSizeIterator<Item = f32> + Clone,
    viewport: (f32, f32),
) -> Columns {
    let align = s
        .properties
        .get("align-content")
        .map_or("normal", String::as_str);
    let template = s
        .properties
        .get("grid-template-rows")
        .filter(|v| v.as_str() != "none");
    let implicit = s.properties.get("grid-auto-rows");
    if template.is_none()
        && implicit.is_none_or(|s| s == "auto")
        && matches!(align, "normal" | "stretch")
    {
        let natural = rows.clone().sum::<f32>() + s.row_gap * rows.len().saturating_sub(1) as f32;
        let share = (height.unwrap_or(natural) - natural).max(0.) / rows.len().max(1) as f32;
        let mut offset = 0.;
        let tracks = rows
            .map(|natural| {
                let size = natural + share;
                let track = GridResolvedTrack {
                    offset: offset as f64,
                    size: size as f64,
                };
                offset += size + s.row_gap;
                track
            })
            .collect();
        return Columns {
            subgrid: false,
            tracks,
            lines: Vec::new(),
        };
    }
    let parse = |v: &String| template_tracks(v, height, s.row_gap, s.font_size, viewport);
    let (mut defs, mut lines, fit) = template.and_then(parse).unwrap_or_default();
    let count = defs.len().max(rows.len());
    extend_implicit(
        &mut defs,
        &mut lines,
        0,
        count,
        implicit,
        height,
        s.row_gap,
        s.font_size,
        viewport,
    );
    let mut contributions = vec![[0.; 3]; count];
    let occupied = rows.len();
    for (c, h) in contributions.iter_mut().zip(rows) {
        *c = [h; 3];
    }
    let collapsed: Vec<_> = (0..count)
        .map(|i| i >= occupied && fit.contains(&i))
        .collect();
    let tracks = size_tracks(&defs, &contributions, &collapsed, height, s.row_gap, align);
    Columns {
        tracks,
        lines,
        subgrid: false,
    }
}

// Named areas establish explicit tracks and implicit start/end line names.
pub(super) fn area_lines(
    raw: &str,
    rows: bool,
    limit: Option<usize>,
    names: &mut Vec<(usize, std::sync::Arc<str>)>,
) -> Option<usize> {
    let ([h, width], areas) = crate::grid_template::areas(raw, |_, _, _| {})?;
    if h.max(width) > GRID_TRACK_MAX_TRACKS {
        return None;
    }
    // Areas may name the edge of a subgrid, but cannot extend its axis.
    let limit = limit.unwrap_or(GRID_TRACK_MAX_TRACKS);
    for (name, (r, _)) in areas {
        let i = if rows { 0 } else { 2 };
        names.push((r[i].min(limit), format!("{name}-start").into()));
        names.push(((r[i + 1] + 1).min(limit), format!("{name}-end").into()));
    }
    names.sort_by_key(|n| n.0);
    Some((if rows { h } else { width }).min(limit))
}

// Keep signed line positions until implicit tracks before line 1 are known.
pub(super) fn placement(
    s: Option<&ComputedStyle>,
    rows: bool,
    explicit: usize,
    names: &[(usize, std::sync::Arc<str>)],
) -> (Option<isize>, usize) {
    let get = |name| {
        s.and_then(|s| s.properties.get(name))
            .map(String::as_str)
            .unwrap_or("auto")
    };
    if s.is_none_or(|s| !s.properties.grid_placement) {
        return (None, 1);
    }
    let (a, b) = if rows {
        (get("grid-row-start"), get("grid-row-end"))
    } else {
        (get("grid-column-start"), get("grid-column-end"))
    };
    let bound = GRID_TRACK_MAX_TRACKS as isize;
    let numbered_span = |line: &str| {
        line.strip_prefix("span ")?
            .parse::<isize>()
            .ok()
            .map(|n| n.clamp(1, bound) as usize)
    };
    let end_span = if b == "auto" {
        Some(1)
    } else {
        numbered_span(b)
    };
    if let Some(span) = end_span {
        if a == "auto" {
            return (None, span);
        }
        if let Ok(n) = a.parse::<isize>() {
            let n = n.clamp(-bound, bound);
            return (
                (n != 0).then_some(if n > 0 {
                    n - 1
                } else {
                    explicit as isize + 1 + n
                }),
                span,
            );
        }
        if b == "auto"
            && let Some(span) = numbered_span(a)
        {
            return (None, span);
        }
    }
    fn parse(v: &str, bound: isize) -> (bool, Option<isize>, Option<std::borrow::Cow<'_, str>>) {
        if v == "auto" {
            return (false, None, None);
        }
        let span = v.strip_prefix("span ");
        let rest = span.unwrap_or(v);
        let (first, tail) = rest.split_once(' ').unwrap_or((rest, ""));
        let num = first.parse::<isize>().ok().map(|n| n.clamp(-bound, bound));
        let name = if num.is_some() { tail } else { rest };
        let name = if name.is_empty() {
            None
        } else if name.contains('\\') {
            cssparser::Parser::new(name)
                .expect_ident()
                .ok()
                .map(|v| std::borrow::Cow::Owned(v.to_string()))
        } else {
            Some(std::borrow::Cow::Borrowed(name))
        };
        (span.is_some(), num, name)
    }
    fn has_name(set: &str, name: &str, suffix: &str) -> bool {
        let matches = |word: &str| word.strip_suffix(suffix) == Some(name);
        if matches(set) {
            return true;
        }
        if set.contains('\\') {
            let mut p = cssparser::Parser::new(set);
            while let Ok(word) = p.expect_ident() {
                if matches(word) {
                    return true;
                }
            }
            false
        } else {
            set.split_ascii_whitespace().any(matches)
        }
    }
    fn search(
        names: &[(usize, std::sync::Arc<str>)],
        name: &str,
        n: isize,
        origin: isize,
        last: isize,
    ) -> isize {
        let mut left = n.unsigned_abs().max(1);
        let mut prior = None;
        let mut visit = |entry: &(usize, std::sync::Arc<str>)| {
            let pos = entry.0 as isize;
            if (if n < 0 { pos < origin } else { pos > origin })
                && prior != Some(pos)
                && has_name(&entry.1, name, "")
            {
                prior = Some(pos);
                left -= 1;
                if left == 0 {
                    return Some(pos);
                }
            }
            None
        };
        if n < 0 {
            names
                .iter()
                .rev()
                .find_map(&mut visit)
                .unwrap_or_else(|| origin.min(0) - left as isize)
        } else {
            names
                .iter()
                .find_map(&mut visit)
                .unwrap_or_else(|| origin.max(last) + left as isize)
        }
    }
    let last = explicit as isize;
    let line = |(span, num, name): (bool, Option<isize>, Option<&str>), side: &str| {
        if span {
            return None;
        }
        if let Some(name) = name {
            if num.is_none()
                && let Some((idx, _)) = names.iter().find(|(_, set)| has_name(set, name, side))
            {
                return Some(*idx as isize);
            }
            let n = num.unwrap_or(1);
            return Some(search(
                names,
                name,
                n,
                if n < 0 { last + 1 } else { -1 },
                last,
            ));
        }
        let n = num?;
        (n != 0).then_some(if n > 0 { n - 1 } else { last + 1 + n })
    };
    let (span_a, num_a, name_a) = parse(a, bound);
    let a = (span_a, num_a, name_a.as_deref());
    let i = line(a, "-start");
    if !span_a && let Some(span) = end_span {
        return (i, span);
    }
    let (span_b, num_b, name_b) = parse(b, bound);
    let b = (span_b, num_b, name_b.as_deref());
    let span = |(is_span, num, name): (bool, Option<isize>, Option<&str>),
                anchor: Option<isize>,
                dir: isize| {
        if !is_span {
            return 1;
        }
        let n = num.unwrap_or(1).max(1);
        if let Some(name) = name {
            anchor.map_or(1, |i| {
                i.abs_diff(search(names, name, dir * n, i, last))
                    .clamp(1, GRID_TRACK_MAX_TRACKS)
            })
        } else {
            n as usize
        }
    };
    let j = line(b, "-end");
    match (i, j) {
        (Some(i), Some(j)) => (
            Some(i.min(j)),
            i.abs_diff(j).clamp(1, GRID_TRACK_MAX_TRACKS),
        ),
        (Some(i), None) => (Some(i), span(b, Some(i), 1)),
        (None, Some(j)) => {
            let n = span(a, Some(j), -1);
            (Some(j - n as isize), n)
        }
        _ => (
            None,
            if a.0 {
                span(a, None, 1)
            } else {
                span(b, None, 1)
            },
        ),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn extend_implicit(
    tracks: &mut Vec<Track>,
    lines: &mut [(usize, std::sync::Arc<str>)],
    first: isize,
    count: usize,
    pattern: Option<&String>,
    space: Option<f32>,
    gap: f32,
    font: f32,
    viewport: (f32, f32),
) {
    let explicit = tracks.len();
    if first == 0 && explicit == count {
        return;
    }
    let implicit = pattern.and_then(|v| template_tracks(v, space, gap, font, viewport));
    let def = |i: isize| {
        implicit.as_ref().map_or(Track::AUTO, |p| {
            p.0[i.rem_euclid(p.0.len() as isize) as usize]
        })
    };
    *tracks = (0..count)
        .map(|i| {
            let i = i as isize + first;
            if i < 0 {
                def(i)
            } else {
                tracks
                    .get(i as usize)
                    .copied()
                    .unwrap_or_else(|| def(i - explicit as isize))
            }
        })
        .collect();
    for (n, _) in lines {
        *n += (-first) as usize;
    }
}

pub(super) fn column_contribution(cs: &ComputedStyle, widths: IntrinsicWidths) -> [f32; 3] {
    let margin = cs.layout_margin().horizontal();
    let min = if cs.width.is_some() {
        widths.max
    } else {
        widths.min
    };
    let minimum =
        if cs.width.is_none() && cs.properties.get("min-width").is_some_and(|v| v != "auto") {
            cs.outer_size(
                cs.min_width,
                cs.layout_padding().horizontal() + cs.border.horizontal(),
            )
        } else {
            min
        };
    [minimum + margin, min + margin, widths.max + margin]
}

pub(super) fn row_contribution(
    id: NodeId,
    cs: &ComputedStyle,
    boxes: &BTreeMap<NodeId, Rect>,
    pass: &LayoutPass,
) -> Option<[f32; 3]> {
    let h = if let Some(h) = cs.height {
        let edges = cs.layout_padding().vertical() + cs.border.vertical();
        cs.clamp_height(cs.outer_size(h, edges), edges)
    } else if let Some(m) = pass.intrinsic_heights.get(&id) {
        m.height
    } else {
        boxes.get(&id)?.height
    };
    Some([h + cs.layout_margin().vertical(); 3])
}

// Place items before sizing intrinsic and implicit columns: unlike lanes, an
// auto-placed item contributes only to the columns it actually occupies.
fn item_columns(
    tree: &DocumentTree,
    plan: Option<&super::grid_placement::Placement>,
    parsed: Option<ParsedTemplate>,
    children: &[NodeId],
    s: &ComputedStyle,
    width: Option<f32>,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    intrinsic: &HashMap<NodeId, IntrinsicWidths>,
    baseline_shims: &HashMap<NodeId, (f32, IntrinsicHeight)>,
    viewport: (f32, f32),
    cache: &mut TrackCache,
) -> Option<std::sync::Arc<Columns>> {
    let rows = s.has_vertical_writing_mode();
    let gap = if rows { s.row_gap } else { s.column_gap };
    let template = s
        .properties
        .get(if rows {
            "grid-template-rows"
        } else {
            "grid-template-columns"
        })
        .filter(|v| v.as_str() != "none" && super::subgrid::suffix(v).is_none());
    let pattern = s.properties.get(if rows {
        "grid-auto-rows"
    } else {
        "grid-auto-columns"
    });
    let inflow = || {
        children.iter().filter_map(|id| {
            styles
                .get(id)
                .filter(|cs| {
                    cs.display != super::Display::None
                        && !matches!(
                            cs.position,
                            super::Position::Absolute | super::Position::Fixed
                        )
                })
                .map(|cs| (*id, cs))
        })
    };
    let (mut tracks, mut lines, fit) = if let Some(parsed) = parsed {
        parsed
    } else if let Some(v) = template {
        let simple = plan.is_none()
            && s.properties
                .get("justify-content")
                .is_none_or(|v| matches!(v.as_str(), "normal" | "stretch" | "start"));
        let inputs = [
            width.unwrap_or_default().to_bits(),
            gap.to_bits(),
            s.font_size.to_bits(),
        ];
        if let Some((_, cached)) = cache.get(v).filter(|(prior, _)| simple && inputs == *prior) {
            match cached {
                CachedTemplate::Resolved(columns) => return Some(columns.clone()),
                CachedTemplate::Parsed(template) => template.clone(),
            }
        } else {
            let parsed = template_tracks(v, width, gap, s.font_size, viewport)?;
            if simple {
                let (defs, _, fit) = &parsed;
                if fit.is_empty()
                    && let Some(tracks) = width.and_then(|w| simple_track_sizes(defs, w, gap))
                {
                    let columns = std::sync::Arc::new(Columns {
                        subgrid: false,
                        tracks,
                        lines: parsed.1,
                    });
                    cache.insert(
                        v.clone(),
                        (inputs, CachedTemplate::Resolved(columns.clone())),
                    );
                    return Some(columns);
                }
                cache.insert(v.clone(), (inputs, CachedTemplate::Parsed(parsed.clone())));
            }
            parsed
        }
    } else {
        Default::default()
    };
    let first = plan.map_or(0, |p| p.first_column);
    let count = plan.map_or_else(
        || tracks.len().max(usize::from(inflow().next().is_some())),
        |p| p.columns,
    );
    if count == 0 {
        return None;
    }
    extend_implicit(
        &mut tracks,
        &mut lines,
        first,
        count,
        pattern,
        width,
        gap,
        s.font_size,
        viewport,
    );
    let mut contributions = vec![[0.; 3]; count];
    let mut collapsed: Vec<_> = (0..count)
        .map(|i| usize::try_from(i as isize + first).is_ok_and(|i| fit.contains(&i)))
        .collect();
    // With definite minima, fixed and flexible maxima do not depend on
    // items. Auto-fit still needs their placement to find empty tracks.
    let intrinsic_tracks = tracks.iter().any(|t| {
        !matches!(
            (t.min, t.max),
            (Breadth::Length(_), Breadth::Length(_) | Breadth::Flex(_))
        )
    });
    if intrinsic_tracks || !fit.is_empty() {
        let mut cursor = 0;
        let mut spans = Vec::new();
        for (id, cs) in inflow() {
            let (a, b) = plan.map_or_else(|| (cursor, cursor + 1), |p| p.area(id).unwrap().column);
            cursor = if b == count { 0 } else { b };
            collapsed[a..b].fill(false);
            if !intrinsic_tracks {
                continue;
            }
            let widths = intrinsic[&id];
            if widths.empty_subgrid_width {
                continue;
            }
            if cs.properties.subgrid_axes != 0
                && super::subgrid::contributions(
                    tree,
                    id,
                    s,
                    rows,
                    Some(&lines),
                    (a, b),
                    gap,
                    styles,
                    viewport,
                    &|item, cs| Some(column_contribution(cs, intrinsic[&item])),
                    &mut spans,
                )
            {
                continue;
            }
            let shim = baseline_shims.get(&id).map_or(0., |(shim, _)| *shim);
            let parts = column_contribution(cs, widths).map(|n| n + shim);
            if b - a == 1 {
                for (v, n) in contributions[a].iter_mut().zip(parts) {
                    *v = f32::max(*v, n);
                }
            } else {
                spans.push((a, b, parts));
            }
        }
        distribute_spans(&mut contributions, &mut spans, &tracks, gap);
    }
    let align = s
        .properties
        .get(if rows {
            "align-content"
        } else {
            "justify-content"
        })
        .map_or("normal", String::as_str);
    let tracks = size_tracks(&tracks, &contributions, &collapsed, width, gap, align);
    Some(std::sync::Arc::new(Columns {
        subgrid: false,
        tracks,
        lines,
    }))
}

pub(super) fn distribute_spans(
    contributions: &mut [[f32; 3]],
    spans: &mut [(usize, usize, [f32; 3])],
    tracks: &[Track],
    gap: f32,
) {
    spans.sort_by_key(|(a, b, _)| b - a);
    for &(a, b, parts) in spans.iter() {
        for (k, n) in parts.into_iter().enumerate() {
            let mut used = gap * (b - a - 1) as f32;
            let mut growing = 0;
            for i in a..b {
                if let (Breadth::Length(min), Breadth::Length(max)) = (tracks[i].min, tracks[i].max)
                {
                    used += min.max(max);
                } else {
                    used += contributions[i][k];
                    growing += 1;
                }
            }
            if used < n && growing > 0 {
                for i in a..b {
                    if !matches!(
                        (tracks[i].min, tracks[i].max),
                        (Breadth::Length(_), Breadth::Length(_))
                    ) {
                        contributions[i][k] += (n - used) / growing as f32;
                    }
                }
            }
        }
    }
}

pub(super) fn placed_rows(
    tree: &DocumentTree,
    boxes: &BTreeMap<NodeId, Rect>,
    pass: &LayoutPass,
    style: &ComputedStyle,
    height: Option<f32>,
    plan: &super::grid_placement::Placement,
    parsed: Option<ParsedTemplate>,
    items: &[RowItem],
    styles: &BTreeMap<NodeId, ComputedStyle>,
    viewport: (f32, f32),
) -> Columns {
    // Column placement alone does not require the general row sizing
    // algorithm. A single implicit auto row takes the largest item height.
    let vertical = style.has_vertical_writing_mode();
    if !vertical
        && plan.rows == 1
        && style.properties.get("grid-template-rows").is_none()
        && style.properties.get("grid-auto-rows").is_none()
        && items.iter().all(|i| {
            let cs = &styles[&i.id];
            cs.properties.subgrid_axes & (if cs.has_vertical_writing_mode() { 1 } else { 2 }) == 0
        })
    {
        let natural = items
            .iter()
            .map(|i| {
                i.natural.height
                    + styles[&i.id].layout_margin().vertical()
                    + i.baseline_shim.unwrap_or(0.)
            })
            .fold(0., f32::max);
        return resolve_rows(style, height, std::iter::once(natural), viewport);
    }
    let gap = if vertical {
        style.column_gap
    } else {
        style.row_gap
    };
    let (mut defs, mut lines, fit) = parsed.unwrap_or_default();
    extend_implicit(
        &mut defs,
        &mut lines,
        plan.first_row,
        plan.rows,
        style.properties.get(if vertical {
            "grid-auto-columns"
        } else {
            "grid-auto-rows"
        }),
        height,
        gap,
        style.font_size,
        viewport,
    );
    let mut collapsed: Vec<_> = (0..plan.rows)
        .map(|i| usize::try_from(i as isize + plan.first_row).is_ok_and(|n| fit.contains(&n)))
        .collect();
    let mut contributions = vec![[0.; 3]; plan.rows];
    let mut spans = Vec::new();
    for item in items {
        let (a, b) = plan.area(item.id).unwrap().row;
        let h = item.natural.height
            + styles[&item.id].layout_margin().vertical()
            + item.baseline_shim.unwrap_or(0.);
        collapsed[a..b].fill(false);
        if styles[&item.id].properties.subgrid_axes != 0
            && super::subgrid::contributions(
                tree,
                item.id,
                style,
                !vertical,
                Some(&lines),
                (a, b),
                gap,
                styles,
                viewport,
                &|id, cs| row_contribution(id, cs, boxes, pass),
                &mut spans,
            )
        {
            continue;
        }
        if b - a == 1 {
            contributions[a] = [f32::max(h, contributions[a][0]); 3];
        } else {
            spans.push((a, b, [h; 3]));
        }
    }
    distribute_spans(&mut contributions, &mut spans, &defs, gap);
    let align = style
        .properties
        .get(if vertical {
            "justify-content"
        } else {
            "align-content"
        })
        .map_or("normal", String::as_str);
    let tracks = size_tracks(&defs, &contributions, &collapsed, height, gap, align);
    Columns {
        tracks,
        lines,
        subgrid: false,
    }
}

// An empty atomic inline contributes its bottom margin edge in horizontal
// writing, or the center of its margin box in vertical writing.
// Follow in-flow descendants to the first or last such line, clamping the
// baseline at each clipping ancestor. Other line types need font metrics.
fn atomic_line_baseline(
    tree: &DocumentTree,
    id: NodeId,
    last: bool,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    boxes: &BTreeMap<NodeId, Rect>,
) -> Option<f32> {
    let node = tree.get(id).ok()?;
    let rect = boxes.get(&id)?;
    let cs = styles.get(&id)?;
    // These formatting contexts export their own baselines. A vertical line
    // baseline cannot be inferred by following their first/last DOM child.
    if cs.has_vertical_writing_mode()
        && (!matches!(
            cs.display,
            super::Display::Block | super::Display::Inline | super::Display::InlineBlock
        ) || node.tag_name == "fieldset"
            || [
                "columns",
                "column-count",
                "column-width",
                "line-clamp",
                "-webkit-line-clamp",
            ]
            .iter()
            .any(|p| {
                cs.properties
                    .get(*p)
                    .is_some_and(|v| !matches!(v.as_str(), "auto" | "none"))
            }))
    {
        return None;
    }
    let mut children = node.children.iter().filter(|id| {
        styles.get(id).is_some_and(|s| {
            s.display != super::Display::None
                && !matches!(
                    s.position,
                    super::Position::Absolute | super::Position::Fixed
                )
        }) || tree
            .get(**id)
            .is_ok_and(|n| !n.data.trim().is_empty() && n.kind == agent_browser_dom::NodeKind::Text)
    });
    let child = if last {
        children.next_back()
    } else {
        children.next()
    };
    if let Some(child) = child {
        if styles
            .get(child)
            .is_some_and(|s| s.has_vertical_writing_mode() != cs.has_vertical_writing_mode())
        {
            return None;
        }
        let baseline = atomic_line_baseline(tree, *child, last, styles, boxes)?;
        let (overflow, low, high) = if cs.has_vertical_writing_mode() {
            (super::scroll::overflow_axes(cs).0, rect.x, rect.right())
        } else {
            (super::scroll::overflow_axes(cs).1, rect.y, rect.bottom())
        };
        return Some(if overflow != "visible" {
            baseline.clamp(low, high)
        } else {
            baseline
        });
    }
    (cs.display == super::Display::InlineBlock).then(|| {
        let margin = cs.layout_margin();
        if cs.has_vertical_writing_mode() {
            rect.x + (rect.width + margin.right - margin.left) / 2.
        } else {
            rect.bottom() + margin.bottom
        }
    })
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
    auto_width: bool,
    is_rtl: bool,
    intrinsic: &HashMap<NodeId, IntrinsicWidths>,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    boxes: &mut BTreeMap<NodeId, Rect>,
    positioned_nodes: &mut Vec<NodeId>,
    pass: &mut LayoutPass,
) -> (f32, f32) {
    use super::{Display, FlexDirection, Position, layout_node, shift_subtree};
    let node_id = node.id;
    let sizes = intrinsic[&node_id];
    let padding = style.layout_padding();
    let mut children_max_right = inner_x;
    let mut children_max_bottom = inner_y;
    let vertical = style.has_vertical_writing_mode();
    let width = (!(vertical && auto_width)).then_some(inner_avail_w);
    let measuring = pass.measuring_item == Some(node_id);
    let inherited = |rows: bool| {
        if style.properties.subgrid_axes & (1 << usize::from(rows)) != 0 {
            pass.subgrids.get(&(node_id, rows)).cloned()
        } else {
            None
        }
    };
    let subcols = inherited(false);
    let subrows = inherited(true);
    let mut parsed = [None, None];
    let mut plan = (vertical
        || subrows.is_some()
        || subcols.is_some()
        || sizes.placed_items
        || style
            .properties
            .get("grid-template-areas")
            .is_some_and(|s| s != "none")
        || style
            .properties
            .get("grid-auto-flow")
            .is_some_and(|v| v.contains("column") || v.contains("dense")))
    .then(|| {
        let mut axis = |rows: bool, gap, space, sub: &Option<std::sync::Arc<Columns>>| {
            if let Some(sub) = sub {
                return (sub.tracks.len(), sub.lines.clone());
            }
            let name = if rows {
                "grid-template-rows"
            } else {
                "grid-template-columns"
            };
            let slot = &mut parsed[usize::from(rows)];
            *slot = style
                .properties
                .get(name)
                .and_then(|v| template_tracks(v, space, gap, style.font_size, pass.viewport));
            slot.as_ref()
                .map_or_else(Default::default, |(defs, lines, _)| {
                    (
                        defs.len(),
                        if sizes.placed_items {
                            lines.clone()
                        } else {
                            Vec::new()
                        },
                    )
                })
        };
        let (mut nr, mut r) = axis(
            true,
            style.row_gap,
            if vertical { width } else { content_height },
            &subrows,
        );
        let (mut nc, mut c) = axis(
            false,
            style.column_gap,
            if vertical { content_height } else { width },
            &subcols,
        );
        if let Some(v) = style
            .properties
            .get("grid-template-areas")
            .filter(|v| v.as_str() != "none")
        {
            nr = nr.max(area_lines(v, true, subrows.as_ref().map(|_| nr), &mut r).unwrap_or(0));
            nc = nc.max(area_lines(v, false, subcols.as_ref().map(|_| nc), &mut c).unwrap_or(0));
        }
        super::grid_placement::place(&node.children, style, [nr, nc], [&r, &c], styles)
    });
    if let Some(p) = &mut plan {
        for (axis, sub) in [(false, &subcols), (true, &subrows)] {
            if let Some(sub) = sub {
                let n = sub.tracks.len();
                let first = if axis { p.first_row } else { p.first_column };
                for a in p.areas_mut() {
                    let r = if axis { &mut a.row } else { &mut a.column };
                    r.0 = (r.0 as isize + first).clamp(0, n as isize - 1) as usize;
                    r.1 = (r.1 as isize + first).clamp(r.0 as isize + 1, n as isize) as usize;
                }
                if axis {
                    p.first_row = 0;
                    p.rows = n;
                } else {
                    p.first_column = 0;
                    p.columns = n;
                }
            }
        }
    }
    // Placement uses logical grid lines; the sizing passes below measure
    // horizontal space first, then lay out children to measure their heights.
    let (subcols, subrows, reverse_x, reverse_y) = if vertical {
        let p = plan.as_mut().unwrap();
        for area in p.areas_mut() {
            std::mem::swap(&mut area.column, &mut area.row);
        }
        std::mem::swap(&mut p.columns, &mut p.rows);
        std::mem::swap(&mut p.first_column, &mut p.first_row);
        let (x, y) = super::scroll::writing_direction(style);
        (subrows, subcols, x, y)
    } else {
        (subcols, subrows, is_rtl, false)
    };
    // A vertical grid's block-axis baselines affect physical column sizing.
    // Measure only participating items before resolving those tracks, so a
    // clipped baseline can enlarge an intrinsic track as well as move an item.
    let mut column_baselines = HashMap::new();
    if vertical {
        let mut groups = HashMap::<(usize, bool), (f32, usize)>::new();
        let mut measured_boxes = BTreeMap::new();
        let mut measured_positioned = Vec::new();
        for &id in &node.children {
            let Some(cs) = styles.get(&id) else { continue };
            let Some(area) = plan.as_ref().and_then(|p| p.area(id)) else {
                continue;
            };
            let align = alignment(cs, style, false);
            if !cs.has_vertical_writing_mode()
                || cs.auto_margins[1]
                || cs.auto_margins[3]
                || !matches!(align, "baseline" | "first baseline" | "last baseline")
            {
                continue;
            }
            let last = align == "last baseline";
            let margin = cs.layout_margin();
            let assigned = (cs.width.is_none() && cs.width_pct.is_none()).then(|| {
                (
                    intrinsic[&id].shrink_to_fit((inner_avail_w - margin.horizontal()).max(0.)),
                    None,
                )
            });
            let (rect, content) = layout_node(
                tree,
                id,
                0.,
                0.,
                inner_avail_w,
                None,
                assigned,
                intrinsic,
                styles,
                &mut measured_boxes,
                &mut measured_positioned,
                pass,
            );
            let Some(baseline) = atomic_line_baseline(tree, id, last, styles, &measured_boxes)
            else {
                continue;
            };
            let distance = if last ^ reverse_x {
                rect.right() - baseline + margin.right
            } else {
                baseline - rect.x + margin.left
            };
            let edge = if last { area.column.1 } else { area.column.0 };
            groups
                .entry((edge, last))
                .and_modify(|(max, count)| {
                    *max = max.max(distance);
                    *count += 1;
                })
                .or_insert((distance, 1));
            column_baselines.insert(
                id,
                (
                    distance,
                    IntrinsicHeight {
                        available: inner_avail_w,
                        width: rect.width,
                        height: rect.height,
                        content,
                    },
                ),
            );
        }
        column_baselines.retain(|id, (distance, _)| {
            let last = alignment(&styles[id], style, false) == "last baseline";
            let (a, b) = plan.as_ref().unwrap().area(*id).unwrap().column;
            let (edge, count) = groups[&(if last { b } else { a }, last)];
            *distance = edge - *distance;
            count > 1
        });
    }
    let columns = subcols.clone().or_else(|| {
        if plan.is_none()
            && style.properties.get("grid-auto-columns").is_none()
            && style
                .properties
                .get("grid-template-columns")
                .is_none_or(|v| v == "none")
        {
            return None;
        }
        item_columns(
            tree,
            plan.as_ref(),
            parsed[usize::from(vertical)].take(),
            &node.children,
            style,
            width,
            styles,
            intrinsic,
            &column_baselines,
            pass.viewport,
            &mut pass.tracks,
        )
    });
    let inner_avail_w = width.unwrap_or_else(|| {
        columns
            .as_ref()
            .and_then(|c| c.tracks.last())
            .map_or(0., |t| (t.offset + t.size) as f32)
    });
    if vertical && auto_width {
        children_max_right = inner_x + inner_avail_w;
    }
    let cols = columns
        .as_ref()
        .map_or(style.grid_columns.max(1), |c| c.tracks.len());
    let equal_width = ((inner_avail_w - style.column_gap * (cols - 1) as f32) / cols as f32)
        .max(32.)
        .max(sizes.grid_column_min);
    let horizontal_self = if vertical {
        "align-self"
    } else {
        "justify-self"
    };
    let vertical_self = if vertical {
        "justify-self"
    } else {
        "align-self"
    };
    let horizontal_items = style
        .properties
        .get(if vertical {
            "align-items"
        } else {
            "justify-items"
        })
        .map_or("normal", String::as_str);
    let vertical_items = style
        .properties
        .get(if vertical {
            "justify-items"
        } else {
            "align-items"
        })
        .map_or("normal", String::as_str);
    let mut col_idx = 0usize;
    let mut row_y = inner_y;
    let mut row_h = 0.0f32;
    let mut stretch = Vec::<RowItem>::new();
    let mut has_row_baseline = false;
    let mut last_baselines = HashMap::<usize, usize>::new();
    let template = style
        .properties
        .get("grid-template-rows")
        .filter(|v| v.as_str() != "none");
    let implicit = style.properties.get("grid-auto-rows");
    let deferred =
        plan.is_some() || content_height.is_some() || template.is_some() || implicit.is_some();
    // When all row contributions are definite, place each item and its subtree at
    // the final row offset on the first layout. Percentage margins and padding
    // must wait until column widths are applied below.
    let prepared = (deferred && plan.is_none())
        .then(|| {
            let mut heights = Vec::new();
            let mut col = 0;
            let mut h = 0f32;
            for child in &node.children {
                let Some(cs) = styles.get(child) else {
                    continue;
                };
                if cs.display == Display::None
                    || matches!(cs.position, Position::Absolute | Position::Fixed)
                {
                    continue;
                }
                if cs.display == Display::Table
                    || cs.properties.has_stretch_size
                    || cs.has_percentage_spacing()
                {
                    return None;
                }
                let edges = cs.layout_padding().vertical() + cs.border.vertical();
                let outer = cs.clamp_height(cs.outer_size(cs.height?, edges), edges);
                h = h.max(outer + cs.layout_margin().vertical());
                col += 1;
                if col == cols {
                    heights.push(h);
                    h = 0.;
                    col = 0;
                }
            }
            if col != 0 {
                heights.push(h);
            }
            Some(resolve_rows(
                style,
                content_height,
                heights.iter().copied(),
                pass.viewport,
            ))
        })
        .flatten();
    let mut row_idx = 0;
    if let Some(first) = prepared.as_ref().and_then(|r| r.tracks.first()) {
        row_y = inner_y + first.offset as f32;
    }
    let mut measured_rows = Vec::new();
    for &child in &node.children {
        let Some(cs) = styles.get(&child) else {
            continue;
        };
        if cs.display == Display::None {
            boxes.insert(child, Rect::default());
            continue;
        }
        let is_oof = matches!(cs.position, Position::Absolute | Position::Fixed);
        let area = plan.as_ref().and_then(|p| p.area(child));
        let (offset, area_width, cell_avail_w, next_col) = if let Some(c) = &columns {
            let (start, end) = area.map_or((col_idx, col_idx + 1), |area| area.column);
            let first = &c.tracks[start];
            let last = &c.tracks[end - 1];
            let width = (last.offset + last.size - first.offset) as f32;
            (first.offset as f32, width, width, end)
        } else {
            (
                col_idx as f32 * (equal_width + style.column_gap),
                equal_width,
                if cols >= 3 {
                    equal_width.max(200.)
                } else {
                    equal_width
                },
                col_idx + 1,
            )
        };
        let cell_x = if is_oof {
            inner_x - padding.left
        } else if reverse_x {
            if let Some(c) = &subcols {
                // Mirror both edges in the inherited tracks' coordinate space.
                // Subtracting from the rounded content width can shift an edge
                // just below a whole pixel after padding and borders are removed.
                let edge = c.tracks.last().unwrap();
                let end = &c.tracks[next_col - 1];
                inner_x + ((edge.offset + edge.size) - (end.offset + end.size)) as f32
            } else {
                inner_x + inner_avail_w - offset - area_width
            }
        } else {
            inner_x + offset
        };
        if pass.has_percentage_spacing
            && !vertical
            && !is_oof
            && cs.has_percentage_spacing()
            && cs.has_principal_box()
        {
            cs.resolve_percentage_spacing(area_width, pass.viewport);
        }
        let inherited_width = if !is_oof
            && cs.properties.subgrid_axes != 0
            && let Some(c) = &columns
            && let Some(area) = plan.as_ref().and_then(|p| p.area(child))
        {
            super::subgrid::inherit(
                pass,
                child,
                cs,
                style,
                vertical,
                &c.tracks,
                Some(&c.lines),
                area.column,
            )
        } else {
            false
        };
        let margins = cs.layout_margin();
        let raw_align = if inherited_width {
            "stretch"
        } else {
            cs.properties
                .get(horizontal_self)
                .filter(|v| v.as_str() != "auto")
                .map_or(horizontal_items, String::as_str)
        };
        let row_align = cs
            .properties
            .get(vertical_self)
            .filter(|v| v.as_str() != "auto")
            .map_or(vertical_items, String::as_str);
        let align = raw_align
            .trim_start_matches("unsafe ")
            .trim_start_matches("safe ");
        let auto_width = !is_oof && cs.width.is_none() && cs.width_pct.is_none();
        let room = (cell_avail_w - margins.horizontal()).max(0.);
        let assigned = if inherited_width {
            Some((room, None))
        } else if auto_width && !matches!(align, "normal" | "stretch" | "legacy") {
            Some((intrinsic[&child].shrink_to_fit(room), None))
        } else if auto_width
            && matches!(cs.display, Display::Inline | Display::InlineBlock)
            && !cs.auto_margins[1]
            && !cs.auto_margins[3]
            && (align == "stretch"
                || !matches!(
                    tree.get(child).unwrap().tag_name.as_str(),
                    "img"
                        | "canvas"
                        | "video"
                        | "audio"
                        | "iframe"
                        | "input"
                        | "object"
                        | "embed"
                        | "svg"
                ))
        {
            // An in-flow inline grid item is blockified. Its automatic
            // width fills the track under normal/stretch alignment.
            let edges = cs.layout_padding().horizontal() + cs.border.horizontal();
            let w = room
                .min(
                    cs.max_width
                        .map_or(f32::INFINITY, |v| cs.outer_size(v, edges)),
                )
                .max(cs.outer_size(cs.min_width, edges));
            Some((w, None))
        } else {
            None
        };
        let stretchable = !is_oof
            && cs.height.is_none()
            && cs.height_pct.is_none()
            && !cs.auto_margins[0]
            && !cs.auto_margins[2]
            && cs.properties.get("height").is_none_or(|v| v == "auto")
            && match row_align {
                "stretch" => true,
                "normal" => !matches!(
                    tree.get(child).unwrap().tag_name.as_str(),
                    "img" | "canvas" | "video" | "iframe" | "svg" | "object" | "embed"
                ),
                _ => false,
            };
        let nested = stretchable
            && (cs.display == Display::Grid && !cs.has_vertical_writing_mode()
                || cs.display == Display::Flex
                    && (cs.flex_direction == FlexDirection::Row) != cs.has_vertical_writing_mode());
        let cached = pass
            .intrinsic_heights
            .get(&child)
            .filter(|m| m.available == cell_avail_w)
            .copied()
            .or_else(|| {
                // Reuse the baseline measurement when track sizing did not
                // change this item's width. finish_row will place its subtree
                // using the final row height, as for other measured grid items.
                let (_, measured) = column_baselines.get(&child)?;
                (cs.width_pct.is_none()
                    && !cs.has_percentage_spacing()
                    && cs.properties.subgrid_axes == 0
                    && (cs.width.is_some() || assigned.is_some_and(|(w, _)| w == measured.width)))
                .then_some(IntrinsicHeight {
                    available: cell_avail_w,
                    ..*measured
                })
            });
        let (mut child_rect, content) = if let Some(m) = cached {
            let relative = cs.position == Position::Relative;
            let dx = margins.left + if relative { cs.left.unwrap_or(0.) } else { 0. };
            let dy = margins.top + if relative { cs.top.unwrap_or(0.) } else { 0. };
            (
                Rect {
                    x: cell_x + dx,
                    y: row_y + dy,
                    width: m.width,
                    height: m.height,
                },
                m.content,
            )
        } else if measuring
            && !is_oof
            && cs.display != Display::Table
            && let Some(h) = cs.height
        {
            // The width is already assigned to the measured grid.
            // Only this item's outer height can affect its row.
            let edges = cs.layout_padding().vertical() + cs.border.vertical();
            (
                Rect {
                    height: cs.clamp_height(cs.outer_size(h, edges), edges),
                    ..Rect::default()
                },
                0.,
            )
        } else {
            let previous = pass.measuring_item;
            if nested {
                pass.measuring_item = Some(child);
            }
            let measured = layout_node(
                tree,
                child,
                cell_x,
                if is_oof { inner_y - padding.top } else { row_y },
                cell_avail_w,
                None,
                assigned,
                intrinsic,
                styles,
                boxes,
                positioned_nodes,
                pass,
            );
            pass.measuring_item = previous;
            measured
        };
        if !is_oof {
            let mut origin_x = cell_x;
            if !measuring && (reverse_x || align != "normal" || cs.auto_margins[3]) {
                let free = area_width - margins.horizontal() - child_rect.width;
                let dx = if let Some((shim, _)) = column_baselines.get(&child) {
                    if (raw_align == "last baseline") ^ reverse_x {
                        free - shim
                    } else {
                        *shim
                    }
                } else {
                    alignment_offset(cs, free, baseline_fallback(raw_align), true, reverse_x)
                };
                if dx != 0. {
                    if cached.is_none() {
                        shift_subtree(tree, child, dx, 0., boxes);
                    }
                    origin_x += dx;
                    child_rect.x += dx;
                }
            }
            let align_row = reverse_y
                || cs.auto_margins[0]
                || cs.auto_margins[2]
                || !matches!(row_align, "normal" | "stretch" | "start");
            if stretchable || deferred && prepared.is_none() || align_row || cs.height_pct.is_some()
            {
                let natural = IntrinsicHeight {
                    available: cell_avail_w,
                    width: child_rect.width,
                    height: child_rect.height,
                    content,
                };
                if stretchable && (measuring || nested) && cached.is_none() {
                    pass.intrinsic_heights.insert(child, natural);
                }
                if !measuring || plan.is_some() {
                    has_row_baseline |= !vertical
                        && matches!(row_align, "first baseline" | "last baseline" | "baseline");
                    let last_baseline_alone = if align_row && row_align == "last baseline" {
                        let end = plan
                            .as_ref()
                            .and_then(|p| p.area(child))
                            .map_or(row_idx + 1, |a| a.row.1);
                        if let Some(&prior) = last_baselines.get(&end) {
                            stretch[prior].last_baseline_alone = false;
                            false
                        } else {
                            last_baselines.insert(end, stretch.len());
                            true
                        }
                    } else {
                        false
                    };
                    stretch.push(RowItem {
                        last_baseline_alone,
                        baseline_shim: None,
                        id: child,
                        origin: (origin_x, row_y),
                        stretch: stretchable,
                        move_only: !stretchable
                            && !align_row
                            && cs.height_pct.is_none()
                            && cached.is_none(),
                        cached: cached.is_some() || nested,
                        natural,
                    });
                }
            }
            let outer_height = child_rect.height + margins.vertical();
            row_h = row_h.max(outer_height);
            children_max_right = children_max_right.max(child_rect.right());
            children_max_bottom = children_max_bottom.max(row_y + outer_height);
            col_idx = next_col;
            if plan.is_some() {
                col_idx = 0;
            } else if col_idx >= cols {
                col_idx = 0;
                if let Some(rows) = &prepared {
                    if !stretch.is_empty() {
                        finish_row(
                            &stretch,
                            style,
                            0.,
                            rows.tracks[row_idx].size as f32,
                            tree,
                            intrinsic,
                            styles,
                            boxes,
                            positioned_nodes,
                            pass,
                        );
                        stretch.clear();
                    }
                    row_idx += 1;
                    if let Some(next) = rows.tracks.get(row_idx) {
                        row_y = inner_y + next.offset as f32;
                    }
                } else if deferred {
                    measured_rows.push((row_h, stretch.len()));
                } else {
                    finish_row(
                        &stretch,
                        style,
                        0.,
                        row_h,
                        tree,
                        intrinsic,
                        styles,
                        boxes,
                        positioned_nodes,
                        pass,
                    );
                    stretch.clear();
                }
                if prepared.is_none() {
                    row_idx += 1;
                    row_y += row_h + style.row_gap;
                }
                row_h = 0.0;
            }
        }
    }
    if let Some(plan) = &plan {
        if has_row_baseline {
            // The largest distance from the alignment edge determines each
            // participant's extra intrinsic contribution (its baseline shim).
            let mut groups = HashMap::<(usize, bool), (f32, usize)>::new();
            for item in &mut stretch {
                let cs = &styles[&item.id];
                let align = alignment(cs, style, false);
                if cs.has_vertical_writing_mode()
                    || cs.auto_margins[0]
                    || cs.auto_margins[2]
                    || !matches!(align, "baseline" | "first baseline" | "last baseline")
                {
                    continue;
                }
                let last = align == "last baseline";
                let Some(y) = atomic_line_baseline(tree, item.id, last, styles, boxes) else {
                    continue;
                };
                let rect = boxes[&item.id];
                let margin = cs.layout_margin();
                let distance = if last {
                    rect.bottom() - y + margin.bottom
                } else {
                    y - rect.y + margin.top
                };
                let (a, b) = plan.area(item.id).unwrap().row;
                groups
                    .entry((if last { b } else { a }, last))
                    .and_modify(|(max, count)| {
                        *max = max.max(distance);
                        *count += 1;
                    })
                    .or_insert((distance, 1));
                item.baseline_shim = Some(distance);
            }
            for item in &mut stretch {
                if let Some(distance) = &mut item.baseline_shim {
                    let last = alignment(&styles[&item.id], style, false) == "last baseline";
                    let (a, b) = plan.area(item.id).unwrap().row;
                    let (edge, count) = groups[&(if last { b } else { a }, last)];
                    item.baseline_shim = (count > 1).then_some(edge - *distance);
                }
            }
        }
        let rows = subrows.map_or_else(
            || {
                placed_rows(
                    tree,
                    boxes,
                    pass,
                    style,
                    content_height,
                    plan,
                    parsed[usize::from(!vertical)].take(),
                    &stretch,
                    styles,
                    pass.viewport,
                )
            },
            |r| (*r).clone(),
        );
        if !measuring {
            for item in &stretch {
                let (a, b) = plan.area(item.id).unwrap().row;
                let cs = &styles[&item.id];
                let mut item = *item;
                if cs.properties.subgrid_axes != 0 {
                    if super::subgrid::inherit(
                        pass,
                        item.id,
                        cs,
                        style,
                        !vertical,
                        &rows.tracks,
                        Some(&rows.lines),
                        (a, b),
                    ) {
                        item.stretch = true;
                        item.cached = true;
                        item.move_only = false;
                    }
                }
                let (dy, height) = rows.area((a, b), reverse_y, content_height);
                finish_row(
                    std::slice::from_ref(&item),
                    style,
                    dy,
                    height,
                    tree,
                    intrinsic,
                    styles,
                    boxes,
                    positioned_nodes,
                    pass,
                );
            }
        }
        children_max_bottom = inner_y
            + rows
                .tracks
                .last()
                .map_or(0., |t| (t.offset + t.size) as f32);
        if vertical {
            pass.columns.insert(node_id, std::sync::Arc::new(rows));
        } else if rows.tracks.is_empty() {
            pass.rows.remove(&node_id);
        } else {
            pass.rows.insert(node_id, rows);
        }
    } else if let Some(rows) = prepared {
        if col_idx != 0 && !stretch.is_empty() {
            finish_row(
                &stretch,
                style,
                0.,
                rows.tracks[row_idx].size as f32,
                tree,
                intrinsic,
                styles,
                boxes,
                positioned_nodes,
                pass,
            );
        }
        if let Some(last) = rows.tracks.last() {
            children_max_bottom = inner_y + (last.offset + last.size) as f32;
            pass.rows.insert(node_id, rows);
        } else {
            pass.rows.remove(&node_id);
        }
    } else if deferred {
        if col_idx != 0 {
            measured_rows.push((row_h, stretch.len()));
        }
        let rows = resolve_rows(
            style,
            content_height,
            measured_rows.iter().map(|r| r.0),
            pass.viewport,
        );
        let mut first = 0;
        let mut natural_y = 0.;
        children_max_bottom = inner_y;
        for (t, (natural, end)) in rows.tracks.iter().zip(measured_rows) {
            let dy = t.offset as f32 - natural_y;
            finish_row(
                &stretch[first..end],
                style,
                dy,
                t.size as f32,
                tree,
                intrinsic,
                styles,
                boxes,
                positioned_nodes,
                pass,
            );
            first = end;
            natural_y += natural + style.row_gap;
        }
        if let Some(last) = rows.tracks.last() {
            children_max_bottom += (last.offset + last.size) as f32;
            pass.rows.insert(node_id, rows);
        } else {
            pass.rows.remove(&node_id);
        }
    } else {
        finish_row(
            &stretch,
            style,
            0.,
            row_h,
            tree,
            intrinsic,
            styles,
            boxes,
            positioned_nodes,
            pass,
        );
        pass.rows.remove(&node_id);
    }
    if vertical {
        if let Some(rows) = columns {
            pass.rows
                .insert(node_id, std::sync::Arc::unwrap_or_clone(rows));
        } else {
            pass.rows.remove(&node_id);
        }
    } else if let Some(columns) = columns {
        pass.columns.insert(node_id, columns);
    } else {
        pass.columns.remove(&node_id);
    }
    (children_max_right, children_max_bottom)
}

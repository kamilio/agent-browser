//! Explicit column sizes for horizontal grids. Intrinsic and implicit tracks
//! need item contributions and placement before their sizes can be resolved.
use super::{
    BTreeMap, ComputedStyle, DocumentTree, HashMap, IntrinsicHeight, IntrinsicWidths, LayoutPass, NodeId,
    Rect,
};
use crate::{GRID_TRACK_MAX_TRACKS, GridResolvedTrack, GridTrackDefinition, resolve_grid_tracks};
use std::fmt::Write;

#[derive(Clone, Debug)]
pub(super) struct Columns {
    pub tracks: Vec<GridResolvedTrack>,
    lines: Vec<(usize, std::sync::Arc<str>)>,
}

impl Columns {
    // Resolve definite lines and spans inside the explicit grid. Negative lines
    // count back from its end, and a span counts tracks rather than gaps.
    pub fn area(&self, style: &crate::ComputedStyle, cursor: usize) -> (usize, usize) {
        let count = self.tracks.len();
        let line = |s: &str| {
            let n = s.parse::<i64>().ok()?;
            let i = if n < 0 {
                (count as i64 + 1).checked_add(n)?
            } else {
                n.checked_sub(1)?
            };
            usize::try_from(i).ok().filter(|&i| i <= count)
        };
        let span = |s: &str| {
            s.strip_prefix("span ")?
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|n| *n > 0)
        };
        let a = style
            .properties
            .get("grid-column-start")
            .map_or("auto", String::as_str);
        let b = style
            .properties
            .get("grid-column-end")
            .map_or("auto", String::as_str);
        if a == "auto" && b == "auto" {
            return (cursor, cursor + 1);
        }
        let start = line(a);
        let end = line(b);
        if let (Some(x), Some(y)) = (start, end)
            && x != y
        {
            return (x.min(y), x.max(y));
        }
        let start = start
            .or_else(|| end.map(|i| i.saturating_sub(span(a).unwrap_or(1))))
            .unwrap_or(cursor)
            .min(count - 1);
        let end = end
            .filter(|&i| i > start)
            .unwrap_or_else(|| start.saturating_add(span(b).or_else(|| span(a)).unwrap_or(1)))
            .min(count);
        (start, end)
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

pub(super) struct StretchItem {
    pub id: NodeId,
    pub origin: (f32, f32),
    pub natural: IntrinsicHeight,
    pub cached: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn stretch_row(
    items: &mut Vec<StretchItem>,
    row_height: f32,
    tree: &DocumentTree,
    intrinsic: &HashMap<NodeId, IntrinsicWidths>,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    boxes: &mut BTreeMap<NodeId, Rect>,
    positioned: &mut Vec<NodeId>,
    pass: &mut LayoutPass,
) {
    for StretchItem {
        id,
        origin,
        natural,
        cached,
    } in items.drain(..)
    {
        let style = &styles[&id];
        let height = style.clamp_height(
            (row_height - style.layout_margin().vertical()).max(0.),
            style.layout_padding().vertical() + style.border.vertical(),
        );
        // An unchanged border box still becomes a definite containing block
        // for percentage heights once the grid has sized its track.
        if cached || height != natural.height || pass.percentage_height_ancestors.contains(&id) {
            if !cached && !tree.get(id).unwrap().children.is_empty() {
                pass.intrinsic_heights.insert(id, natural);
            }
            super::layout_node(
                tree,
                id,
                origin.0,
                origin.1,
                natural.available,
                None,
                Some((natural.width, Some(height))),
                intrinsic,
                styles,
                boxes,
                positioned,
                pass,
            );
        }
    }
}

pub(super) fn justify_offset(
    style: &crate::ComputedStyle,
    free: f32,
    align: &str,
    safe: bool,
    rtl: bool,
) -> f32 {
    match (style.auto_margins[3], style.auto_margins[1]) {
        (true, true) => return free.max(0.) / 2.,
        (true, false) => return free.max(0.),
        (false, true) => return 0.,
        _ => {}
    }
    let self_start_right = || {
        if style.has_vertical_writing_mode() {
            style
                .properties
                .get("writing-mode")
                .is_some_and(|m| matches!(m.as_str(), "vertical-rl" | "sideways-rl"))
        } else {
            style
                .properties
                .get("direction")
                .is_some_and(|v| v == "rtl")
        }
    };
    let align = if safe && free < 0. { "start" } else { align };
    let right = match align {
        "center" => return free / 2.,
        "left" => false,
        "right" => true,
        "self-start" => self_start_right(),
        "self-end" => !self_start_right(),
        "end" | "flex-end" => !rtl,
        _ => rtl,
    };
    if right { free } else { 0. }
}

// A grid template can be shared by many elements in one page. Viewport units
// are constant for the pass; available width, gap and font size can vary.
#[derive(Default)]
pub(super) struct TrackCache {
    templates: BTreeMap<String, ([u32; 3], Option<std::sync::Arc<Columns>>)>,
}

impl TrackCache {
    pub(super) fn resolve(
        &mut self,
        template: &str,
        width: f32,
        gap: f32,
        font: f32,
        viewport: (f32, f32),
    ) -> Option<std::sync::Arc<Columns>> {
        let inputs = [width.to_bits(), gap.to_bits(), font.to_bits()];
        if let Some((prior, columns)) = self.templates.get(template)
            && *prior == inputs
        {
            return columns.clone();
        }
        let columns = resolve(template, width, gap, font, viewport).map(std::sync::Arc::new);
        self.templates
            .insert(template.to_owned(), (inputs, columns.clone()));
        columns
    }
}

pub(super) fn resolve(
    template: &str,
    width: f32,
    gap: f32,
    font: f32,
    viewport: (f32, f32),
) -> Option<Columns> {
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
    fn append(
        mut text: &str,
        length: &impl Fn(&str) -> Option<f32>,
        repeat_allowed: bool,
        tracks: &mut Vec<GridTrackDefinition>,
        lines: &mut Vec<(usize, std::sync::Arc<str>)>,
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
                let count = count.trim().parse::<usize>().ok()?;
                if !(1..=GRID_TRACK_MAX_TRACKS).contains(&count) {
                    return None;
                }
                let first = tracks.len();
                let first_line = lines.len();
                append(pattern, length, false, tracks, lines)?;
                let n = tracks.len() - first;
                if first + count * n > GRID_TRACK_MAX_TRACKS {
                    return None;
                }
                let last_line = lines.len();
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
                let token = token.to_ascii_lowercase();
                let track = if let Some(fr) = token.strip_suffix("fr") {
                    GridTrackDefinition::Flex(crate::css_number(fr)? as f64)
                } else {
                    GridTrackDefinition::Fixed(length(&token)? as f64)
                };
                tracks.push(track);
            }
        }
        (tracks.len() > start).then_some(())
    }
    if template.len() > 4096 {
        return None;
    }
    append(template, &length, true, &mut tracks, &mut lines)?;
    Some(Columns {
        tracks: resolve_grid_tracks(&tracks, width.into(), gap.into()).ok()?,
        lines,
    })
}

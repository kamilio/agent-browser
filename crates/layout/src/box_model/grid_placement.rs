//! Numeric line placement. Place definite items before auto-placement so a
//! later sibling's reserved cells are already occupied when the cursor runs.
use super::{ComputedStyle, Display, NodeId, Position, grid};
use crate::GRID_TRACK_MAX_TRACKS as MAX;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy, Default)]
pub(super) struct Area {
    pub row: (usize, usize),
    pub column: (usize, usize),
}
pub(super) struct Placement {
    areas: HashMap<NodeId, Area>,
    single: Option<(NodeId, Area)>,
    pub rows: usize,
    pub columns: usize,
    pub first_row: isize,
    pub first_column: isize,
}

impl Placement {
    pub(super) fn area(&self, id: NodeId) -> Option<Area> {
        if let Some((key, area)) = self.single {
            (key == id).then_some(area)
        } else {
            self.areas.get(&id).copied()
        }
    }
    pub(super) fn areas_mut(&mut self) -> impl Iterator<Item = &mut Area> {
        self.single
            .iter_mut()
            .map(|(_, a)| a)
            .chain(self.areas.values_mut())
    }
}

// A bit per cell, allocated only out to the last occupied column in each row.
#[derive(Default)]
struct Cells(Vec<Vec<u64>>);
impl Cells {
    fn visit(&mut self, start: [usize; 2], span: [usize; 2], occupy: bool) -> bool {
        let [r, c] = start;
        let end = c + span[1];
        if occupy && self.0.len() < r + span[0] {
            self.0.resize_with(r + span[0], Vec::new);
        }
        let h = self.0.len().min(r + span[0]);
        for row in self.0.get_mut(r..h).into_iter().flatten() {
            if occupy && row.len() < end.div_ceil(64) {
                row.resize(end.div_ceil(64), 0);
            }
            for w in c / 64..row.len().min(end.div_ceil(64)) {
                let mask =
                    (!0u64 << c.saturating_sub(w * 64)) & (!0u64 >> (64 - (end - w * 64).min(64)));
                if occupy {
                    row[w] |= mask;
                } else if row[w] & mask != 0 {
                    return false;
                }
            }
        }
        true
    }
}

pub(super) fn place(
    children: &[NodeId],
    style: &ComputedStyle,
    explicit: [usize; 2],
    names: [&[(usize, std::sync::Arc<str>)]; 2],
    styles: &BTreeMap<NodeId, ComputedStyle>,
) -> Placement {
    // A single grid item can resolve both axes directly: no other item
    // can reserve a cell or advance its auto-placement cursor.
    if let [id] = children
        && let Some(cs) = styles.get(id)
        && cs.display != Display::None
        && !matches!(cs.position, Position::Absolute | Position::Fixed)
    {
        let axis = |a: usize| {
            let (line, span) = grid::placement(Some(cs), a == 0, explicit[a], names[a]);
            let line = line.unwrap_or(0);
            let first = line.min(0);
            let start = line.max(0).min((MAX - span) as isize) as usize;
            let count = (explicit[a] + (-first) as usize).max(start + span).min(MAX);
            ((start, start + span), first, count)
        };
        let (row, first_row, rows) = axis(0);
        let (column, first_column, columns) = axis(1);
        return Placement {
            areas: HashMap::new(),
            single: Some((*id, Area { row, column })),
            rows,
            columns,
            first_row,
            first_column,
        };
    }
    let flow = style
        .properties
        .get("grid-auto-flow")
        .map_or("row", String::as_str);
    let column = flow.split_ascii_whitespace().any(|v| v == "column");
    let dense = flow.split_ascii_whitespace().any(|v| v == "dense");
    let axes = if column { [1, 0] } else { [0, 1] };
    let mut first = [0isize; 2];
    let mut end = explicit.map(|v| v as isize);
    let mut items = Vec::new();
    for &id in children {
        let Some(cs) = styles.get(&id) else { continue };
        if cs.display == Display::None
            || matches!(cs.position, Position::Absolute | Position::Fixed)
        {
            continue;
        }
        let pos = axes.map(|a| grid::placement(Some(cs), a == 0, explicit[a], names[a]));
        for (i, &a) in axes.iter().enumerate() {
            if let (Some(v), span) = pos[i] {
                first[a] = first[a].min(v);
                end[a] = end[a].max(v + span as isize);
            }
        }
        items.push((
            id,
            cs.properties
                .get("order")
                .and_then(|v| v.parse::<i32>().ok())
                .unwrap_or(0),
            pos,
        ));
    }
    if items.windows(2).any(|w| w[0].1 > w[1].1) {
        items.sort_by_key(|v| v.1);
    }
    let mut count = axes.map(|a| ((end[a] - first[a]) as usize).min(MAX));
    let mut areas = HashMap::with_capacity(items.len());
    // Without spans or explicit positions, every item advances one cell in
    // order. No occupancy bitmap or search is needed, including for dense flow.
    if !items.is_empty() && items.iter().all(|(_, _, pos)| *pos == [(None, 1); 2]) {
        count[1] = count[1].max(1);
        count[0] = count[0].max(items.len().div_ceil(count[1]).min(MAX));
        for (i, (id, _, _)) in items.into_iter().enumerate() {
            let line = [(i / count[1]).min(MAX - 1), i % count[1]];
            let [r, c] = axes.map(|a| line[a]);
            areas.insert(
                id,
                Area {
                    row: (r, r + 1),
                    column: (c, c + 1),
                },
            );
        }
        return Placement {
            single: None,
            areas,
            rows: count[axes[0]],
            columns: count[axes[1]],
            first_row: 0,
            first_column: 0,
        };
    }
    let mut cells = Cells::default();
    let mut cursor = [0; 2];
    let mut locked_end = HashMap::new();
    for phase in 0..3 {
        for &(id, _, pos) in &items {
            let [major, minor] = pos.map(|p| p.0);
            let phase_of_item = if major.is_some() {
                if minor.is_some() { 0 } else { 1 }
            } else {
                2
            };
            if phase_of_item != phase {
                continue;
            }
            let span = pos.map(|p| p.1);
            let line = |i: usize, n: isize| {
                (n - first[axes[i]]).clamp(0, (MAX - span[i]) as isize) as usize
            };
            let mut start;
            if let Some(r) = major {
                let r = line(0, r);
                let c = if let Some(c) = minor {
                    line(1, c)
                } else {
                    let mut c = if dense {
                        0
                    } else {
                        *locked_end.get(&r).unwrap_or(&0)
                    };
                    c = c.min(MAX - span[1]);
                    while c < MAX - span[1] && !cells.visit([r, c], span, false) {
                        c += 1;
                    }
                    locked_end.insert(r, c + span[1]);
                    c
                };
                start = [r, c];
            } else {
                if dense {
                    cursor = [0, 0];
                }
                start = cursor;
                if let Some(c) = minor {
                    let c = line(1, c);
                    if c < start[1] {
                        start[0] += 1;
                    }
                    start[1] = c;
                }
                loop {
                    if start[1] + span[1] > count[1] {
                        start[1] = 0;
                        start[0] += 1;
                    }
                    start[0] = start[0].min(MAX - span[0]);
                    if cells.visit(start, span, false) {
                        break;
                    }
                    if minor.is_some() {
                        if start[0] == MAX - span[0] {
                            break;
                        }
                        start[0] += 1;
                    } else if start[0] == MAX - span[0] && start[1] + span[1] >= count[1] {
                        break;
                    } else {
                        start[1] += 1;
                    }
                }
                cursor = start;
            }
            cells.visit(start, span, true);
            let ranges = [
                (start[0], start[0] + span[0]),
                (start[1], start[1] + span[1]),
            ];
            for i in 0..2 {
                count[i] = count[i].max(ranges[i].1);
            }
            areas.insert(
                id,
                Area {
                    row: ranges[axes[0]],
                    column: ranges[axes[1]],
                },
            );
        }
        // Auto-placed spans must fit in the minor axis before the cursor runs.
        if phase == 1 {
            for (_, _, pos) in &items {
                count[1] = count[1].max(pos[1].1);
            }
        }
    }
    Placement {
        single: None,
        areas,
        rows: count[axes[0]],
        columns: count[axes[1]],
        first_row: first[0],
        first_column: first[1],
    }
}

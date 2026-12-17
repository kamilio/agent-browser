//! CSS table fixup creates layout boxes without inserting nodes into the DOM.
use std::collections::BTreeMap;

use agent_browser_dom::{DocumentTree, NodeId};

use crate::Position;
use crate::flex_layout::IntrinsicWidths;
use crate::{ComputedStyle, Display, TableSlotCellInput, TableSlotGroupInput, TableSlotRowInput};

pub(crate) struct AnonymousCell<'a> {
    pub children: &'a [NodeId],
    pub parent: NodeId,
}

impl AnonymousCell<'_> {
    pub fn intrinsic_widths(
        &self,
        tree: &DocumentTree,
        styles: &BTreeMap<NodeId, ComputedStyle>,
        intrinsic: &BTreeMap<NodeId, IntrinsicWidths>,
    ) -> IntrinsicWidths {
        let mut size = IntrinsicWidths::default();
        let mut inline_max = 0.;
        let mut pending_space = false;
        for id in self.children {
            let Ok(node) = tree.get(*id) else { continue };
            let cs = styles.get(id);
            if cs.is_some_and(|s| {
                s.display == Display::None
                    || matches!(s.position, Position::Absolute | Position::Fixed)
            }) {
                continue;
            }
            if !node.kind.is_text() && cs.is_none() {
                continue;
            }
            if node.kind.is_text() {
                pending_space |= node.data.starts_with(char::is_whitespace);
                if node.data.trim().is_empty() {
                    continue;
                }
            }
            let contribution = intrinsic.get(id).copied().unwrap_or_default();
            let margin = cs.map_or(0., |s| s.margin.horizontal());
            let inline = tree.get(*id).is_ok_and(|n| n.kind.is_text())
                || cs.is_some_and(|s| matches!(s.display, Display::Inline | Display::InlineBlock));
            if inline {
                // Use the same collapsed inter-node space as ordinary flow.
                // Leading/trailing whitespace does not widen the cell.
                if pending_space && inline_max > 0. {
                    inline_max += 4.;
                }
                inline_max += contribution.max + margin;
                size.max = size.max.max(inline_max);
                pending_space = node.kind.is_text() && node.data.ends_with(char::is_whitespace);
            } else {
                inline_max = 0.;
                pending_space = false;
                size.max = size.max.max(contribution.max + margin);
            }
            let min = if cs.is_some_and(|s| s.display != Display::Inline && s.width.is_some()) {
                contribution.max
            } else {
                contribution.min
            };
            size.min = size.min.max(min + margin);
        }
        size
    }
}

pub(crate) struct TableStructure<'a> {
    pub groups: Vec<TableSlotGroupInput>,
    pub captions: Vec<NodeId>,
    // The first content node identifies an anonymous cell in the slot algorithm.
    // Its rectangle remains the content node's rectangle, never the cell's area.
    pub anonymous_cells: BTreeMap<NodeId, AnonymousCell<'a>>,
}

pub(crate) fn ignored(
    tree: &DocumentTree,
    id: NodeId,
    styles: &BTreeMap<NodeId, ComputedStyle>,
) -> bool {
    let Ok(node) = tree.get(id) else { return true };
    if node.kind.is_text() {
        return node
            .data
            .trim_matches([' ', '\t', '\n', '\r', '\u{c}'])
            .is_empty();
    }
    styles
        .get(&id)
        .is_none_or(|style| style.display == Display::None)
}

fn group(display: Display) -> bool {
    matches!(
        display,
        Display::TableRowGroup | Display::TableHeaderGroup | Display::TableFooterGroup
    )
}

impl<'a> TableStructure<'a> {
    pub fn new(
        tree: &'a DocumentTree,
        table: NodeId,
        children: &'a [NodeId],
        styles: &BTreeMap<NodeId, ComputedStyle>,
    ) -> Self {
        let mut result = Self {
            groups: Vec::new(),
            captions: Vec::new(),
            anonymous_cells: BTreeMap::new(),
        };
        let mut index = 0;
        while index < children.len() {
            let child = children[index];
            if ignored(tree, child, styles) {
                index += 1;
                continue;
            }
            let display = styles.get(&child).map_or(Display::Inline, |s| s.display);
            if display == Display::TableCaption {
                result.captions.push(child);
                index += 1;
            } else if group(display) {
                let rows = result.rows(tree, child, &tree.get(child).unwrap().children, styles);
                result.groups.push(TableSlotGroupInput {
                    id: child.0 as usize,
                    rows,
                });
                index += 1;
            } else {
                let start = index;
                index += 1;
                while index < children.len() {
                    if styles
                        .get(&children[index])
                        .is_some_and(|s| group(s.display) || s.display == Display::TableCaption)
                    {
                        break;
                    }
                    index += 1;
                }
                let rows = result.rows(tree, table, &children[start..index], styles);
                result.groups.push(TableSlotGroupInput { id: 0, rows });
            }
        }
        // Additional header/footer groups retain ordinary body-group order.
        let header = result.groups.iter().position(|g| {
            styles
                .get(&NodeId(g.id as u64))
                .is_some_and(|s| s.display == Display::TableHeaderGroup)
        });
        let footer = result.groups.iter().position(|g| {
            styles
                .get(&NodeId(g.id as u64))
                .is_some_and(|s| s.display == Display::TableFooterGroup)
        });
        let header = header.map(|i| result.groups[i].id);
        let footer = footer.map(|i| result.groups[i].id);
        result.groups.sort_by_key(|g| {
            if Some(g.id) == header {
                0
            } else if Some(g.id) == footer {
                2
            } else {
                1
            }
        });
        result
    }

    fn rows(
        &mut self,
        tree: &'a DocumentTree,
        parent: NodeId,
        children: &'a [NodeId],
        styles: &BTreeMap<NodeId, ComputedStyle>,
    ) -> Vec<TableSlotRowInput> {
        let mut rows = Vec::new();
        let mut index = 0;
        while index < children.len() {
            let child = children[index];
            if ignored(tree, child, styles) {
                index += 1;
                continue;
            }
            if styles
                .get(&child)
                .is_some_and(|s| s.display == Display::TableRow)
            {
                rows.push(TableSlotRowInput {
                    id: child.0 as usize,
                    cells: self.cells(tree, child, &tree.get(child).unwrap().children, styles),
                });
                index += 1;
            } else {
                let start = index;
                index += 1;
                while index < children.len()
                    && !styles
                        .get(&children[index])
                        .is_some_and(|s| s.display == Display::TableRow)
                {
                    index += 1;
                }
                // Zero has no DOM node and is used only for anonymous row boxes.
                rows.push(TableSlotRowInput {
                    id: 0,
                    cells: self.cells(tree, parent, &children[start..index], styles),
                });
            }
        }
        rows
    }

    fn cells(
        &mut self,
        tree: &'a DocumentTree,
        parent: NodeId,
        children: &'a [NodeId],
        styles: &BTreeMap<NodeId, ComputedStyle>,
    ) -> Vec<TableSlotCellInput> {
        let mut cells = Vec::new();
        let mut index = 0;
        while index < children.len() {
            let child = children[index];
            if ignored(tree, child, styles) {
                index += 1;
                continue;
            }
            if styles
                .get(&child)
                .is_some_and(|s| s.display == Display::TableCell)
            {
                let node = tree.get(child).unwrap();
                cells.push(TableSlotCellInput {
                    id: child.0 as usize,
                    col_span: node
                        .get_attribute("colspan")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(1usize)
                        .clamp(1, 1000),
                    row_span: node
                        .get_attribute("rowspan")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(1usize)
                        .min(65_534),
                });
                index += 1;
            } else {
                let start = index;
                index += 1;
                while index < children.len()
                    && !styles
                        .get(&children[index])
                        .is_some_and(|s| s.display == Display::TableCell)
                {
                    index += 1;
                }
                self.anonymous_cells.insert(
                    child,
                    AnonymousCell {
                        children: &children[start..index],
                        parent,
                    },
                );
                cells.push(TableSlotCellInput {
                    id: child.0 as usize,
                    col_span: 1,
                    row_span: 1,
                });
            }
        }
        cells
    }
}

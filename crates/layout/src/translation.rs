//! CSS translation geometry shared by painting, hit testing and DOM rectangles.
//! Rotation, scaling and perspective require a separate transformed paint model;
//! mixed lists containing those operations are not partially applied here.
use std::collections::BTreeMap;

use agent_browser_dom::{DocumentTree, NodeId};

use crate::box_model::Rect;
use crate::style::{ComputedStyle, Display, Position, parse_px_with_viewport};

fn translation(raw: &str, rect: Rect, font_size: f32, vw: f32, vh: f32) -> Option<(f32, f32)> {
    let length = |value: &str, reference: f32| -> Option<f32> {
        let value = value.trim();
        let result = if let Some(percent) = value.strip_suffix('%') {
            percent.parse::<f32>().ok()? * reference / 100.0
        } else {
            if value.parse::<f32>().is_ok_and(|number| number != 0.0) {
                return None;
            }
            parse_px_with_viewport(value, font_size, vw, vh)?
        };
        result.is_finite().then_some(result)
    };
    let mut rest = raw.trim();
    let (mut x, mut y) = (0.0, 0.0);
    if rest.eq_ignore_ascii_case("none") {
        return Some((x, y));
    }
    while !rest.is_empty() {
        let (name, arguments) = rest.split_once('(')?;
        let (arguments, tail) = arguments.split_once(')')?;
        let parts: Vec<_> = arguments
            .split(|c: char| c == ',' || c.is_ascii_whitespace())
            .filter(|part| !part.is_empty())
            .take(7)
            .collect();
        let (dx, dy) = match (name.trim().to_ascii_lowercase().as_str(), parts.as_slice()) {
            ("translate" | "translatex", [x]) => (length(x, rect.width)?, 0.0),
            ("translatey", [y]) => (0.0, length(y, rect.height)?),
            ("translate", [x, y]) => (length(x, rect.width)?, length(y, rect.height)?),
            ("translate3d", [x, y, z]) if length(z, 0.0)? == 0.0 => {
                (length(x, rect.width)?, length(y, rect.height)?)
            }
            ("matrix", [a, b, c, d, x, y]) => {
                let matrix: Vec<f32> = [a, b, c, d, x, y]
                    .iter()
                    .map(|value| value.parse::<f32>().ok())
                    .collect::<Option<_>>()?;
                if matrix[..4] != [1.0, 0.0, 0.0, 1.0] {
                    return None;
                }
                (matrix[4], matrix[5])
            }
            _ => return None,
        };
        x += dx;
        y += dy;
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        rest = tail.trim();
    }
    Some((x, y))
}

pub(crate) fn apply_translations(
    tree: &DocumentTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    boxes: &mut BTreeMap<NodeId, Rect>,
    viewport_width: f32,
    viewport_height: f32,
) -> BTreeMap<NodeId, Rect> {
    // Preserve original boxes only for nodes that actually move. Offsets and
    // normal flow must not change merely because an element is translated.
    let mut original = BTreeMap::new();
    if !styles
        .values()
        .any(|style| style.properties.contains_key("transform"))
    {
        return original;
    }
    let mut pending = vec![(tree.root(), 0.0f32, 0.0f32)];
    while let Some((id, mut dx, mut dy)) = pending.pop() {
        let Ok(node) = tree.get(id) else {
            continue;
        };
        if let Some(rect) = boxes.get_mut(&id) {
            if let Some(style) = styles.get(&id) {
                let transformable = style.display != Display::Inline
                    || matches!(style.position, Position::Absolute | Position::Fixed)
                    || matches!(node.tag_name.as_str(), "img" | "svg" | "canvas")
                    || node
                        .parent
                        .and_then(|parent| styles.get(&parent))
                        .is_some_and(|parent| {
                            matches!(parent.display, Display::Flex | Display::Grid)
                        });
                if transformable
                    && let Some((x, y)) = style.properties.get("transform").and_then(|raw| {
                        translation(raw, *rect, style.font_size, viewport_width, viewport_height)
                    })
                    && (dx + x).is_finite()
                    && (dy + y).is_finite()
                {
                    dx += x;
                    dy += y;
                }
            }
            if dx != 0.0 || dy != 0.0 {
                original.insert(id, *rect);
                rect.x += dx;
                rect.y += dy;
            }
        }
        for &child in &node.children {
            pending.push((child, dx, dy));
        }
    }
    original
}

use crate::DocumentNode;
use color::{AlphaColor, ColorSpaceTag, DisplayP3, Srgb, parse_color_prefix};

pub(super) fn serialize(node: &DocumentNode, raw: &str) -> String {
    let raw = raw.trim_matches([' ', '\t', '\r', '\n', '\x0c']);
    let color = parse_color_prefix(raw)
        .ok()
        .filter(|(end, _)| *end == raw.len())
        .map(|(_, color)| color)
        .unwrap_or_else(|| {
            system_color(&raw.to_ascii_lowercase())
                .unwrap_or(AlphaColor::BLACK)
                .into()
        });
    let p3 = node
        .get_attribute("colorspace")
        .is_some_and(|s| s.eq_ignore_ascii_case("display-p3"));
    let alpha = node.has_attribute("alpha");
    let (space, channels) = if p3 {
        // Both spaces have the same white point and transfer curve: a neutral
        // sRGB color has identical P3 components without matrix roundoff.
        let [r, g, b, _] = color.components;
        let components = if color.cs == ColorSpaceTag::Srgb && r == g && g == b {
            color.components
        } else {
            color.to_alpha_color::<DisplayP3>().components
        };
        ("display-p3", components)
    } else {
        let rgba = color.to_alpha_color::<Srgb>().to_rgba8();
        if !alpha {
            return format!("#{:02x}{:02x}{:02x}", rgba.r, rgba.g, rgba.b);
        }
        (
            "srgb",
            [rgba.r, rgba.g, rgba.b, rgba.a].map(|u| f32::from(u) / 255.0),
        )
    };
    let [r, g, b, a] = channels;
    if alpha && a < 1.0 {
        format!("color({space} {r} {g} {b} / {a})")
    } else {
        format!("color({space} {r} {g} {b})")
    }
}

/// Resolve a lowercase CSS system color keyword in the native light palette.
pub fn system_color(lower: &str) -> Option<AlphaColor<Srgb>> {
    let [r, g, b] = match lower {
        "canvas" | "field" | "window" | "background" | "buttonhighlight" | "highlighttext"
        | "accentcolortext" | "selecteditemtext" => [255, 255, 255],
        "buttonface" | "threedface" | "menu" | "scrollbar" => [240, 240, 240],
        "buttonborder" | "activeborder" | "inactiveborder" | "buttonshadow" | "graytext"
        | "threedshadow" | "threeddarkshadow" => [128, 128, 128],
        "accentcolor" | "highlight" | "selecteditem" => [0, 96, 223],
        "linktext" => [0, 0, 238],
        "visitedtext" => [85, 26, 139],
        "activetext" => [255, 0, 0],
        "buttontext"
        | "canvastext"
        | "fieldtext"
        | "marktext"
        | "windowtext"
        | "activecaption"
        | "appworkspace"
        | "captiontext"
        | "inactivecaption"
        | "inactivecaptiontext"
        | "infotext"
        | "menutext"
        | "windowframe" => [0, 0, 0],
        "mark" | "infobackground" => [255, 255, 0],
        "threedhighlight" | "threedlightshadow" => [255, 255, 255],
        _ => return None,
    };
    Some(AlphaColor::from_rgb8(r, g, b))
}

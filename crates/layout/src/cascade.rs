//! Select author declarations before applying layer rollback to computed style.
use std::collections::BTreeSet;

pub(crate) struct Declaration<'a> {
    pub name: String,
    pub value: String,
    important: bool,
    layer: &'a [usize],
    pub inline: bool,
}

pub(crate) fn may_rollback(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.iter().enumerate().any(|(i, byte)| match byte {
        b'\\' => true,
        b'r' | b'R' => bytes
            .get(i..i + 6)
            .is_some_and(|w| w.eq_ignore_ascii_case(b"revert")),
        b'v' | b'V' => bytes
            .get(i..i + 4)
            .is_some_and(|w| w.eq_ignore_ascii_case(b"var(")),
        _ => false,
    })
}

// Input order already includes selector specificity and source order within a layer.
pub(crate) fn select<'a>(
    declarations: impl Iterator<Item = (&'a str, &'a str, bool, &'a [usize], bool, Option<&'a str>)>
    + Clone,
    base: &crate::style::ComputedStyle,
) -> Option<Vec<Declaration<'a>>> {
    let custom = base.properties.custom();
    if !declarations
        .clone()
        .filter(|d| !d.0.starts_with("--"))
        .any(|(_, value, _, _, _, _)| {
            may_rollback(value)
                && crate::css_variables::identifier(
                    &crate::style::resolve_css_variables_with_custom(value, custom),
                )
                .is_some_and(|v| {
                    v.eq_ignore_ascii_case("revert") || v.eq_ignore_ascii_case("revert-layer")
                })
        })
    {
        return None;
    }
    let mut expanded = Vec::new();
    for (name, raw, important, layer, inline, pending) in
        declarations.filter(|d| !d.0.starts_with("--"))
    {
        let name = crate::canonical_css_property(name);
        let resolved = crate::style::resolve_css_variables_with_custom(raw, custom);
        let property = pending.unwrap_or(name);
        let parts = expand(property, &resolved).or_else(|| {
            // A substituted invalid value wins the cascade and becomes unset.
            (resolved.trim() != raw.trim())
                .then(|| expand(property, "unset"))
                .flatten()
        });
        for (key, value) in parts.into_iter().flatten() {
            if pending.is_none() || key == name {
                expanded.push(Declaration {
                    name: key,
                    value,
                    important,
                    layer,
                    inline,
                });
            }
        }
    }
    expanded.sort_by(|a, b| {
        a.important
            .cmp(&b.important)
            .then_with(|| a.inline.cmp(&b.inline))
            .then_with(|| {
                if a.important {
                    b.layer.cmp(a.layer)
                } else {
                    a.layer.cmp(b.layer)
                }
            })
    });
    let direction = winner(&expanded, "direction").map(|i| expanded[i].value.as_str());
    let rtl = match direction {
        Some("rtl") => true,
        Some("ltr" | "initial") => false,
        _ => base.get_property_value("direction") == "rtl",
    };
    let inherited_mode = base.get_property_value("writing-mode");
    let mode = winner(&expanded, "writing-mode")
        .map(|i| expanded[i].value.as_str())
        .unwrap_or(&inherited_mode);
    let vertical = matches!(
        mode,
        "vertical-rl" | "vertical-lr" | "sideways-rl" | "sideways-lr"
    );
    let block_reverse = matches!(mode, "vertical-rl" | "sideways-rl");
    for d in &mut expanded {
        if let Some(name) = physical_property(&d.name, rtl, vertical, block_reverse) {
            d.name = name;
        }
    }
    let names: BTreeSet<_> = expanded
        .iter()
        .filter(|d| d.name != "all")
        .map(|d| d.name.as_str())
        .collect();
    let mut selected = Vec::new();
    for name in names {
        if let Some(index) = winner(&expanded, name) {
            let d = &expanded[index];
            selected.push((
                index,
                Declaration {
                    name: name.to_owned(),
                    value: d.value.clone(),
                    important: d.important,
                    layer: d.layer,
                    inline: d.inline,
                },
            ));
        }
    }
    selected.sort_by_key(|(index, _)| *index);
    Some(selected.into_iter().map(|(_, d)| d).collect())
}

fn winner(declarations: &[Declaration<'_>], name: &str) -> Option<usize> {
    let mut below = None;
    for (index, d) in declarations.iter().enumerate().rev() {
        if d.name != name && !(d.name == "all" && !matches!(name, "direction" | "unicode-bidi")) {
            continue;
        }
        if below.is_some_and(|layer| d.layer >= layer) {
            continue;
        }
        if d.value == "revert-layer" {
            // Important rollback also excludes normal declarations at this
            // layer and all later layers, not just the same importance band.
            below = Some(d.layer);
        } else if d.value == "revert" {
            return None;
        } else {
            return Some(index);
        }
    }
    None
}

fn physical_property(name: &str, rtl: bool, vertical: bool, block_reverse: bool) -> Option<String> {
    for stem in ["margin-", "padding-", "inset-", "border-"] {
        if let Some(rest) = name.strip_prefix(stem) {
            for (logical, side) in [
                (
                    "inline-start",
                    if vertical {
                        if rtl { "bottom" } else { "top" }
                    } else if rtl {
                        "right"
                    } else {
                        "left"
                    },
                ),
                (
                    "inline-end",
                    if vertical {
                        if rtl { "top" } else { "bottom" }
                    } else if rtl {
                        "left"
                    } else {
                        "right"
                    },
                ),
                (
                    "block-start",
                    if vertical {
                        if block_reverse { "right" } else { "left" }
                    } else {
                        "top"
                    },
                ),
                (
                    "block-end",
                    if vertical {
                        if block_reverse { "left" } else { "right" }
                    } else {
                        "bottom"
                    },
                ),
            ] {
                if let Some(suffix) = rest.strip_prefix(logical)
                    && (suffix.is_empty() || suffix.starts_with('-'))
                {
                    return Some(format!(
                        "{}{side}{suffix}",
                        if stem == "inset-" { "" } else { stem }
                    ));
                }
            }
        }
    }
    None
}

fn longhands(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "font" => &crate::FONT_LONGHANDS,
        "font-variant" => &crate::FONT_VARIANT_LONGHANDS,
        "margin" => &["margin-top", "margin-right", "margin-bottom", "margin-left"],
        "padding" => &[
            "padding-top",
            "padding-right",
            "padding-bottom",
            "padding-left",
        ],
        "inset" => &["top", "right", "bottom", "left"],
        "margin-block" => &["margin-block-start", "margin-block-end"],
        "margin-inline" => &["margin-inline-start", "margin-inline-end"],
        "padding-block" => &["padding-block-start", "padding-block-end"],
        "padding-inline" => &["padding-inline-start", "padding-inline-end"],
        "gap" => &["row-gap", "column-gap"],
        "overflow" => &["overflow-x", "overflow-y"],
        "flex" => &["flex-grow", "flex-shrink", "flex-basis"],
        "flex-flow" => &["flex-direction", "flex-wrap"],
        "outline" => &["outline-width", "outline-style", "outline-color"],
        "text-decoration" => &[
            "text-decoration-line",
            "text-decoration-thickness",
            "text-decoration-style",
            "text-decoration-color",
        ],
        "list-style" => &["list-style-type", "list-style-position", "list-style-image"],
        "border-radius" => &[
            "border-top-left-radius",
            "border-top-right-radius",
            "border-bottom-right-radius",
            "border-bottom-left-radius",
        ],
        "border" => &[
            "border-top-width",
            "border-top-style",
            "border-top-color",
            "border-right-width",
            "border-right-style",
            "border-right-color",
            "border-bottom-width",
            "border-bottom-style",
            "border-bottom-color",
            "border-left-width",
            "border-left-style",
            "border-left-color",
        ],
        "border-block-start" => &[
            "border-block-start-width",
            "border-block-start-style",
            "border-block-start-color",
        ],
        "border-block-end" => &[
            "border-block-end-width",
            "border-block-end-style",
            "border-block-end-color",
        ],
        "border-inline-start" => &[
            "border-inline-start-width",
            "border-inline-start-style",
            "border-inline-start-color",
        ],
        "border-inline-end" => &[
            "border-inline-end-width",
            "border-inline-end-style",
            "border-inline-end-color",
        ],
        "border-top" => &["border-top-width", "border-top-style", "border-top-color"],
        "border-right" => &[
            "border-right-width",
            "border-right-style",
            "border-right-color",
        ],
        "border-bottom" => &[
            "border-bottom-width",
            "border-bottom-style",
            "border-bottom-color",
        ],
        "border-left" => &[
            "border-left-width",
            "border-left-style",
            "border-left-color",
        ],
        "border-width" => &[
            "border-top-width",
            "border-right-width",
            "border-bottom-width",
            "border-left-width",
        ],
        "border-style" => &[
            "border-top-style",
            "border-right-style",
            "border-bottom-style",
            "border-left-style",
        ],
        "border-color" => &[
            "border-top-color",
            "border-right-color",
            "border-bottom-color",
            "border-left-color",
        ],
        "background" => &[
            "background-color",
            "background-image",
            "background-position",
            "background-size",
            "background-repeat",
            "background-origin",
            "background-clip",
            "background-attachment",
        ],
        "grid-row" => &["grid-row-start", "grid-row-end"],
        "grid-column" => &["grid-column-start", "grid-column-end"],
        "grid-area" => &[
            "grid-row-start",
            "grid-column-start",
            "grid-row-end",
            "grid-column-end",
        ],
        _ => return None,
    })
}

fn expand(name: &str, value: &str) -> Option<Vec<(String, String)>> {
    let keys = longhands(name);
    if let Some(word) = crate::css_variables::identifier(value)
        && ["inherit", "initial", "unset", "revert", "revert-layer"]
            .iter()
            .any(|w| word.eq_ignore_ascii_case(w))
    {
        let word = word.to_ascii_lowercase();
        return Some(
            keys.unwrap_or(&[name])
                .iter()
                .map(|key| ((*key).into(), word.clone()))
                .collect(),
        );
    }
    let parts = match name {
        "font" => {
            let values = crate::font_components(value)?;
            let values = if values.is_empty() && crate::system_font(value).is_some() {
                crate::font_components("16px Arial")?
            } else {
                values
            };
            return Some(
                crate::FONT_LONGHANDS
                    .into_iter()
                    .zip(values)
                    .map(|(k, v)| (k.into(), v.into_owned()))
                    .collect(),
            );
        }
        "font-variant" => {
            return Some(
                crate::FONT_VARIANT_LONGHANDS
                    .into_iter()
                    .zip(crate::font_variant_components(value)?)
                    .map(|(k, v)| (k.into(), v))
                    .collect(),
            );
        }
        "margin" | "padding" | "inset" => {
            let tokens = crate::font::tokens(value)?;
            let values: Option<Vec<_>> = tokens
                .into_iter()
                .map(|t| {
                    if let crate::font::Token::Word(word, _) = t {
                        valid_length(&word, name != "padding", name != "padding").then_some(word)
                    } else {
                        None
                    }
                })
                .collect();
            let values = values?;
            let parts = match values.as_slice() {
                [a] => [a, a, a, a],
                [a, b] => [a, b, a, b],
                [a, b, c] => [a, b, c, b],
                [a, b, c, d] => [a, b, c, d],
                _ => return None,
            };
            return Some(
                keys?
                    .iter()
                    .zip(parts)
                    .map(|(k, v)| ((*k).into(), v.clone()))
                    .collect(),
            );
        }
        "margin-block" | "margin-inline" | "padding-block" | "padding-inline" => {
            crate::parse_logical_spacing_declarations(name, value)
        }
        "flex" | "flex-flow" | "gap" => crate::parse_flex_declarations(name, value),
        "overflow" => crate::parse_flow_declarations(name, value),
        "outline" => crate::parse_outline_declarations(name, value),
        "text-decoration" => crate::parse_text_decoration_declarations(name, value),
        "list-style" => crate::parse_list_style_declarations(name, value),
        "border-radius" => crate::parse_radius_declarations(name, value),
        "grid-row" | "grid-column" | "grid-area" => crate::parse_grid_declarations(name, value),
        "border-block-start" | "border-block-end" | "border-inline-start" | "border-inline-end" => {
            let values = crate::parse_border_shorthand("border-top", value)?;
            return Some(
                keys?
                    .iter()
                    .zip(values)
                    .map(|(key, (_, v))| ((*key).into(), v))
                    .collect(),
            );
        }
        name if crate::is_border_shorthand(name) => {
            return crate::parse_border_shorthand(name, value);
        }
        "background" => {
            let color = agent_browser_dom::computed_css_color(value)?;
            return Some(
                keys?
                    .iter()
                    .zip([
                        color.as_str(),
                        "none",
                        "0% 0%",
                        "auto",
                        "repeat",
                        "padding-box",
                        "border-box",
                        "scroll",
                    ])
                    .map(|(k, v)| ((*k).into(), v.into()))
                    .collect(),
            );
        }
        "color" | "background-color" => {
            if !value.eq_ignore_ascii_case("currentcolor")
                && agent_browser_dom::computed_css_color(value).is_none()
            {
                return None;
            }
            return Some(vec![(name.into(), value.into())]);
        }
        "border-top-width" | "border-right-width" | "border-bottom-width" | "border-left-width"
            if crate::normalize_border_width(value).is_none() =>
        {
            return None;
        }
        "border-top-style" | "border-right-style" | "border-bottom-style" | "border-left-style"
            if crate::normalize_border_style(value).is_none() =>
        {
            return None;
        }
        "display" if crate::style::Display::parse(value).is_none() => return None,
        "margin-top" | "margin-right" | "margin-bottom" | "margin-left" | "top" | "right"
        | "bottom" | "left" => {
            if !valid_length(value, true, true) {
                return None;
            }
            return Some(vec![(name.into(), value.into())]);
        }
        "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => {
            if !valid_length(value, false, false) {
                return None;
            }
            return Some(vec![(name.into(), value.into())]);
        }
        _ => return Some(vec![(name.into(), value.into())]),
    }?;
    Some(parts.into_iter().map(|(k, v)| (k.into(), v)).collect())
}

pub(crate) fn valid_length(value: &str, auto: bool, signed: bool) -> bool {
    auto && value.eq_ignore_ascii_case("auto")
        || crate::font::resolve_css_quantity(
            value,
            |unit| {
                matches!(
                    unit,
                    "px" | "em"
                        | "rem"
                        | "ex"
                        | "ch"
                        | "cap"
                        | "ic"
                        | "lh"
                        | "rlh"
                        | "vw"
                        | "vh"
                        | "vmin"
                        | "vmax"
                        | "vi"
                        | "vb"
                        | "cm"
                        | "mm"
                        | "q"
                        | "in"
                        | "pt"
                        | "pc"
                        | "%"
                )
                .then_some(1.)
            },
            false,
            signed,
        )
        .is_some()
}

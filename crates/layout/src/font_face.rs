//! Specified values in an @font-face declaration block.
use crate::style::ComputedStyle;
use agent_browser_dom::{DocumentTree, NodeId};
use cssparser::{ParseError, Parser, serialize_string};
use std::collections::BTreeMap;

fn quoted(s: &str) -> String {
    let mut out = String::new();
    serialize_string(s, &mut out).unwrap();
    out
}

fn family(p: &mut Parser<'_>) -> Result<String, ParseError<()>> {
    if let Ok(s) = p.try_parse(Parser::expect_string_cloned) {
        return Ok(quoted(&s));
    }
    let mut names = Vec::new();
    while let Ok(s) = p.try_parse(Parser::expect_ident_cloned) {
        let mut ident = String::new();
        cssparser::serialize_identifier(&s, &mut ident).unwrap();
        names.push(ident);
    }
    if names.is_empty()
        || names.len() == 1
            && matches!(
                names[0].to_ascii_lowercase().as_str(),
                "default"
                    | "inherit"
                    | "initial"
                    | "unset"
                    | "revert"
                    | "revert-layer"
                    | "revert-rule"
            )
    {
        return Err(ParseError::custom(()));
    }
    Ok(names.join(" "))
}

fn source(p: &mut Parser<'_>) -> Result<(String, Option<String>), ParseError<()>> {
    if p.try_parse(|p| p.expect_function_matching("local")).is_ok() {
        return p.parse_nested_block(|p| Ok((format!("local({})", family(p)?), None)));
    }
    let url = p.expect_url()?.to_string();
    let mut out = format!("url({})", quoted(&url));
    let mut supported = true;
    if p.try_parse(|p| p.expect_function_matching("format"))
        .is_ok()
    {
        let fmt = p.parse_nested_block(|p| {
            if let Ok(s) = p.try_parse(Parser::expect_string_cloned) {
                return Ok(quoted(&s));
            }
            let s = p.expect_ident()?.to_ascii_lowercase();
            matches!(
                s.as_str(),
                "collection"
                    | "embedded-opentype"
                    | "opentype"
                    | "svg"
                    | "truetype"
                    | "woff"
                    | "woff2"
            )
            .then_some(s)
            .ok_or_else(|| ParseError::<()>::custom(()))
        })?;
        supported = matches!(
            fmt.trim_matches('"').to_ascii_lowercase().as_str(),
            "opentype" | "truetype" | "collection"
        );
        out.push_str(&format!(" format({fmt})"));
    }
    if p.try_parse(|p| p.expect_function_matching("tech")).is_ok() {
        let list = p.parse_nested_block(|p| {
            p.parse_comma_separated(|p| {
                let s = p.expect_ident()?.to_ascii_lowercase();
                matches!(
                    s.as_str(),
                    "features-opentype"
                        | "features-aat"
                        | "features-graphite"
                        | "color-colrv0"
                        | "color-colrv1"
                        | "color-svg"
                        | "color-sbix"
                        | "color-cbdt"
                        | "variations"
                        | "palettes"
                        | "incremental"
                )
                .then_some(s)
                .ok_or_else(|| ParseError::<()>::custom(()))
            })
        })?;
        supported = false; // No optional OpenType rendering technology is implemented yet.
        out.push_str(&format!(" tech({})", list.join(", ")));
    }
    Ok((out, supported.then_some(url)))
}

/// Sources in fallback order; None means the declaration did not parse.
pub fn font_urls(value: &str) -> Option<Vec<String>> {
    let parts = Parser::new(value).parse_comma_separated_ignoring_errors(source);
    (!parts.is_empty()).then(|| parts.into_iter().filter_map(|(_, url)| url).collect())
}

pub fn script_family(value: &str) -> String {
    let generic = matches!(
        value.to_ascii_lowercase().as_str(),
        "serif"
            | "sans-serif"
            | "monospace"
            | "cursive"
            | "fantasy"
            | "system-ui"
            | "emoji"
            | "math"
            | "fangsong"
            | "ui-serif"
            | "ui-sans-serif"
            | "ui-monospace"
            | "ui-rounded"
    );
    if !generic
        && let Ok(name) = Parser::new(value).parse_entirely(family)
        && name == value
    {
        return name;
    }
    quoted(value)
}

/// Case-insensitive family matching uses decoded strings, not CSS serialization.
pub fn families(list: &str) -> Option<Vec<String>> {
    Parser::new(list)
        .parse_comma_separated(|p| {
            if let Ok(s) = p.try_parse(Parser::expect_string_cloned) {
                return Ok(s.to_string());
            }
            family(p)
        })
        .ok()
}

fn quantity(token: &str, unit: &str, min: f32, max: f32) -> Option<String> {
    if token.starts_with("calc(") {
        let (v, power, angles) = crate::evaluate_css_math(token, |s| {
            Some((crate::css_number(s.strip_suffix('%')?)?, 1))
        })?;
        if (power, angles) != (i32::from(unit == "%"), i32::from(unit == "deg")) {
            return None;
        }
        let v = if angles == 1 { v.to_degrees() } else { v };
        return Some(format!("calc({v}{unit})"));
    }
    let v = if unit == "deg" {
        if let Some(v) = token.strip_suffix("deg") {
            crate::css_number(v)?
        } else {
            crate::css_angle_radians(token)?.to_degrees()
        }
    } else {
        crate::css_number(token.strip_suffix(unit)?)?
    };
    (min..=max).contains(&v).then(|| format!("{v}{unit}"))
}

pub fn descriptor(name: &str, value: &str) -> Option<String> {
    let value = value.trim();
    let mut p = Parser::new(value);
    match name {
        "src" => {
            let parts = p.parse_comma_separated_ignoring_errors(|p| source(p).map(|(css, _)| css));
            return (!parts.is_empty()).then(|| parts.join(", "));
        }
        "font-family" => return p.parse_entirely(family).ok(),
        "font-feature-settings" | "font-variation-settings" => {
            if value.eq_ignore_ascii_case("normal") {
                return Some("normal".into());
            }
            let parts = p
                .parse_comma_separated(|p| {
                    let tag = p.expect_string_cloned()?;
                    if tag.len() != 4 || !tag.bytes().all(|b| (32..=126).contains(&b)) {
                        return Err(ParseError::<()>::custom(()));
                    }
                    let tag = quoted(&tag);
                    if name == "font-variation-settings" {
                        return Ok(format!("{tag} {}", p.expect_number()?));
                    }
                    let n = if p.is_exhausted()
                        || p.try_parse(|p| p.expect_ident_matching("on")).is_ok()
                    {
                        1
                    } else if p.try_parse(|p| p.expect_ident_matching("off")).is_ok() {
                        0
                    } else {
                        p.expect_integer()?
                    };
                    if n < 0 {
                        return Err(ParseError::custom(()));
                    }
                    Ok(if n == 1 { tag } else { format!("{tag} {n}") })
                })
                .ok()?;
            return Some(parts.join(", "));
        }
        "font-language-override" | "font-named-instance" => {
            let keyword = if name == "font-language-override" {
                "normal"
            } else {
                "auto"
            };
            if value.eq_ignore_ascii_case(keyword) {
                return Some(keyword.into());
            }
            let s = p.expect_string_cloned().ok()?;
            return p.is_exhausted().then(|| quoted(&s));
        }
        "unicode-range" => {
            let ranges = p
                .parse_comma_separated(|p| {
                    use cssparser::ToCss;
                    cssparser::UnicodeRange::parse(p)
                        .map(|r| r.to_css_string())
                        .map_err(ParseError::<()>::from)
                })
                .ok()?;
            return Some(ranges.join(", "));
        }
        _ => {}
    }
    let lower = value.to_ascii_lowercase();
    let single = lower.as_str();
    let keywords: &[&str] = match name {
        "font-style" => &["normal", "auto", "italic", "oblique"],
        "font-weight" => &["normal", "bold", "auto"],
        "font-stretch" => &[
            "auto",
            "normal",
            "ultra-condensed",
            "extra-condensed",
            "condensed",
            "semi-condensed",
            "semi-expanded",
            "expanded",
            "extra-expanded",
            "ultra-expanded",
        ],
        "font-display" => &["auto", "block", "swap", "fallback", "optional"],
        "ascent-override" | "descent-override" | "line-gap-override" => &["normal"],
        "size-adjust" => &[],
        _ => return None,
    };
    if keywords.contains(&single) {
        return Some(lower);
    }
    let (value, unit, min, max) = match name {
        "font-style" => (
            single
                .strip_prefix("oblique")
                .filter(|s| s.starts_with(char::is_whitespace))?,
            "deg",
            -90.,
            90.,
        ),
        "font-weight" => (single, "", 1., 1000.),
        "font-display" => return None,
        _ => (single, "%", 0., f32::MAX),
    };
    let parts = crate::split_length_components(value)?;
    if parts.len()
        > if matches!(name, "font-style" | "font-weight" | "font-stretch") {
            2
        } else {
            1
        }
    {
        return None;
    }
    let mut vals = parts
        .iter()
        .map(|p| quantity(p, unit, min, max))
        .collect::<Option<Vec<_>>>()?;
    vals.dedup();
    let v = vals.join(" ");
    Some(if name == "font-style" {
        if v == "0deg" {
            "normal".into()
        } else {
            format!("oblique {v}")
        }
    } else {
        v
    })
}

pub fn valid_font(bytes: &[u8]) -> bool {
    ttf_parser::Face::parse(bytes, 0).is_ok()
}

pub struct LoadedFont {
    pub family: String,
    pub bytes: Vec<u8>,
    pub ranges: Vec<(u32, u32)>,
}

pub fn codepoint_ranges(value: &str) -> Option<Vec<(u32, u32)>> {
    Parser::new(value)
        .parse_comma_separated(|p| {
            cssparser::UnicodeRange::parse(p)
                .map(|r| (r.start, r.end))
                .map_err(ParseError::<()>::from)
        })
        .ok()
}

pub(crate) struct TextMetrics {
    pub width: f32,
    pub word: f32,
    pub line: f32,
}

pub fn text_family<'a>(
    tree: &DocumentTree,
    styles: &'a BTreeMap<NodeId, ComputedStyle>,
    mut parent: Option<NodeId>,
) -> Option<&'a str> {
    while let Some(id) = parent {
        let style = styles.get(&id)?;
        if let Some(f) = style.properties.get("font-family") {
            return Some(f);
        }
        parent = tree.get(id).ok()?.parent;
    }
    None
}

pub(crate) fn text_metrics(
    tree: &DocumentTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    fonts: &BTreeMap<u32, LoadedFont>,
) -> BTreeMap<NodeId, TextMetrics> {
    let mut result = BTreeMap::new();
    if fonts.is_empty() {
        return result;
    }
    let faces: Vec<_> = fonts
        .values()
        .rev()
        .filter_map(|f| Some((f, ttf_parser::Face::parse(&f.bytes, 0).ok()?)))
        .collect();
    for (&id, s) in styles {
        let Ok(n) = tree.get(id) else { continue };
        if !n.children.iter().any(|c| {
            tree.get(*c)
                .is_ok_and(|n| n.kind.is_text() && !n.data.trim().is_empty())
        }) {
            continue;
        }
        let Some(names) = text_family(tree, styles, Some(id)).and_then(families) else {
            continue;
        };
        let selected: Vec<_> = names
            .iter()
            .flat_map(|name| {
                faces
                    .iter()
                    .filter(move |(f, _)| f.family.eq_ignore_ascii_case(name))
            })
            .collect();
        if selected.is_empty() {
            continue;
        }
        for child in &n.children {
            let Ok(text) = tree.get(*child) else {
                continue;
            };
            if !text.kind.is_text() {
                continue;
            }
            let mut width = 0.;
            let mut longest = 0f32;
            let mut word = 0.;
            let mut line = 0f32;
            for ch in text.data.trim().chars() {
                let advance = selected
                    .iter()
                    .find_map(|(f, face)| {
                        if !f
                            .ranges
                            .iter()
                            .any(|&(a, b)| (a..=b).contains(&(ch as u32)))
                        {
                            return None;
                        }
                        let advance = face.glyph_hor_advance(face.glyph_index(ch)?)?;
                        let scale = s.font_size / f32::from(face.units_per_em());
                        line = line.max(
                            f32::from(face.ascender()) * scale
                                - f32::from(face.descender()) * scale
                                + f32::from(face.line_gap()) * scale,
                        );
                        Some(f32::from(advance) * scale)
                    })
                    .unwrap_or(8.);
                width += advance;
                if ch.is_whitespace() {
                    longest = longest.max(word);
                    word = 0.;
                } else {
                    word += advance;
                }
            }
            if line > 0. {
                result.insert(
                    *child,
                    TextMetrics {
                        width,
                        word: longest.max(word),
                        line,
                    },
                );
            }
        }
    }
    result
}

//! Specified values in an @font-face declaration block.
use cssparser::{ParseError, Parser, serialize_string};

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

fn source(p: &mut Parser<'_>) -> Result<String, ParseError<()>> {
    if p.try_parse(|p| p.expect_function_matching("local")).is_ok() {
        return p.parse_nested_block(|p| Ok(format!("local({})", family(p)?)));
    }
    let mut out = format!("url({})", quoted(&p.expect_url()?));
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
        out.push_str(&format!(" tech({})", list.join(", ")));
    }
    Ok(out)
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
            let parts = p.parse_comma_separated_ignoring_errors(source);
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

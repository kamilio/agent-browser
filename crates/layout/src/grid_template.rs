//! Validate specified track lists without resolving lengths or expanding repeat().
use cssparser::{ParseError, Parser, Token};

pub(crate) fn line_names<'a>(p: &mut Parser<'a>) -> Result<&'a str, ParseError<()>> {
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

#[derive(PartialEq)]
enum Breadth {
    Fixed,
    Intrinsic,
    Flex,
}

fn breadth(p: &mut Parser) -> Result<Breadth, ParseError<()>> {
    p.skip_whitespace();
    let start = p.position();
    match p.next()? {
        Token::Ident(v)
            if ["auto", "min-content", "max-content"]
                .iter()
                .any(|k| v.eq_ignore_ascii_case(k)) =>
        {
            Ok(Breadth::Intrinsic)
        }
        Token::Dimension { value, unit, .. } if unit.eq_ignore_ascii_case("fr") && *value >= 0. => {
            Ok(Breadth::Flex)
        }
        Token::Number { value, .. } if *value == 0. => Ok(Breadth::Fixed),
        Token::Percentage { unit_value, .. } if *unit_value >= 0. => Ok(Breadth::Fixed),
        Token::Dimension { value, unit, .. }
            if *value >= 0.
                && crate::length_percentage_unit(&crate::style::ascii_lowercase(unit)) =>
        {
            Ok(Breadth::Fixed)
        }
        Token::Function(_) => {
            p.parse_nested_block(|p| {
                while p.next().is_ok() {}
                Ok(())
            })?;
            crate::evaluate_dimension_math(
                &crate::style::ascii_lowercase(p.slice_from(start)),
                crate::specified_dimension,
            )
            .map(|_| Breadth::Fixed)
            .ok_or(ParseError::custom(()))
        }
        _ => Err(ParseError::custom(())),
    }
}

// A minmax track is a <fixed-size> if either bound is fixed and its
// minimum is inflexible. fit-content() is an intrinsic track.
fn track(p: &mut Parser) -> Result<bool, ParseError<()>> {
    if p.try_parse(|p| p.expect_function_matching("minmax"))
        .is_ok()
    {
        p.parse_nested_block(|p| {
            let min = breadth(p)?;
            p.expect_comma()?;
            let max = breadth(p)?;
            if min == Breadth::Flex {
                return Err(ParseError::custom(()));
            }
            Ok(min == Breadth::Fixed || max == Breadth::Fixed)
        })
    } else if p
        .try_parse(|p| p.expect_function_matching("fit-content"))
        .is_ok()
    {
        p.parse_nested_block(|p| {
            if breadth(p)? == Breadth::Fixed {
                Ok(false)
            } else {
                Err(ParseError::custom(()))
            }
        })
    } else {
        Ok(breadth(p)? == Breadth::Fixed)
    }
}

fn list(p: &mut Parser, allow_repeat: bool) -> Result<bool, ParseError<()>> {
    let mut fixed = true;
    let mut automatic = false;
    let _ = p.try_parse(line_names);
    loop {
        if allow_repeat
            && p.try_parse(|p| p.expect_function_matching("repeat"))
                .is_ok()
        {
            p.parse_nested_block(|p| {
                let auto = p
                    .try_parse(|p| p.expect_ident_matching("auto-fill"))
                    .is_ok()
                    || p.try_parse(|p| p.expect_ident_matching("auto-fit")).is_ok();
                if auto {
                    if automatic {
                        return Err(ParseError::custom(()));
                    }
                    automatic = true;
                } else if p.expect_integer()? < 1 {
                    return Err(ParseError::custom(()));
                }
                p.expect_comma()?;
                let pattern_fixed = list(p, false)?;
                // Grid Lanes also permits intrinsic sizing inside the automatic
                // pattern. Tracks surrounding it must still be fixed-size.
                fixed &= auto || pattern_fixed;
                Ok(())
            })?;
        } else {
            fixed &= track(p)?;
        }
        let _ = p.try_parse(line_names);
        if p.is_exhausted() {
            break;
        }
    }
    if automatic && !fixed {
        Err(ParseError::custom(()))
    } else {
        Ok(fixed)
    }
}

pub(crate) fn valid(prop: &str, value: &str) -> bool {
    let mut p = Parser::new(value);
    if prop.starts_with("grid-auto-") {
        return !p.is_exhausted()
            && p.parse_entirely(|p| {
                while !p.is_exhausted() {
                    track(p)?;
                }
                Ok(())
            })
            .is_ok();
    }
    if value.eq_ignore_ascii_case("none") {
        return true;
    }
    if crate::box_model::subgrid::suffix(value).is_some() {
        return crate::box_model::subgrid::names(value, 0).is_some();
    }
    list(&mut p, true).is_ok()
}

type AreaBounds = std::collections::BTreeMap<String, ([usize; 4], usize)>;

pub(crate) fn areas(
    raw: &str,
    mut cell: impl FnMut(usize, usize, &str),
) -> Option<([usize; 2], AreaBounds)> {
    let mut parser = cssparser::Parser::new(raw);
    let mut areas = std::collections::BTreeMap::new();
    let mut width = None;
    let mut h = 0;
    while !parser.is_exhausted() {
        let row = parser.expect_string().ok()?;
        let mut col = 0;
        let mut tail = row.as_ref();
        while !tail.is_empty() {
            let ws = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c');
            tail = tail.trim_start_matches(ws);
            if tail.is_empty() {
                break;
            }
            let dots = tail.starts_with('.');
            let end = tail
                .find(|c: char| ws(c) || (c == '.') != dots)
                .unwrap_or(tail.len());
            let token = &tail[..end];
            if !dots {
                if !token
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii())
                {
                    return None;
                }
                let (r, n) = areas
                    .entry(token.to_owned())
                    .or_insert(([h, h, col, col], 0));
                r[1] = h;
                r[2] = r[2].min(col);
                r[3] = r[3].max(col);
                *n += 1;
            }
            cell(h, col, if dots { "." } else { token });
            tail = &tail[end..];
            col += 1;
        }
        if col == 0 || width.replace(col).is_some_and(|w| w != col) {
            return None;
        }
        h += 1;
    }
    if areas
        .values()
        .any(|(r, n)| (r[1] - r[0] + 1) * (r[3] - r[2] + 1) != *n)
    {
        return None;
    }
    Some(([h, width?], areas))
}

pub(crate) fn area_value(raw: &str) -> Option<String> {
    if raw.eq_ignore_ascii_case("none") {
        return Some("none".into());
    }
    let mut text = String::new();
    areas(raw, |row, col, token| {
        if col == 0 {
            if row != 0 {
                text.push_str("\" ");
            }
            text.push('"');
        } else {
            text.push(' ');
        }
        text.push_str(token);
    })?;
    text.push('"');
    Some(text)
}

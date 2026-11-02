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

pub(crate) const GRID_PROPERTIES: [&str; 6] = [
    "grid-template-rows",
    "grid-template-columns",
    "grid-template-areas",
    "grid-auto-rows",
    "grid-auto-columns",
    "grid-auto-flow",
];

pub(crate) fn flow_value(raw: &str) -> Option<&'static str> {
    let mut p = Parser::new(raw);
    let mut column = None;
    let mut dense = false;
    while !p.is_exhausted() {
        let ident = p.expect_ident().ok()?;
        if !dense && ident.eq_ignore_ascii_case("dense") {
            dense = true;
        } else if column.is_none()
            && (ident.eq_ignore_ascii_case("row") || ident.eq_ignore_ascii_case("column"))
        {
            column = Some(ident.eq_ignore_ascii_case("column"));
        } else {
            return None;
        }
    }
    match (column, dense) {
        (Some(true), true) => Some("column dense"),
        (Some(true), false) => Some("column"),
        (_, true) => Some("dense"),
        (Some(false), false) => Some("row"),
        _ => None,
    }
}

pub(crate) fn wide(v: &str) -> bool {
    ["initial", "inherit", "unset", "revert", "revert-layer"]
        .iter()
        .any(|k| v.eq_ignore_ascii_case(k))
}

// Read a top-level component, retaining the contents of functions and name groups.
fn component<'a>(p: &mut Parser<'a>) -> Option<&'a str> {
    p.skip_whitespace();
    let start = p.position();
    if matches!(
        p.next().ok()?,
        Token::Function(_)
            | Token::SquareBracketBlock
            | Token::ParenthesisBlock
            | Token::CurlyBracketBlock
    ) {
        p.parse_nested_block::<_, _, ()>(|p| {
            while p.next().is_ok() {}
            Ok(())
        })
        .ok()?;
    }
    Some(p.slice_from(start))
}

fn axis(raw: &str, column: bool, explicit: bool) -> Option<String> {
    if explicit {
        list(&mut Parser::new(raw), false).ok()?;
    } else if !valid(GRID_PROPERTIES[usize::from(column)], raw) {
        return None;
    }
    let mut p = Parser::new(raw);
    let mut parts = Vec::new();
    let subgrid = crate::box_model::subgrid::suffix(raw).is_some();
    while let Some(part) = component(&mut p) {
        if !subgrid && part.starts_with('[') && line_names(&mut Parser::new(part)).ok()?.is_empty()
        {
            continue;
        }
        parts.push(if part == "0" {
            "0px"
        } else if part.eq_ignore_ascii_case("none") {
            "none"
        } else {
            part
        });
    }
    Some(parts.join(" "))
}

fn flow_axis(raw: &str, column: bool) -> Option<(String, String)> {
    let mut p = Parser::new(raw);
    let dense = p.try_parse(|p| p.expect_ident_matching("dense")).is_ok();
    p.expect_ident_matching("auto-flow").ok()?;
    let dense = dense || p.try_parse(|p| p.expect_ident_matching("dense")).is_ok();
    let mut tracks = Vec::new();
    while !p.is_exhausted() {
        p.skip_whitespace();
        let start = p.position();
        track(&mut p).ok()?;
        let v = p.slice_from(start);
        tracks.push(if v == "0" { "0px" } else { v });
    }
    let flow = match (column, dense) {
        (true, true) => "column dense",
        (true, false) => "column",
        (false, true) => "dense",
        _ => "row",
    };
    Some((
        if tracks.is_empty() {
            "auto".into()
        } else {
            tracks.join(" ")
        },
        flow.into(),
    ))
}

pub(crate) fn grid_sides(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "grid" => Some(&GRID_PROPERTIES),
        "grid-template" => Some(&GRID_PROPERTIES[..3]),
        _ => crate::grid_line::sides(name),
    }
}

pub fn grid_components(name: &str, raw: &str) -> Option<Vec<String>> {
    let n = grid_sides(name)?.len();
    if wide(raw) {
        return Some(vec![raw.to_ascii_lowercase(); n]);
    }
    if matches!(n, 2 | 4) {
        return crate::grid_line::components(raw, n);
    }
    let mut v = ["none", "none", "none", "auto", "auto", "row"].map(String::from);
    if !raw.eq_ignore_ascii_case("none") {
        let mut p = Parser::new(raw);
        let begin = p.position();
        let mut slash = None;
        let mut quoted = false;
        while !p.is_exhausted() {
            p.skip_whitespace();
            let start = p.position();
            let token = component(&mut p)?;
            if token == "/" {
                if slash.replace((start, p.position())).is_some() {
                    return None;
                }
            } else {
                quoted |= token.starts_with(['\'', '"']);
            }
        }
        let (left, right) = slash.map_or((raw, None), |(a, b)| {
            (
                p.slice(begin..a).trim(),
                Some(p.slice(b..p.position()).trim()),
            )
        });
        if quoted {
            let mut p = Parser::new(left);
            let mut rows = Vec::new();
            let mut strings = Vec::new();
            let mut before = p.try_parse(line_names).unwrap_or("");
            loop {
                p.skip_whitespace();
                let start = p.position();
                p.expect_string().ok()?;
                strings.push(p.slice_from(start));
                if !before.is_empty() {
                    rows.push(format!("[{before}]"));
                }
                p.skip_whitespace();
                let start = p.position();
                let size = if p.try_parse(track).is_ok() {
                    p.slice_from(start)
                } else {
                    "auto"
                };
                rows.push(if size == "0" { "0px" } else { size }.to_owned());
                let after = p.try_parse(line_names).unwrap_or("");
                if p.is_exhausted() {
                    if !after.is_empty() {
                        rows.push(format!("[{after}]"));
                    }
                    break;
                }
                before = p.try_parse(line_names).unwrap_or("");
                if !after.is_empty() {
                    if before.is_empty() {
                        before = after
                    } else {
                        rows.push(format!("[{after} {before}]"));
                        before = "";
                    }
                }
            }
            v[0] = rows.join(" ");
            v[2] = area_value(&strings.join(" "))?;
            if let Some(right) = right {
                v[1] = axis(right, true, true)?;
            }
        } else {
            let right = right?;
            if n == 6
                && let Some((size, flow)) = flow_axis(left, false)
            {
                v[1] = axis(right, true, false)?;
                v[3] = size;
                v[5] = flow;
            } else if n == 6
                && let Some((size, flow)) = flow_axis(right, true)
            {
                v[0] = axis(left, false, false)?;
                v[4] = size;
                v[5] = flow;
            } else {
                v[0] = axis(left, false, false)?;
                v[1] = axis(right, true, false)?;
            }
        }
    }
    Some(v.into_iter().take(n).collect())
}

pub fn serialize_grid(v: &[String]) -> Option<String> {
    if !matches!(v.len(), 2 | 3 | 4 | 6) {
        return None;
    }
    if v.iter().any(|s| wide(s)) {
        return v.iter().all(|s| s == &v[0]).then(|| v[0].clone());
    }
    if matches!(v.len(), 2 | 4) {
        return Some(crate::grid_line::serialize(v));
    }
    if v.len() == 6 && (v[3] != "auto" || v[4] != "auto" || v[5] != "row") {
        let column = flow_value(&v[5])?.starts_with("column");
        let i = usize::from(column);
        if v[2] != "none" || v[i] != "none" || v[4 - i] != "auto" {
            return None;
        }
        let mut flow = String::from("auto-flow");
        if v[5].contains("dense") {
            flow.push_str(" dense")
        }
        if v[3 + i] != "auto" {
            flow.push(' ');
            flow.push_str(&v[3 + i])
        }
        return Some(if column {
            format!("{} / {flow}", v[0])
        } else {
            format!("{flow} / {}", v[1])
        });
    }
    if v[2] == "none" {
        return Some(if v[0] == "none" && v[1] == "none" {
            "none".into()
        } else {
            format!("{} / {}", v[0], v[1])
        });
    }
    if v[1] != "none" {
        list(&mut Parser::new(&v[1]), false).ok()?;
    }
    let mut rows = Parser::new(&v[0]);
    let mut areas = Parser::new(&v[2]);
    let mut text = Vec::new();
    while !areas.is_exhausted() {
        if let Ok(names) = rows.try_parse(line_names)
            && !names.is_empty()
        {
            text.push(format!("[{names}]"));
        }
        text.push(component(&mut areas)?.into());
        rows.skip_whitespace();
        let start = rows.position();
        track(&mut rows).ok()?;
        let size = rows.slice_from(start);
        if !size.eq_ignore_ascii_case("auto") {
            text.push(size.into());
        }
    }
    if let Ok(names) = rows.try_parse(line_names)
        && !names.is_empty()
    {
        text.push(format!("[{names}]"));
    }
    if !rows.is_exhausted() {
        return None;
    }
    if v[1] != "none" {
        text.push(format!("/ {}", v[1]));
    }
    Some(text.join(" "))
}

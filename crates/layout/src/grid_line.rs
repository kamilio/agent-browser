//! Grid placement values: a named line, an occurrence, or a span.
use cssparser::{Parser, Token};

pub(crate) fn sides(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "grid-area" => &[
            "grid-row-start",
            "grid-column-start",
            "grid-row-end",
            "grid-column-end",
        ],
        "grid-row" => &["grid-row-start", "grid-row-end"],
        "grid-column" => &["grid-column-start", "grid-column-end"],
        _ => return None,
    })
}

// Only a lone custom identifier supplies the default for an omitted line.
fn omitted(start: &str) -> &str {
    let mut p = Parser::new(start);
    if p.expect_ident().is_ok() && p.is_exhausted() {
        start
    } else {
        "auto"
    }
}

fn line(p: &mut Parser, computed: bool) -> Option<String> {
    let mut span = None;
    let mut integer = None;
    let mut math = None;
    let mut ident = None;
    let mut count = 0;
    while !p.is_exhausted() {
        p.skip_whitespace();
        let state = p.state();
        let start = p.position();
        match p.next().ok()? {
            Token::Delim('/') => {
                p.reset(&state);
                break;
            }
            Token::Ident(v) if v.eq_ignore_ascii_case("auto") => {
                if count != 0 {
                    return None;
                }
                return Some("auto".into());
            }
            Token::Ident(v) if v.eq_ignore_ascii_case("span") && span.is_none() => {
                span = Some(count)
            }
            Token::Ident(v)
                if ident.is_none()
                    && !v.eq_ignore_ascii_case("span")
                    && !v.eq_ignore_ascii_case("default")
                    && !crate::grid_template::wide(v)
                    && !v.eq_ignore_ascii_case("revert-rule") =>
            {
                let mut s = String::new();
                cssparser::serialize_identifier(v, &mut s).ok()?;
                ident = Some(s);
            }
            Token::Number {
                int_value: Some(n), ..
            } if integer.is_none() && *n != 0 => integer = Some(*n),
            Token::Function(_) if integer.is_none() => {
                p.parse_nested_block::<_, _, ()>(|p| {
                    while p.next().is_ok() {}
                    Ok(())
                })
                .ok()?;
                let (n, 0, 0) = crate::evaluate_css_math_double(
                    &crate::style::ascii_lowercase(p.slice_from(start)),
                    |_| None,
                )?
                else {
                    return None;
                };
                integer = Some((n + 0.5).floor() as i32);
                math = Some(n);
            }
            _ => return None,
        }
        count += 1;
    }
    if count == 0 || span.is_some_and(|i| count == 1 || (i != 0 && i + 1 != count)) {
        return None;
    }
    if let Some(n) = integer.as_mut() {
        if math.is_some() && computed && (*n == 0 || (span.is_some() && *n < 0)) {
            *n = 1
        }
        if math.is_none() && span.is_some() && *n < 1 {
            return None;
        }
    }
    let mut result = Vec::with_capacity(count);
    if span.is_some() {
        result.push("span".into())
    }
    if let Some(n) = math
        && !computed
    {
        result.push(format!("calc({n})"))
    } else if let Some(n) = integer
        && !(n == 1 && span.is_some() && ident.is_some())
    {
        result.push(n.to_string())
    }
    result.extend(ident);
    Some(result.join(" "))
}

pub(crate) fn value(raw: &str, computed: bool) -> Option<String> {
    let mut p = Parser::new(raw);
    let v = line(&mut p, computed)?;
    p.is_exhausted().then_some(v)
}

pub(crate) fn components(raw: &str, n: usize) -> Option<Vec<String>> {
    let mut p = Parser::new(raw);
    let mut parts = vec![line(&mut p, false)?];
    while !p.is_exhausted() {
        if parts.len() == n {
            return None;
        }
        p.expect_delim('/').ok()?;
        parts.push(line(&mut p, false)?);
    }
    while parts.len() < n {
        parts.push(omitted(&parts[usize::from(parts.len() == 3)]).into());
    }
    Some(parts)
}

pub(crate) fn serialize(v: &[String]) -> String {
    let mut n = v.len();
    while n > 1 && v[n - 1] == omitted(&v[usize::from(n == 4)]) {
        n -= 1
    }
    v[..n].join(" / ")
}

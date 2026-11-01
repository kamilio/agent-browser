//! CSSOM serialization of comma-separated media queries.
use crate::MediaViewport;

/// Layout needs only a boolean; ordinary media types and single features don't
/// need the serialized CSSOM list.
pub(crate) fn matches(
    text: &str,
    viewport: &MediaViewport,
    coarse: bool,
    screen: (f32, f32),
) -> bool {
    let text = text.trim();
    if text.is_empty() || text.eq_ignore_ascii_case("screen") || text.eq_ignore_ascii_case("all") {
        return true;
    }
    if text.eq_ignore_ascii_case("print") || text.eq_ignore_ascii_case("not all") {
        return false;
    }
    if let Some(expr) = text.strip_prefix('(').and_then(|s| s.strip_suffix(')'))
        && expr.bytes().all(|b| {
            b.is_ascii_alphanumeric() || b.is_ascii_whitespace() || b"-:./<=>".contains(&b)
        })
        && !expr.contains("/*")
    {
        return feature(expr.trim(), viewport, coarse, screen) == Some(true);
    }
    parse_on_screen(text, Some((viewport, coarse)), screen).1
}

pub fn parse_list(text: &str) -> Vec<String> {
    parse(text, None).0
}

pub fn parse(text: &str, viewport: Option<(&MediaViewport, bool)>) -> (Vec<String>, bool) {
    parse_on_screen(
        text,
        viewport,
        viewport.map_or((0., 0.), |(vp, _)| (vp.width, vp.height)),
    )
}

pub fn parse_on_screen(
    text: &str,
    viewport: Option<(&MediaViewport, bool)>,
    screen: (f32, f32),
) -> (Vec<String>, bool) {
    let mut matched = false;
    let mut queries = Vec::new();
    branches(text, |words, invalid| {
        let (css, value) = branch(words, invalid, viewport, screen, 0);
        queries.push(css);
        matched |= value == Some(true);
    });
    let empty = queries.is_empty();
    (queries, empty || matched)
}

fn branches(text: &str, mut emit: impl FnMut(&[String], bool)) {
    if text.trim().is_empty() {
        return;
    }
    let mut words = Vec::new();
    let mut token = String::new();
    let mut close = Vec::new();
    let mut quote = None;
    let mut escaped = false;
    let mut invalid = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if escaped {
            token.push(c);
            escaped = false;
        } else if c == '\\' {
            token.push(c);
            escaped = true;
        } else if let Some(q) = quote {
            token.push(c);
            if c == q {
                quote = None;
            }
        } else if matches!(c, '"' | '\'') {
            token.push(c);
            quote = Some(c);
        } else if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            while let Some(ch) = chars.next() {
                if ch == '*' && chars.next_if_eq(&'/').is_some() {
                    break;
                }
            }
            if close.is_empty() && !token.is_empty() {
                words.push(std::mem::take(&mut token));
            }
        } else if matches!(c, '(' | '[' | '{') {
            close.push(match c {
                '(' => ')',
                '[' => ']',
                _ => '}',
            });
            token.push(c);
        } else if matches!(c, ')' | ']' | '}') {
            invalid |= close.pop() != Some(c);
            token.push(c);
            if close.is_empty() {
                words.push(std::mem::take(&mut token));
            }
        } else if close.is_empty() && (c == ',' || c.is_ascii_whitespace()) {
            if !token.is_empty() {
                words.push(std::mem::take(&mut token));
            }
            if c == ',' {
                emit(&words, invalid);
                words.clear();
                invalid = false;
            }
        } else {
            token.push(c);
        }
    }
    token.extend(close.into_iter().rev());
    if !token.is_empty() {
        words.push(token);
    }
    emit(&words, invalid || quote.is_some());
}

fn ident(s: &str) -> bool {
    let mut chars = s.chars().peekable();
    if chars.peek() == Some(&'-') {
        chars.next();
    }
    if !chars
        .peek()
        .is_some_and(|c| c.is_ascii_alphabetic() || !c.is_ascii() || matches!(c, '_' | '-' | '\\'))
    {
        return false;
    }
    while let Some(c) = chars.next() {
        if c == '\\' {
            if chars.next().is_none() {
                return false;
            }
        } else if c.is_ascii() && !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_') {
            return false;
        }
    }
    true
}

// A function token in a media condition is a <general-enclosed>: valid syntax
// with an unknown truth value, even underneath "not".
fn function_condition(s: &str) -> bool {
    s.split_once('(').is_some_and(|(name, _)| ident(name))
}

fn branch(
    words: &[String],
    invalid: bool,
    viewport: Option<(&MediaViewport, bool)>,
    screen: (f32, f32),
    depth: usize,
) -> (String, Option<bool>) {
    let mut value = Some(true);
    let negate = words.first().is_some_and(|w| w.eq_ignore_ascii_case("not"));
    let finish = |css, b: Option<bool>| (css, b.map(|b| b != negate));
    if invalid || words.is_empty() {
        return ("not all".into(), None);
    }
    let mut i =
        usize::from(words[0].eq_ignore_ascii_case("not") || words[0].eq_ignore_ascii_case("only"));
    let Some(first) = words.get(i) else {
        return ("not all".into(), None);
    };
    let typed = !first.starts_with('(') && !function_condition(first);
    let mut result = Vec::new();
    if typed {
        let ty = first.to_ascii_lowercase();
        if !ident(first) || matches!(ty.as_str(), "not" | "only" | "and" | "or" | "layer") {
            return ("not all".into(), None);
        }
        if i != 0 {
            result.push(words[0].to_ascii_lowercase());
        }
        value = Some(matches!(ty.as_str(), "screen" | "all"));
        result.push(ty);
        i += 1;
        if i == words.len() {
            return finish(result.join(" "), value);
        }
        if !words[i].eq_ignore_ascii_case("and") {
            return ("not all".into(), None);
        }
        if result == ["all"] {
            result.clear();
        } else {
            result.push("and".into());
        }
        i += 1;
    } else if i != 0 {
        if !words[0].eq_ignore_ascii_case("not") || words.len() != 2 {
            return ("not all".into(), None);
        }
        result.push("not".into());
    }
    let mut op = None;
    loop {
        let Some(term) = words.get(i) else {
            return ("not all".into(), None);
        };
        let (css, test) = if function_condition(term) {
            (term.clone(), None)
        } else {
            let Some(inner) = term.strip_prefix('(').and_then(|s| s.strip_suffix(')')) else {
                return ("not all".into(), None);
            };
            let inner = inner.trim();
            let condition = if let Some((name, value)) = inner.split_once(':')
                && ident(name.trim())
            {
                let name = name.trim();
                let name = if name.starts_with("--") {
                    name.to_owned()
                } else {
                    name.to_ascii_lowercase()
                };
                let value = value.trim();
                if matches!(
                    name.as_str(),
                    "aspect-ratio"
                        | "min-aspect-ratio"
                        | "max-aspect-ratio"
                        | "device-aspect-ratio"
                        | "min-device-aspect-ratio"
                        | "max-device-aspect-ratio"
                ) && let Some((num, den)) = value.split_once('/')
                    && crate::parse_media_ratio(value).is_some()
                {
                    format!("{name}: {} / {}", num.trim(), den.trim())
                } else if matches!(
                    name.as_str(),
                    "resolution" | "min-resolution" | "max-resolution"
                ) && value.contains('(')
                    && let Some(v) =
                        crate::evaluate_dimension_math(value, crate::resolution_dimension)
                {
                    format!("{name}: calc({v}dppx)")
                } else {
                    format!("{name}: {value}")
                }
            } else if ident(inner) && !inner.starts_with("--") {
                inner.to_ascii_lowercase()
            } else {
                inner.to_owned()
            };
            let test = viewport.and_then(|(vp, coarse)| {
                if (inner.starts_with('(')
                    || function_condition(inner)
                    || inner
                        .get(..4)
                        .is_some_and(|s| s.eq_ignore_ascii_case("not ")))
                    && depth < 32
                {
                    let mut nested = None;
                    let mut count = 0;
                    branches(inner, |words, invalid| {
                        count += 1;
                        nested = branch(words, invalid, viewport, screen, depth + 1).1;
                    });
                    if count == 1 { nested } else { None }
                } else {
                    feature(&condition, vp, coarse, screen)
                }
            });
            (format!("({condition})"), test)
        };
        let or = op.as_deref() == Some("or");
        // In three-valued logic false decides AND and true decides OR.
        value = if i == 0 {
            test
        } else if [value, test].contains(&Some(or)) {
            Some(or)
        } else if value.is_some() && test.is_some() {
            Some(!or)
        } else {
            None
        };
        result.push(css);
        i += 1;
        if i == words.len() {
            return finish(result.join(" "), value);
        }
        let next = words[i].to_ascii_lowercase();
        if next != "and" && (typed || next != "or") || op.as_ref().is_some_and(|o| o != &next) {
            return ("not all".into(), None);
        }
        op = Some(next.clone());
        result.push(next);
        i += 1;
    }
}

fn feature(expr: &str, vp: &MediaViewport, coarse: bool, screen: (f32, f32)) -> Option<bool> {
    let low = expr.to_ascii_lowercase();
    let (name, value) = low
        .split_once(':')
        .map_or((low.as_str(), None), |(k, v)| (k.trim(), Some(v.trim())));
    let (actual, keywords) = match name {
        // This is a bitmap display; scan modes apply only to television media.
        "scan" => {
            return match value {
                None | Some("interlace" | "progressive") => Some(false),
                _ => None,
            };
        }
        "grid" => {
            return match value {
                None => Some(false),
                Some(v) => match v.parse::<i32>().ok()? {
                    0 => Some(true),
                    1 => Some(false),
                    _ => None,
                },
            };
        }
        "pointer" | "any-pointer" => (if coarse { "coarse" } else { "fine" }, "none coarse fine"),
        "hover" | "any-hover" => (if coarse { "none" } else { "hover" }, "none hover"),
        "prefers-color-scheme" => (vp.color_scheme.as_str(), "light dark"),
        "orientation" => (
            if vp.width > vp.height {
                "landscape"
            } else {
                "portrait"
            },
            "portrait landscape",
        ),
        "prefers-reduced-motion" => (
            if vp.reduced_motion {
                "reduce"
            } else {
                "no-preference"
            },
            "reduce no-preference",
        ),
        "prefers-reduced-data" | "prefers-reduced-transparency" => {
            ("no-preference", "no-preference reduce")
        }
        "prefers-contrast" => ("no-preference", "no-preference less more custom"),
        "forced-colors" => ("none", "none active"),
        "inverted-colors" => ("none", "none inverted"),
        "dynamic-range" | "video-dynamic-range" => ("standard", "standard high"),
        "overflow-inline" => ("scroll", "scroll none"),
        "overflow-block" => ("scroll", "scroll none paged"),
        "update" => ("fast", "none slow fast"),
        "scripting" => ("enabled", "enabled none initial-only"),
        "navigation-controls" => ("none", "none back-button"),
        "display-mode" => (
            "browser",
            "browser fullscreen minimal-ui standalone picture-in-picture unframed window-controls-overlay",
        ),
        "display-state" => ("normal", "normal fullscreen minimized maximized"),
        "resizable" => ("true", "true false"),
        _ => {
            let n = name
                .strip_prefix("min-")
                .or_else(|| name.strip_prefix("max-"))
                .unwrap_or(name);
            let Some(actual) = numeric_feature(n, vp, screen) else {
                return if value.is_none() {
                    numeric_range(name, vp, screen)
                } else {
                    None
                };
            };
            let Some(v) = value else {
                return (n == name).then_some(actual != 0.);
            };
            let target = numeric_value(n, v, vp)?;
            return Some(if name.starts_with("min-") {
                actual >= target
            } else if name.starts_with("max-") {
                actual <= target
            } else {
                actual == target
            });
        }
    };
    let Some(v) = value else {
        return Some(!matches!(actual, "none" | "no-preference" | "false"));
    };
    if !keywords.split_ascii_whitespace().any(|word| v == word) {
        return None;
    }
    Some(
        v == actual
            || coarse && matches!((name, v), ("any-pointer", "fine") | ("any-hover", "hover")),
    )
}

fn numeric_feature(name: &str, vp: &MediaViewport, screen: (f32, f32)) -> Option<f32> {
    Some(match name {
        "width" => vp.width,
        "height" => vp.height,
        "aspect-ratio" => vp.width / vp.height,
        "device-width" => screen.0,
        "device-height" => screen.1,
        "device-aspect-ratio" => screen.0 / screen.1,
        "resolution" => vp.device_pixel_ratio,
        "color" => 8.,
        "monochrome" | "color-index" => 0.,
        _ => return None,
    })
}

fn numeric_value(name: &str, value: &str, vp: &MediaViewport) -> Option<f32> {
    match name {
        "width" | "height" | "device-width" | "device-height" => {
            crate::parse_media_length(value, vp)
        }
        "aspect-ratio" | "device-aspect-ratio" => crate::parse_media_ratio(value),
        "resolution" => crate::parse_media_resolution(value),
        _ => value.parse::<i32>().ok().map(|n| n as f32),
    }
}

fn numeric_range(expr: &str, vp: &MediaViewport, screen: (f32, f32)) -> Option<bool> {
    fn split(s: &str) -> Option<(&str, &str, &str)> {
        let i = s.find(['<', '>', '='])?;
        let rest = &s[i..];
        let n = if rest.starts_with("<=") || rest.starts_with(">=") {
            2
        } else {
            1
        };
        Some((s[..i].trim(), &rest[..n], rest[n..].trim()))
    }
    fn compare(a: f32, op: &str, b: f32) -> bool {
        match op {
            "<" => a < b,
            "<=" => a <= b,
            ">" => a > b,
            ">=" => a >= b,
            _ => a == b,
        }
    }
    let (a, op, rest) = split(expr)?;
    if let Some((b, op2, c)) = split(rest) {
        if op.starts_with('=') || op.as_bytes()[0] != op2.as_bytes()[0] {
            return None;
        }
        let actual = numeric_feature(b, vp, screen)?;
        let (lower, upper) = (numeric_value(b, a, vp)?, numeric_value(b, c, vp)?);
        Some(compare(lower, op, actual) && compare(actual, op2, upper))
    } else if let Some(actual) = numeric_feature(a, vp, screen) {
        Some(compare(actual, op, numeric_value(a, rest, vp)?))
    } else {
        let actual = numeric_feature(rest, vp, screen)?;
        Some(compare(numeric_value(rest, a, vp)?, op, actual))
    }
}

//! CSS font shorthand syntax shared by canvas font selection and CSS callers.
use std::borrow::Cow;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CssFontShorthand {
    pub font_style: String,
    pub font_weight: String,
    pub font_stretch: String,
    pub font_size: String,
    pub line_height: String,
    pub font_family: String,
    pub small_caps: bool,
}

/// Longhands reset by the font shorthand, in normal shorthand expansion order.
pub const FONT_LONGHANDS: [&str; 19] = [
    "font-style",
    "font-variant-caps",
    "font-variant-ligatures",
    "font-variant-numeric",
    "font-variant-east-asian",
    "font-variant-alternates",
    "font-size-adjust",
    "font-language-override",
    "font-kerning",
    "font-optical-sizing",
    "font-feature-settings",
    "font-variation-settings",
    "font-variant-position",
    "font-variant-emoji",
    "font-weight",
    "font-stretch",
    "font-size",
    "line-height",
    "font-family",
];

pub fn system_font(source: &str) -> Option<&'static str> {
    let parts = tokens(source)?;
    let [Token::Word(word, true)] = parts.as_slice() else {
        return None;
    };
    match word.to_ascii_lowercase().as_str() {
        "caption" => Some("caption"),
        "icon" => Some("icon"),
        "menu" => Some("menu"),
        "message-box" => Some("message-box"),
        "small-caption" => Some("small-caption"),
        "status-bar" => Some("status-bar"),
        _ => None,
    }
}

/// An empty list represents a system font or a value awaiting variable substitution.
pub fn font_components(source: &str) -> Option<Vec<Cow<'static, str>>> {
    let parts = tokens(source)?;
    if let [Token::Word(word, _)] = parts.as_slice() {
        let word = word.to_ascii_lowercase();
        if wide(&word) && word != "default" {
            return Some(vec![Cow::Owned(word); FONT_LONGHANDS.len()]);
        }
        if matches!(
            word.as_str(),
            "caption" | "icon" | "menu" | "message-box" | "small-caption" | "status-bar"
        ) {
            return Some(Vec::new());
        }
    }
    if pending_font(&parts, 0)? {
        return Some(Vec::new());
    }
    let font = parse_font_tokens(parts)?;
    let mut values = vec![Cow::Borrowed("normal"); FONT_LONGHANDS.len()];
    values[0] = font.font_style.into();
    if font.small_caps {
        values[1] = "small-caps".into();
    }
    values[6] = "none".into();
    values[8] = "auto".into();
    values[9] = "auto".into();
    values[14] = font.font_weight.into();
    values[15] = font.font_stretch.into();
    values[16] = font.font_size.into();
    if values[16].contains('(') {
        if let Some(px) = resolve_font_size(&values[16], |unit| match unit {
            "px" => Some(1.),
            "pt" => Some(96. / 72.),
            "pc" => Some(16.),
            "in" => Some(96.),
            "cm" => Some(96. / 2.54),
            "mm" => Some(96. / 25.4),
            "q" => Some(96. / 101.6),
            _ => None,
        }) {
            values[16] = format!("calc({px}px)").into();
        }
    } else if values[16] == "0" {
        values[16] = "0px".into();
    }
    values[17] = font.line_height.into();
    values[18] = font.font_family.into();
    Some(values)
}

fn pending_font(parts: &[Token], depth: usize) -> Option<bool> {
    if depth > 32 {
        return None;
    }
    let mut pending = false;
    for token in parts {
        let Token::Word(word, _) = token else {
            continue;
        };
        if let Some((name, args)) = word.split_once('(') {
            let args = tokens(args.strip_suffix(')')?)?;
            if name.eq_ignore_ascii_case("var") {
                let Some(Token::Word(name, true)) = args.first() else {
                    return None;
                };
                if !name.starts_with("--")
                    || name.len() == 2
                    || args.len() > 1 && !matches!(args[1], Token::Comma)
                {
                    return None;
                }
                pending = true;
            }
            pending |= pending_font(&args, depth + 1)?;
        } else if word.contains([';', '!', ')', '[', ']', '{', '}']) {
            return None;
        }
    }
    Some(pending)
}

pub const FONT_VARIANT_LONGHANDS: [&str; 7] = [
    "font-variant-ligatures",
    "font-variant-caps",
    "font-variant-numeric",
    "font-variant-east-asian",
    "font-variant-alternates",
    "font-variant-position",
    "font-variant-emoji",
];

pub fn font_variant_components(source: &str) -> Option<Vec<String>> {
    let parts = tokens(source)?;
    if let [Token::Word(word, _)] = parts.as_slice() {
        let word = word.to_ascii_lowercase();
        if word == "normal" || wide(&word) && word != "default" {
            return Some(vec![word; 7]);
        }
        if word == "none" {
            let mut v = vec!["normal".into(); 7];
            v[0] = "none".into();
            return Some(v);
        }
    }
    if pending_font(&parts, 0)? {
        return Some(Vec::new());
    }
    if parts.is_empty() {
        return None;
    }
    let mut chosen = Vec::new();
    let mut seen = 0u32;
    for part in parts {
        let Token::Word(word, _) = part else {
            return None;
        };
        let lower = word.to_ascii_lowercase();
        let (index, bit) = match lower.as_str() {
            "common-ligatures" | "no-common-ligatures" => (0, 0),
            "discretionary-ligatures" | "no-discretionary-ligatures" => (0, 1),
            "historical-ligatures" | "no-historical-ligatures" => (0, 2),
            "contextual" | "no-contextual" => (0, 3),
            "small-caps" | "all-small-caps" | "petite-caps" | "all-petite-caps" | "unicase"
            | "titling-caps" => (1, 4),
            "lining-nums" | "oldstyle-nums" => (2, 5),
            "proportional-nums" | "tabular-nums" => (2, 6),
            "diagonal-fractions" | "stacked-fractions" => (2, 7),
            "ordinal" => (2, 8),
            "slashed-zero" => (2, 9),
            "jis78" | "jis83" | "jis90" | "jis04" | "simplified" | "traditional" => (3, 10),
            "full-width" | "proportional-width" => (3, 11),
            "ruby" => (3, 12),
            "historical-forms" => (4, 13),
            "sub" | "super" => (5, 20),
            "text" | "emoji" | "unicode" => (6, 21),
            _ => {
                let (name, args) = word.split_once('(')?;
                let functions = [
                    "stylistic",
                    "styleset",
                    "character-variant",
                    "swash",
                    "ornaments",
                    "annotation",
                ];
                let position = functions
                    .iter()
                    .position(|n| name.eq_ignore_ascii_case(n))?;
                let args = tokens(args.strip_suffix(')')?)?;
                if args.is_empty()
                    || args.len() % 2 == 0
                    || !matches!(position, 1 | 2) && args.len() != 1
                {
                    return None;
                }
                for (i, arg) in args.iter().enumerate() {
                    match arg {
                        Token::Word(name, true)
                            if i % 2 == 0 && !wide(name) && !name.eq_ignore_ascii_case("none") => {}
                        Token::Comma if i % 2 == 1 => {}
                        _ => return None,
                    }
                }
                (4, 14 + position)
            }
        };
        if seen & (1 << bit) != 0 {
            return None;
        }
        seen |= 1 << bit;
        let value = if let Some((name, args)) = word.split_once('(') {
            format!("{}({args}", name.to_ascii_lowercase())
        } else {
            lower
        };
        chosen.push((index, bit, value));
    }
    chosen.sort_by_key(|v| v.1);
    let mut values = vec![String::new(); 7];
    for (index, _, word) in chosen {
        if !values[index].is_empty() {
            values[index].push(' ');
        }
        values[index].push_str(&word);
    }
    for value in &mut values {
        if value.is_empty() {
            *value = "normal".into();
        }
    }
    Some(values)
}

pub fn font_longhand(name: &str, source: &str) -> Option<String> {
    let parts = tokens(source)?;
    let simple = match parts.as_slice() {
        [Token::Word(word, _)] => Some(word.to_ascii_lowercase()),
        _ => None,
    };
    if let Some(word) = &simple
        && wide(word)
        && word != "default"
    {
        return Some(word.clone());
    }
    if pending_font(&parts, 0)? {
        return Some(crate::css_variables::trim_open_comment(source).to_owned());
    }
    if let Some(index) = FONT_VARIANT_LONGHANDS.iter().position(|key| *key == name) {
        let mut values = font_variant_components(source)?;
        if values
            .iter()
            .enumerate()
            .any(|(i, v)| i != index && v != "normal")
        {
            return None;
        }
        return Some(std::mem::take(&mut values[index]));
    }
    match name {
        "font-weight" => crate::parse_font_weight(simple.as_deref()?),
        "font-style" => {
            match parts.as_slice() {
                [Token::Word(word, _)]
                    if matches!(
                        word.to_ascii_lowercase().as_str(),
                        "normal" | "italic" | "oblique"
                    ) => {}
                [Token::Word(word, _), Token::Word(_, _)]
                    if word.eq_ignore_ascii_case("oblique") => {}
                _ => return None,
            }
            Some(parse_css_font_shorthand(&format!("{source} 10px serif"))?.font_style)
        }
        "font-size" => {
            let value = simple?;
            resolve_font_size(&value, |_| Some(16.))?;
            Some(if value == "0" { "0px".into() } else { value })
        }
        "line-height" => {
            let value = simple?;
            if value == "normal" {
                return Some(value);
            }
            if value
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphabetic)
                && !["calc(", "min(", "max(", "clamp("]
                    .iter()
                    .any(|f| value.starts_with(f))
            {
                return None;
            }
            resolve_css_quantity(&value, |_| Some(16.), true, false)?;
            Some(value)
        }
        "font-family" => Some(parse_css_font_shorthand(&format!("10px {source}"))?.font_family),
        "font-stretch" => simple.filter(|v| {
            matches!(
                v.as_str(),
                "normal"
                    | "ultra-condensed"
                    | "extra-condensed"
                    | "condensed"
                    | "semi-condensed"
                    | "semi-expanded"
                    | "expanded"
                    | "extra-expanded"
                    | "ultra-expanded"
            ) || v
                .strip_suffix('%')
                .is_some_and(|n| n.parse::<f64>().is_ok_and(|n| n.is_finite() && n >= 0.))
        }),
        _ => Some(source.to_owned()),
    }
}

pub fn serialize_font(values: &[impl AsRef<str>]) -> Option<String> {
    if values.len() != FONT_LONGHANDS.len() {
        return None;
    }
    let values: [&str; 19] = std::array::from_fn(|i| values[i].as_ref());
    if values.iter().any(|v| v.is_empty()) {
        return None;
    }
    if wide(values[0]) && values.iter().all(|v| v == &values[0]) {
        return Some(values[0].to_owned());
    }
    if values.iter().any(|v| wide(v)) {
        return None;
    }
    for (i, value) in values.iter().enumerate().take(14).skip(2) {
        let initial = match i {
            6 => "none",
            8 | 9 => "auto",
            _ => "normal",
        };
        if *value != initial {
            return None;
        }
    }
    if !matches!(values[1], "normal" | "small-caps") || values[15].ends_with('%') {
        return None;
    }
    let mut out = String::new();
    for i in [0, 1, 14, 15] {
        if values[i] != "normal" {
            out.push_str(values[i]);
            out.push(' ');
        }
    }
    out.push_str(values[16]);
    if values[17] != "normal" {
        out.push_str(" / ");
        out.push_str(values[17]);
    }
    out.push(' ');
    out.push_str(values[18]);
    if values.iter().any(|v| v.contains('(')) {
        parse_css_font_shorthand(&out)?;
    }
    Some(out)
}

#[derive(Debug)]
pub(crate) enum Token {
    Word(String, bool),
    String(String),
    Slash,
    Comma,
}

fn ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c as u32 >= 128
}

pub(crate) fn escape(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<char> {
    let first = chars.next()?;
    if matches!(first, '\n' | '\r' | '\x0c') {
        return None;
    }
    if !first.is_ascii_hexdigit() {
        return Some(if first == '\0' { '\u{fffd}' } else { first });
    }
    let mut value = first.to_digit(16)?;
    for _ in 1..6 {
        let Some(next) = chars.peek().copied().filter(char::is_ascii_hexdigit) else {
            break;
        };
        chars.next();
        value = value * 16 + next.to_digit(16)?;
    }
    if chars.peek().is_some_and(|c| c.is_ascii_whitespace())
        && chars.next() == Some('\r')
        && chars.peek() == Some(&'\n')
    {
        chars.next();
    }
    Some(
        char::from_u32(value)
            .filter(|c| *c != '\0')
            .unwrap_or('\u{fffd}'),
    )
}

pub(crate) fn tokens(source: &str) -> Option<Vec<Token>> {
    // Scan ordinary words directly. Continue with the full tokenizer at the
    // first escape, string, function or non-ASCII word; no preliminary scan.
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    'plain: while i < bytes.len() {
        match bytes[i] {
            b if b.is_ascii_whitespace() => i += 1,
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i = source[i + 2..]
                    .find("*/")
                    .map_or(bytes.len(), |end| i + end + 4);
            }
            b'/' => {
                out.push(Token::Slash);
                i += 1;
            }
            b',' => {
                out.push(Token::Comma);
                i += 1;
            }
            _ => {
                let start = i;
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && !matches!(bytes[i], b'/' | b',')
                {
                    if !bytes[i].is_ascii() || matches!(bytes[i], b'\\' | b'(' | b'\'' | b'"') {
                        i = start;
                        break 'plain;
                    }
                    i += 1;
                }
                let word = &source[start..i];
                let first = bytes[start];
                let ident = (first.is_ascii_alphabetic()
                    || first == b'_'
                    || first == b'-'
                        && bytes
                            .get(start + 1)
                            .is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'_' | b'-')))
                    && word
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
                out.push(Token::Word(word.to_owned(), ident));
            }
        }
    }
    let source = &source[i..];
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_ascii_whitespace() => {}
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut star = false;
                for c in chars.by_ref() {
                    if star && c == '/' {
                        break;
                    }
                    star = c == '*';
                }
            }
            '/' => out.push(Token::Slash),
            ',' => out.push(Token::Comma),
            '\'' | '"' => {
                let mut value = String::new();
                while let Some(next) = chars.next() {
                    if next == c {
                        break;
                    }
                    if matches!(next, '\n' | '\r' | '\x0c') {
                        return None;
                    }
                    if next == '\\' {
                        if chars
                            .peek()
                            .is_some_and(|c| matches!(c, '\n' | '\r' | '\x0c'))
                        {
                            if chars.next() == Some('\r') && chars.peek() == Some(&'\n') {
                                chars.next();
                            }
                        } else if chars.peek().is_some() {
                            value.push(escape(&mut chars)?);
                        }
                    } else {
                        value.push(if next == '\0' { '\u{fffd}' } else { next });
                    }
                }
                out.push(Token::String(value));
            }
            _ => {
                let mut ident = ident_start(c)
                    || c == '\\'
                    || c == '-'
                        && chars
                            .peek()
                            .is_some_and(|c| ident_start(*c) || matches!(c, '-' | '\\'));
                let mut value = String::new();
                value.push(if c == '\\' { escape(&mut chars)? } else { c });
                while let Some(&next) = chars.peek() {
                    if next.is_ascii_whitespace() || matches!(next, '/' | ',' | '\'' | '"') {
                        break;
                    }
                    chars.next();
                    if next == '(' {
                        ident = false;
                        value.push(next);
                        let mut depth = 1;
                        if !source.contains("/*") && !source.contains(['\'', '"', '\\']) {
                            for c in chars.by_ref() {
                                if c == '(' {
                                    depth += 1;
                                    if depth > 32 {
                                        return None;
                                    }
                                }
                                if c == ')' {
                                    depth -= 1;
                                }
                                value.push(c);
                                if depth == 0 {
                                    break;
                                }
                            }
                        } else {
                            let mut quote = None;
                            let mut escaped = false;
                            while let Some(c) = chars.next() {
                                if escaped {
                                    value.push(c);
                                    escaped = false;
                                    continue;
                                }
                                if c == '\\' {
                                    value.push(c);
                                    escaped = true;
                                    continue;
                                }
                                if let Some(q) = quote {
                                    value.push(c);
                                    if c == q {
                                        quote = None;
                                    }
                                    continue;
                                }
                                if matches!(c, '\'' | '"') {
                                    value.push(c);
                                    quote = Some(c);
                                    continue;
                                }
                                if c == '/' && chars.peek() == Some(&'*') {
                                    value.push(c);
                                    value.push(chars.next()?);
                                    let mut star = false;
                                    for c in chars.by_ref() {
                                        value.push(c);
                                        if star && c == '/' {
                                            break;
                                        }
                                        star = c == '*';
                                    }
                                    continue;
                                }
                                if c == '(' {
                                    depth += 1;
                                    if depth > 32 {
                                        return None;
                                    }
                                }
                                if c == ')' {
                                    depth -= 1;
                                }
                                value.push(c);
                                if depth == 0 {
                                    break;
                                }
                            }
                            if let Some(q) = quote {
                                value.push(q);
                            }
                        }
                        for _ in 0..depth {
                            value.push(')');
                        }
                        break;
                    }
                    value.push(if next == '\\' {
                        escape(&mut chars)?
                    } else {
                        ident &= ident_start(next) || next.is_ascii_digit() || next == '-';
                        next
                    });
                }
                out.push(Token::Word(value, ident));
            }
        }
    }
    Some(out)
}

fn wide(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "inherit" | "initial" | "unset" | "revert" | "revert-layer" | "default"
    )
}
fn generic(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "serif"
            | "sans-serif"
            | "monospace"
            | "cursive"
            | "fantasy"
            | "system-ui"
            | "ui-serif"
            | "ui-sans-serif"
            | "ui-monospace"
            | "ui-rounded"
            | "math"
            | "fangsong"
    )
}
fn quoted(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '\\' | '"' => {
                out.push('\\');
                out.push(c)
            }
            c if c.is_control() => out.push_str(&format!("\\{:x} ", c as u32)),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn family_groups(parts: &[Token]) -> Option<Vec<(String, bool)>> {
    let mut out = Vec::new();
    for group in parts.split(|t| matches!(t, Token::Comma)) {
        if let [Token::String(value)] = group {
            out.push((value.clone(), true));
            continue;
        }
        if group.is_empty() {
            return None;
        }
        let mut names = Vec::new();
        for part in group {
            let Token::Word(value, true) = part else {
                return None;
            };
            if wide(value) {
                return None;
            }
            names.push(value.as_str());
        }
        out.push((names.join(" "), false));
    }
    Some(out)
}

/// Family names without quotes, retaining whether a name denotes a generic family.
pub fn font_family_names(source: &str) -> Option<Vec<(String, bool)>> {
    Some(
        family_groups(&tokens(source)?)?
            .into_iter()
            .map(|(name, quoted)| {
                let generic = !quoted && generic(&name);
                (name, generic)
            })
            .collect(),
    )
}

/// Parse a CSS font shorthand, including strings, escapes and optional line height.
/// Preserve specified keywords; computed style and canvas resolve font weight later.
pub fn parse_css_font_shorthand(source: &str) -> Option<CssFontShorthand> {
    parse_font_tokens(tokens(source)?)
}

fn parse_font_tokens(parts: Vec<Token>) -> Option<CssFontShorthand> {
    if let [Token::Word(system, _)] = parts.as_slice()
        && matches!(
            system.to_ascii_lowercase().as_str(),
            "caption" | "icon" | "menu" | "message-box" | "small-caption" | "status-bar"
        )
    {
        return parse_css_font_shorthand("16px Arial");
    }
    let mut style = None;
    let mut weight = None;
    let mut small_caps = false;
    let mut stretch = None;
    let mut count = 0;
    let mut index = 0;
    while let Some(Token::Word(word, _)) = parts.get(index) {
        let lower = word.to_ascii_lowercase();
        match lower.as_str() {
            "normal" => {}
            "italic" | "oblique" => {
                if style.is_some() {
                    return None;
                }
                style = Some(lower.clone());
                if lower == "oblique"
                    && let Some(Token::Word(angle, _)) = parts.get(index + 1)
                {
                    let lower = angle.to_ascii_lowercase();
                    if let Some((number, factor)) = [
                        ("deg", 1.),
                        ("grad", 0.9),
                        ("rad", 180. / std::f64::consts::PI),
                        ("turn", 360.),
                    ]
                    .iter()
                    .find_map(|(unit, factor)| lower.strip_suffix(unit).map(|s| (s, *factor)))
                    {
                        let degrees = number.parse::<f64>().ok()? * factor;
                        if !degrees.is_finite() || !(-90. ..=90.).contains(&degrees) {
                            return None;
                        }
                        style = Some(format!("oblique {degrees}deg"));
                        index += 1;
                    }
                }
            }
            "small-caps" => {
                if small_caps {
                    return None;
                }
                small_caps = true;
            }
            "ultra-condensed" | "extra-condensed" | "condensed" | "semi-condensed"
            | "semi-expanded" | "expanded" | "extra-expanded" | "ultra-expanded" => {
                if stretch.is_some() {
                    return None;
                }
                stretch = Some(lower);
            }
            _ => {
                let Some(value) = crate::parse_font_weight(&lower) else {
                    break;
                };
                if weight.is_some() {
                    return None;
                }
                weight = Some(value);
            }
        }
        count += 1;
        if count > 4 {
            return None;
        }
        index += 1;
    }
    let Token::Word(size, _) = parts.get(index)? else {
        return None;
    };
    let size = size.to_ascii_lowercase();
    resolve_font_size(&size, |_| Some(16.))?;
    index += 1;
    let mut line_height = "normal".to_owned();
    if matches!(parts.get(index), Some(Token::Slash)) {
        index += 1;
        let Token::Word(value, _) = parts.get(index)? else {
            return None;
        };
        line_height = value.to_ascii_lowercase();
        if line_height != "normal"
            && !line_height
                .parse::<f64>()
                .is_ok_and(|v| v.is_finite() && v >= 0.)
        {
            if line_height
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphabetic)
                && !["calc(", "min(", "max(", "clamp("]
                    .iter()
                    .any(|name| line_height.starts_with(name))
            {
                return None;
            }
            resolve_css_quantity(&line_height, |_| Some(16.), true, false)?;
        }
        index += 1;
    }
    let families = family_groups(parts.get(index..)?)?;
    let font_family = families
        .into_iter()
        .map(|(name, was_quoted)| {
            let single = name.chars().next().is_some_and(ident_start)
                && name
                    .chars()
                    .all(|c| ident_start(c) || c.is_ascii_digit() || c == '-');
            if !single || wide(&name) || was_quoted && generic(&name) {
                quoted(&name)
            } else if generic(&name) {
                name.to_ascii_lowercase()
            } else {
                name
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    Some(CssFontShorthand {
        font_style: style.unwrap_or_else(|| "normal".into()),
        font_weight: weight.unwrap_or_else(|| "normal".into()),
        font_stretch: stretch.unwrap_or_else(|| "normal".into()),
        font_size: size,
        line_height,
        font_family,
        small_caps,
    })
}

fn unit(unit: &str) -> bool {
    matches!(
        unit,
        "px" | "pt"
            | "pc"
            | "in"
            | "cm"
            | "mm"
            | "q"
            | "em"
            | "rem"
            | "ex"
            | "rex"
            | "ch"
            | "rch"
            | "cap"
            | "rcap"
            | "ic"
            | "ric"
            | "lh"
            | "rlh"
            | "vw"
            | "vh"
            | "vi"
            | "vb"
            | "vmin"
            | "vmax"
            | "svw"
            | "svh"
            | "svi"
            | "svb"
            | "svmin"
            | "svmax"
            | "lvw"
            | "lvh"
            | "lvi"
            | "lvb"
            | "lvmin"
            | "lvmax"
            | "dvw"
            | "dvh"
            | "dvi"
            | "dvb"
            | "dvmin"
            | "dvmax"
            | "%"
    )
}

/// Resolve a font size using the caller's CSS unit and keyword scales.
/// Arithmetic tracks dimensions so a squared length cannot become a font size.
pub fn resolve_font_size(source: &str, scale: impl FnMut(&str) -> Option<f64>) -> Option<f64> {
    resolve_css_quantity(source, scale, false, false)
}

pub(crate) fn resolve_css_quantity(
    source: &str,
    mut scale: impl FnMut(&str) -> Option<f64>,
    number_allowed: bool,
    signed: bool,
) -> Option<f64> {
    if matches!(
        source,
        "xx-small"
            | "x-small"
            | "small"
            | "medium"
            | "large"
            | "x-large"
            | "xx-large"
            | "xxx-large"
            | "smaller"
            | "larger"
    ) {
        return scale(source);
    }
    struct Math<'a, F> {
        s: &'a str,
        p: usize,
        scale: F,
    }
    impl<F: FnMut(&str) -> Option<f64>> Math<'_, F> {
        fn ws(&mut self) -> bool {
            let start = self.p;
            while self
                .s
                .as_bytes()
                .get(self.p)
                .is_some_and(u8::is_ascii_whitespace)
            {
                self.p += 1;
            }
            let whitespace = self.p != start;
            if self.s.as_bytes().get(self.p) == Some(&b'/')
                && self.s.as_bytes().get(self.p + 1) == Some(&b'*')
            {
                return self.comments() || whitespace;
            }
            whitespace
        }
        #[cold]
        fn comments(&mut self) -> bool {
            let mut whitespace = false;
            while self.s[self.p..].starts_with("/*") {
                self.p += 2;
                self.p = self.s[self.p..]
                    .find("*/")
                    .map_or(self.s.len(), |end| self.p + end + 2);
                while self
                    .s
                    .as_bytes()
                    .get(self.p)
                    .is_some_and(u8::is_ascii_whitespace)
                {
                    whitespace = true;
                    self.p += 1;
                }
            }
            // Comments separate tokens but do not supply the whitespace required by + and -.
            whitespace
        }
        fn number(&mut self) -> Option<(f64, i32)> {
            let start = self.p;
            if self
                .s
                .as_bytes()
                .get(self.p)
                .is_some_and(|b| matches!(b, b'+' | b'-'))
            {
                self.p += 1
            }
            let digits = self.p;
            while self
                .s
                .as_bytes()
                .get(self.p)
                .is_some_and(u8::is_ascii_digit)
            {
                self.p += 1
            }
            let mut count = self.p - digits;
            if self.s.as_bytes().get(self.p) == Some(&b'.')
                && self
                    .s
                    .as_bytes()
                    .get(self.p + 1)
                    .is_some_and(u8::is_ascii_digit)
            {
                self.p += 1;
                let digits = self.p;
                while self
                    .s
                    .as_bytes()
                    .get(self.p)
                    .is_some_and(u8::is_ascii_digit)
                {
                    self.p += 1
                }
                count += self.p - digits;
            }
            if count == 0 {
                return None;
            }
            if self
                .s
                .as_bytes()
                .get(self.p)
                .is_some_and(|b| matches!(b, b'e' | b'E'))
            {
                let mut end = self.p + 1;
                if self
                    .s
                    .as_bytes()
                    .get(end)
                    .is_some_and(|b| matches!(b, b'+' | b'-'))
                {
                    end += 1
                }
                let digits = end;
                while self.s.as_bytes().get(end).is_some_and(u8::is_ascii_digit) {
                    end += 1
                }
                if end > digits {
                    self.p = end
                }
            }
            let n = self.s[start..self.p].parse::<f64>().ok()?;
            if !n.is_finite() {
                return None;
            }
            let start = self.p;
            while self
                .s
                .as_bytes()
                .get(self.p)
                .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'%')
            {
                self.p += 1
            }
            let suffix = &self.s[start..self.p];
            if suffix.is_empty() {
                Some((n, 0))
            } else if unit(suffix) {
                Some((n * (self.scale)(suffix)?, 1))
            } else {
                None
            }
        }
        fn atom(&mut self, depth: usize) -> Option<(f64, i32)> {
            if depth > 32 {
                return None;
            }
            self.ws();
            if self.s.as_bytes().get(self.p) == Some(&b'(') {
                self.p += 1;
                let v = self.sum(depth + 1)?;
                self.ws();
                if self.s.as_bytes().get(self.p) != Some(&b')') {
                    return None;
                }
                self.p += 1;
                return Some(v);
            }
            for name in ["calc(", "min(", "max(", "clamp("] {
                if self.s[self.p..].starts_with(name) {
                    self.p += name.len();
                    let first = self.sum(depth + 1)?;
                    if name == "calc(" {
                        self.ws();
                        if self.s.as_bytes().get(self.p) != Some(&b')') {
                            return None;
                        }
                        self.p += 1;
                        return Some(first);
                    }
                    let (mut value, dimension) = first;
                    let mut count = 1;
                    loop {
                        self.ws();
                        match self.s.as_bytes().get(self.p) {
                            Some(b',') => {
                                self.p += 1;
                                let next = self.sum(depth + 1)?;
                                if next.1 != dimension {
                                    return None;
                                }
                                count += 1;
                                value = match name {
                                    "min(" => value.min(next.0),
                                    "max(" => value.max(next.0),
                                    "clamp(" if count == 2 => next.0,
                                    "clamp(" if count == 3 => first.0.max(value.min(next.0)),
                                    _ => return None,
                                };
                            }
                            Some(b')') => {
                                self.p += 1;
                                break;
                            }
                            _ => return None,
                        }
                    }
                    if name == "clamp(" && count != 3 {
                        return None;
                    }
                    return Some((value, dimension));
                }
            }
            self.number()
        }
        fn product(&mut self, depth: usize) -> Option<(f64, i32)> {
            let mut v = self.atom(depth)?;
            loop {
                let end = self.p;
                self.ws();
                let op = self.s.as_bytes().get(self.p).copied();
                if !matches!(op, Some(b'*' | b'/')) {
                    self.p = end;
                    return Some(v);
                }
                self.p += 1;
                let rhs = self.atom(depth)?;
                if op == Some(b'*') {
                    v = (v.0 * rhs.0, v.1.checked_add(rhs.1)?)
                } else {
                    v = (v.0 / rhs.0, v.1.checked_sub(rhs.1)?)
                }
            }
        }
        fn sum(&mut self, depth: usize) -> Option<(f64, i32)> {
            let mut v = self.product(depth)?;
            loop {
                let before = self.ws();
                let op = self.s.as_bytes().get(self.p).copied();
                if !matches!(op, Some(b'+' | b'-')) {
                    return Some(v);
                }
                if !before {
                    return None;
                }
                self.p += 1;
                if !self.ws() {
                    return None;
                }
                let rhs = self.product(depth)?;
                if v.1 != rhs.1 {
                    return None;
                }
                v.0 += if op == Some(b'+') { rhs.0 } else { -rhs.0 };
            }
        }
    }
    let math = source.starts_with("calc(")
        || source.starts_with("min(")
        || source.starts_with("max(")
        || source.starts_with("clamp(");
    let mut parser = Math {
        s: source,
        p: 0,
        scale,
    };
    let (value, dimension) = if math {
        parser.atom(0)?
    } else {
        parser.number()?
    };
    if parser.p != source.len()
        || !value.is_finite()
        || dimension != 1 && !(dimension == 0 && (number_allowed || value == 0. && !math))
    {
        return None;
    }
    if signed {
        return Some(value);
    }
    if !math && value < 0. {
        return None;
    }
    Some(value.max(0.))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_font_tokens_preserve_identifier_and_separator_rules() {
        let plain = parse_css_font_shorthand("italic bold 12px/1.2 _Family, sans-serif").unwrap();
        let commented =
            parse_css_font_shorthand("italic/**/ bold 12px/1.2 _Family, sans-serif").unwrap();
        assert_eq!(plain, commented);
        assert_eq!(
            plain,
            parse_css_font_shorthand("/**/italic bold 12px/1.2 _Family, sans-serif/*open").unwrap()
        );
        assert_eq!(plain.font_style, "italic");
        assert_eq!(plain.font_weight, "bold");
        assert_eq!(plain.font_size, "12px");
        assert_eq!(plain.line_height, "1.2");
        assert_eq!(plain.font_family, "_Family, sans-serif");
        assert_eq!(
            font_family_names("-x, _x, --x, x2").unwrap(),
            vec![
                ("-x".into(), false),
                ("_x".into(), false),
                ("--x".into(), false),
                ("x2".into(), false)
            ]
        );
        for source in [
            "12px -1family",
            "12px foo.bar",
            "12px Arial/serif",
            "12px foo;bar",
        ] {
            assert!(parse_css_font_shorthand(source).is_none(), "{source}");
        }
    }

    #[test]
    fn shorthand_handles_css_tokens_and_rejects_invalid_grammar() {
        let font = parse_css_font_shorthand(
            "italic small-caps bold condensed 12pt / 1.5 'Times New Roman', sans-serif",
        )
        .unwrap();
        assert_eq!(font.font_style, "italic");
        assert_eq!(font.font_weight, "bold");
        assert!(font.small_caps);
        assert_eq!(font.font_size, "12pt");
        assert_eq!(font.line_height, "1.5");
        assert_eq!(font.font_family, "\"Times New Roman\", sans-serif");
        for source in [
            "bogus",
            "20px",
            "inherit",
            "initial",
            "unset",
            "20px Arial,",
            "20px ,Arial",
            "20px inherit",
            "20px/negative Arial",
            "20px/small Arial",
            "20px/-1 Arial",
            "italic italic 20px Arial",
            "bold 500 20px Arial",
            "normal normal normal normal normal 20px Arial",
            "-1px Arial",
            "20.px Arial",
            "1pXjunk Arial",
            "1001 20px Arial",
            "20px a!b",
        ] {
            assert!(parse_css_font_shorthand(source).is_none(), "{source}");
        }
        for source in [
            "0 Arial",
            "0px Arial",
            "+20px Arial",
            ".5px Arial",
            "1e1px Arial",
            "12PT Arial",
            "20px/0 Arial",
            "normal normal normal normal 20px Arial",
            "caption",
            "20px \"abc",
        ] {
            assert!(parse_css_font_shorthand(source).is_some(), "{source}");
        }
        assert_eq!(
            parse_css_font_shorthand(r"20px A\ rial")
                .unwrap()
                .font_family,
            "\"A rial\""
        );
        assert_eq!(
            parse_css_font_shorthand(r"20px \41 rial")
                .unwrap()
                .font_family,
            "Arial"
        );
        assert_eq!(
            font_family_names("\"serif\", serif, \"a, Arial\"").unwrap(),
            vec![
                ("serif".into(), false),
                ("serif".into(), true),
                ("a, Arial".into(), false)
            ]
        );
    }

    #[test]
    fn font_size_arithmetic_preserves_css_dimensions_and_operator_whitespace() {
        let resolve = |s| {
            resolve_font_size(s, |unit| match unit {
                "px" => Some(1.),
                "pt" => Some(96. / 72.),
                "em" => Some(20.),
                "%" => Some(0.2),
                _ => None,
            })
        };
        for (source, value) in [
            ("12pt", 16.),
            (".5px", 0.5),
            ("1e1px", 10.),
            ("200%", 40.),
            ("0", 0.),
            ("calc(10px + 2px)", 12.),
            ("calc(2em / 2)", 20.),
            ("min(20px,30px)", 20.),
            ("clamp(10px,50%,40px)", 10.),
            ("calc(2 * (3px + 1px))", 8.),
            ("calc(-1px)", 0.),
            ("calc(10px /*a*/ + 2px)", 12.),
            ("calc(10px/*)*/ + 2px)", 12.),
            ("calc(10px/*(*/ + 2px)", 12.),
            ("calc(10px /*x*/+ 2px)", 12.),
            ("calc(10px +/*x*/ 2px)", 12.),
            ("min(10px/**/,20px)", 10.),
            ("clamp(1px,/*x*/2px,3px)", 2.),
            ("calc(10px / /*x*/2)", 5.),
            ("min(4px, 3px, 2px, 1px)", 1.),
            ("max(1px, 2px, 4px, 3px)", 4.),
            ("clamp(20px, 12px, 10px)", 20.),
        ] {
            assert_eq!(resolve(source), Some(value), "{source}");
        }
        for source in [
            "-1px",
            "20",
            "20.px",
            "1e999px",
            "calc(1px * 1px)",
            "calc(1px + 1)",
            "calc(1px+1px)",
            "calc(1px +1px)",
            "calc(1px+ 1px)",
            "calc(1px / 0)",
            "calc(1px,2px)",
            "clamp(1px,2px)",
            "clamp(1px,2px,3px,4px)",
            "max(1px,2)",
            "var(--size)",
            "calc(10px/**/+/**/2px)",
            "calc(10px/**/+ 2px)",
            "calc(10px +/**/2px)",
            "calc(2/*x*/px)",
            "calc(1px /*unterminated",
        ] {
            assert_eq!(resolve(source), None, "{source}");
        }
    }

    #[test]
    fn shorthand_math_comments_preserve_tokens_and_unitless_line_height() {
        for source in [
            "calc(10px/*)*/ + 2px) Arial",
            "calc(10px/*(*/ + 2px) Arial",
            "calc(10px + /* ) ( */2px) Arial",
            "10px/calc(1 /*x*/ + 1) Arial",
            "10px/min(1, 2) Arial",
            "10px/clamp(.5, 1, 2) Arial",
        ] {
            assert!(parse_css_font_shorthand(source).is_some(), "{source}");
        }
        for source in [
            "calc(2/*x*/px) Arial",
            "10px/calc(1px + 1) Arial",
            "10px/calc(1/**/+/**/1) Arial",
            "10px/calc(1 / 0) Arial",
        ] {
            assert!(parse_css_font_shorthand(source).is_none(), "{source}");
        }
    }
}

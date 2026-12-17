//! CSS font shorthand syntax shared by canvas font selection and CSS callers.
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

#[derive(Debug)]
enum Token {
    Word(String, bool),
    String(String),
    Slash,
    Comma,
}

fn ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c as u32 >= 128
}

fn escape(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<char> {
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

fn tokens(source: &str) -> Option<Vec<Token>> {
    let mut chars = source.chars().peekable();
    let mut out = Vec::new();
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
                        if depth != 0 {
                            return None;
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
pub fn parse_css_font_shorthand(source: &str) -> Option<CssFontShorthand> {
    let parts = tokens(source)?;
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
                weight = Some(if value == "bold" { "700".into() } else { value });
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
            resolve_font_size(&line_height, |_| Some(16.))?;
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
        font_weight: weight.unwrap_or_else(|| "400".into()),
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
pub fn resolve_font_size(source: &str, mut scale: impl FnMut(&str) -> Option<f64>) -> Option<f64> {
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
            let p = self.p;
            while self
                .s
                .as_bytes()
                .get(self.p)
                .is_some_and(u8::is_ascii_whitespace)
            {
                self.p += 1
            }
            self.p != p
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
                    let mut values = vec![self.sum(depth + 1)?];
                    loop {
                        self.ws();
                        match self.s.as_bytes().get(self.p) {
                            Some(b',') => {
                                self.p += 1;
                                values.push(self.sum(depth + 1)?);
                            }
                            Some(b')') => {
                                self.p += 1;
                                break;
                            }
                            _ => return None,
                        }
                    }
                    let dimension = values[0].1;
                    if values.iter().any(|v| v.1 != dimension) {
                        return None;
                    }
                    let value = match name {
                        "calc(" if values.len() == 1 => values[0].0,
                        "min(" => values.iter().map(|v| v.0).reduce(f64::min)?,
                        "max(" => values.iter().map(|v| v.0).reduce(f64::max)?,
                        "clamp(" if values.len() == 3 => {
                            values[0].0.max(values[1].0.min(values[2].0))
                        }
                        _ => return None,
                    };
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
        || dimension != 1 && !(value == 0. && !math && dimension == 0)
    {
        return None;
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
    fn shorthand_handles_css_tokens_and_rejects_invalid_grammar() {
        let font = parse_css_font_shorthand(
            "italic small-caps bold condensed 12pt / 1.5 'Times New Roman', sans-serif",
        )
        .unwrap();
        assert_eq!(font.font_style, "italic");
        assert_eq!(font.font_weight, "700");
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
            "max(1px,2)",
            "var(--size)",
        ] {
            assert_eq!(resolve(source), None, "{source}");
        }
    }
}

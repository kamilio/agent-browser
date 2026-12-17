//! Custom properties are resolved on the element that declares them, before inheritance.
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

// CSS Values permits an implementation-defined bound on substitution output.
// Count serialized UTF-8 bytes, including separators inserted between tokens.
const MAX_SUBSTITUTED_BYTES: usize = 2 * 1024 * 1024;

fn identifier_at(source: &str, start: usize) -> Option<(Cow<'_, str>, usize)> {
    let bytes = source.as_bytes();
    let mut decoded: Option<String> = None;
    let mut copied = start;
    let mut end = start;
    while end < bytes.len() {
        let c = bytes[end];
        if c == b'\\' {
            let value = decoded.get_or_insert_with(String::new);
            value.push_str(&source[copied..end]);
            let mut chars = source[end + 1..].chars().peekable();
            value.push(crate::font::escape(&mut chars)?);
            end = source.len() - chars.map(char::len_utf8).sum::<usize>();
            copied = end;
        } else if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_') || c >= 128 {
            end += 1;
        } else {
            break;
        }
    }
    if let Some(value) = &mut decoded {
        value.push_str(&source[copied..end]);
    }
    (end > start).then(|| {
        (
            decoded.map_or(Cow::Borrowed(&source[start..end]), Cow::Owned),
            end,
        )
    })
}

pub(crate) fn identifier(source: &str) -> Option<Cow<'_, str>> {
    let source = source.trim();
    let (name, end) = identifier_at(source, 0)?;
    (skip_space_comments(source, end) == source.len()).then_some(name)
}

fn skip_space_comments(source: &str, mut i: usize) -> usize {
    let b = source.as_bytes();
    while i < b.len() {
        if b[i].is_ascii_whitespace() {
            i += 1;
        } else if b[i..].starts_with(b"/*") {
            i = source[i + 2..]
                .find("*/")
                .map_or(b.len(), |end| i + end + 4);
        } else {
            break;
        }
    }
    i
}

fn skip_string(source: &str, start: usize) -> usize {
    let b = source.as_bytes();
    let quote = b[start];
    let mut i = start + 1;
    while i < b.len() {
        if b[i] == b'\\' {
            i = (i + 2).min(b.len());
        } else if b[i] == quote {
            return i + 1;
        } else {
            i += 1;
        }
    }
    i
}

/// Preserve authored spelling, but CSS tokenization drops a trailing open comment.
pub fn trim_open_comment(source: &str) -> &str {
    if !source.contains("/*") {
        return source;
    }
    let b = source.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if matches!(b[i], b'\'' | b'"') {
            i = skip_string(source, i);
        } else if b[i] == b'\\' {
            i = (i + 2).min(b.len());
        } else if b[i..].starts_with(b"/*") {
            let Some(end) = source[i + 2..].find("*/") else {
                return source[..i].trim_end();
            };
            i += end + 4;
        } else {
            i += 1;
        }
    }
    source
}

fn arguments(source: &str, start: usize) -> (usize, Option<usize>, usize) {
    let b = source.as_bytes();
    let mut stack = vec![b')'];
    let mut comma = None;
    let mut i = start;
    while i < b.len() {
        match b[i] {
            b'\'' | b'"' => {
                i = skip_string(source, i);
                continue;
            }
            b'\\' => {
                i = (i + 2).min(b.len());
                continue;
            }
            b'/' if b[i..].starts_with(b"/*") => {
                i = skip_space_comments(source, i);
                continue;
            }
            b'(' => stack.push(b')'),
            b'[' => stack.push(b']'),
            b'{' => stack.push(b'}'),
            c if stack.last() == Some(&c) => {
                stack.pop();
                if stack.is_empty() {
                    return (i, comma, i + 1);
                }
            }
            b',' if stack.len() == 1 && comma.is_none() => comma = Some(i),
            _ => {}
        }
        i += 1;
    }
    (i, comma, i)
}

fn append_tokens(out: &mut String, source: &str) -> bool {
    let separate = if let (Some(last), Some(first)) =
        (out.chars().next_back(), source.chars().next())
    {
        let name =
            |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '\\') || !c.is_ascii();
        name(last) && (name(first) || first == '(')
            || last.is_ascii_digit() && matches!(first, '.' | '%')
            || matches!(last, '.' | '+' | '#' | '@') && name(first)
            || last == '/' && first == '*'
    } else {
        false
    };
    if out.len() + source.len() + usize::from(separate) * 4 > MAX_SUBSTITUTED_BYTES {
        return false;
    }
    if separate {
        out.push_str("/**/");
    }
    out.push_str(source);
    true
}

pub(crate) fn substitute(
    source: &str,
    lookup: &mut impl FnMut(&str) -> Option<String>,
    depth: usize,
) -> Option<String> {
    if depth > 256 {
        return None;
    }
    if !source.contains('(') {
        return Some(source.to_owned());
    }
    let b = source.as_bytes();
    let mut out = String::new();
    let mut valid = true;
    let mut copied = 0;
    let mut i = 0;
    while i < b.len() {
        if matches!(b[i], b'\'' | b'"') {
            i = skip_string(source, i);
            continue;
        }
        if b[i..].starts_with(b"/*") {
            i = skip_space_comments(source, i);
            continue;
        }
        if matches!(b[i], b'#' | b'@') {
            i += 1;
            if let Some((_, end)) = identifier_at(source, i) {
                i = end;
            }
            continue;
        }
        let start = i;
        if b[i] == b'\\'
            || b[i].is_ascii_alphanumeric()
            || matches!(b[i], b'-' | b'_')
            || b[i] >= 128
        {
            let (name, end) = identifier_at(source, i)?;
            i = end;
            if name.eq_ignore_ascii_case("var") && b.get(i) == Some(&b'(') {
                let args = i + 1;
                let (end, comma, after) = arguments(source, args);
                let name_start = skip_space_comments(source, args);
                let name = identifier(&source[name_start..comma.unwrap_or(end)])?;
                if !name.starts_with("--") || name.len() == 2 {
                    return None;
                }
                let replacement = lookup(&name).or_else(|| {
                    // An already-invalid value needs no fallback, but direct references
                    // must still be visited to finish identifying its cycle.
                    if !valid {
                        return None;
                    }
                    substitute(source[comma? + 1..end].trim(), lookup, depth + 1)
                });
                if valid {
                    valid = replacement.is_some_and(|replacement| {
                        append_tokens(&mut out, &source[copied..start])
                            && append_tokens(&mut out, &replacement)
                    });
                }
                // Even after oversized or missing values, later references must
                // still be visited so every member of a cycle is invalidated.
                copied = after;
                i = after;
            }
        } else {
            i += 1;
        }
    }
    if copied == 0 {
        // No var() was substituted; preserve the original literal value.
        return Some(source.to_owned());
    }
    (valid && append_tokens(&mut out, &source[copied..])).then_some(out)
}

pub(crate) struct Resolver<S, F> {
    specified: S,
    parent: F,
    memo: BTreeMap<String, Option<String>>,
    visiting: Vec<String>,
    cyclic: BTreeSet<String>,
}

impl<'a, S, F> Resolver<S, F>
where
    S: Fn(&str, Option<&[usize]>) -> Option<(&'a str, &'a [usize])>,
    F: Fn(&str) -> Option<String>,
{
    pub(crate) fn new(specified: S, parent: F) -> Self {
        Self {
            specified,
            parent,
            memo: BTreeMap::new(),
            visiting: Vec::new(),
            cyclic: BTreeSet::new(),
        }
    }

    pub(crate) fn get(&mut self, name: &str) -> Option<String> {
        if let Some(value) = self.memo.get(name) {
            return value.clone();
        }
        if let Some(start) = self.visiting.iter().position(|n| n == name) {
            self.cyclic.extend(self.visiting[start..].iter().cloned());
            return None;
        }
        let mut candidate = (self.specified)(name, None);
        let mut substituted = false;
        let value = loop {
            let Some((raw, layer)) = candidate else {
                break (self.parent)(name);
            };
            let value = if raw.contains('(') {
                if self.visiting.len() >= 256 {
                    return None;
                }
                substituted = true;
                self.visiting.push(name.to_owned());
                let value = substitute(raw, &mut |n| self.get(n), 0);
                self.visiting.pop();
                if self.cyclic.contains(name) {
                    break None;
                }
                let Some(value) = value else { break None };
                Cow::Owned(value)
            } else {
                Cow::Borrowed(raw)
            };
            match identifier(&value).as_deref() {
                Some(k) if k.eq_ignore_ascii_case("revert-layer") => {
                    // Roll back by layer order, even for important declarations.
                    // This also excludes normal declarations in the reverted layer.
                    candidate = (self.specified)(name, Some(layer));
                }
                Some(k) if k.eq_ignore_ascii_case("initial") => break None,
                Some(k)
                    if ["inherit", "unset", "revert"]
                        .iter()
                        .any(|v| k.eq_ignore_ascii_case(v)) =>
                {
                    break (self.parent)(name);
                }
                _ => break Some(value.into_owned()),
            }
        };
        if substituted {
            self.memo.insert(name.to_owned(), value.clone());
        }
        value
    }
}

pub fn resolve_custom_properties_with_cycle_detection(
    specified: &BTreeMap<String, String>,
    parent: &BTreeMap<String, String>,
) -> BTreeMap<String, Option<String>> {
    let specified: BTreeMap<_, _> = specified
        .iter()
        .filter(|(k, _)| k.starts_with("--"))
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let mut resolver = Resolver::new(
        |name: &str, below: Option<&[usize]>| {
            below
                .is_none()
                .then(|| specified.get(name).map(|&v| (v, &[][..])))?
        },
        |n| parent.get(n).cloned(),
    );
    let mut resolved: BTreeMap<_, _> = parent
        .iter()
        .map(|(k, v)| (k.clone(), Some(v.clone())))
        .collect();
    for name in specified.keys() {
        resolved.insert((*name).to_owned(), resolver.get(name));
    }
    resolved
}

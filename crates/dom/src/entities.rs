//! HTML character reference (entity) decoder.

/// Decode HTML entities in `input`.
/// When `in_attribute` is true, legacy named entities without a trailing semicolon
/// are not decoded if immediately followed by `=` or an ASCII alphanumeric character.
pub fn decode_html_entities(input: &str, in_attribute: bool) -> String {
    let Some(mut amp) = input.find('&') else {
        return input.to_owned();
    };
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    loop {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        if let Some((ch, len)) = rest.strip_prefix('#').and_then(decode_numeric) {
            out.push(ch);
            rest = &rest[1 + len..];
        } else if let Some(((first, second), len)) = decode_named(rest, in_attribute) {
            if !matches!(&rest[..len], "lrm;" | "rlm;") {
                out.push(char::from_u32(first).unwrap());
            }
            if second != 0 {
                out.push(char::from_u32(second).unwrap());
            }
            rest = &rest[len..];
        } else {
            out.push('&');
        }
        let Some(next) = rest.find('&') else {
            out.push_str(rest);
            return out;
        };
        amp = next;
    }
}

fn decode_named(input: &str, in_attribute: bool) -> Option<((u32, u32), usize)> {
    // Try the complete name first. Never look past the following ASCII word:
    // an ampersand in a URL or in plain text need not have a semicolon at all.
    let word = input.bytes().take_while(u8::is_ascii_alphanumeric).count();
    if word == 0 {
        return None;
    }
    if input.as_bytes().get(word) == Some(&b';')
        && let Some(&value) = web_atoms::NAMED_ENTITIES.get(&input[..=word])
    {
        return Some((value, word + 1));
    }
    // Only legacy spellings have a value without the semicolon. Missing
    // prefixes are absent, while prefixes of longer names have value (0, 0).
    let mut best = None;
    for end in 1..=word {
        let Some(&value) = web_atoms::NAMED_ENTITIES.get(&input[..end]) else {
            break;
        };
        if value.0 != 0 {
            best = Some((value, end));
        }
    }
    let (_, end) = best?;
    if in_attribute
        && input
            .as_bytes()
            .get(end)
            .is_some_and(|b| *b == b'=' || b.is_ascii_alphanumeric())
    {
        return None;
    }
    best
}

fn decode_numeric(after_hash: &str) -> Option<(char, usize)> {
    let bytes = after_hash.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let (radix, start) = if bytes[0] == b'x' || bytes[0] == b'X' {
        (16u32, 1usize)
    } else {
        (10u32, 0usize)
    };
    let mut idx = start;
    let mut value: u32 = 0;
    let mut has_digits = false;
    while idx < bytes.len() {
        let b = bytes[idx];
        let digit = match (radix, b) {
            (10, b'0'..=b'9') => Some((b - b'0') as u32),
            (16, b'0'..=b'9') => Some((b - b'0') as u32),
            (16, b'a'..=b'f') => Some((b - b'a' + 10) as u32),
            (16, b'A'..=b'F') => Some((b - b'A' + 10) as u32),
            _ => None,
        };
        if let Some(d) = digit {
            has_digits = true;
            value = value.saturating_mul(radix).saturating_add(d);
            idx += 1;
        } else {
            break;
        }
    }
    if !has_digits {
        return None;
    }
    let consumed = if idx < bytes.len() && bytes[idx] == b';' {
        idx + 1
    } else {
        idx
    };
    Some((map_numeric_codepoint(value), consumed))
}

fn map_numeric_codepoint(code: u32) -> char {
    match code {
        0x00 => '\u{FFFD}',
        0x80 => '\u{20AC}',
        0x82 => '\u{201A}',
        0x83 => '\u{0192}',
        0x84 => '\u{201E}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02C6}',
        0x89 => '\u{2030}',
        0x8A => '\u{0160}',
        0x8B => '\u{2039}',
        0x8C => '\u{0152}',
        0x8E => '\u{017D}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201C}',
        0x94 => '\u{201D}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02DC}',
        0x99 => '\u{2122}',
        0x9A => '\u{0161}',
        0x9B => '\u{203A}',
        0x9C => '\u{0153}',
        0x9E => '\u{017E}',
        0x9F => '\u{0178}',
        0xD800..=0xDFFF => '\u{FFFD}',
        c if c > 0x10FFFF => '\u{FFFD}',
        c => char::from_u32(c).unwrap_or('\u{FFFD}'),
    }
}

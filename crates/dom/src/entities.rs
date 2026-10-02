//! HTML character reference (entity) decoder.

/// Decode HTML entities in `input`.
/// When `in_attribute` is true, legacy named entities without a trailing semicolon
/// are not decoded if immediately followed by `=` or an ASCII alphanumeric character.
pub fn decode_html_entities(input: &str, in_attribute: bool) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'&' {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        if let Some((replacement, consumed)) = decode_at(&input[i..], in_attribute) {
            out.push_str(&replacement);
            i += consumed;
        } else {
            out.push('&');
            i += 1;
        }
    }
    out
}

fn decode_at(rest: &str, in_attribute: bool) -> Option<(String, usize)> {
    let bytes = rest.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'&' {
        return None;
    }
    if bytes[1] == b'#' {
        return decode_numeric(&rest[2..]).map(|(ch, len)| (ch.to_string(), len + 2));
    }
    decode_named(&rest[1..], in_attribute).map(|(s, len)| (s.to_owned(), len + 1))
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

const NAMED_ENTITIES: &[(&str, &str, bool)] = &[
    ("amp", "&", true),
    ("AMP", "&", true),
    ("lt", "<", true),
    ("LT", "<", true),
    ("gt", ">", true),
    ("GT", ">", true),
    ("quot", "\"", true),
    ("QUOT", "\"", true),
    ("apos", "'", false),
    ("nbsp", "\u{00A0}", true),
    ("NBSP", "\u{00A0}", true),
    ("copy", "\u{00A9}", true),
    ("COPY", "\u{00A9}", true),
    ("reg", "\u{00AE}", true),
    ("REG", "\u{00AE}", true),
    ("trade", "\u{2122}", false),
    ("mdash", "\u{2014}", false),
    ("ndash", "\u{2013}", false),
    ("hellip", "\u{2026}", false),
    ("laquo", "\u{00AB}", true),
    ("raquo", "\u{00BB}", true),
    ("lsquo", "\u{2018}", false),
    ("rsquo", "\u{2019}", false),
    ("ldquo", "\u{201C}", false),
    ("rdquo", "\u{201D}", false),
    ("bull", "\u{2022}", false),
    ("middot", "\u{00B7}", true),
    ("euro", "\u{20AC}", false),
    ("pound", "\u{00A3}", true),
    ("yen", "\u{00A5}", true),
    ("cent", "\u{00A2}", true),
    ("sect", "\u{00A7}", true),
    ("para", "\u{00B6}", true),
    ("equiv", "\u{2261}", false),
    ("rsaquo", "\u{203A}", false),
    ("lsaquo", "\u{2039}", false),
    ("harr", "\u{2194}", false),
    ("check", "\u{2713}", false),
    ("cross", "\u{2717}", false),
    ("star", "\u{2606}", false),
    ("starf", "\u{2605}", false),
    ("emsp", "\u{2003}", false),
    ("ensp", "\u{2002}", false),
    ("thinsp", "\u{2009}", false),
    ("ZeroWidthSpace", "\u{200B}", false),
    ("deg", "\u{00B0}", true),
    ("plusmn", "\u{00B1}", true),
    ("times", "\u{00D7}", true),
    ("divide", "\u{00F7}", true),
    ("rarr", "\u{2192}", false),
    ("larr", "\u{2190}", false),
    ("uarr", "\u{2191}", false),
    ("darr", "\u{2193}", false),
    ("hearts", "\u{2665}", false),
    ("spades", "\u{2660}", false),
    ("clubs", "\u{2663}", false),
    ("diams", "\u{2666}", false),
    ("ouml", "ö", true),
    ("Ouml", "Ö", true),
    ("auml", "ä", true),
    ("Auml", "Ä", true),
    ("uuml", "ü", true),
    ("Uuml", "Ü", true),
    ("euml", "ë", true),
    ("Euml", "Ë", true),
    ("iuml", "ï", true),
    ("Iuml", "Ï", true),
    ("yuml", "ÿ", true),
    ("Yuml", "Ÿ", false),
    ("aacute", "á", true),
    ("Aacute", "Á", true),
    ("eacute", "é", true),
    ("Eacute", "É", true),
    ("iacute", "í", true),
    ("Iacute", "Í", true),
    ("oacute", "ó", true),
    ("Oacute", "Ó", true),
    ("uacute", "ú", true),
    ("Uacute", "Ú", true),
    ("yacute", "ý", true),
    ("Yacute", "Ý", true),
    ("agrave", "à", true),
    ("Agrave", "À", true),
    ("egrave", "è", true),
    ("Egrave", "È", true),
    ("igrave", "ì", true),
    ("Igrave", "Ì", true),
    ("ograve", "ò", true),
    ("Ograve", "Ò", true),
    ("ugrave", "ù", true),
    ("Ugrave", "Ù", true),
    ("acirc", "â", true),
    ("Acirc", "Â", true),
    ("ecirc", "ê", true),
    ("Ecirc", "Ê", true),
    ("icirc", "î", true),
    ("Icirc", "Î", true),
    ("ocirc", "ô", true),
    ("Ocirc", "Ô", true),
    ("ucirc", "û", true),
    ("Ucirc", "Û", true),
    ("atilde", "ã", true),
    ("Atilde", "Ã", true),
    ("ntilde", "ñ", true),
    ("Ntilde", "Ñ", true),
    ("otilde", "õ", true),
    ("Otilde", "Õ", true),
    ("aring", "å", true),
    ("Aring", "Å", true),
    ("aelig", "æ", true),
    ("AElig", "Æ", true),
    ("ccedil", "ç", true),
    ("Ccedil", "Ç", true),
    ("oslash", "ø", true),
    ("Oslash", "Ø", true),
    ("szlig", "ß", true),
    ("eth", "ð", true),
    ("ETH", "Ð", true),
    ("thorn", "þ", true),
    ("THORN", "Þ", true),
    ("oelig", "œ", false),
    ("OElig", "Œ", false),
    ("scaron", "š", false),
    ("Scaron", "Š", false),
    ("frac12", "½", true),
    ("frac14", "¼", true),
    ("frac34", "¾", true),
    ("sup1", "¹", true),
    ("sup2", "²", true),
    ("sup3", "³", true),
    ("Alpha", "Α", false),
    ("Beta", "Β", false),
    ("Gamma", "Γ", false),
    ("Delta", "Δ", false),
    ("Epsilon", "Ε", false),
    ("Zeta", "Ζ", false),
    ("Eta", "Η", false),
    ("Theta", "Θ", false),
    ("Iota", "Ι", false),
    ("Kappa", "Κ", false),
    ("Lambda", "Λ", false),
    ("Mu", "Μ", false),
    ("Nu", "Ν", false),
    ("Xi", "Ξ", false),
    ("Omicron", "Ο", false),
    ("Pi", "Π", false),
    ("Rho", "Ρ", false),
    ("Sigma", "Σ", false),
    ("Tau", "Τ", false),
    ("Upsilon", "Υ", false),
    ("Phi", "Φ", false),
    ("Chi", "Χ", false),
    ("Psi", "Ψ", false),
    ("Omega", "Ω", false),
    ("alpha", "α", false),
    ("beta", "β", false),
    ("gamma", "γ", false),
    ("delta", "δ", false),
    ("epsilon", "ε", false),
    ("zeta", "ζ", false),
    ("eta", "η", false),
    ("theta", "θ", false),
    ("iota", "ι", false),
    ("kappa", "κ", false),
    ("lambda", "λ", false),
    ("mu", "μ", true),
    ("nu", "ν", false),
    ("xi", "ξ", false),
    ("omicron", "ο", false),
    ("pi", "π", false),
    ("rho", "ρ", false),
    ("sigmaf", "ς", false),
    ("sigma", "σ", false),
    ("tau", "τ", false),
    ("upsilon", "υ", false),
    ("phi", "φ", false),
    ("chi", "χ", false),
    ("psi", "ψ", false),
    ("omega", "ω", false),
    ("thetasym", "ϑ", false),
    ("upsih", "ϒ", false),
    ("piv", "ϖ", false),
    ("micro", "µ", true),
    ("le", "≤", false),
    ("ge", "≥", false),
    ("ne", "≠", false),
    ("infin", "∞", false),
    ("asymp", "≈", false),
    ("prime", "′", false),
    ("Prime", "″", false),
    ("frasl", "⁄", false),
    ("larr", "←", false),
    ("uarr", "↑", false),
    ("rarr", "→", false),
    ("darr", "↓", false),
    ("lArr", "⇐", false),
    ("uArr", "⇑", false),
    ("rArr", "⇒", false),
    ("dArr", "⇓", false),
    ("hArr", "⇔", false),
    ("forall", "∀", false),
    ("part", "∂", false),
    ("exist", "∃", false),
    ("empty", "∅", false),
    ("nabla", "∇", false),
    ("isin", "∈", false),
    ("notin", "∉", false),
    ("ni", "∋", false),
    ("prod", "∏", false),
    ("sum", "∑", false),
    ("minus", "−", false),
    ("radic", "√", false),
    ("prop", "∝", false),
    ("and", "∧", false),
    ("or", "∨", false),
    ("cap", "∩", false),
    ("cup", "∪", false),
    ("int", "∫", false),
    ("there4", "∴", false),
    ("sim", "∼", false),
    ("cong", "≅", false),
    ("sub", "⊂", false),
    ("sup", "⊃", false),
    ("sube", "⊆", false),
    ("supe", "⊇", false),
    ("oplus", "⊕", false),
    ("otimes", "⊗", false),
    ("perp", "⊥", false),
    ("sdot", "⋅", false),
    ("dagger", "†", false),
    ("Dagger", "‡", false),
    ("permil", "‰", false),
];

fn decode_named(after_amp: &str, in_attribute: bool) -> Option<(&'static str, usize)> {
    // Prefer semicolon-terminated matches first.
    if let Some(semi_pos) = after_amp.find(';') {
        let candidate = &after_amp[..semi_pos];
        if !candidate.is_empty() && candidate.bytes().all(|b| b.is_ascii_alphanumeric()) {
            for &(name, value, _) in NAMED_ENTITIES {
                if name == candidate {
                    return Some((value, semi_pos + 1));
                }
            }
        }
    }
    // Legacy semicolon-less matches.
    let mut best: Option<(&'static str, usize)> = None;
    for &(name, value, allow_legacy) in NAMED_ENTITIES {
        if !allow_legacy {
            continue;
        }
        if after_amp.starts_with(name) {
            let next_byte = after_amp.as_bytes().get(name.len()).copied();
            if in_attribute
                && let Some(b) = next_byte
                && (b == b'=' || b.is_ascii_alphanumeric())
            {
                continue;
            }
            if best.is_none_or(|(_, len)| name.len() > len) {
                best = Some((value, name.len()));
            }
        }
    }
    best
}

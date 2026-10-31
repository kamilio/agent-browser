use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252, X_USER_DEFINED};

// Prescan bytes, not decoded characters. In particular, quoted attribute values
// and comments can contain literal "<meta" or ">".
fn space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

fn attribute<'a>(bytes: &'a [u8], pos: &mut usize) -> Option<(&'a [u8], &'a [u8])> {
    let at = |p: usize| bytes.get(p).copied();
    while at(*pos).is_some_and(|c| space(c) || c == b'/') {
        *pos += 1;
    }
    let start = *pos;
    let first = at(start)?;
    if first == b'>' {
        return None;
    }
    *pos += 1;
    while at(*pos).is_some_and(|c| !space(c) && !matches!(c, b'/' | b'=' | b'>')) {
        *pos += 1;
    }
    let name = &bytes[start..*pos];
    while at(*pos).is_some_and(space) {
        *pos += 1;
    }
    if at(*pos) != Some(b'=') {
        return Some((name, &[]));
    }
    *pos += 1;
    while at(*pos).is_some_and(space) {
        *pos += 1;
    }
    let quote = at(*pos)?;
    if matches!(quote, b'\'' | b'"') {
        *pos += 1;
        let start = *pos;
        *pos += bytes[start..].iter().position(|&c| c == quote)?;
        let value = &bytes[start..*pos];
        *pos += 1;
        return Some((name, value));
    }
    let start = *pos;
    while at(*pos).is_some_and(|c| !space(c) && c != b'>') {
        *pos += 1;
    }
    Some((name, &bytes[start..*pos]))
}

fn content_label(mut bytes: &[u8]) -> Option<&[u8]> {
    loop {
        let i = bytes
            .windows(7)
            .position(|s| s.eq_ignore_ascii_case(b"charset"))?;
        bytes = bytes[i + 7..].trim_ascii_start();
        if let Some(rest) = bytes.strip_prefix(b"=") {
            let rest = rest.trim_ascii_start();
            return match rest.split_first()? {
                (&q @ (b'\'' | b'"'), tail) => Some(&tail[..tail.iter().position(|&c| c == q)?]),
                _ => Some(
                    &rest[..rest
                        .iter()
                        .position(|&c| space(c) || c == b';')
                        .unwrap_or(rest.len())],
                ),
            };
        }
    }
}

pub(super) fn prescan_html_encoding(bytes: &[u8]) -> Option<&'static Encoding> {
    let bytes = &bytes[..bytes.len().min(1024)];
    let mut pos = 0;
    while let Some(start) = bytes[pos..].iter().position(|&b| b == b'<') {
        pos += start + 1;
        let tail = &bytes[pos..];
        if let Some(comment) = tail.strip_prefix(b"!--") {
            pos += 3 + comment.windows(3).position(|s| s == b"-->")? + 3;
            continue;
        }
        if tail
            .first()
            .is_some_and(|c| matches!(c, b'!' | b'?' | b'/'))
        {
            pos += tail.iter().position(|&b| b == b'>')? + 1;
            continue;
        }
        if !tail.first().is_some_and(u8::is_ascii_alphabetic) {
            continue;
        }
        let len = tail
            .iter()
            .position(|&c| space(c) || matches!(c, b'/' | b'>'))?;
        pos += len;
        let meta = tail[..len].eq_ignore_ascii_case(b"meta");
        let (mut charset, mut pragma, mut content) = (None, None, None);
        while let Some((name, value)) = attribute(bytes, &mut pos) {
            if meta {
                if name.eq_ignore_ascii_case(b"charset") {
                    charset.get_or_insert(value);
                } else if name.eq_ignore_ascii_case(b"http-equiv") {
                    pragma.get_or_insert(value.eq_ignore_ascii_case(b"content-type"));
                } else if name.eq_ignore_ascii_case(b"content") {
                    content.get_or_insert(value);
                }
            }
        }
        if bytes.get(pos) != Some(&b'>') {
            break;
        }
        pos += 1;
        if let Some(enc) = charset
            .or_else(|| {
                if pragma == Some(true) {
                    content_label(content?)
                } else {
                    None
                }
            })
            .and_then(Encoding::for_label)
        {
            return Some(if enc == UTF_16BE || enc == UTF_16LE {
                UTF_8
            } else if enc == X_USER_DEFINED {
                WINDOWS_1252
            } else {
                enc
            });
        }
    }
    None
}

// XML has no HTML meta prescan. With no external label, recognize a UTF-16
// signature or the encoding pseudo-attribute in the leading XML declaration.
fn xml_encoding(bytes: &[u8]) -> Option<&'static Encoding> {
    if bytes.starts_with(b"\0<\0?") {
        return Some(UTF_16BE);
    }
    if bytes.starts_with(b"<\0?\0") {
        return Some(UTF_16LE);
    }
    let decl = bytes.strip_prefix(b"<?xml")?;
    if !decl.first().is_some_and(|&c| space(c)) {
        return None;
    }
    let end = decl.windows(2).position(|s| s == b"?>")?;
    let mut pos = 0;
    while let Some((name, value)) = attribute(&decl[..end], &mut pos) {
        if name == b"encoding" {
            return Encoding::for_label(value);
        }
    }
    None
}

pub fn decode_document<'a>(
    bytes: &'a [u8],
    transport_label: Option<&str>,
    html: bool,
    parent_encoding: Option<&str>,
) -> (std::borrow::Cow<'a, str>, &'static str) {
    let (encoding, start) = Encoding::for_bom(bytes).unwrap_or_else(|| {
        let encoding = transport_label
            .and_then(|label| Encoding::for_label(label.as_bytes()))
            .unwrap_or_else(|| {
                if html {
                    prescan_html_encoding(bytes)
                        .or_else(|| {
                            parent_encoding
                                .and_then(|s| Encoding::for_label(s.as_bytes()))
                                .filter(|e| e.is_ascii_compatible())
                        })
                        .unwrap_or(WINDOWS_1252)
                } else {
                    xml_encoding(bytes).unwrap_or(UTF_8)
                }
            });
        (encoding, 0)
    });
    (
        encoding.decode_without_bom_handling(&bytes[start..]).0,
        encoding.name(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bom_overrides_transport_and_xml_declarations() {
        let bytes = b"\xef\xbb\xbf<?xml version='1.0' encoding='windows-1251'?><x>\xc3\xa9</x>";
        let (text, encoding) = decode_document(bytes, Some("latin1"), false, None);
        assert_eq!(encoding, "UTF-8");
        assert!(text.starts_with("<?xml") && text.ends_with("<x>é</x>"));
        let (text, encoding) = decode_document(
            b"<?xml version='1.0' encoding='cp1251'?><x>\xe6</x>",
            None,
            false,
            Some("UTF-8"),
        );
        assert_eq!(encoding, "windows-1251");
        assert!(text.ends_with("<x>ж</x>"));
    }
}

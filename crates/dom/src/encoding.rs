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
        let Some(offset) = memchr::memchr(quote, &bytes[start..]) else {
            *pos = bytes.len();
            return None;
        };
        *pos += offset;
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

fn attr_value(bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    if bytes.contains(&b'&') {
        crate::decode_html_entities(&String::from_utf8_lossy(bytes), true)
            .into_bytes()
            .into()
    } else {
        bytes.into()
    }
}

pub(super) fn prescan_html_encoding(bytes: &[u8]) -> Option<&'static Encoding> {
    // A UTF-16 XML opening takes precedence over ASCII-looking tags in the rest of the data.
    if bytes.starts_with(b"<\0?\0x\0") {
        return Some(UTF_16LE);
    }
    if bytes.starts_with(b"\0<\0?\0x") {
        return Some(UTF_16BE);
    }
    scan_meta(bytes).or_else(|| html_xml_declaration(bytes))
}

fn scan_meta(bytes: &[u8]) -> Option<&'static Encoding> {
    let mut pos = 0;
    let mut in_head = true;
    loop {
        if in_head {
            while bytes.get(pos).is_some_and(|&c| space(c)) {
                pos += 1;
            }
            in_head = bytes.get(pos) == Some(&b'<');
        }
        if !in_head {
            // Measure the opening '<' in original bytes, before CRLF normalization.
            let prefix = bytes.get(pos..bytes.len().min(1024))?;
            pos += memchr::memchr(b'<', prefix)?;
        }
        pos += 1;
        let tail = &bytes[pos..];
        if let Some(comment) = tail.strip_prefix(b"!--") {
            pos += 3 + if comment.starts_with(b">") {
                1
            } else if comment.starts_with(b"->") {
                2
            } else {
                memchr::memmem::find(comment, b"-->")? + 3
            };
            continue;
        }
        if tail.first().is_some_and(|c| matches!(c, b'!' | b'?')) {
            pos += memchr::memchr(b'>', tail)? + 1;
            continue;
        }
        let closing = tail.starts_with(b"/");
        pos += usize::from(closing);
        let tail = &bytes[pos..];
        if !tail.first().is_some_and(u8::is_ascii_alphabetic) {
            continue;
        }
        let len = tail
            .iter()
            .position(|&c| space(c) || matches!(c, b'/' | b'>'))?;
        // Only short ASCII tag names affect the scanner state.
        let mut lower = [0; 9];
        let tag = if let Some(buf) = lower.get_mut(..len) {
            buf.copy_from_slice(&tail[..len]);
            buf.make_ascii_lowercase();
            std::str::from_utf8(buf).unwrap_or("")
        } else {
            ""
        };
        pos += len;
        let meta = !closing && tag == "meta";
        // A template can contain body content even when opened in the head.
        in_head &= (crate::html::is_head_tag(tag) && tag != "template")
            || tag == "noscript"
            || !closing && matches!(tag, "html" | "head");
        let token_bytes = if in_head || meta {
            bytes
        } else {
            &bytes[..bytes.len().min(1024)]
        };
        let (mut charset, mut pragma, mut content) = (None, None, None);
        while let Some((name, value)) = attribute(token_bytes, &mut pos) {
            if meta {
                if name.eq_ignore_ascii_case(b"charset") {
                    charset.get_or_insert(value);
                } else if name.eq_ignore_ascii_case(b"http-equiv") {
                    pragma.get_or_insert_with(|| {
                        attr_value(value).eq_ignore_ascii_case(b"content-type")
                    });
                } else if name.eq_ignore_ascii_case(b"content") {
                    content.get_or_insert(value);
                }
            }
        }
        if token_bytes.get(pos) != Some(&b'>') {
            return None;
        }
        pos += 1;
        if !meta {
            if !closing {
                if tag == "plaintext" {
                    return None;
                }
                if crate::html::is_raw_text_tag(tag) || crate::html::is_rcdata_tag(tag) {
                    pos += crate::html::text_end(&token_bytes[pos..], tag.as_bytes());
                }
            }
            continue;
        }
        let enc = if let Some(label) = charset {
            Encoding::for_label(&attr_value(label))
        } else if let (Some(true), Some(value)) = (pragma, content) {
            content_label(&attr_value(value)).and_then(Encoding::for_label)
        } else {
            None
        };
        if let Some(enc) = enc {
            return Some(if enc == UTF_16BE || enc == UTF_16LE {
                UTF_8
            } else if enc == X_USER_DEFINED {
                WINDOWS_1252
            } else {
                enc
            });
        }
    }
}

// HTML's legacy XML declaration fallback is more permissive than the XML grammar.
// Only the first literal "encoding" before '>' is examined; the label itself is exact.
fn html_xml_declaration(bytes: &[u8]) -> Option<&'static Encoding> {
    let decl = bytes.strip_prefix(b"<?xml")?;
    let decl = &decl[..memchr::memchr(b'>', decl)?];
    let i = memchr::memmem::find(decl, b"encoding")? + 8;
    let non_control = |c: &u8| *c > b' ';
    let rest = &decl[i..];
    let rest = rest[rest.iter().position(non_control)?..].strip_prefix(b"=")?;
    let (&quote, value) = rest[rest.iter().position(non_control)?..].split_first()?;
    if !matches!(quote, b'\'' | b'"') {
        return None;
    }
    let label = &value[..memchr::memchr(quote, value)?];
    if label != label.trim_ascii() {
        return None;
    }
    let encoding = Encoding::for_label(label)?;
    Some(if encoding == UTF_16LE || encoding == UTF_16BE {
        UTF_8
    } else {
        encoding
    })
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

    #[test]
    fn only_complete_meta_tokens_select_the_encoding() {
        assert_eq!(prescan_html_encoding(b"<meta charset=utf-8 bogus='>"), None);
        assert_eq!(prescan_html_encoding(b"<SCRIPT><!--<script></script><meta charset=utf-8>--></sCrIpT><meta http-equiv='content&#45;type' content='text/html; chars&#101;t=cp1251'>").unwrap().name(), "windows-1251");
    }

    #[test]
    fn late_declarations_depend_on_where_the_token_starts() {
        for (prefix, offset, expected) in [
            ("<head>", 1500, Some(UTF_8)),
            ("<body>", 1023, Some(UTF_8)),
            ("</head>", 1024, None),
        ] {
            let mut bytes = prefix.as_bytes().to_vec();
            bytes.resize(offset, b' ');
            bytes.extend_from_slice(b"<meta charset=utf-8>");
            assert_eq!(prescan_html_encoding(&bytes), expected);
        }
    }
}

//! Decode finite Fetch bodies without interpreting file contents as text.
use data_url::mime::Mime;
use memchr::memmem;
use rquickjs::{Array, Ctx, Exception, Result, TypedArray};

enum Entry {
    Text(String, String),
    File(String, String, String, std::ops::Range<usize>),
}

fn field_name(raw: &[u8]) -> String {
    // HTML's multipart serializer only escapes these three characters.
    if !raw.contains(&b'%') {
        return String::from_utf8_lossy(raw).into_owned();
    }
    let mut decoded = Vec::with_capacity(raw.len());
    let mut rest = raw;
    while let Some((&byte, tail)) = rest.split_first() {
        match rest {
            [b'%', b'0', b'D' | b'd', tail @ ..] => {
                decoded.push(b'\r');
                rest = tail;
            }
            [b'%', b'0', b'A' | b'a', tail @ ..] => {
                decoded.push(b'\n');
                rest = tail;
            }
            [b'%', b'2', b'2', tail @ ..] => {
                decoded.push(b'"');
                rest = tail;
            }
            _ => {
                decoded.push(byte);
                rest = tail;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn disposition(value: &[u8]) -> Option<(String, Option<String>)> {
    let (kind, mut params) = value.split_at(value.iter().position(|&b| b == b';')?);
    if !kind.trim_ascii().eq_ignore_ascii_case(b"form-data") {
        return None;
    }
    let (mut name, mut filename) = (None, None);
    while let Some(rest) = params.strip_prefix(b";") {
        let rest = rest.trim_ascii_start();
        if rest.is_empty() {
            break;
        }
        let eq = rest.iter().position(|&b| b == b'=' || b == b';')?;
        let key = rest[..eq].trim_ascii_end();
        let rest = rest[eq..].strip_prefix(b"=")?.trim_ascii_start();
        let raw;
        if let Some(quoted) = rest.strip_prefix(b"\"") {
            let end = memchr::memchr(b'"', quoted)?;
            raw = &quoted[..end];
            params = quoted[end + 1..].trim_ascii_start();
            if !params.is_empty() && !params.starts_with(b";") {
                return None;
            }
        } else {
            let end = memchr::memchr(b';', rest).unwrap_or(rest.len());
            raw = rest[..end].trim_ascii_end();
            params = &rest[end..];
        }
        if name.is_none() && key.eq_ignore_ascii_case(b"name") {
            name = Some(field_name(raw));
        } else if filename.is_none() && key.eq_ignore_ascii_case(b"filename") {
            filename = Some(field_name(raw));
        }
    }
    Some((name?, filename))
}

fn part(data: &[u8], start: usize, end: usize) -> Option<Entry> {
    let bytes = data.get(start..end)?;
    let split = memmem::find(bytes, b"\r\n\r\n")?;
    let mut field = None;
    let mut mime = "text/plain".to_owned();
    let mut headers = &bytes[..split + 2];
    while !headers.is_empty() {
        let end = memchr::memchr(b'\n', headers)?;
        let line = headers[..end].strip_suffix(b"\r")?;
        headers = &headers[end + 1..];
        if line.contains(&b'\r') {
            return None;
        }
        let colon = memchr::memchr(b':', line)?;
        let value = line[colon + 1..].trim_ascii();
        if line[..colon].eq_ignore_ascii_case(b"content-disposition") {
            if field.is_some() {
                return None;
            }
            field = Some(disposition(value)?);
        } else if line[..colon].eq_ignore_ascii_case(b"content-type") {
            mime = String::from_utf8_lossy(value).into_owned();
        }
    }
    let (name, filename) = field?;
    let payload = start + split + 4..end;
    Some(match filename {
        Some(filename) => Entry::File(name, filename, mime, payload),
        None => Entry::Text(name, String::from_utf8_lossy(&data[payload]).into_owned()),
    })
}

fn parse(data: &[u8], mime: &Mime) -> Option<Vec<Entry>> {
    if mime.matches("application", "x-www-form-urlencoded") {
        return Some(
            form_urlencoded::parse(data)
                .map(|(k, v)| Entry::Text(k.into_owned(), v.into_owned()))
                .collect(),
        );
    }
    if !mime.matches("multipart", "form-data") {
        return None;
    }
    let boundary = mime.get_parameter("boundary")?;
    if boundary.is_empty()
        || boundary.len() > 70
        || !boundary.is_ascii()
        || boundary.contains(['\r', '\n'])
    {
        return None;
    }
    let delimiter = format!("\r\n--{boundary}");
    let mut start = None;
    let mut entries = Vec::new();
    let first = data.starts_with(&delimiter.as_bytes()[2..]).then_some(0);
    for pos in first
        .into_iter()
        .chain(memmem::find_iter(data, delimiter.as_bytes()).map(|n| n + 2))
    {
        let tail = &data[pos + delimiter.len() - 2..];
        let closing = tail.starts_with(b"--");
        let tail = if closing { &tail[2..] } else { tail };
        let tail = &tail[tail
            .iter()
            .position(|b| !matches!(b, b' ' | b'\t'))
            .unwrap_or(tail.len())..];
        if !tail.starts_with(b"\r\n") && !(closing && tail.is_empty()) {
            continue;
        }
        if let Some(from) = start {
            entries.push(part(data, from, pos - 2)?);
        }
        if closing {
            return Some(entries);
        }
        start = Some(data.len() - tail.len() + 2);
    }
    None
}

pub(super) fn decode<'js>(
    ctx: Ctx<'js>,
    content_type: String,
    bytes: TypedArray<'js, u8>,
) -> Result<Array<'js>> {
    // No JS runs while inspecting the view. Only file offsets survive parsing.
    let data = unsafe { bytes.as_bytes() }.unwrap_or_default();
    let entries = content_type
        .parse::<Mime>()
        .ok()
        .and_then(|m| parse(data, &m))
        .ok_or_else(|| Exception::throw_type(&ctx, "Invalid form data or Content-Type"))?;
    let result = Array::new(ctx.clone())?;
    for (i, entry) in entries.into_iter().enumerate() {
        let row = Array::new(ctx.clone())?;
        match entry {
            Entry::Text(name, value) => {
                row.set(0, name)?;
                row.set(1, value)?;
            }
            Entry::File(name, filename, mime, range) => {
                row.set(0, name)?;
                row.set(1, filename)?;
                row.set(2, mime)?;
                row.set(3, range.start)?;
                row.set(4, range.end)?;
            }
        }
        result.set(i, row)?;
    }
    Ok(result)
}

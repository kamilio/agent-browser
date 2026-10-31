//! Rust-owned DOM tree, HTML parser, CSS selector queries, and DOM Event model.

pub mod entities;
pub mod events;
pub mod html;
mod input_color;
pub mod selectors;
pub mod tree;
mod xml;
pub use xml::{serialize_xml, serialize_xml_fragment};

pub use entities::decode_html_entities;
pub use events::{
    BrowserEvent, DocumentEvents, EventPhase, EventTargetId, ListenerOptions, RegisteredListener,
};
pub use html::{
    HtmlToken, insert_adjacent_html, parse_html_document, parse_html_fragment, serialize_html,
    set_inner_html, set_outer_html, tokenize_html,
};
pub use selectors::{
    DocumentQueries, MAX_SELECTOR_CODE_UNITS, MAX_SELECTOR_COMPONENTS, MAX_SELECTOR_NESTING,
    Specificity, parse_selector_list, selector_specificity,
};
pub use tree::{
    ControlState, Doctype, DocumentLimits, DocumentMode, DocumentNode, DocumentTree, DomError,
    HTML_NAMESPACE, MATHML_NAMESPACE, NodeId, NodeKind, NodeReference, SVG_NAMESPACE,
    extract_hostname, extract_origin, utf16_code_units,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReactStreamingReport {
    pub policy: &'static str,
    pub boundaries: usize,
    pub segments: usize,
    pub unresolved: usize,
}

/// Reconstructs React SSR Suspense streaming boundaries (`<template id="B:0">` / `<template id="P:0">`)
/// using hidden `<div hidden id="S:0">` segments referenced by inline `$RC("B:0","S:0")` and
/// `$RS("S:0","P:0")` script calls.
///
/// Mirrors `src/react-streaming.ts` (`reconstructReactStreams`).
pub fn reconstruct_react_streams(tree: &mut DocumentTree) -> ReactStreamingReport {
    use std::collections::BTreeMap;

    let mut id_map: BTreeMap<String, NodeId> = BTreeMap::new();
    let mut scripts: Vec<NodeId> = Vec::new();
    let mut stack = vec![tree.root()];
    while let Some(curr) = stack.pop() {
        let Ok(node) = tree.get(curr) else {
            continue;
        };
        if node.kind == NodeKind::Element {
            if let Some(id_val) = node.get_attribute("id") {
                id_map.insert(id_val.to_owned(), curr);
            }
            if node.tag_name.eq_ignore_ascii_case("script") {
                scripts.push(curr);
            }
        }
        for &child in node.children.iter().rev() {
            stack.push(child);
        }
    }

    let mut boundaries = 0usize;
    let mut segments = 0usize;
    let mut unresolved = 0usize;

    let mut pairs: Vec<(char, String, String)> = Vec::new();
    for script_id in scripts {
        let Ok(script_node) = tree.get(script_id) else {
            continue;
        };
        let mut src_text = String::new();
        for &ch_id in &script_node.children {
            if let Ok(ch_node) = tree.get(ch_id) {
                if ch_node.kind.is_text() {
                    src_text.push_str(&ch_node.data);
                }
            }
        }
        for marker in ["$RC(\"", "$RS(\""] {
            let kind = marker.chars().nth(2).unwrap_or('C');
            let mut rest = src_text.as_str();
            while let Some(pos) = rest.find(marker) {
                let after_first_quote = &rest[pos + marker.len()..];
                if let Some(end1) = after_first_quote.find('"') {
                    let arg1 = &after_first_quote[..end1];
                    let after_arg1 = &after_first_quote[end1 + 1..];
                    if let Some(rest_arg2) = after_arg1
                        .trim_start()
                        .strip_prefix(',')
                        .and_then(|s| s.trim_start().strip_prefix('"'))
                    {
                        if let Some(end2) = rest_arg2.find('"') {
                            let arg2 = &rest_arg2[..end2];
                            let (boundary_name, segment_name) = if kind == 'C' {
                                (arg1.to_owned(), arg2.to_owned())
                            } else {
                                (arg2.to_owned(), arg1.to_owned())
                            };
                            pairs.push((kind, boundary_name, segment_name));
                        }
                    }
                }
                rest = &rest[pos + marker.len()..];
            }
        }
    }

    for (_kind, boundary_name, segment_name) in pairs {
        let (Some(&boundary_id), Some(&segment_id)) =
            (id_map.get(&boundary_name), id_map.get(&segment_name))
        else {
            unresolved += 1;
            continue;
        };
        let Ok(boundary_node) = tree.get(boundary_id) else {
            unresolved += 1;
            continue;
        };
        let Some(parent_id) = boundary_node.parent else {
            unresolved += 1;
            continue;
        };
        let Ok(segment_node) = tree.get(segment_id) else {
            unresolved += 1;
            continue;
        };
        let seg_children = segment_node.children.clone();
        for &child_id in &seg_children {
            let _ = tree.insert(parent_id, child_id, Some(boundary_id));
        }
        let _ = tree.remove(boundary_id);
        let _ = tree.remove(segment_id);
        boundaries += 1;
        segments += 1;
    }

    ReactStreamingReport {
        policy: "react-completion-source-v1",
        boundaries,
        segments,
        unresolved,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalendarValidityState {
    pub range_underflow: bool,
    pub range_overflow: bool,
    pub step_mismatch: bool,
}

const DAY_MS: i64 = 86_400_000;

// March-based Gregorian eras keep leap days at the end of the calendar year.
fn epoch_day(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let y = year.rem_euclid(400);
    let m = (month + 9) % 12;
    year.div_euclid(400) * 146097 + y * 365 + y / 4 - y / 100 + (153 * m + 2) / 5 + day - 1 - 719468
}

fn calendar_date(day: i64) -> (i64, i64, i64) {
    let z = day + 719468;
    let d = z.rem_euclid(146097);
    let y = (d - d / 1460 + d / 36524 - d / 146096) / 365;
    let doy = d - (365 * y + y / 4 - y / 100);
    let m = (5 * doy + 2) / 153;
    let month = (m + 2) % 12 + 1;
    (
        z.div_euclid(146097) * 400 + y + i64::from(month <= 2),
        month,
        doy - (153 * m + 2) / 5 + 1,
    )
}

fn first_iso_monday(year: i64) -> i64 {
    let jan4 = epoch_day(year, 1, 4);
    jan4 - (jan4 + 3).rem_euclid(7)
}

fn parse_calendar_units(input_type: &str, raw: &str) -> Option<i64> {
    let canonical = sanitize_calendar_input(input_type, raw)?;
    if canonical.is_empty() {
        return None;
    }
    let (date, time) = match input_type {
        "datetime-local" => canonical.split_once('T')?,
        "time" => ("", canonical.as_str()),
        _ => (canonical.as_str(), ""),
    };
    let mut units = 0;
    if !date.is_empty() {
        let mut parts = date.split('-');
        let year = parts.next()?.parse::<i64>().ok()?;
        if year > 275760 {
            return None;
        }
        let part = parts.next()?;
        if input_type == "week" {
            let week = part.strip_prefix('W')?.parse::<i64>().ok()?;
            units = (first_iso_monday(year) + (week - 1) * 7) * DAY_MS;
        } else {
            let month = part.parse::<i64>().ok()?;
            if input_type == "month" {
                return Some((year - 1970) * 12 + month - 1);
            }
            units = epoch_day(year, month, parts.next()?.parse().ok()?) * DAY_MS;
        }
    }
    if !time.is_empty() {
        let mut parts = time.split(':');
        let hour = parts.next()?.parse::<i64>().ok()?;
        let minute = parts.next()?.parse::<i64>().ok()?;
        let seconds = parts.next().unwrap_or("0");
        let (sec, frac) = seconds.split_once('.').unwrap_or((seconds, ""));
        let ms = frac.parse::<i64>().unwrap_or(0) * 10_i64.pow(3 - frac.len() as u32);
        units += (hour * 3600 + minute * 60 + sec.parse::<i64>().ok()?) * 1000 + ms;
    }
    Some(units)
}

/// Evaluates HTML5 `rangeUnderflow`, `rangeOverflow`, and `stepMismatch` for calendar inputs
/// (`date`, `month`, `time`), mirroring `src/calendar-validity.ts`.
pub fn evaluate_calendar_validity(
    input_type: &str,
    value: &str,
    min: Option<&str>,
    max: Option<&str>,
    step: Option<&str>,
) -> CalendarValidityState {
    let flags = input_numeric_validity(input_type, value, min, max, step, None);
    CalendarValidityState {
        range_underflow: flags.range_underflow,
        range_overflow: flags.range_overflow,
        step_mismatch: flags.step_mismatch,
    }
}

/// Evaluates inherited `aria-disabled="true" | "false"` across the DOM ancestry (up to 1024 ancestors).
///
/// Mirrors `src/aria-disabled.ts` (`inheritedAriaDisabled`).
pub fn inherited_aria_disabled(tree: &DocumentTree, target: NodeId) -> bool {
    let mut current = Some(target);
    let mut depth = 0usize;
    while let Some(id) = current {
        depth += 1;
        if depth > 1024 {
            break;
        }
        let Ok(node) = tree.get(id) else {
            break;
        };
        if let Some(raw) = node.get_attribute("aria-disabled") {
            let low = raw.trim().to_ascii_lowercase();
            if low == "true" {
                return true;
            }
            if low == "false" {
                return false;
            }
        }
        current = node.parent;
    }
    false
}

/// Resolves the effective `<button>` type (`"submit" | "reset" | "button"`), defaulting to
/// `"button"` when `command` or `commandfor` is present or when the parent is `<select>`,
/// and `"submit"` otherwise.
///
/// Mirrors `src/button-type.ts` (`buttonType` & `isSubmitButton`).
pub fn effective_button_type(tree: &DocumentTree, node_id: NodeId) -> &'static str {
    let Ok(node) = tree.get(node_id) else {
        return "submit";
    };
    if let Some(t) = node.get_attribute("type") {
        match t.trim().to_ascii_lowercase().as_str() {
            "submit" => return "submit",
            "reset" => return "reset",
            "button" => return "button",
            _ => {}
        }
    }
    let has_command_attr =
        node.get_attribute("command").is_some() || node.get_attribute("commandfor").is_some();
    let parent_is_select = node
        .parent
        .and_then(|p| tree.get(p).ok())
        .is_some_and(|pn| pn.tag_name.eq_ignore_ascii_case("select"));
    if has_command_attr || parent_is_select {
        "button"
    } else {
        "submit"
    }
}

pub fn is_submit_button(tree: &DocumentTree, node_id: NodeId) -> bool {
    let Ok(node) = tree.get(node_id) else {
        return false;
    };
    if node.tag_name.eq_ignore_ascii_case("button") {
        effective_button_type(tree, node_id) == "submit"
    } else if node.tag_name.eq_ignore_ascii_case("input") {
        let itype = node
            .get_attribute("type")
            .unwrap_or("text")
            .trim()
            .to_ascii_lowercase();
        matches!(itype.as_str(), "submit" | "image")
    } else {
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlLengthValidity {
    pub too_long: bool,
    pub too_short: bool,
}

impl DocumentNode {
    pub fn control_length_limit(&self, attr: &str) -> Option<usize> {
        let s = self
            .input_attribute(attr)?
            .trim_start_matches([' ', '\t', '\r', '\n', '\x0c']);
        let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
        let count = digits.bytes().take_while(u8::is_ascii_digit).count();
        let n: i32 = digits[..count].parse().ok()?;
        (!s.starts_with('-') || n == 0).then_some(n as usize)
    }

    pub fn has_text_length_limits(&self) -> bool {
        self.is_html_element()
            && (self.tag_name == "textarea"
                || (self.tag_name == "input"
                    && !matches!(
                        self.input_attribute("type")
                            .unwrap_or("")
                            .to_ascii_lowercase()
                            .as_str(),
                        "hidden"
                            | "date"
                            | "month"
                            | "week"
                            | "time"
                            | "datetime-local"
                            | "number"
                            | "range"
                            | "color"
                            | "checkbox"
                            | "radio"
                            | "file"
                            | "submit"
                            | "image"
                            | "reset"
                            | "button"
                    )))
    }
}

/// Evaluates HTML5 `tooLong` (`maxlength`) and `tooShort` (`minlength`) in UTF-16 code units
/// for user-edited text controls (`<textarea>` and text-like `<input>`).
///
/// Mirrors `src/control-length.ts` (`lengthValidity`).
pub fn evaluate_control_length_validity(
    tree: &DocumentTree,
    node_id: NodeId,
    value: &str,
    user_edited: bool,
) -> ControlLengthValidity {
    if !user_edited {
        return ControlLengthValidity {
            too_long: false,
            too_short: false,
        };
    }
    let Ok(node) = tree.get(node_id) else {
        return ControlLengthValidity {
            too_long: false,
            too_short: false,
        };
    };
    if !node.has_text_length_limits() {
        return ControlLengthValidity {
            too_long: false,
            too_short: false,
        };
    }
    let len_utf16 = value.encode_utf16().count();
    let max_len = node.control_length_limit("maxlength");
    let min_len = node.control_length_limit("minlength");
    ControlLengthValidity {
        too_long: max_len.is_some_and(|mx| len_utf16 > mx),
        too_short: min_len.is_some_and(|mn| len_utf16 > 0 && len_utf16 < mn),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentEditableState {
    True,
    False,
    PlaintextOnly,
    Inherit,
}

/// Resolves the `contenteditable` attribute state on an element, mirroring `src/content-editability.ts`.
pub fn content_editable_state(node: &DocumentNode) -> ContentEditableState {
    if node.kind != NodeKind::Element || matches!(node.tag_name.as_str(), "svg" | "math") {
        return ContentEditableState::Inherit;
    }
    let Some(raw) = node.get_attribute("contenteditable") else {
        return ContentEditableState::Inherit;
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "true" => ContentEditableState::True,
        "false" => ContentEditableState::False,
        "plaintext-only" => ContentEditableState::PlaintextOnly,
        _ => ContentEditableState::Inherit,
    }
}

/// Returns whether `node_id` is contentEditable by walking ancestors until a non-`inherit`
/// `contenteditable` state is found (`src/content-editability.ts`).
pub fn is_content_editable(tree: &DocumentTree, node_id: NodeId) -> bool {
    let Ok(target) = tree.get(node_id) else {
        return false;
    };
    if target.kind == NodeKind::Element && matches!(target.tag_name.as_str(), "svg" | "math") {
        return false;
    }
    let mut current = Some(node_id);
    while let Some(id) = current {
        let Ok(node) = tree.get(id) else {
            break;
        };
        let state = content_editable_state(node);
        if state != ContentEditableState::Inherit {
            return state != ContentEditableState::False;
        }
        current = node.parent;
    }
    false
}

/// Returns whether `node_id` is the root editable element of an editing host (`src/content-editability.ts`).
pub fn is_root_editable_element(tree: &DocumentTree, node_id: NodeId) -> bool {
    let Ok(node) = tree.get(node_id) else {
        return false;
    };
    if node.kind != NodeKind::Element || matches!(node.tag_name.as_str(), "svg" | "math") {
        return false;
    }
    let state = content_editable_state(node);
    if !matches!(
        state,
        ContentEditableState::True | ContentEditableState::PlaintextOnly
    ) {
        return false;
    }
    match node.parent {
        None => true,
        Some(p) => !is_content_editable(tree, p),
    }
}

/// Computes the exact UTF-8 byte length of a string over UTF-16 code units, mirroring `src/utf8-byte-length.ts`.
pub fn utf8_byte_length(value: &str) -> usize {
    let units: Vec<u16> = value.encode_utf16().collect();
    let mut bytes = 0usize;
    let mut index = 0usize;
    while index < units.len() {
        let unit = units[index];
        if unit < 0x80 {
            bytes += 1;
        } else if unit < 0x800 {
            bytes += 2;
        } else if (0xD800..=0xDBFF).contains(&unit)
            && index + 1 < units.len()
            && (0xDC00..=0xDFFF).contains(&units[index + 1])
        {
            bytes += 4;
            index += 1;
        } else {
            bytes += 3;
        }
        index += 1;
    }
    bytes
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextDocumentInfo {
    pub text_node: NodeId,
    pub mime: String,
}

/// Returns whether `mime` is supported by the plain-text / JSON / feed loader (`src/text-loader.ts`).
pub fn is_supported_text_loader_mime(mime: &str) -> bool {
    let clean = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if matches!(
        clean.as_str(),
        "text/plain"
            | "text/markdown"
            | "text/csv"
            | "application/json"
            | "text/xml"
            | "application/xml"
            | "application/rss+xml"
            | "application/atom+xml"
    ) {
        return true;
    }
    if let Some(rest) = clean.strip_prefix("application/")
        && let Some(sub) = rest.strip_suffix("+json")
        && !sub.is_empty()
        && sub.bytes().all(|b| {
            b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || matches!(
                    b,
                    b'!' | b'#' | b'$' | b'&' | b'^' | b'_' | b'.' | b'+' | b'-'
                )
        })
    {
        return true;
    }
    false
}

/// Loads a plain-text, Markdown, CSV, JSON, or XML feed payload into a `<pre>`-wrapped `DocumentTree`
/// alongside `TextDocumentInfo`, mirroring `src/text-loader.ts` and `src/text-document-info.ts`.
pub fn load_text_document(
    url: &str,
    content_type: &str,
    body: &str,
) -> Result<(DocumentTree, TextDocumentInfo), DomError> {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !is_supported_text_loader_mime(&mime) {
        return Err(DomError::InvalidInput(
            "Unsupported Content-Type for load_text_document".to_owned(),
        ));
    }
    let mut tree = DocumentTree::new(url, None)?;
    let pre = tree.create_element("pre")?;
    tree.append(tree.root(), pre)?;
    let text_node = tree.create_text(body)?;
    tree.append(pre, text_node)?;
    Ok((tree, TextDocumentInfo { text_node, mime }))
}

/// Resource bounds for streamed HTML/SSR document loading (`src/streamed-content-loader.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamedContentLimits {
    pub max_response_bytes: usize,
    pub max_text_code_units: usize,
    pub max_nodes: usize,
    pub max_depth: usize,
}

impl Default for StreamedContentLimits {
    fn default() -> Self {
        Self {
            max_response_bytes: 16_000_000,
            max_text_code_units: 16_000_000,
            max_nodes: 50_000,
            max_depth: 128,
        }
    }
}

/// Loads a streamed `text/html` document and reconstructs React SSR Suspense boundaries (`$RC` / `$RS`)
/// when `status == 200`, mirroring `src/streamed-content-loader.ts`.
pub fn load_streamed_content_document(
    url: &str,
    status: u16,
    content_type: &str,
    body: &str,
    limits: Option<StreamedContentLimits>,
) -> Result<(DocumentTree, Option<ReactStreamingReport>), DomError> {
    let lim = limits.unwrap_or_default();
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if mime != "text/html" {
        return Err(DomError::InvalidInput(
            "Streamed content requires explicit text/html Content-Type".to_owned(),
        ));
    }
    if body.len() > lim.max_response_bytes {
        return Err(DomError::ResourceLimit(
            "Streamed content response byte limit exceeded".to_owned(),
        ));
    }
    let doc_limits = DocumentLimits {
        max_nodes: lim.max_nodes,
        max_depth: lim.max_depth,
        max_text_code_units: lim.max_text_code_units,
        ..DocumentLimits::default()
    };
    let mut tree = parse_html_document(body, url, Some(doc_limits))?;
    let report = if status == 200 {
        Some(reconstruct_react_streams(&mut tree))
    } else {
        None
    };
    Ok((tree, report))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileSelectionLimits {
    pub max_files: usize,
    pub max_controls: usize,
    pub max_file_bytes: usize,
    pub max_total_bytes: usize,
    pub max_name_code_units: usize,
    pub max_type_code_units: usize,
}

impl Default for FileSelectionLimits {
    fn default() -> Self {
        Self {
            max_files: 64,
            max_controls: 128,
            max_file_bytes: 8_388_608,
            max_total_bytes: 33_554_432,
            max_name_code_units: 255,
            max_type_code_units: 256,
        }
    }
}

/// Validates `<input type="file">` upload filename, content-type, and byte length against
/// `FileSelectionLimits`, mirroring `src/control-files.ts` (`validateUploadMetadata`).
pub fn validate_upload_metadata(
    name: &str,
    content_type: Option<&str>,
    bytes: usize,
    limits: Option<FileSelectionLimits>,
) -> Result<(), DomError> {
    let lim = limits.unwrap_or_default();
    let name_units = name.encode_utf16().count();
    if name.is_empty()
        || name == "."
        || name == ".."
        || name_units > lim.max_name_code_units
        || name
            .chars()
            .any(|c| c == '/' || c == '\\' || c.is_control())
    {
        return Err(DomError::InvalidInput(
            "Upload name must be a bounded basename without path separators".to_owned(),
        ));
    }
    if let Some(ct) = content_type {
        let ct_units = ct.encode_utf16().count();
        if ct_units > lim.max_type_code_units || ct.bytes().any(|b| !(0x20..=0x7E).contains(&b)) {
            return Err(DomError::InvalidInput(
                "Invalid upload content type".to_owned(),
            ));
        }
    }
    if bytes > lim.max_file_bytes {
        return Err(DomError::ResourceLimit(
            "Upload file byte limit exceeded".to_owned(),
        ));
    }
    Ok(())
}

/// CTAP CBOR maximum byte length (`src/ctap-cbor.ts`).
pub const CTAP_CBOR_MAX_BYTES: usize = 7609;

/// CTAP CBOR maximum nesting depth (`src/ctap-cbor.ts`).
pub const CTAP_CBOR_MAX_DEPTH: usize = 4;

/// Canonical CTAP CBOR value (`src/ctap-cbor.ts` & `src/ctap-cbor-encoder.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CtapCborValue {
    Unsigned(u64),
    Negative(i64),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<CtapCborValue>),
    Map(Vec<(CtapCborValue, CtapCborValue)>),
    Simple(u8),
}

fn write_ctap_cbor_header(out: &mut Vec<u8>, major: u8, val: u64) {
    let prefix = major << 5;
    if val < 24 {
        out.push(prefix | (val as u8));
    } else if val <= u8::MAX as u64 {
        out.push(prefix | 24);
        out.push(val as u8);
    } else if val <= u16::MAX as u64 {
        out.push(prefix | 25);
        out.extend_from_slice(&(val as u16).to_be_bytes());
    } else if val <= u32::MAX as u64 {
        out.push(prefix | 26);
        out.extend_from_slice(&(val as u32).to_be_bytes());
    } else {
        out.push(prefix | 27);
        out.extend_from_slice(&val.to_be_bytes());
    }
}

fn encode_ctap_cbor_inner(
    value: &CtapCborValue,
    depth: usize,
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    if depth > CTAP_CBOR_MAX_DEPTH {
        return Err("CTAP CBOR limit exceeded.");
    }
    match value {
        CtapCborValue::Unsigned(v) => write_ctap_cbor_header(out, 0, *v),
        CtapCborValue::Negative(v) => {
            if *v >= 0 {
                return Err("Invalid CTAP CBOR input.");
            }
            let arg = (-1i128 - (*v as i128)) as u64;
            write_ctap_cbor_header(out, 1, arg);
        }
        CtapCborValue::Bytes(bytes) => {
            write_ctap_cbor_header(out, 2, bytes.len() as u64);
            out.extend_from_slice(bytes);
        }
        CtapCborValue::Text(text) => {
            write_ctap_cbor_header(out, 3, text.len() as u64);
            out.extend_from_slice(text.as_bytes());
        }
        CtapCborValue::Array(items) => {
            if depth == CTAP_CBOR_MAX_DEPTH {
                return Err("CTAP CBOR limit exceeded.");
            }
            write_ctap_cbor_header(out, 4, items.len() as u64);
            for item in items {
                encode_ctap_cbor_inner(item, depth + 1, out)?;
            }
        }
        CtapCborValue::Map(entries) => {
            if depth == CTAP_CBOR_MAX_DEPTH {
                return Err("CTAP CBOR limit exceeded.");
            }
            let mut encoded_entries: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                if matches!(k, CtapCborValue::Array(_) | CtapCborValue::Map(_)) {
                    return Err("Unsupported CTAP CBOR map key.");
                }
                let mut key_bytes = Vec::new();
                encode_ctap_cbor_inner(k, depth + 1, &mut key_bytes)?;
                let mut val_bytes = Vec::new();
                encode_ctap_cbor_inner(v, depth + 1, &mut val_bytes)?;
                encoded_entries.push((key_bytes, val_bytes));
            }
            encoded_entries.sort_by(|(ka, _), (kb, _)| ka.cmp(kb));
            for window in encoded_entries.windows(2) {
                if window[0].0 == window[1].0 {
                    return Err("Invalid CTAP CBOR input.");
                }
            }
            write_ctap_cbor_header(out, 5, encoded_entries.len() as u64);
            for (kb, vb) in encoded_entries {
                out.extend_from_slice(&kb);
                out.extend_from_slice(&vb);
            }
        }
        CtapCborValue::Simple(s) => {
            if (24..=31).contains(s) {
                return Err("Invalid CTAP CBOR input.");
            }
            if *s < 24 {
                out.push(0xe0 | *s);
            } else {
                out.push(0xf8);
                out.push(*s);
            }
        }
    }
    if out.len() > CTAP_CBOR_MAX_BYTES {
        return Err("CTAP CBOR limit exceeded.");
    }
    Ok(())
}

/// Canonical CTAP CBOR encoder (`src/ctap-cbor-encoder.ts`).
pub fn encode_ctap_cbor(value: &CtapCborValue) -> Result<Vec<u8>, &'static str> {
    let mut out = Vec::new();
    encode_ctap_cbor_inner(value, 0, &mut out)?;
    Ok(out)
}

/// Adjacent HTML position validation (`src/html-content.ts`) and HTML table insertion mode resolution (`src/html-tables.ts`, `src/html-scaffold.ts`).
pub fn validate_adjacent_html_position(position: &str) -> Result<&'static str, &'static str> {
    if position.len() > 11 {
        return Err("Invalid adjacent HTML position");
    }
    match position.to_ascii_lowercase().as_str() {
        "beforebegin" => Ok("beforebegin"),
        "afterbegin" => Ok("afterbegin"),
        "beforeend" => Ok("beforeend"),
        "afterend" => Ok("afterend"),
        _ => Err("Invalid adjacent HTML position"),
    }
}

#[must_use]
pub fn resolve_html_table_mode(tag_name: &str) -> Option<&'static str> {
    match tag_name.to_ascii_lowercase().as_str() {
        "table" => Some("table"),
        "tbody" | "thead" | "tfoot" => Some("section"),
        "tr" => Some("row"),
        "td" | "th" => Some("cell"),
        "caption" => Some("caption"),
        "colgroup" => Some("colgroup"),
        _ => None,
    }
}

/// HTML token cursor resource limits (`src/html-token-cursor.ts`).
pub const HTML_TOKEN_CURSOR_MAX_SOURCE_CODE_UNITS: usize = 4_000_000;
pub const HTML_TOKEN_CURSOR_MAX_WINDOW_CODE_UNITS: usize = 65_536;
pub const HTML_TOKEN_CURSOR_MAX_WORK_UNITS: usize = 32_000_000;
pub const HTML_TOKEN_CURSOR_MAX_OPERATIONS: usize = 200_000;
pub const HTML_TOKEN_CURSOR_MAX_ISSUES: usize = 1_024;
pub const HTML_TOKEN_CURSOR_TIMEOUT_MS: usize = 120_000;

pub fn validate_html_token_cursor_limits(
    max_source: Option<usize>,
    max_window: Option<usize>,
    max_work: Option<usize>,
) -> Result<(usize, usize, usize), &'static str> {
    let s = max_source.unwrap_or(HTML_TOKEN_CURSOR_MAX_SOURCE_CODE_UNITS);
    let w = max_window.unwrap_or(HTML_TOKEN_CURSOR_MAX_WINDOW_CODE_UNITS);
    let work = max_work.unwrap_or(HTML_TOKEN_CURSOR_MAX_WORK_UNITS);
    if s == 0
        || s > HTML_TOKEN_CURSOR_MAX_SOURCE_CODE_UNITS
        || w == 0
        || w > HTML_TOKEN_CURSOR_MAX_WINDOW_CODE_UNITS
        || work == 0
        || work > HTML_TOKEN_CURSOR_MAX_WORK_UNITS
    {
        return Err("Invalid HTML token cursor input");
    }
    Ok((s, w, work))
}

/// Calendar input value sanitization (`src/input-calendar.ts`) and `BrowserInputEvent` validation (`src/input-events.ts`).
pub const INPUT_EVENT_MAX_TYPE_CODE_UNITS: usize = 256;

#[must_use]
pub fn sanitize_calendar_input(input_type: &str, value: &str) -> Option<String> {
    // The Gregorian calendar repeats every 400 years. Keep arbitrary-length
    // HTML years valid without converting the full year to a machine integer.
    let cycle_year = |s: &str| -> Option<u32> {
        if s.len() < 4 || !s.bytes().all(|b| b.is_ascii_digit()) || !s.bytes().any(|b| b != b'0') {
            return None;
        }
        Some(s[s.len() - 4..].parse::<u32>().ok()? % 400)
    };
    let check_date = |s: &str, month_only: bool| -> bool {
        let parts: Vec<&str> = s.split('-').collect();
        let expected = if month_only { 2 } else { 3 };
        if parts.len() != expected
            || parts[1].len() != 2
            || !parts[1].bytes().all(|b| b.is_ascii_digit())
        {
            return false;
        }
        let Some(year) = cycle_year(parts[0]) else {
            return false;
        };
        let month = parts[1].parse::<u32>().unwrap_or(0);
        if !(1..=12).contains(&month) {
            return false;
        }
        if month_only {
            return true;
        }
        if parts[2].len() != 2 || !parts[2].bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let day = parts[2].parse::<u32>().unwrap_or(0);
        let leap = year == 0 || (year % 4 == 0 && year % 100 != 0);
        let max_day = match month {
            2 if leap => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        (1..=max_day).contains(&day)
    };
    let check_time = |s: &str| -> bool {
        let parts: Vec<&str> = s.split(':').collect();
        if !(2..=3).contains(&parts.len())
            || parts[0].len() != 2
            || parts[1].len() != 2
            || !parts[0].bytes().all(|b| b.is_ascii_digit())
            || !parts[1].bytes().all(|b| b.is_ascii_digit())
        {
            return false;
        }
        let hh = parts[0].parse::<u32>().unwrap_or(99);
        let mm = parts[1].parse::<u32>().unwrap_or(99);
        if hh > 23 || mm > 59 {
            return false;
        }
        if let Some(&sec_part) = parts.get(2) {
            let (ss_str, frac_ok) = if let Some((ss, frac)) = sec_part.split_once('.') {
                (
                    ss,
                    (1..=3).contains(&frac.len()) && frac.bytes().all(|b| b.is_ascii_digit()),
                )
            } else {
                (sec_part, true)
            };
            if !frac_ok
                || ss_str.len() != 2
                || !ss_str.bytes().all(|b| b.is_ascii_digit())
                || ss_str.parse::<u32>().unwrap_or(99) > 59
            {
                return false;
            }
        }
        true
    };
    let valid = if input_type.eq_ignore_ascii_case("date") {
        check_date(value, false)
    } else if input_type.eq_ignore_ascii_case("month") {
        check_date(value, true)
    } else if input_type.eq_ignore_ascii_case("time") {
        check_time(value)
    } else if input_type.eq_ignore_ascii_case("week") {
        value.split_once("-W").is_some_and(|(year, week)| {
            let Some(year) = cycle_year(year) else {
                return false;
            };
            if week.len() != 2 || !week.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            // Year 1 started on Monday; ISO week 53 contains December 28.
            let prev = (year + 399) % 400;
            let jan1 = (365 * prev + prev / 4 - prev / 100) % 7;
            let leap = year % 4 == 0 && (year % 100 != 0 || year == 0);
            ("01"..="52").contains(&week) || (week == "53" && (jan1 == 3 || (jan1 == 2 && leap)))
        })
    } else if input_type.eq_ignore_ascii_case("datetime-local") {
        return Some(
            value
                .split_once(['T', ' '])
                .and_then(|(date, time)| {
                    if !check_date(date, false) || !check_time(time) {
                        return None;
                    }
                    let time = if time.contains('.') {
                        time.trim_end_matches('0').trim_end_matches('.')
                    } else {
                        time
                    };
                    let time = if time.len() == 8 && time.ends_with(":00") {
                        &time[..5]
                    } else {
                        time
                    };
                    Some(format!("{date}T{time}"))
                })
                .unwrap_or_default(),
        );
    } else {
        return None;
    };
    Some(if valid {
        value.to_owned()
    } else {
        String::new()
    })
}

pub fn validate_browser_input_event(input_type: &str) -> Result<&str, &'static str> {
    if input_type.len() > INPUT_EVENT_MAX_TYPE_CODE_UNITS {
        return Err("Invalid input event data");
    }
    Ok(input_type)
}

fn read_ctap_cbor_arg(input: &[u8], offset: &mut usize, add: u8) -> Result<u64, &'static str> {
    if add < 24 {
        return Ok(u64::from(add));
    }
    if add > 27 {
        return Err("Invalid CTAP CBOR input.");
    }
    let width = 1usize << (add - 24);
    if *offset + width > input.len() {
        return Err("Invalid CTAP CBOR input.");
    }
    let mut val = 0u64;
    for &b in &input[*offset..*offset + width] {
        val = (val << 8) | u64::from(b);
    }
    *offset += width;
    let min = match add {
        24 => 24,
        25 => 256,
        26 => 65536,
        _ => 4_294_967_296,
    };
    if val < min {
        return Err("Invalid CTAP CBOR input.");
    }
    Ok(val)
}

fn decode_ctap_cbor_item(
    input: &[u8],
    offset: &mut usize,
    depth: usize,
) -> Result<CtapCborValue, &'static str> {
    if depth > CTAP_CBOR_MAX_DEPTH {
        return Err("CTAP CBOR limit exceeded.");
    }
    if *offset >= input.len() {
        return Err("Invalid CTAP CBOR input.");
    }
    let head = input[*offset];
    *offset += 1;
    let major = head >> 5;
    let add = head & 0x1f;
    match major {
        0 => Ok(CtapCborValue::Unsigned(read_ctap_cbor_arg(
            input, offset, add,
        )?)),
        1 => {
            let arg = read_ctap_cbor_arg(input, offset, add)?;
            let neg = -1i128 - i128::from(arg);
            let val = i64::try_from(neg).map_err(|_| "Invalid CTAP CBOR input.")?;
            Ok(CtapCborValue::Negative(val))
        }
        2 => {
            let len = usize::try_from(read_ctap_cbor_arg(input, offset, add)?)
                .map_err(|_| "Invalid CTAP CBOR input.")?;
            if *offset + len > input.len() {
                return Err("Invalid CTAP CBOR input.");
            }
            let bytes = input[*offset..*offset + len].to_vec();
            *offset += len;
            Ok(CtapCborValue::Bytes(bytes))
        }
        3 => {
            let len = usize::try_from(read_ctap_cbor_arg(input, offset, add)?)
                .map_err(|_| "Invalid CTAP CBOR input.")?;
            if *offset + len > input.len() {
                return Err("Invalid CTAP CBOR input.");
            }
            let s = std::str::from_utf8(&input[*offset..*offset + len])
                .map_err(|_| "Invalid CTAP CBOR input.")?
                .to_owned();
            *offset += len;
            Ok(CtapCborValue::Text(s))
        }
        4 => {
            if depth == CTAP_CBOR_MAX_DEPTH {
                return Err("CTAP CBOR limit exceeded.");
            }
            let len = usize::try_from(read_ctap_cbor_arg(input, offset, add)?)
                .map_err(|_| "Invalid CTAP CBOR input.")?;
            if len > input.len() - *offset {
                return Err("Invalid CTAP CBOR input.");
            }
            let mut items = Vec::with_capacity(len);
            for _ in 0..len {
                items.push(decode_ctap_cbor_item(input, offset, depth + 1)?);
            }
            Ok(CtapCborValue::Array(items))
        }
        5 => {
            if depth == CTAP_CBOR_MAX_DEPTH {
                return Err("CTAP CBOR limit exceeded.");
            }
            let len = usize::try_from(read_ctap_cbor_arg(input, offset, add)?)
                .map_err(|_| "Invalid CTAP CBOR input.")?;
            if len > (input.len() - *offset) / 2 {
                return Err("Invalid CTAP CBOR input.");
            }
            let mut entries = Vec::with_capacity(len);
            let mut prev_key: Option<&[u8]> = None;
            for _ in 0..len {
                let key_start = *offset;
                let key = decode_ctap_cbor_item(input, offset, depth + 1)?;
                let key_bytes = &input[key_start..*offset];
                if matches!(key, CtapCborValue::Array(_) | CtapCborValue::Map(_)) {
                    return Err("Unsupported CTAP CBOR map key.");
                }
                if let Some(prev) = prev_key
                    && prev >= key_bytes
                {
                    return Err("Invalid CTAP CBOR input.");
                }
                prev_key = Some(key_bytes);
                let val = decode_ctap_cbor_item(input, offset, depth + 1)?;
                entries.push((key, val));
            }
            Ok(CtapCborValue::Map(entries))
        }
        7 => {
            if add < 24 {
                Ok(CtapCborValue::Simple(add))
            } else if add == 24 {
                if *offset >= input.len() {
                    return Err("Invalid CTAP CBOR input.");
                }
                let s = input[*offset];
                *offset += 1;
                if s < 32 {
                    return Err("Invalid CTAP CBOR input.");
                }
                Ok(CtapCborValue::Simple(s))
            } else {
                Err("Invalid CTAP CBOR input.")
            }
        }
        _ => Err("Invalid CTAP CBOR input."),
    }
}

/// Canonical CTAP CBOR decoder (`src/ctap-cbor.ts`).
pub fn decode_ctap_cbor(input: &[u8]) -> Result<CtapCborValue, &'static str> {
    if input.is_empty() {
        return Err("Invalid CTAP CBOR input.");
    }
    if input.len() > CTAP_CBOR_MAX_BYTES {
        return Err("CTAP CBOR limit exceeded.");
    }
    let mut offset = 0;
    let val = decode_ctap_cbor_item(input, &mut offset, 0)?;
    if offset != input.len() {
        return Err("Invalid CTAP CBOR input.");
    }
    Ok(val)
}

/// Decoded COSE credential public key (`src/ctap-credential-public-key.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CtapCredentialPublicKey {
    Okp {
        algorithm: i32,
        curve: i32,
        x: Vec<u8>,
    },
    Ec2 {
        algorithm: i32,
        curve: i32,
        x: Vec<u8>,
        y: Vec<u8>,
    },
    Rsa {
        algorithm: i32,
        modulus: Vec<u8>,
        exponent: Vec<u8>,
    },
}

fn cbor_map_int(v: &CtapCborValue) -> Option<i64> {
    match v {
        CtapCborValue::Unsigned(u) => i64::try_from(*u).ok(),
        CtapCborValue::Negative(n) => Some(*n),
        _ => None,
    }
}

/// Decodes a COSE credential public key (`OKP`, `EC2`, or `RSA`) from CTAP CBOR (`src/ctap-credential-public-key.ts`).
pub fn decode_ctap_credential_public_key(
    input: &[u8],
) -> Result<CtapCredentialPublicKey, &'static str> {
    let root = decode_ctap_cbor(input)?;
    let CtapCborValue::Map(entries) = root else {
        return Err("Invalid CTAP credential public key.");
    };
    let mut fields = std::collections::HashMap::new();
    for (k, v) in entries {
        let Some(id) = cbor_map_int(&k) else {
            return Err("Invalid CTAP credential public key.");
        };
        fields.insert(id, v);
    }
    let kty = fields
        .get(&1)
        .and_then(cbor_map_int)
        .ok_or("Invalid CTAP credential public key.")?;
    let alg = fields
        .get(&3)
        .and_then(cbor_map_int)
        .ok_or("Invalid CTAP credential public key.")?;
    match (kty, alg) {
        (1, -8) => {
            if fields.len() != 4 {
                return Err("Invalid CTAP credential public key.");
            }
            let curve = fields
                .get(&-1)
                .and_then(cbor_map_int)
                .ok_or("Invalid CTAP credential public key.")?;
            let Some(CtapCborValue::Bytes(x)) = fields.get(&-2) else {
                return Err("Invalid CTAP credential public key.");
            };
            let expected_len = match curve {
                6 => 32,
                7 => 57,
                _ => return Err("Unsupported CTAP credential public key."),
            };
            if x.len() != expected_len {
                return Err("Invalid CTAP credential public key.");
            }
            Ok(CtapCredentialPublicKey::Okp {
                algorithm: -8,
                curve: curve as i32,
                x: x.clone(),
            })
        }
        (2, -7 | -35 | -36) => {
            if fields.len() != 5 {
                return Err("Invalid CTAP credential public key.");
            }
            let curve = fields
                .get(&-1)
                .and_then(cbor_map_int)
                .ok_or("Invalid CTAP credential public key.")?;
            let coord_len = match curve {
                1 => 32,
                2 => 48,
                3 => 66,
                _ => return Err("Unsupported CTAP credential public key."),
            };
            let Some(CtapCborValue::Bytes(x)) = fields.get(&-2) else {
                return Err("Invalid CTAP credential public key.");
            };
            let Some(CtapCborValue::Bytes(y)) = fields.get(&-3) else {
                return Err("Invalid CTAP credential public key.");
            };
            if x.len() != coord_len || y.len() != coord_len {
                return Err("Invalid CTAP credential public key.");
            }
            Ok(CtapCredentialPublicKey::Ec2 {
                algorithm: alg as i32,
                curve: curve as i32,
                x: x.clone(),
                y: y.clone(),
            })
        }
        (3, -37 | -38 | -39 | -257 | -258 | -259) => {
            if fields.len() != 4 {
                return Err("Invalid CTAP credential public key.");
            }
            let Some(CtapCborValue::Bytes(modulus)) = fields.get(&-1) else {
                return Err("Invalid CTAP credential public key.");
            };
            let Some(CtapCborValue::Bytes(exponent)) = fields.get(&-2) else {
                return Err("Invalid CTAP credential public key.");
            };
            if modulus.len() > 2048 || exponent.len() > 2048 {
                return Err("CTAP credential public key limit exceeded.");
            }
            if modulus.len() < 256
                || modulus[0] == 0
                || (modulus.len() == 256 && modulus[0] < 128)
                || exponent.is_empty()
                || exponent[0] == 0
            {
                return Err("Invalid CTAP credential public key.");
            }
            Ok(CtapCredentialPublicKey::Rsa {
                algorithm: alg as i32,
                modulus: modulus.clone(),
                exponent: exponent.clone(),
            })
        }
        _ => Err("Unsupported CTAP credential public key."),
    }
}

/// CTAP2 `authenticatorGetAssertion` (0x02) request options (`src/ctap-get-assertion-request.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CtapGetAssertionRequest {
    pub rp_id: String,
    pub client_data_hash: [u8; 32],
    pub allow_list: Vec<Vec<u8>>,
    pub user_verification: bool,
}

/// Encodes a CTAP2 `authenticatorGetAssertion` (`0x02`) request payload (`src/ctap-get-assertion-request.ts`).
pub fn encode_ctap_get_assertion_request(
    request: &CtapGetAssertionRequest,
    max_message_size: usize,
) -> Result<Vec<u8>, &'static str> {
    if request.rp_id.is_empty() || max_message_size == 0 {
        return Err("Invalid CTAP assertion request.");
    }
    if request.rp_id.len() > CTAP_CBOR_MAX_BYTES || request.allow_list.len() > 64 {
        return Err("CTAP assertion request limit exceeded.");
    }
    let mut entries = vec![
        (
            CtapCborValue::Unsigned(1),
            CtapCborValue::Text(request.rp_id.clone()),
        ),
        (
            CtapCborValue::Unsigned(2),
            CtapCborValue::Bytes(request.client_data_hash.to_vec()),
        ),
    ];
    if !request.allow_list.is_empty() {
        let mut allow_items = Vec::with_capacity(request.allow_list.len());
        for cred_id in &request.allow_list {
            if cred_id.is_empty() {
                return Err("Invalid CTAP assertion request.");
            }
            if cred_id.len() > 1023 {
                return Err("CTAP assertion request limit exceeded.");
            }
            allow_items.push(CtapCborValue::Map(vec![
                (
                    CtapCborValue::Text("id".to_owned()),
                    CtapCborValue::Bytes(cred_id.clone()),
                ),
                (
                    CtapCborValue::Text("type".to_owned()),
                    CtapCborValue::Text("public-key".to_owned()),
                ),
            ]));
        }
        entries.push((
            CtapCborValue::Unsigned(3),
            CtapCborValue::Array(allow_items),
        ));
    }
    entries.push((
        CtapCborValue::Unsigned(5),
        CtapCborValue::Map(vec![
            (
                CtapCborValue::Text("up".to_owned()),
                CtapCborValue::Simple(21),
            ),
            (
                CtapCborValue::Text("uv".to_owned()),
                CtapCborValue::Simple(if request.user_verification { 21 } else { 20 }),
            ),
        ]),
    ));
    let cbor = encode_ctap_cbor(&CtapCborValue::Map(entries))?;
    let total_len = cbor.len() + 1;
    if total_len > CTAP_CBOR_MAX_BYTES || total_len > max_message_size {
        return Err("CTAP assertion request limit exceeded.");
    }
    let mut out = Vec::with_capacity(total_len);
    out.push(0x02);
    out.extend_from_slice(&cbor);
    Ok(out)
}

/// Decoded CTAP2 `authenticatorGetAssertion` response (`src/ctap-get-assertion-response.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CtapAssertionResponse {
    pub authenticator_data: Vec<u8>,
    pub signature: Vec<u8>,
    pub credential_id: Option<Vec<u8>>,
    pub number_of_credentials: Option<u64>,
}

/// Result of decoding a CTAP2 `authenticatorGetAssertion` response (`src/ctap-get-assertion-response.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CtapGetAssertionResult {
    Assertion(CtapAssertionResponse),
    CtapError(u8),
}

/// Decodes a CTAP2 `authenticatorGetAssertion` response (`src/ctap-get-assertion-response.ts`).
pub fn decode_ctap_get_assertion_response(
    input: &[u8],
) -> Result<CtapGetAssertionResult, &'static str> {
    if input.is_empty() {
        return Err("Invalid CTAP assertion response.");
    }
    if input.len() > CTAP_CBOR_MAX_BYTES {
        return Err("CTAP assertion response limit exceeded.");
    }
    let status = input[0];
    if status != 0 && input.len() == 1 {
        return Ok(CtapGetAssertionResult::CtapError(status));
    }
    let root = decode_ctap_cbor(&input[1..])?;
    let CtapCborValue::Map(entries) = root else {
        return Err("Invalid CTAP assertion response.");
    };
    if status != 0 {
        return Ok(CtapGetAssertionResult::CtapError(status));
    }
    let mut fields = std::collections::HashMap::new();
    for (k, v) in entries {
        if let CtapCborValue::Unsigned(n @ 1..=5) = k {
            fields.insert(n, v);
        }
    }
    let Some(CtapCborValue::Bytes(auth_data)) = fields.get(&2) else {
        return Err("Invalid CTAP assertion response.");
    };
    if auth_data.len() < 37 || auth_data.len() > CTAP_CBOR_MAX_BYTES {
        return Err("Invalid CTAP assertion response.");
    }
    let flags = auth_data[32];
    if (flags & 64) != 0
        || ((flags & 128) != 0) != (auth_data.len() > 37)
        || ((flags & 16) != 0 && (flags & 8) == 0)
    {
        return Err("Invalid CTAP assertion response.");
    }
    let Some(CtapCborValue::Bytes(signature)) = fields.get(&3) else {
        return Err("Invalid CTAP assertion response.");
    };
    if signature.is_empty() || signature.len() > CTAP_CBOR_MAX_BYTES {
        return Err("Invalid CTAP assertion response.");
    }
    let credential_id = if let Some(cred) = fields.get(&1) {
        let CtapCborValue::Map(cred_entries) = cred else {
            return Err("Invalid CTAP assertion response.");
        };
        let mut cred_type_ok = false;
        let mut id_bytes = None;
        for (ck, cv) in cred_entries {
            if ck == &CtapCborValue::Text("type".to_owned())
                && cv == &CtapCborValue::Text("public-key".to_owned())
            {
                cred_type_ok = true;
            } else if ck == &CtapCborValue::Text("id".to_owned())
                && let CtapCborValue::Bytes(b) = cv
            {
                id_bytes = Some(b.clone());
            }
        }
        let Some(id_vec) = id_bytes.filter(|b| !b.is_empty() && b.len() <= 1023) else {
            return Err("Invalid CTAP assertion response.");
        };
        if !cred_type_ok {
            return Err("Invalid CTAP assertion response.");
        }
        Some(id_vec)
    } else {
        None
    };
    let number_of_credentials = if let Some(count) = fields.get(&5) {
        let CtapCborValue::Unsigned(c) = count else {
            return Err("Invalid CTAP assertion response.");
        };
        if *c == 0 {
            return Err("Invalid CTAP assertion response.");
        }
        Some(*c)
    } else {
        None
    };
    Ok(CtapGetAssertionResult::Assertion(CtapAssertionResponse {
        authenticator_data: auth_data.clone(),
        signature: signature.clone(),
        credential_id,
        number_of_credentials,
    }))
}

/// CTAP2 `authenticatorMakeCredential` (`0x01`) request options (`src/ctap-make-credential-request.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CtapMakeCredentialRequest {
    pub client_data_hash: [u8; 32],
    pub rp_id: String,
    pub rp_name: Option<String>,
    pub user_id: Vec<u8>,
    pub user_name: String,
    pub pub_key_cred_params: Vec<i64>,
    pub resident_key: bool,
    pub user_verification: bool,
}

/// Encodes a CTAP2 `authenticatorMakeCredential` (`0x01`) request (`src/ctap-make-credential-request.ts`).
pub fn encode_ctap_make_credential_request(
    request: &CtapMakeCredentialRequest,
    max_message_size: usize,
) -> Result<Vec<u8>, &'static str> {
    if request.rp_id.is_empty()
        || request.user_id.is_empty()
        || request.user_id.len() > 64
        || request.user_name.len() > 256
        || request.pub_key_cred_params.is_empty()
        || request.pub_key_cred_params.len() > 16
        || request.pub_key_cred_params.contains(&0)
        || max_message_size == 0
    {
        return Err("Invalid CTAP registration request.");
    }
    let mut rp_entries = vec![(
        CtapCborValue::Text("id".to_owned()),
        CtapCborValue::Text(request.rp_id.clone()),
    )];
    if let Some(rp_name) = &request.rp_name {
        if rp_name.len() > 256 {
            return Err("CTAP registration request limit exceeded.");
        }
        rp_entries.push((
            CtapCborValue::Text("name".to_owned()),
            CtapCborValue::Text(rp_name.clone()),
        ));
    }
    let user_entries = vec![
        (
            CtapCborValue::Text("id".to_owned()),
            CtapCborValue::Bytes(request.user_id.clone()),
        ),
        (
            CtapCborValue::Text("name".to_owned()),
            CtapCborValue::Text(request.user_name.clone()),
        ),
    ];
    let alg_items: Vec<CtapCborValue> = request
        .pub_key_cred_params
        .iter()
        .map(|&alg| {
            CtapCborValue::Map(vec![
                (
                    CtapCborValue::Text("alg".to_owned()),
                    if alg < 0 {
                        CtapCborValue::Negative(alg)
                    } else {
                        CtapCborValue::Unsigned(alg as u64)
                    },
                ),
                (
                    CtapCborValue::Text("type".to_owned()),
                    CtapCborValue::Text("public-key".to_owned()),
                ),
            ])
        })
        .collect();
    let entries = vec![
        (
            CtapCborValue::Unsigned(1),
            CtapCborValue::Bytes(request.client_data_hash.to_vec()),
        ),
        (CtapCborValue::Unsigned(2), CtapCborValue::Map(rp_entries)),
        (CtapCborValue::Unsigned(3), CtapCborValue::Map(user_entries)),
        (CtapCborValue::Unsigned(4), CtapCborValue::Array(alg_items)),
        (
            CtapCborValue::Unsigned(7),
            CtapCborValue::Map(vec![
                (
                    CtapCborValue::Text("rk".to_owned()),
                    CtapCborValue::Simple(if request.resident_key { 21 } else { 20 }),
                ),
                (
                    CtapCborValue::Text("uv".to_owned()),
                    CtapCborValue::Simple(if request.user_verification { 21 } else { 20 }),
                ),
            ]),
        ),
    ];
    let cbor = encode_ctap_cbor(&CtapCborValue::Map(entries))?;
    let total_len = cbor.len() + 1;
    if total_len > CTAP_CBOR_MAX_BYTES || total_len > max_message_size {
        return Err("CTAP registration request limit exceeded.");
    }
    let mut out = Vec::with_capacity(total_len);
    out.push(0x01);
    out.extend_from_slice(&cbor);
    Ok(out)
}

/// Decoded CTAP2 `authenticatorMakeCredential` response (`src/ctap-make-credential-response.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CtapCredentialResponse {
    pub format: String,
    pub authenticator_data: Vec<u8>,
    pub header: CtapRegistrationAuthDataHeader,
}

/// Result of decoding a CTAP2 `authenticatorMakeCredential` response (`src/ctap-make-credential-response.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CtapMakeCredentialResult {
    Credential(CtapCredentialResponse),
    CtapError(u8),
}

/// Decodes a CTAP2 `authenticatorMakeCredential` response (`src/ctap-make-credential-response.ts`).
pub fn decode_ctap_make_credential_response(
    input: &[u8],
) -> Result<CtapMakeCredentialResult, &'static str> {
    if input.is_empty() {
        return Err("Invalid CTAP MakeCredential response.");
    }
    if input.len() > CTAP_CBOR_MAX_BYTES {
        return Err("CTAP MakeCredential response limit exceeded.");
    }
    let status = input[0];
    if status != 0 && input.len() == 1 {
        return Ok(CtapMakeCredentialResult::CtapError(status));
    }
    let root = decode_ctap_cbor(&input[1..])?;
    let CtapCborValue::Map(entries) = root else {
        return Err("Invalid CTAP MakeCredential response.");
    };
    if status != 0 {
        return Ok(CtapMakeCredentialResult::CtapError(status));
    }
    let mut fields = std::collections::HashMap::new();
    for (k, v) in entries {
        if let CtapCborValue::Unsigned(n @ 1..=5) = k {
            fields.insert(n, v);
        }
    }
    let Some(CtapCborValue::Text(format)) = fields.get(&1) else {
        return Err("Invalid CTAP MakeCredential response.");
    };
    if format.is_empty() || format.len() > 64 {
        return Err("Invalid CTAP MakeCredential response.");
    }
    let Some(CtapCborValue::Bytes(auth_data)) = fields.get(&2) else {
        return Err("Invalid CTAP MakeCredential response.");
    };
    if !matches!(fields.get(&3), Some(CtapCborValue::Map(_))) {
        return Err("Invalid CTAP MakeCredential response.");
    }
    let header = decode_ctap_registration_auth_data_header(auth_data)
        .map_err(|_| "Invalid CTAP MakeCredential response.")?;
    Ok(CtapMakeCredentialResult::Credential(
        CtapCredentialResponse {
            format: format.clone(),
            authenticator_data: auth_data.clone(),
            header,
        },
    ))
}

/// Computes the default value of a `<textarea>` element by concatenating its child text nodes (`src/control-defaults.ts`).
pub fn textarea_default_value(doc: &DocumentTree, id: NodeId) -> Result<String, &'static str> {
    let Ok(node) = doc.get(id) else {
        return Err("Expected a textarea element");
    };
    if node.kind != NodeKind::Element || !node.tag_name.eq_ignore_ascii_case("textarea") {
        return Err("Expected a textarea element");
    }
    let mut out = String::new();
    for &child_id in &node.children {
        if let Ok(child) = doc.get(child_id)
            && child.kind.is_text()
        {
            out.push_str(&child.data);
        }
    }
    Ok(out)
}

/// Coalesced `<details>` toggle event notification (`src/details-toggle.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailsToggleNotification {
    pub target: NodeId,
    pub old_state: &'static str,
    pub new_state: &'static str,
}

/// Bounded queue that coalesces `<details>` `toggle` event transitions per element (`src/details-toggle.ts`).
#[derive(Debug, Default)]
pub struct DetailsToggleQueue {
    pending: Vec<DetailsToggleNotification>,
    scheduled: usize,
    coalesced: usize,
}

impl DetailsToggleQueue {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(
        &mut self,
        target: NodeId,
        previous_open: bool,
        next_open: bool,
    ) -> Result<(), &'static str> {
        if previous_open == next_open {
            return Ok(());
        }
        if self.scheduled + 1 > 4096 {
            return Err("Disclosure notification limit exceeded");
        }
        let new_state = if next_open { "open" } else { "closed" };
        if let Some(existing_idx) = self.pending.iter().position(|n| n.target == target) {
            let old_state = self.pending[existing_idx].old_state;
            self.pending.remove(existing_idx);
            self.coalesced += 1;
            self.pending.push(DetailsToggleNotification {
                target,
                old_state,
                new_state,
            });
        } else {
            if self.pending.len() >= 512 {
                return Err("Disclosure notification limit exceeded");
            }
            self.pending.push(DetailsToggleNotification {
                target,
                old_state: if previous_open { "open" } else { "closed" },
                new_state,
            });
        }
        self.scheduled += 1;
        Ok(())
    }

    pub fn take_next(&mut self) -> Option<DetailsToggleNotification> {
        if self.pending.is_empty() {
            None
        } else {
            Some(self.pending.remove(0))
        }
    }

    #[must_use]
    pub const fn metrics(&self) -> (usize, usize, usize) {
        (self.pending.len(), self.scheduled, self.coalesced)
    }
}

/// Radio button mutual-exclusion checkedness tracker (`src/document-checkedness.ts`).
#[derive(Debug, Default)]
pub struct RadioCheckednessGroup {
    members: std::collections::HashMap<NodeId, String>,
    selected: std::collections::HashMap<String, NodeId>,
    checked: std::collections::HashSet<NodeId>,
}

impl RadioCheckednessGroup {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_radio(&mut self, id: NodeId, group_key: &str, initially_checked: bool) {
        self.members.insert(id, group_key.to_owned());
        if initially_checked {
            self.select_radio(id);
        }
    }

    pub fn select_radio(&mut self, id: NodeId) {
        if let Some(group_key) = self.members.get(&id).cloned() {
            if let Some(prev) = self.selected.insert(group_key, id)
                && prev != id
            {
                self.checked.remove(&prev);
            }
        }
        self.checked.insert(id);
    }

    #[must_use]
    pub fn is_checked(&self, id: NodeId) -> bool {
        self.checked.contains(&id)
    }
}

/// Retained CSS inline style declaration entry (`src/document-inline-declarations.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineDeclarationEntry {
    pub name: String,
    pub value: String,
    pub important: bool,
    pub pending: Option<String>,
}

/// Bounded store of element inline CSS declarations (`src/document-inline-declarations.ts`).
#[derive(Debug, Default)]
pub struct DocumentInlineDeclarations {
    values: std::collections::HashMap<NodeId, (Vec<InlineDeclarationEntry>, usize)>,
    declarations: usize,
    code_units: usize,
}

impl DocumentInlineDeclarations {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn stats(&self) -> (usize, usize, usize) {
        (self.values.len(), self.declarations, self.code_units)
    }

    pub fn set(
        &mut self,
        id: NodeId,
        source: &str,
        entries: Vec<InlineDeclarationEntry>,
    ) -> Result<(), &'static str> {
        if entries.len() > 16_384 || source.len() > 2_000_000 {
            return Err("Inline declaration retention limit exceeded");
        }
        let mut units = source.len();
        let mut seen = std::collections::HashSet::new();
        for entry in &entries {
            if entry.value.len() > 65_536 {
                return Err("Inline declaration retention limit exceeded");
            }
            if !seen.insert(entry.name.as_str()) {
                return Err("Invalid inline declarations");
            }
            units += entry.name.len()
                + entry.value.len()
                + entry.pending.as_ref().map_or(0, String::len);
            if units > 2_000_000 {
                return Err("Inline declaration retention limit exceeded");
            }
        }
        let prev = self.values.get(&id);
        let next_elements = self.values.len() + usize::from(prev.is_none());
        let next_decls = self.declarations - prev.map_or(0, |(e, _)| e.len()) + entries.len();
        let next_units = self.code_units - prev.map_or(0, |(_, u)| *u) + units;
        if next_elements > 512 || next_decls > 16_384 || next_units > 2_000_000 {
            return Err("Inline declaration retention limit exceeded");
        }
        self.declarations = next_decls;
        self.code_units = next_units;
        self.values.insert(id, (entries, units));
        Ok(())
    }

    #[must_use]
    pub fn get(&self, id: NodeId) -> Option<&[InlineDeclarationEntry]> {
        self.values.get(&id).map(|(e, _)| e.as_slice())
    }
}

/// Prepared `<input>` control value and dirty-flag transition (`src/document-input-values.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputValueChange {
    pub value: Option<String>,
    pub dirty: bool,
    pub default_value: Option<String>,
}

/// Prepares an `<input>` value/dirty change when an attribute (`value`, `type`, `multiple`, `min`, `max`, `step`) changes (`src/document-input-values.ts`).
#[must_use]
pub fn prepare_input_attribute_value_change(
    current_type: &str,
    current_value: &str,
    dirty: bool,
    attribute: &str,
    next_attr_value: Option<&str>,
) -> Option<InputValueChange> {
    if !matches!(
        attribute,
        "value" | "type" | "multiple" | "min" | "max" | "step"
    ) {
        return None;
    }
    if attribute == "value" {
        return if dirty {
            None
        } else {
            Some(InputValueChange {
                value: None,
                dirty: false,
                default_value: next_attr_value.map(str::to_owned),
            })
        };
    }
    if attribute == "type" {
        let next_type = next_attr_value
            .unwrap_or("text")
            .trim()
            .to_ascii_lowercase();
        if next_type == current_type.to_ascii_lowercase() {
            return None;
        }
        let next_is_default_mode = matches!(
            next_type.as_str(),
            "checkbox" | "radio" | "submit" | "reset" | "button" | "image" | "hidden"
        );
        if next_is_default_mode {
            return Some(InputValueChange {
                value: None,
                dirty,
                default_value: if !current_value.is_empty() {
                    Some(current_value.to_owned())
                } else {
                    None
                },
            });
        }
        return Some(InputValueChange {
            value: Some(current_value.to_owned()),
            dirty,
            default_value: None,
        });
    }
    None
}

/// Summary report of script discovery and execution for a document (`src/document-script-state.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScriptLoadReport {
    pub mode: String,
    pub discovered: usize,
    pub executed: usize,
    pub skipped: usize,
    pub failed: usize,
    pub external: usize,
    pub source_bytes: usize,
    pub halted: bool,
    pub complete: bool,
}

/// Document script readiness and currentScript state (`src/document-script-state.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentScriptState {
    pub ready_state: &'static str,
    pub current_script: Option<NodeId>,
    pub report: Option<ScriptLoadReport>,
}

impl Default for DocumentScriptState {
    fn default() -> Self {
        Self {
            ready_state: "loading",
            current_script: None,
            report: None,
        }
    }
}

/// Resolves the owning `<table>` element for a `<td>` or `<th>` cell (`src/html-cell-padding.ts`).
#[must_use]
pub fn cell_padding_owner(doc: &DocumentTree, id: NodeId) -> Option<NodeId> {
    let node = doc.get(id).ok()?;
    if node.kind != NodeKind::Element
        || !matches!(node.tag_name.to_ascii_lowercase().as_str(), "td" | "th")
    {
        return None;
    }
    let row = doc.get(node.parent?).ok()?;
    if row.kind != NodeKind::Element || !row.tag_name.eq_ignore_ascii_case("tr") {
        return None;
    }
    let parent = doc.get(row.parent?).ok()?;
    if parent.kind != NodeKind::Element {
        return None;
    }
    if parent.tag_name.eq_ignore_ascii_case("table") {
        return Some(parent.id);
    }
    if matches!(
        parent.tag_name.to_ascii_lowercase().as_str(),
        "thead" | "tbody" | "tfoot"
    ) {
        let table = doc.get(parent.parent?).ok()?;
        if table.kind == NodeKind::Element && table.tag_name.eq_ignore_ascii_case("table") {
            return Some(table.id);
        }
    }
    None
}

/// Discovered FIDO2 CTAPHID report layout (`src/fido-hid-descriptor.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FidoHidReportLayout {
    pub collection_offset: usize,
    pub input_report_id: u8,
    pub input_report_bytes: usize,
    pub output_report_id: u8,
    pub output_report_bytes: usize,
}

fn hid_unsigned_data(data: &[u8]) -> Result<u32, &'static str> {
    match data.len() {
        1 => Ok(u32::from(data[0])),
        2 => Ok(u32::from(u16::from_le_bytes([data[0], data[1]]))),
        4 => Ok(u32::from_le_bytes([data[0], data[1], data[2], data[3]])),
        _ => Err("Invalid HID report descriptor."),
    }
}

/// Parses a USB HID report descriptor for FIDO2 (`0xF1D0` usage page, `0x01` usage) input/output report layouts (`src/fido-hid-descriptor.ts`).
pub fn discover_fido_hid_report_layouts(
    bytes: &[u8],
) -> Result<Vec<FidoHidReportLayout>, &'static str> {
    let items = tokenize_hid_short_items(bytes, 4096, 2048)
        .map_err(|_| "Invalid HID report descriptor.")?;
    let mut usage_page = 0u32;
    let mut report_size = 0u32;
    let mut report_count = 0u32;
    let mut report_id = 0u8;
    let mut local_usage = 0u32;
    let mut in_fido_collection = false;
    let mut collection_offset = 0usize;
    let mut input_report: Option<(u8, usize)> = None;
    let mut output_report: Option<(u8, usize)> = None;
    let mut layouts = Vec::new();

    for item in items {
        match (item.item_type, item.tag) {
            (HidShortItemType::Global, 0) => {
                usage_page = hid_unsigned_data(&item.data)?;
            }
            (HidShortItemType::Global, 7) => {
                report_size = hid_unsigned_data(&item.data)?;
            }
            (HidShortItemType::Global, 8) => {
                let id = hid_unsigned_data(&item.data)?;
                if id == 0 || id > 255 {
                    return Err("Invalid HID report descriptor.");
                }
                report_id = id as u8;
            }
            (HidShortItemType::Global, 9) => {
                report_count = hid_unsigned_data(&item.data)?;
            }
            (HidShortItemType::Local, 0) => {
                local_usage = hid_unsigned_data(&item.data)?;
            }
            (HidShortItemType::Main, 10) => {
                if usage_page == 0xF1D0 && local_usage == 0x01 {
                    in_fido_collection = true;
                    collection_offset = item.offset;
                }
                local_usage = 0;
            }
            (HidShortItemType::Main, 8) if in_fido_collection => {
                let bits = (report_size as usize).saturating_mul(report_count as usize);
                if !bits.is_multiple_of(8) || !(56..=512).contains(&bits) {
                    return Err("Unsupported FIDO HID report layout.");
                }
                input_report = Some((report_id, bits / 8));
                local_usage = 0;
            }
            (HidShortItemType::Main, 9) if in_fido_collection => {
                let bits = (report_size as usize).saturating_mul(report_count as usize);
                if !bits.is_multiple_of(8) || !(56..=512).contains(&bits) {
                    return Err("Unsupported FIDO HID report layout.");
                }
                output_report = Some((report_id, bits / 8));
                local_usage = 0;
            }
            (HidShortItemType::Main, 12) if in_fido_collection => {
                if let (Some((in_id, in_bytes)), Some((out_id, out_bytes))) =
                    (input_report.take(), output_report.take())
                {
                    layouts.push(FidoHidReportLayout {
                        collection_offset,
                        input_report_id: in_id,
                        input_report_bytes: in_bytes,
                        output_report_id: out_id,
                        output_report_bytes: out_bytes,
                    });
                }
                in_fido_collection = false;
            }
            _ => {}
        }
    }
    if layouts.is_empty() {
        return Err("Unsupported FIDO HID report layout.");
    }
    Ok(layouts)
}

/// Metadata describing how an HTML document was parsed (`src/html-info.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlParseInfo {
    pub parser: &'static str,
    pub partial: bool,
    pub scripting: bool,
    pub encoding: Option<String>,
    pub mode: DocumentMode,
}

impl HtmlParseInfo {
    #[must_use]
    pub const fn new(scripting: bool, encoding: Option<String>, mode: DocumentMode) -> Self {
        Self {
            parser: "independent-html-subset",
            partial: true,
            scripting,
            encoding,
            mode,
        }
    }
}

/// Generated Playwright-compatible locator descriptor (`src/locator-generation.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedLocator {
    pub reference: String,
    pub locator: String,
    pub strategy: &'static str,
    pub structural: bool,
}

/// Generates a canonical locator string (`getByTestId`, `locator([id=...])`, `getByPlaceholder`, `getByAltText`, `getByTitle`, or `:nth-child(...)` path) for an element (`src/locator-generation.ts`).
pub fn generate_element_locator(
    doc: &DocumentTree,
    id: NodeId,
    reference: &str,
) -> Result<GeneratedLocator, &'static str> {
    let Ok(node) = doc.get(id) else {
        return Err("Locator generation requires an element");
    };
    if node.kind != NodeKind::Element {
        return Err("Locator generation requires an element");
    }
    if let Some(test_id) = node.get_attribute("data-testid") {
        return Ok(GeneratedLocator {
            reference: reference.to_owned(),
            locator: format!("getByTestId({test_id:?})"),
            strategy: "test-id",
            structural: false,
        });
    }
    if let Some(elem_id) = node.get_attribute("id")
        && !elem_id.contains('\0')
    {
        let selector = format!("[id={elem_id:?}]");
        return Ok(GeneratedLocator {
            reference: reference.to_owned(),
            locator: format!("locator({selector:?})"),
            strategy: "id",
            structural: false,
        });
    }
    for (attr, method, strategy) in [
        ("placeholder", "getByPlaceholder", "placeholder"),
        ("alt", "getByAltText", "alt-text"),
        ("title", "getByTitle", "title"),
    ] {
        if let Some(val) = node.get_attribute(attr) {
            return Ok(GeneratedLocator {
                reference: reference.to_owned(),
                locator: format!("{method}({val:?}, {{exact: true}})"),
                strategy,
                structural: false,
            });
        }
    }
    let mut path = Vec::new();
    let mut curr = node;
    while let Some(parent_id) = curr.parent {
        if path.len() >= 64 {
            return Err("Locator generation path depth exceeded");
        }
        let Ok(parent) = doc.get(parent_id) else {
            break;
        };
        let mut pos = 0usize;
        for &child_id in &parent.children {
            if let Ok(c) = doc.get(child_id)
                && c.kind == NodeKind::Element
            {
                pos += 1;
            }
            if child_id == curr.id {
                break;
            }
        }
        let root_suffix = if parent.id == doc.root() {
            ":not(* *)"
        } else {
            ""
        };
        path.insert(0, format!(":nth-child({pos}){root_suffix}"));
        if parent.id == doc.root() {
            break;
        }
        curr = parent;
    }
    let joined = path.join(" > ");
    Ok(GeneratedLocator {
        reference: reference.to_owned(),
        locator: format!("locator({joined:?})"),
        strategy: "path",
        structural: true,
    })
}

/// Returns whether `node` is a directly fillable form control (`text`, `number`, `calendar`, or `range`),
/// mirroring `src/control-fill.ts` (`isFillableControl`).
pub fn is_fillable_control(node: &DocumentNode) -> bool {
    if node.kind != NodeKind::Element {
        return false;
    }
    let tag = node.tag_name.to_ascii_lowercase();
    if tag == "textarea" {
        return true;
    }
    if tag != "input" {
        return false;
    }
    let itype = node
        .get_attribute("type")
        .unwrap_or("text")
        .trim()
        .to_ascii_lowercase();
    matches!(
        itype.as_str(),
        "text"
            | "search"
            | "url"
            | "tel"
            | "email"
            | "password"
            | "number"
            | "date"
            | "month"
            | "week"
            | "time"
            | "datetime-local"
            | "range"
    )
}

/// Returns whether `node` is a text or calendar control marked `readonly`,
/// mirroring `src/control-fill.ts` (`isFillReadOnly`).
pub fn is_fill_read_only(node: &DocumentNode) -> bool {
    if !is_fillable_control(node) {
        return false;
    }
    let itype = node
        .get_attribute("type")
        .unwrap_or("text")
        .trim()
        .to_ascii_lowercase();
    itype != "range" && node.get_attribute("readonly").is_some()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlFillPreparation {
    pub control_type: String,
    pub value: String,
    pub direct: bool,
    pub editable_host: Option<NodeId>,
}

/// Validates and prepares a `fill` operation on a form control or `contenteditable` host,
/// mirroring `src/control-fill.ts` (`prepareControlFill`).
pub fn prepare_control_fill(
    tree: &DocumentTree,
    node_id: NodeId,
    value: &str,
) -> Result<ControlFillPreparation, DomError> {
    let node = tree.get(node_id)?;
    if !is_fillable_control(node) {
        if is_content_editable(tree, node_id) {
            let mut host = Some(node_id);
            while let Some(curr) = host {
                if is_root_editable_element(tree, curr) {
                    break;
                }
                host = tree.get(curr).ok().and_then(|n| n.parent);
            }
            return Ok(ControlFillPreparation {
                control_type: "contenteditable".to_owned(),
                value: value.to_owned(),
                direct: false,
                editable_host: host.or(Some(node_id)),
            });
        }
        return Err(DomError::InvalidInput(
            "Expected a text, number, calendar or range control, or a contenteditable element"
                .to_owned(),
        ));
    }
    if tree.is_disabled(node_id) {
        return Err(DomError::InvalidInput("Control is disabled".to_owned()));
    }
    if is_fill_read_only(node) {
        return Err(DomError::InvalidInput("Control is readonly".to_owned()));
    }
    let tag = node.tag_name.to_ascii_lowercase();
    let itype = if tag == "textarea" {
        "textarea".to_owned()
    } else {
        node.get_attribute("type")
            .unwrap_or("text")
            .trim()
            .to_ascii_lowercase()
    };
    let trimmed = value.trim();
    if itype == "range" {
        let num = trimmed.parse::<f64>().map_err(|_| {
            DomError::InvalidInput("Range fill requires a finite numeric value".to_owned())
        })?;
        if !num.is_finite() {
            return Err(DomError::InvalidInput(
                "Range fill requires a finite numeric value".to_owned(),
            ));
        }
        let min_v = node
            .get_attribute("min")
            .and_then(|s| s.trim().parse::<f64>().ok())
            .unwrap_or(0.0);
        let max_v = node
            .get_attribute("max")
            .and_then(|s| s.trim().parse::<f64>().ok())
            .unwrap_or(100.0);
        if num < min_v || num > max_v {
            return Err(DomError::InvalidInput(
                "Range fill would clamp or round the requested value".to_owned(),
            ));
        }
        return Ok(ControlFillPreparation {
            control_type: itype,
            value: trimmed.to_owned(),
            direct: true,
            editable_host: None,
        });
    }
    if matches!(
        itype.as_str(),
        "date" | "month" | "week" | "time" | "datetime-local"
    ) {
        if !trimmed.is_empty() && parse_calendar_units(&itype, trimmed).is_none() {
            return Err(DomError::InvalidInput(format!(
                "Invalid {itype} control value"
            )));
        }
        return Ok(ControlFillPreparation {
            control_type: itype,
            value: trimmed.to_owned(),
            direct: true,
            editable_host: None,
        });
    }
    Ok(ControlFillPreparation {
        control_type: itype,
        value: value.to_owned(),
        direct: false,
        editable_host: None,
    })
}

/// Complete 11-flag HTML5 `ValidityState` record (`src/control-validity.ts`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ControlValidityFlags {
    pub value_missing: bool,
    pub type_mismatch: bool,
    pub pattern_mismatch: bool,
    pub too_long: bool,
    pub too_short: bool,
    pub range_underflow: bool,
    pub range_overflow: bool,
    pub step_mismatch: bool,
    pub bad_input: bool,
    pub custom_error: bool,
    pub valid: bool,
}

/// Evaluates the complete 11-property HTML5 `ValidityState` for a form control (`input`, `textarea`, `select`, `button`),
/// mirroring `src/control-validity.ts` (`controlValidity`).
pub fn evaluate_full_control_validity(
    tree: &DocumentTree,
    node_id: NodeId,
    user_edited: bool,
) -> Result<ControlValidityFlags, DomError> {
    let node = tree.get(node_id)?;
    if node.kind != NodeKind::Element {
        return Err(DomError::InvalidInput(
            "Expected an HTML validation control".to_owned(),
        ));
    }
    let tag = node.tag_name.to_ascii_lowercase();
    let itype = node
        .input_attribute("type")
        .unwrap_or("text")
        .to_ascii_lowercase();
    let custom_error = !node
        .control
        .custom_validity
        .as_deref()
        .unwrap_or("")
        .is_empty();
    if matches!(tag.as_str(), "button" | "fieldset" | "object" | "output")
        || (tag == "input"
            && matches!(
                itype.as_str(),
                "hidden" | "button" | "reset" | "submit" | "image"
            ))
    {
        return Ok(ControlValidityFlags {
            custom_error,
            valid: !custom_error,
            ..ControlValidityFlags::default()
        });
    }
    if !matches!(tag.as_str(), "input" | "textarea" | "select") {
        return Err(DomError::InvalidInput(
            "Expected a validation control".to_owned(),
        ));
    }
    let value = tree.control_value(node_id).unwrap_or_default();
    let len_flags = evaluate_control_length_validity(tree, node_id, &value, user_edited);
    let mutable = !tree.is_disabled(node_id) && node.get_attribute("readonly").is_none();
    let required = node.get_attribute("required").is_some();
    let value_missing = if tag == "input" && itype == "radio" {
        tree.radio_value_missing(node_id)?
    } else if required
        && (mutable || matches!(itype.as_str(), "checkbox" | "file") || tag == "select")
    {
        if tag == "input" && itype == "checkbox" {
            !node
                .control
                .checked
                .unwrap_or_else(|| node.get_attribute("checked").is_some())
        } else {
            value.is_empty()
        }
    } else {
        false
    };
    let mut type_mismatch = false;
    let numeric = if tag == "input" {
        input_numeric_validity(
            &itype,
            &value,
            node.input_attribute("min"),
            node.input_attribute("max"),
            node.input_attribute("step"),
            node.input_attribute("value"),
        )
    } else {
        NumberValidity::default()
    };
    let NumberValidity {
        range_underflow,
        range_overflow,
        step_mismatch,
    } = numeric;
    let bad_input = false;
    if !value.is_empty() && tag == "input" {
        if itype == "email" {
            type_mismatch = !valid_email_value(&value, node.has_attribute("multiple"));
        } else if itype == "url" {
            type_mismatch = !(value.starts_with("https://") || value.starts_with("http://"));
        }
    }

    let any_invalid = value_missing
        || type_mismatch
        || len_flags.too_long
        || len_flags.too_short
        || range_underflow
        || range_overflow
        || step_mismatch
        || bad_input
        || custom_error;
    Ok(ControlValidityFlags {
        value_missing,
        type_mismatch,
        pattern_mismatch: false,
        too_long: len_flags.too_long,
        too_short: len_flags.too_short,
        range_underflow,
        range_overflow,
        step_mismatch,
        bad_input,
        custom_error,
        valid: !any_invalid,
    })
}

pub const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";
pub const XMLNS_NAMESPACE: &str = "http://www.w3.org/2000/xmlns/";
pub const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";

/// Resolved XML/XLink/XMLNS attribute namespace metadata (`src/dom-namespaces.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeNamespace {
    pub namespace_uri: &'static str,
    pub prefix: Option<String>,
    pub local_name: String,
}

/// Resolves foreign XML/XLink/XMLNS attribute namespaces (`src/dom-namespaces.ts` `foreignAttributeNamespace`).
pub fn foreign_attribute_namespace(name: &str) -> Option<AttributeNamespace> {
    if name == "xmlns" {
        return Some(AttributeNamespace {
            namespace_uri: XMLNS_NAMESPACE,
            prefix: None,
            local_name: "xmlns".to_owned(),
        });
    }
    let (prefix, local) = name.split_once(':')?;
    if prefix == "xml" && matches!(local, "base" | "lang" | "space") {
        return Some(AttributeNamespace {
            namespace_uri: XML_NAMESPACE,
            prefix: Some(prefix.to_owned()),
            local_name: local.to_owned(),
        });
    }
    if prefix == "xmlns" && local == "xlink" {
        return Some(AttributeNamespace {
            namespace_uri: XMLNS_NAMESPACE,
            prefix: Some(prefix.to_owned()),
            local_name: local.to_owned(),
        });
    }
    if prefix == "xlink"
        && matches!(
            local,
            "actuate" | "arcrole" | "href" | "role" | "show" | "title" | "type"
        )
    {
        return Some(AttributeNamespace {
            namespace_uri: XLINK_NAMESPACE,
            prefix: Some(prefix.to_owned()),
            local_name: local.to_owned(),
        });
    }
    None
}

/// Resolves `DocumentMode` from a parsed HTML `<!DOCTYPE ...>` token (`src/document-mode.ts` `doctypeMode`).
pub fn resolve_doctype_mode(
    name: &str,
    public_id: Option<&str>,
    system_id: Option<&str>,
    force_quirks: bool,
) -> DocumentMode {
    let pub_low = public_id.unwrap_or("").to_ascii_lowercase();
    let sys_low = system_id.unwrap_or("").to_ascii_lowercase();
    let is_html4 = pub_low.starts_with("-//w3c//dtd html 4.01 frameset//")
        || pub_low.starts_with("-//w3c//dtd html 4.01 transitional//");
    if force_quirks
        || !name.eq_ignore_ascii_case("html")
        || matches!(
            pub_low.as_str(),
            "-//w3o//dtd w3 html strict 3.0//en//" | "-/w3c/dtd html 4.0 transitional/en" | "html"
        )
        || sys_low == "http://www.ibm.com/data/dtd/v11/ibmxhtml1-transitional.dtd"
        || pub_low.starts_with("-//w3c//dtd html 3.2")
        || pub_low.starts_with("-//w3c//dtd html 4.0 ")
        || pub_low.starts_with("-//ietf//dtd html")
        || (is_html4 && sys_low.is_empty())
    {
        return DocumentMode::Quirks;
    }
    if is_html4
        || pub_low.starts_with("-//w3c//dtd xhtml 1.0 frameset//")
        || pub_low.starts_with("-//w3c//dtd xhtml 1.0 transitional//")
    {
        return DocumentMode::LimitedQuirks;
    }
    DocumentMode::NoQuirks
}

/// Enforces HTML `<details name="...">` exclusive accordion groups when `opened_details_id` is open,
/// removing `open` from other `<details>` elements sharing the same non-empty `name` (`src/details-groups.ts`).
pub fn sync_exclusive_details_group(
    tree: &mut DocumentTree,
    opened_details_id: NodeId,
) -> Vec<NodeId> {
    let Ok(opened_node) = tree.get(opened_details_id) else {
        return Vec::new();
    };
    if opened_node.kind != NodeKind::Element
        || !opened_node.tag_name.eq_ignore_ascii_case("details")
        || !opened_node
            .attributes
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("open"))
    {
        return Vec::new();
    }
    let Some(group_name) = opened_node
        .attributes
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("name"))
        .map(|(_, s)| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    else {
        return Vec::new();
    };
    let mut to_close = Vec::new();
    let mut stack = vec![tree.root()];
    while let Some(curr) = stack.pop() {
        let Ok(node) = tree.get(curr) else {
            continue;
        };
        if curr != opened_details_id
            && node.kind == NodeKind::Element
            && node.tag_name.eq_ignore_ascii_case("details")
            && node
                .attributes
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("open"))
            && node
                .attributes
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("name"))
                .is_some_and(|(_, n)| n.trim() == group_name)
        {
            to_close.push(curr);
        }
        for &child in node.children.iter().rev() {
            stack.push(child);
        }
    }
    for &id in &to_close {
        let _ = tree.remove_attribute(id, "open");
    }
    to_close
}

/// Returns whether `id` accepts keyboard text input when focused (`src/focus-indication.ts` `supportsFocusKeyboardInput`).
pub fn supports_focus_keyboard_input(tree: &DocumentTree, id: NodeId) -> bool {
    let Ok(node) = tree.get(id) else {
        return false;
    };
    if node.kind != NodeKind::Element {
        return false;
    }
    let has_readonly = node
        .attributes
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("readonly"));
    if node.tag_name.eq_ignore_ascii_case("textarea") {
        return !has_readonly;
    }
    if node.tag_name.eq_ignore_ascii_case("input") {
        let input_type = node
            .attributes
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("type"))
            .map(|(_, v)| v.trim().to_ascii_lowercase())
            .unwrap_or_else(|| "text".to_owned());
        if matches!(
            input_type.as_str(),
            "text"
                | "search"
                | "url"
                | "tel"
                | "email"
                | "password"
                | "number"
                | "date"
                | "month"
                | "week"
                | "time"
                | "datetime-local"
        ) {
            return !has_readonly;
        }
    }
    is_content_editable(tree, id)
}

/// Parses a WHATWG HTML non-negative integer pixel length attribute (`src/html-pixel-length.ts`).
pub fn parse_html_pixel_length(value: &str) -> Option<String> {
    let s = value.trim_ascii_start();
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let n: u64 = digits.parse().ok()?;
    if neg && n != 0 {
        return None;
    }
    Some(format!("{n}px"))
}

/// Finds the owning `<table>` element for a `<td>` or `<th>` cell (`src/html-cell-padding.ts` `cellPaddingOwner`).
pub fn find_table_cell_padding_owner(tree: &DocumentTree, cell_id: NodeId) -> Option<NodeId> {
    let cell = tree.get(cell_id).ok()?;
    if cell.kind != NodeKind::Element
        || !matches!(cell.tag_name.to_ascii_lowercase().as_str(), "td" | "th")
    {
        return None;
    }
    let row_id = cell.parent?;
    let row = tree.get(row_id).ok()?;
    if row.kind != NodeKind::Element || !row.tag_name.eq_ignore_ascii_case("tr") {
        return None;
    }
    let parent_id = row.parent?;
    let parent = tree.get(parent_id).ok()?;
    if parent.kind == NodeKind::Element && parent.tag_name.eq_ignore_ascii_case("table") {
        return Some(parent_id);
    }
    if parent.kind == NodeKind::Element
        && matches!(
            parent.tag_name.to_ascii_lowercase().as_str(),
            "thead" | "tbody" | "tfoot"
        )
    {
        let table_id = parent.parent?;
        let table = tree.get(table_id).ok()?;
        if table.kind == NodeKind::Element && table.tag_name.eq_ignore_ascii_case("table") {
            return Some(table_id);
        }
    }
    None
}

/// Implements the WHATWG HTML §2.3.6 "rules for parsing a legacy color value" (`bgcolor`, etc.) (`src/html-background-color.ts`).
pub fn parse_legacy_html_color(value: &str) -> Option<String> {
    let trimmed = value.trim_ascii();
    if trimmed.is_empty() {
        return None;
    }
    let low = trimmed.to_ascii_lowercase();
    if low == "transparent" {
        return None;
    }
    match low.as_str() {
        "black" => return Some("#000000".to_owned()),
        "white" => return Some("#ffffff".to_owned()),
        "red" => return Some("#ff0000".to_owned()),
        "green" => return Some("#008000".to_owned()),
        "blue" => return Some("#0000ff".to_owned()),
        _ => {}
    }
    if let Some(hex3) = low.strip_prefix('#')
        && hex3.len() == 3
        && hex3.chars().all(|c| c.is_ascii_hexdigit())
    {
        let mut expanded = String::with_capacity(7);
        expanded.push('#');
        for c in hex3.chars() {
            expanded.push(c);
            expanded.push(c);
        }
        return Some(expanded);
    }
    let stripped = low.strip_prefix('#').unwrap_or(&low);
    let mut clean: String = stripped
        .chars()
        .take(128)
        .map(|c| if c.is_ascii_hexdigit() { c } else { '0' })
        .collect();
    while clean.is_empty() || !clean.len().is_multiple_of(3) {
        clean.push('0');
    }
    let len = clean.len() / 3;
    let mut comps = [
        clean[0..len].to_owned(),
        clean[len..len * 2].to_owned(),
        clean[len * 2..].to_owned(),
    ];
    for c in &mut comps {
        if c.len() > 8 {
            *c = c[c.len() - 8..].to_owned();
        }
    }
    while comps[0].len() > 2 && comps.iter().all(|c| c.starts_with('0')) {
        for c in &mut comps {
            c.remove(0);
        }
    }
    let mut out = String::from("#");
    for c in &comps {
        if c.len() == 1 {
            out.push('0');
            out.push_str(c);
        } else {
            out.push_str(&c[..2]);
        }
    }
    Some(out)
}

/// Parses an HTML `border` attribute on `<img>`, `<object>`, or `<input type="image">` (`src/html-image-border.ts`).
pub fn parse_html_image_border_width(value: &str) -> Option<String> {
    if value.len() > 4096 {
        return None;
    }
    let s = value.trim_ascii_start();
    let (sign, rest) = if let Some(r) = s.strip_prefix('-') {
        (-1i64, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (1i64, r)
    } else {
        (1i64, s)
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let n: i64 = digits.parse().ok()?;
    let signed = n.checked_mul(sign)?;
    (signed > 0).then(|| format!("{signed}px"))
}

use std::collections::BTreeMap;

/// Image source metadata for `role="img"` elements (`src/image-source.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageSourceMetadata {
    pub aria_label: Option<String>,
    pub title: Option<String>,
}

/// Checks whether an element's attributes specify `role="img"` (`src/image-source.ts`).
pub fn image_source_role(attributes: &BTreeMap<String, String>) -> bool {
    attributes
        .get("role")
        .is_some_and(|role| role.trim_matches(['\t', '\n', '\x0C', '\r', ' ']) == "img")
}

/// Extracts `ImageSourceMetadata` when `role="img"` has a non-blank `aria-label` or `title` (`src/image-source.ts`).
pub fn extract_image_source(
    attributes: &BTreeMap<String, String>,
) -> Result<Option<ImageSourceMetadata>, String> {
    if !image_source_role(attributes) {
        return Ok(None);
    }
    let mut aria_label = None;
    let mut title = None;
    let mut nonblank = false;
    for (name, slot) in [("aria-label", &mut aria_label), ("title", &mut title)] {
        if let Some(val) = attributes.get(name) {
            if val.encode_utf16().count() > 8192 {
                return Err(format!(
                    "Image source {name} exceeds 8192 UTF-16 code units"
                ));
            }
            if !val.trim().is_empty() {
                nonblank = true;
            }
            *slot = Some(val.clone());
        }
    }
    if !nonblank {
        return Ok(None);
    }
    Ok(Some(ImageSourceMetadata { aria_label, title }))
}

/// Formats `ImageSourceMetadata` as `[Image source: ...]` (`src/image-source.ts`).
pub fn image_source_text(metadata: &ImageSourceMetadata) -> String {
    let mut fields = Vec::new();
    for (name, opt) in [
        ("aria-label", &metadata.aria_label),
        ("title", &metadata.title),
    ] {
        if let Some(val) = opt {
            let normalized = val.replace("\r\n", "\n").replace('\r', "\n");
            let mut cleaned = String::new();
            for ch in normalized.chars() {
                if ch.is_control() && ch != '\n' && ch != '\t' {
                    cleaned.push_str(&format!("\\u{{{:x}}}", ch as u32));
                } else {
                    cleaned.push(ch);
                }
            }
            let mut escaped = String::from("\"");
            for ch in cleaned.chars() {
                match ch {
                    '"' => escaped.push_str("\\\""),
                    '\\' => escaped.push_str("\\\\"),
                    '\n' => escaped.push_str("\\n"),
                    '\t' => escaped.push_str("\\t"),
                    c => escaped.push(c),
                }
            }
            escaped.push('"');
            fields.push(format!("{name}={escaped}"));
        }
    }
    format!("[Image source: {}]", fields.join("; "))
}

/// Checks whether a node is an inert root (`inert` attribute or first child `<button>` of `<select>`) (`src/inertness.ts`).
pub fn is_inert_root(doc: &DocumentTree, node_id: NodeId) -> bool {
    let Ok(node) = doc.get(node_id) else {
        return false;
    };
    if node.get_attribute("inert").is_some() {
        return true;
    }
    if !node.tag_name.eq_ignore_ascii_case("button") {
        return false;
    }
    let Some(parent_id) = node.parent else {
        return false;
    };
    let Ok(parent) = doc.get(parent_id) else {
        return false;
    };
    if !parent.tag_name.eq_ignore_ascii_case("select") {
        return false;
    }
    let first_element = parent
        .children
        .iter()
        .copied()
        .find(|&cid| doc.get(cid).is_ok_and(|c| c.kind == NodeKind::Element));
    first_element == Some(node_id)
}

/// Checks whether a node or any of its ancestors is an inert root (`src/inertness.ts`).
pub fn is_inert_subtree(doc: &DocumentTree, node_id: NodeId) -> bool {
    let mut current = Some(node_id);
    while let Some(id) = current {
        if is_inert_root(doc, id) {
            return true;
        }
        current = doc.get(id).ok().and_then(|n| n.parent);
    }
    false
}

/// Sanitizes an `<input type="email">` value (`src/input-email.ts`).
pub fn sanitize_email_value(value: &str, multiple: bool) -> String {
    if multiple {
        value
            .split(',')
            .map(|part| part.trim_matches(['\t', '\n', '\x0C', '\r', ' ']))
            .collect::<Vec<_>>()
            .join(",")
    } else {
        let stripped: String = value.chars().filter(|&c| c != '\r' && c != '\n').collect();
        stripped
            .trim_matches(['\t', '\n', '\x0C', '\r', ' '])
            .to_owned()
    }
}

fn valid_single_email_address(value: &str) -> bool {
    let Some(at) = value.find('@') else {
        return false;
    };
    if at < 1 {
        return false;
    }
    let local = &value[..at];
    let is_atext = |b: u8| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'.' | b'!'
                    | b'#'
                    | b'$'
                    | b'%'
                    | b'&'
                    | b'\''
                    | b'*'
                    | b'+'
                    | b'/'
                    | b'='
                    | b'?'
                    | b'^'
                    | b'_'
                    | b'`'
                    | b'{'
                    | b'|'
                    | b'}'
                    | b'~'
                    | b'-'
            )
    };
    if !local.bytes().all(is_atext) {
        return false;
    }
    let domain = &value[at + 1..];
    if domain.is_empty()
        || !domain
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return false;
    }
    for label in domain.split('.') {
        if label.is_empty() || label.len() > 63 || label.starts_with('-') || label.ends_with('-') {
            return false;
        }
    }
    true
}

/// Validates an `<input type="email">` value (`src/input-email.ts`).
pub fn valid_email_value(value: &str, multiple: bool) -> bool {
    if value.is_empty() {
        return true;
    }
    if !multiple {
        return valid_single_email_address(value);
    }
    value.split(',').all(valid_single_email_address)
}

/// Constraint failure category for `<input type="number">` (`src/input-number.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumberConstraintFailure {
    RangeUnderflow,
    RangeOverflow,
    StepMismatch,
}

/// Validity flags for `<input type="number">` and `<input type="range">` (`src/input-number.ts`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct NumberValidity {
    pub range_underflow: bool,
    pub range_overflow: bool,
    pub step_mismatch: bool,
}

/// Checks whether a string is a valid HTML floating-point number (`src/input-number.ts`).
pub fn valid_number_value(value: &str) -> bool {
    let s = value.strip_prefix('-').unwrap_or(value);
    if s.is_empty() {
        return false;
    }
    let (mantissa, exp_part) = if let Some((m, e)) = s.split_once(['e', 'E']) {
        (m, Some(e))
    } else {
        (s, None)
    };
    let valid_mantissa = if let Some((int_part, frac_part)) = mantissa.split_once('.') {
        if int_part.is_empty() {
            !frac_part.is_empty() && frac_part.bytes().all(|b| b.is_ascii_digit())
        } else {
            int_part.bytes().all(|b| b.is_ascii_digit())
                && !frac_part.is_empty()
                && frac_part.bytes().all(|b| b.is_ascii_digit())
        }
    } else {
        !mantissa.is_empty() && mantissa.bytes().all(|b| b.is_ascii_digit())
    };
    if !valid_mantissa {
        return false;
    }
    if let Some(exp) = exp_part {
        let exp_digits = exp.strip_prefix(['+', '-']).unwrap_or(exp);
        if exp_digits.is_empty() || !exp_digits.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    value.parse::<f64>().is_ok_and(f64::is_finite)
}

/// Parses a leading floating-point number from an attribute (`min`, `max`, `step`, `value`) (`src/input-number.ts`).
pub fn parse_number_attribute(value: Option<&str>) -> Option<f64> {
    let s = value?.trim_start_matches(['\t', '\n', '\x0C', '\r', ' ']);
    if s.is_empty() {
        return None;
    }
    let mut len = 0usize;
    let bytes = s.as_bytes();
    if matches!(bytes.first(), Some(b'+' | b'-')) {
        len += 1;
    }
    let mut has_digits = false;
    while len < bytes.len() && bytes[len].is_ascii_digit() {
        has_digits = true;
        len += 1;
    }
    if len < bytes.len() && bytes[len] == b'.' {
        len += 1;
        while len < bytes.len() && bytes[len].is_ascii_digit() {
            has_digits = true;
            len += 1;
        }
    }
    if !has_digits {
        return None;
    }
    if len < bytes.len() && matches!(bytes[len], b'e' | b'E') {
        let mut exp_len = len + 1;
        if exp_len < bytes.len() && matches!(bytes[exp_len], b'+' | b'-') {
            exp_len += 1;
        }
        let exp_start = exp_len;
        while exp_len < bytes.len() && bytes[exp_len].is_ascii_digit() {
            exp_len += 1;
        }
        if exp_len > exp_start {
            len = exp_len;
        }
    }
    let num: f64 = s[..len].parse().ok()?;
    if !num.is_finite() {
        return None;
    }
    Some(if num == 0.0 { 0.0 } else { num })
}

struct InputLimits {
    minimum: Option<f64>,
    maximum: Option<f64>,
    base: f64,
    interval: Option<f64>,
}

fn input_limits(
    input_type: &str,
    min_attr: Option<&str>,
    max_attr: Option<&str>,
    step_attr: Option<&str>,
    default_value_attr: Option<&str>,
) -> Option<InputLimits> {
    let step_scale: f64 = match input_type {
        "number" | "range" | "month" => 1.0,
        "date" => 86_400_000.0,
        "week" => 604_800_000.0,
        "time" | "datetime-local" => 1000.0,
        _ => return None,
    };
    let parse_attr = |val: Option<&str>| -> Option<f64> {
        let s = val?;
        if input_type == "number" || input_type == "range" {
            parse_number_attribute(Some(s))
        } else {
            let n = input_value_as_number(input_type, s);
            if n.is_nan() { None } else { Some(n) }
        }
    };
    let min = parse_attr(min_attr);
    let minimum = min.or((input_type == "range").then_some(0.0));
    let maximum = parse_attr(max_attr).or((input_type == "range").then_some(100.0));
    let base = min
        .or_else(|| parse_attr(default_value_attr))
        .unwrap_or(if input_type == "week" {
            -259_200_000.0
        } else {
            0.0
        });
    let parsed_step = parse_number_attribute(step_attr)
        .filter(|n| *n > 0.0 && n.is_finite())
        .unwrap_or(if matches!(input_type, "time" | "datetime-local") {
            60.0
        } else {
            1.0
        });
    let interval = parsed_step * step_scale;
    Some(InputLimits {
        minimum,
        maximum,
        base,
        interval: (!step_attr.is_some_and(|s| s.eq_ignore_ascii_case("any"))).then_some(interval),
    })
}

// Compare decimal residues, not a binary quotient rounded to an integer. For
// example, 17 / 3e-15 loses its fractional part at binary64 precision.
fn step_mismatch_f64(value: f64, base: f64, step: f64) -> bool {
    if value == base {
        return false;
    }
    if !step.is_finite() {
        return true;
    }
    if [value, base, step]
        .iter()
        .all(|v| v.fract() == 0.0 && v.abs() < (1_u64 << 53) as f64)
    {
        return (value as i64 - base as i64) % step as i64 != 0;
    }
    fn decimal(n: f64) -> (i128, i32) {
        let s = format!("{n:e}");
        let (mantissa, exponent) = s.split_once('e').unwrap();
        let fraction = mantissa.split_once('.').map_or(0, |(_, f)| f.len() as i32);
        (
            mantissa.replace('.', "").parse().unwrap(),
            exponent.parse::<i32>().unwrap() - fraction,
        )
    }
    let (step, e) = decimal(step);
    let (v, ev) = decimal(value);
    let (b, eb) = decimal(base);
    let ev = if v == 0 { e } else { ev };
    let eb = if b == 0 { e } else { eb };
    if ev.min(eb) < e {
        if ev != eb {
            return true;
        }
        let Some(scale) = 10_i128.checked_pow((e - ev) as u32) else {
            return true;
        };
        let delta = v - b;
        return delta % scale != 0 || (delta / scale) % step != 0;
    }
    let residue = |n: i128, exp: i32| {
        let mut rem = n.rem_euclid(step);
        for _ in e..exp {
            rem = (rem * 10) % step;
        }
        rem
    };
    residue(v, ev) != residue(b, eb)
}

impl InputLimits {
    fn validity(&self, ty: &str, raw: &str) -> NumberValidity {
        let value = input_value_as_number(ty, raw);
        let mut under = self.minimum.is_some_and(|min| value < min);
        let mut over = self.maximum.is_some_and(|max| value > max);
        if ty == "time"
            && self
                .minimum
                .zip(self.maximum)
                .is_some_and(|(min, max)| min > max)
        {
            under = under && over;
            over = under;
        }
        NumberValidity {
            range_underflow: under,
            range_overflow: over,
            step_mismatch: value.is_finite()
                && self
                    .interval
                    .is_some_and(|s| step_mismatch_f64(value, self.base, s)),
        }
    }
}

pub fn input_numeric_validity(
    ty: &str,
    raw: &str,
    min: Option<&str>,
    max: Option<&str>,
    step: Option<&str>,
    default_value: Option<&str>,
) -> NumberValidity {
    input_limits(ty, min, max, step, default_value)
        .map_or_else(NumberValidity::default, |limits| limits.validity(ty, raw))
}

pub fn number_validity(value: &str, attributes: &BTreeMap<String, String>) -> NumberValidity {
    let attr = |name: &str| attributes.get(name).map(String::as_str);
    input_numeric_validity(
        "number",
        value,
        attr("min"),
        attr("max"),
        attr("step"),
        attr("value"),
    )
}

/// Returns the primary `NumberConstraintFailure`, if any (`src/input-number.ts`).
pub fn number_constraint_failure(
    value: &str,
    attributes: &BTreeMap<String, String>,
) -> Option<NumberConstraintFailure> {
    let flags = number_validity(value, attributes);
    if flags.range_underflow {
        Some(NumberConstraintFailure::RangeUnderflow)
    } else if flags.range_overflow {
        Some(NumberConstraintFailure::RangeOverflow)
    } else if flags.step_mismatch {
        Some(NumberConstraintFailure::StepMismatch)
    } else {
        None
    }
}

/// Resolved settings for `<input type="range">` (`src/input-range.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RangeSettings {
    pub minimum: f64,
    pub maximum: f64,
    pub base: f64,
    pub step: Option<f64>,
}

/// Resolves `<input type="range">` settings from attributes (`src/input-range.ts`).
pub fn range_settings(attributes: &BTreeMap<String, String>) -> RangeSettings {
    range_settings_from(|name| attributes.get(name).map(String::as_str))
}

fn range_settings_from<'a>(attribute: impl Fn(&str) -> Option<&'a str>) -> RangeSettings {
    let limits = input_limits(
        "range",
        attribute("min"),
        attribute("max"),
        attribute("step"),
        attribute("value"),
    )
    .unwrap();
    RangeSettings {
        minimum: limits.minimum.unwrap(),
        maximum: limits.maximum.unwrap(),
        base: limits.base,
        step: limits.interval,
    }
}

/// Sanitizes and step-aligns an `<input type="range">` value (`src/input-range.ts`).
pub fn sanitize_range_input(raw: &str, attributes: &BTreeMap<String, String>) -> String {
    sanitize_range(raw, range_settings(attributes))
}

fn sanitize_range(raw: &str, settings: RangeSettings) -> String {
    let valid = valid_number_value(raw);
    let diff = settings.maximum - settings.minimum;
    let fallback = if settings.maximum < settings.minimum {
        settings.minimum
    } else if diff.is_finite() {
        settings.minimum + diff / 2.0
    } else {
        settings.minimum / 2.0 + settings.maximum / 2.0
    };
    let original = if valid {
        raw.parse::<f64>().unwrap_or(fallback)
    } else {
        fallback
    };
    let mut value = original.max(settings.minimum);
    if settings.maximum >= settings.minimum {
        value = value.min(settings.maximum);
    }
    if let Some(step) = settings.step {
        let steps = (value - settings.base) / step;
        let lower = settings.base + steps.floor() * step;
        let upper = settings.base + steps.ceil() * step;
        let candidate = if lower < settings.minimum
            || (upper <= settings.maximum && upper - value <= value - lower)
        {
            upper
        } else {
            lower
        };
        if candidate.is_finite()
            && candidate >= settings.minimum
            && (settings.maximum < settings.minimum || candidate <= settings.maximum)
        {
            value = candidate;
        }
    }
    if valid && value == original {
        raw.to_owned()
    } else {
        value.to_string()
    }
}

/// Resolves the HTML list style type (`disc`, `decimal`, `lower-alpha`, `upper-alpha`, `lower-roman`, `upper-roman`) (`src/list-ordinals.ts`).
pub fn html_list_style_type(tag_name: &str, type_attr: Option<&str>) -> Option<&'static str> {
    let tag = tag_name.to_ascii_lowercase();
    if tag == "ul" || tag == "menu" {
        return Some("disc");
    }
    if tag != "ol" && tag != "li" {
        return None;
    }
    if let Some(t) = type_attr {
        match t {
            "1" => return Some("decimal"),
            "a" => return Some("lower-alpha"),
            "A" => return Some("upper-alpha"),
            "i" => return Some("lower-roman"),
            "I" => return Some("upper-roman"),
            _ => {}
        }
    }
    (tag == "ol").then_some("decimal")
}

/// Parses an HTML list ordinal integer (`start` or `value` attribute) (`src/list-ordinals.ts`).
pub fn parse_list_integer(value: Option<&str>) -> Result<Option<i64>, String> {
    let Some(val) = value else {
        return Ok(None);
    };
    if val.len() > 16_384 {
        return Err("List integer text limit exceeded".to_owned());
    }
    let s = val.trim_start_matches(['\t', '\n', '\x0C', '\r', ' ']);
    let (sign, rest) = if let Some(r) = s.strip_prefix('-') {
        (-1i64, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (1i64, r)
    } else {
        (1i64, s)
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return Ok(None);
    }
    let parsed: i64 = digits
        .parse()
        .map_err(|_| "List ordinal precision limit exceeded".to_owned())?;
    let signed = parsed
        .checked_mul(sign)
        .ok_or_else(|| "List ordinal precision limit exceeded".to_owned())?;
    Ok(Some(if signed == 0 { 0 } else { signed }))
}

/// Checks whether an `<option>` element is disabled directly or via an ancestor `<optgroup disabled>` (`src/option-disabled.ts`).
pub fn is_option_disabled(doc: &DocumentTree, option_id: NodeId) -> bool {
    let Ok(option) = doc.get(option_id) else {
        return false;
    };
    if option.kind != NodeKind::Element || !option.tag_name.eq_ignore_ascii_case("option") {
        return false;
    }
    if option.get_attribute("disabled").is_some() {
        return true;
    }
    let mut current = option.parent;
    while let Some(ancestor_id) = current {
        let Ok(ancestor) = doc.get(ancestor_id) else {
            return false;
        };
        if ancestor.kind != NodeKind::Element {
            current = ancestor.parent;
            continue;
        }
        let tag = ancestor.tag_name.to_ascii_lowercase();
        if matches!(tag.as_str(), "select" | "hr" | "datalist" | "option") {
            return false;
        }
        if tag == "optgroup" {
            return ancestor.get_attribute("disabled").is_some();
        }
        current = ancestor.parent;
    }
    false
}

pub const DOCUMENT_POSITION_DISCONNECTED: u16 = 1;
pub const DOCUMENT_POSITION_PRECEDING: u16 = 2;
pub const DOCUMENT_POSITION_FOLLOWING: u16 = 4;
pub const DOCUMENT_POSITION_CONTAINS: u16 = 8;
pub const DOCUMENT_POSITION_CONTAINED_BY: u16 = 16;
pub const DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC: u16 = 32;

/// Checks whether `container_id` is an inclusive ancestor of `other_id` (`src/node-relations.ts` `contains`).
pub fn node_contains(doc: &DocumentTree, container_id: NodeId, other_id: NodeId) -> bool {
    if doc.get(container_id).is_err() || doc.get(other_id).is_err() {
        return false;
    }
    let mut current = Some(other_id);
    while let Some(id) = current {
        if id == container_id {
            return true;
        }
        current = doc.get(id).ok().and_then(|n| n.parent);
    }
    false
}

/// Computes the WHATWG DOM `compareDocumentPosition` bitmask between `reference_id` and `other_id` (`src/node-relations.ts`).
pub fn compare_document_position(
    doc: &DocumentTree,
    reference_id: NodeId,
    other_id: NodeId,
) -> u16 {
    if reference_id == other_id {
        return 0;
    }
    let ancestor_chain = |start: NodeId| -> Vec<NodeId> {
        let mut chain = Vec::new();
        let mut cur = Some(start);
        while let Some(id) = cur {
            chain.push(id);
            cur = doc.get(id).ok().and_then(|n| n.parent);
        }
        chain.reverse();
        chain
    };
    let ref_chain = ancestor_chain(reference_id);
    let other_chain = ancestor_chain(other_id);
    if ref_chain.first() != other_chain.first() {
        return DOCUMENT_POSITION_DISCONNECTED
            | DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC
            | if other_id < reference_id {
                DOCUMENT_POSITION_PRECEDING
            } else {
                DOCUMENT_POSITION_FOLLOWING
            };
    }
    if other_chain.contains(&reference_id) {
        return DOCUMENT_POSITION_CONTAINED_BY | DOCUMENT_POSITION_FOLLOWING;
    }
    if ref_chain.contains(&other_id) {
        return DOCUMENT_POSITION_CONTAINS | DOCUMENT_POSITION_PRECEDING;
    }
    let mut common_depth = 0usize;
    while common_depth < ref_chain.len()
        && common_depth < other_chain.len()
        && ref_chain[common_depth] == other_chain[common_depth]
    {
        common_depth += 1;
    }
    let common_parent = ref_chain[common_depth - 1];
    let ref_branch = ref_chain[common_depth];
    let other_branch = other_chain[common_depth];
    if let Ok(parent_node) = doc.get(common_parent) {
        for &child in &parent_node.children {
            if child == other_branch {
                return DOCUMENT_POSITION_PRECEDING;
            }
            if child == ref_branch {
                return DOCUMENT_POSITION_FOLLOWING;
            }
        }
    }
    DOCUMENT_POSITION_DISCONNECTED
}

/// Checks structural equality between two subtrees (`src/node-relations.ts` `isEqualNode`).
pub fn is_equal_node(doc: &DocumentTree, first_id: NodeId, second_id: NodeId) -> bool {
    if first_id == second_id {
        return doc.get(first_id).is_ok();
    }
    let (Ok(first), Ok(second)) = (doc.get(first_id), doc.get(second_id)) else {
        return false;
    };
    if first.kind != second.kind
        || first.prefixed_name != second.prefixed_name
        || first.tag_name != second.tag_name
        || first.namespace_uri != second.namespace_uri
        || first.data != second.data
        || first.attributes.len() != second.attributes.len()
        || first.children.len() != second.children.len()
    {
        return false;
    }
    for (name, val) in &first.attributes {
        if second.get_attribute(name) != Some(val.as_str()) {
            return false;
        }
    }
    first
        .children
        .iter()
        .zip(second.children.iter())
        .all(|(&c1, &c2)| is_equal_node(doc, c1, c2))
}

/// Checks whether a DOM node is a rustdoc line-number gutter `<a data-nosnippet id="N" href="#N">N</a>` inside `<pre class="rust"><code>` (`src/rustdoc-code-gutters.ts`).
pub fn is_rustdoc_line_number_anchor(
    doc: &DocumentTree,
    node_id: NodeId,
    at_line_start: bool,
) -> bool {
    if !at_line_start {
        return false;
    }
    let Ok(node) = doc.get(node_id) else {
        return false;
    };
    if node.kind != NodeKind::Element
        || !node.tag_name.eq_ignore_ascii_case("a")
        || node.get_attribute("data-nosnippet") != Some("")
        || node.children.len() != 1
    {
        return false;
    }
    let Some(id_val) = node.get_attribute("id") else {
        return false;
    };
    let is_pos_int = !id_val.is_empty()
        && id_val.len() <= 9
        && !id_val.starts_with('0')
        && id_val.bytes().all(|b| b.is_ascii_digit());
    if !is_pos_int || node.get_attribute("href") != Some(&format!("#{id_val}")) {
        return false;
    }
    let Ok(child) = doc.get(node.children[0]) else {
        return false;
    };
    if !child.kind.is_text() || child.data != id_val {
        return false;
    }
    let mut parent = node.parent;
    let mut seen_code = false;
    for _ in 0..128 {
        let Some(pid) = parent else {
            break;
        };
        let Ok(ancestor) = doc.get(pid) else {
            return false;
        };
        if ancestor.kind != NodeKind::Element {
            return false;
        }
        if ancestor.tag_name.eq_ignore_ascii_case("code") {
            seen_code = true;
        }
        if ancestor.tag_name.eq_ignore_ascii_case("pre") {
            let classes = ancestor.get_attribute("class").unwrap_or("");
            return seen_code
                && classes.len() <= 1024
                && classes
                    .split(['\t', '\n', '\x0C', '\r', ' '])
                    .any(|token| token == "rust");
        }
        parent = ancestor.parent;
    }
    false
}

/// Finds the owning `<select>` element of an `<option>` node, allowing at most one intermediate `<optgroup>` (`src/select-option-owner.ts`).
pub fn nearest_select_owner(doc: &DocumentTree, option_id: NodeId) -> Option<NodeId> {
    let option = doc.get(option_id).ok()?;
    let mut seen_optgroup = false;
    let mut current = option.parent;
    while let Some(ancestor_id) = current {
        let ancestor = doc.get(ancestor_id).ok()?;
        if ancestor.kind != NodeKind::Element {
            current = ancestor.parent;
            continue;
        }
        let tag = ancestor.tag_name.to_ascii_lowercase();
        if matches!(tag.as_str(), "datalist" | "hr" | "option") {
            return None;
        }
        if tag == "optgroup" {
            if seen_optgroup {
                return None;
            }
            seen_optgroup = true;
        }
        if tag == "select" {
            return Some(ancestor_id);
        }
        current = ancestor.parent;
    }
    None
}

/// Validates and extracts a typed `<link rel="alternate" type="..." href="...">` (`src/document-alternates.ts`).
pub fn source_typed_alternate_link<'a>(
    attributes: &BTreeMap<String, String>,
    allowed_types: &[&'a str],
) -> Option<(&'a str, String)> {
    if attributes.contains_key("http-equiv") {
        return None;
    }
    let rel = attributes.get("rel")?;
    if rel.len() > 256
        || !rel
            .split(['\t', '\n', '\x0C', '\r', ' '])
            .any(|token| token.eq_ignore_ascii_case("alternate"))
    {
        return None;
    }
    let mime = attributes.get("type")?;
    if mime.len() > 256 {
        return None;
    }
    let normalized_mime = mime
        .trim_matches(['\t', '\n', '\x0C', '\r', ' '])
        .to_ascii_lowercase();
    let matched_type = *allowed_types
        .iter()
        .find(|&&t| t.eq_ignore_ascii_case(&normalized_mime))?;
    let href = attributes.get("href")?;
    if href.len() > 4096 || href.trim().is_empty() || href.chars().any(char::is_control) {
        return None;
    }
    Some((matched_type, href.clone()))
}

/// Extracts a `text/markdown` alternate link (`src/document-alternates.ts`).
pub fn source_alternate_markdown_link(
    attributes: &BTreeMap<String, String>,
) -> Option<(&'static str, String)> {
    source_typed_alternate_link(attributes, &["text/markdown"])
}

/// Extracts an RSS or Atom `<link rel="alternate">` feed link (`src/document-feeds.ts`).
pub fn source_feed_link(attributes: &BTreeMap<String, String>) -> Option<(&'static str, String)> {
    source_typed_alternate_link(attributes, &["application/rss+xml", "application/atom+xml"])
}

/// Extracted `<meta>` description entry (`src/document-descriptions.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DescriptionMeta {
    pub attribute: &'static str,
    pub name: String,
    pub content: String,
}

/// Extracts `<meta name="description|og:description|twitter:description">` or `property="..."` (`src/document-descriptions.ts`).
pub fn extract_description_meta(attributes: &BTreeMap<String, String>) -> Option<DescriptionMeta> {
    if attributes.contains_key("http-equiv") {
        return None;
    }
    let content = attributes.get("content")?.clone();
    for attr_key in ["name", "property"] {
        if let Some(raw) = attributes.get(attr_key) {
            if raw.len() > 64 {
                continue;
            }
            let name = raw
                .trim_matches(['\t', '\n', '\x0C', '\r', ' '])
                .to_ascii_lowercase();
            if matches!(
                name.as_str(),
                "description" | "og:description" | "twitter:description"
            ) {
                return Some(DescriptionMeta {
                    attribute: attr_key,
                    name,
                    content,
                });
            }
        }
    }
    None
}

/// Extracted `datetime` metadata for `<time>`, `<ins>`, or `<del>` (`src/date-time-source.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DateTimeSourceMetadata {
    pub tag: String,
    pub value: String,
}

/// Checks whether `tag_name` is a date-time source element (`time`, `ins`, `del`) (`src/date-time-source.ts`).
pub fn is_date_time_source_tag(tag_name: &str) -> bool {
    matches!(
        tag_name.to_ascii_lowercase().as_str(),
        "time" | "ins" | "del"
    )
}

/// Extracts `datetime` attribute metadata from `<time>`, `<ins>`, or `<del>` (`src/date-time-source.ts`).
pub fn extract_date_time_source(
    tag_name: &str,
    attributes: &BTreeMap<String, String>,
) -> Result<Option<DateTimeSourceMetadata>, String> {
    if !is_date_time_source_tag(tag_name) {
        return Ok(None);
    }
    let Some(value) = attributes.get("datetime") else {
        return Ok(None);
    };
    if value.len() > 4096 {
        return Err("Extraction datetime attribute limit exceeded".to_owned());
    }
    Ok(Some(DateTimeSourceMetadata {
        tag: tag_name.to_ascii_lowercase(),
        value: value.clone(),
    }))
}

/// Extracts and normalizes the `<title>` text of a `DocumentTree` (`src/document-title.ts`).
pub fn document_title_normalized(doc: &DocumentTree) -> String {
    let mut pending = vec![doc.root()];
    let mut title_id = None;
    while let Some(id) = pending.pop() {
        let Ok(node) = doc.get(id) else {
            continue;
        };
        if node.kind == NodeKind::Element && node.tag_name.eq_ignore_ascii_case("title") {
            title_id = Some(id);
            break;
        }
        for &child in node.children.iter().rev() {
            pending.push(child);
        }
    }
    let Some(tid) = title_id else {
        return String::new();
    };
    let Ok(title_node) = doc.get(tid) else {
        return String::new();
    };
    let mut raw = String::new();
    for &cid in &title_node.children {
        if let Ok(c) = doc.get(cid)
            && c.kind.is_text()
        {
            raw.push_str(&c.data);
        }
    }
    raw.split(['\t', '\n', '\x0C', '\r', ' '])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Resolves a URL `#fragment` to the matching element `id` or `<a name="...">` node (`src/document-url.ts`).
pub fn select_document_fragment_target(doc: &DocumentTree, fragment: &str) -> Option<NodeId> {
    let clean = fragment.strip_prefix('#').unwrap_or(fragment);
    if clean.is_empty() {
        return None;
    }
    let mut raw_id = None;
    let mut raw_name = None;
    let mut pending = vec![doc.root()];
    while let Some(id) = pending.pop() {
        let Ok(node) = doc.get(id) else {
            continue;
        };
        if node.kind == NodeKind::Element {
            if node.get_attribute("id") == Some(clean) && raw_id.is_none() {
                raw_id = Some(id);
            }
            if node.tag_name.eq_ignore_ascii_case("a")
                && node.get_attribute("name") == Some(clean)
                && raw_name.is_none()
            {
                raw_name = Some(id);
            }
        }
        for &child in node.children.iter().rev() {
            pending.push(child);
        }
    }
    raw_id.or(raw_name)
}

/// Resolves an HTML `align` attribute hint on `<p>` or `<h1>`..`<h6>` (`src/html-alignment.ts`).
pub fn html_text_alignment(
    tag_name: &str,
    align_attr: Option<&str>,
) -> Result<Option<&'static str>, String> {
    let tag = tag_name.to_ascii_lowercase();
    if !matches!(tag.as_str(), "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
        return Ok(None);
    }
    let Some(val) = align_attr else {
        return Ok(None);
    };
    if val.len() > 4096 {
        return Err("HTML alignment attribute limit exceeded".to_owned());
    }
    match val.to_ascii_lowercase().as_str() {
        "left" => Ok(Some("left")),
        "center" => Ok(Some("center")),
        "right" => Ok(Some("right")),
        "justify" => Ok(Some("justify")),
        _ => Ok(None),
    }
}

/// Checks whether a tag is an HTML form-associated element (`src/html-form-association.ts`).
pub fn is_form_associated_tag(tag_name: &str) -> bool {
    matches!(
        tag_name.to_ascii_lowercase().as_str(),
        "button" | "fieldset" | "input" | "object" | "output" | "select" | "textarea"
    )
}

/// Extracted GitHub React source code viewer block (`src/github-source-lines.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubSourceBlock {
    pub gutter: Option<NodeId>,
    pub lines: Vec<(NodeId, String)>,
}

fn has_div_classes(doc: &DocumentTree, id: NodeId, required: &[&str]) -> bool {
    let Ok(node) = doc.get(id) else {
        return false;
    };
    if node.kind != NodeKind::Element || !node.tag_name.eq_ignore_ascii_case("div") {
        return false;
    }
    let Some(cls) = node.get_attribute("class") else {
        return false;
    };
    if cls.len() > 1024 {
        return false;
    }
    let tokens: Vec<&str> = cls.split(['\t', '\n', '\x0C', '\r', ' ']).collect();
    required.iter().all(|req| tokens.contains(req))
}

/// Extracts line contents and identifies the line-number gutter in a GitHub `react-code-file-contents` DOM subtree (`src/github-source-lines.ts`).
pub fn extract_github_source_block(
    doc: &DocumentTree,
    file_id: NodeId,
) -> Option<GithubSourceBlock> {
    if !has_div_classes(doc, file_id, &["react-code-file-contents"]) {
        return None;
    }
    let file = doc.get(file_id).ok()?;
    let div_children: Vec<NodeId> = file
        .children
        .iter()
        .copied()
        .filter(|&cid| doc.get(cid).is_ok_and(|c| c.kind == NodeKind::Element))
        .collect();
    if div_children.len() != 2
        || !has_div_classes(doc, div_children[0], &["react-line-numbers"])
        || !has_div_classes(doc, div_children[1], &["react-code-lines"])
    {
        return None;
    }
    let code_lines_node = doc.get(div_children[1]).ok()?;
    let rows: Vec<NodeId> = code_lines_node
        .children
        .iter()
        .copied()
        .filter(|&cid| doc.get(cid).is_ok_and(|c| c.kind == NodeKind::Element))
        .collect();
    let mut lines = Vec::with_capacity(rows.len());
    for (idx, &row_id) in rows.iter().enumerate() {
        if !has_div_classes(
            doc,
            row_id,
            &["react-code-text", "react-code-line-contents"],
        ) {
            return None;
        }
        let mut text = String::new();
        let mut stack = vec![row_id];
        let mut cell_id = row_id;
        while let Some(nid) = stack.pop() {
            let node = doc.get(nid).ok()?;
            if has_div_classes(doc, nid, &["react-file-line"]) {
                cell_id = nid;
            }
            if node.kind.is_text() {
                text.push_str(&node.data);
            }
            for &child in node.children.iter().rev() {
                stack.push(child);
            }
        }
        if idx + 1 < rows.len() {
            text.push('\n');
        }
        lines.push((cell_id, text));
    }
    Some(GithubSourceBlock {
        gutter: Some(div_children[0]),
        lines,
    })
}

/// Metadata for a `role="heading"` element (`src/source-headings.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceHeadingMetadata {
    pub level: u32,
    pub level_basis: &'static str,
}

/// Extracts `role="heading"` and `aria-level` (defaulting to 2) on generic container tags (`src/source-headings.ts`).
pub fn extract_source_heading(
    tag_name: &str,
    attributes: &BTreeMap<String, String>,
) -> Option<SourceHeadingMetadata> {
    let tag = tag_name.to_ascii_lowercase();
    if !matches!(
        tag.as_str(),
        "div"
            | "span"
            | "p"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "main"
            | "aside"
            | "hgroup"
    ) {
        return None;
    }
    let role = attributes.get("role")?;
    if role.len() > 64 || role.trim_matches(['\t', '\n', '\x0C', '\r', ' ']) != "heading" {
        return None;
    }
    if let Some(raw_level) = attributes.get("aria-level") {
        if raw_level.len() > 64 {
            return None;
        }
        let decimal = raw_level.trim_matches(['\t', '\n', '\x0C', '\r', ' ']);
        if decimal.is_empty()
            || decimal.starts_with('0')
            || !decimal.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let level: u32 = decimal.parse().ok()?;
        if level > 2_147_483_647 {
            return None;
        }
        Some(SourceHeadingMetadata {
            level,
            level_basis: "aria-level",
        })
    } else {
        Some(SourceHeadingMetadata {
            level: 2,
            level_basis: "missing-level-default",
        })
    }
}

/// Resolves the heading level for `<h1>`..`<h6>` or `role="heading"` when `include_aria_heading` is enabled (`src/source-headings.ts`).
pub fn document_heading_level(
    tag_name: &str,
    attributes: &BTreeMap<String, String>,
    include_aria_heading: bool,
) -> Option<(u32, Option<SourceHeadingMetadata>)> {
    let tag = tag_name.to_ascii_lowercase();
    if tag.len() == 2 && tag.starts_with('h') {
        let digit = tag.as_bytes()[1];
        if (b'1'..=b'6').contains(&digit) {
            return Some((u32::from(digit - b'0'), None));
        }
    }
    if include_aria_heading {
        let meta = extract_source_heading(tag_name, attributes)?;
        return Some((meta.level, Some(meta)));
    }
    None
}

/// Formats a bounded `Source aria-label: ...` annotation for link extraction (`src/source-link-labels.ts`).
pub fn format_source_link_aria_label(source: &str, max_label_chars: usize) -> Option<String> {
    if source.is_empty() || max_label_chars == 0 {
        return None;
    }
    let scanned: String = source.chars().take(4096).collect();
    let source_clipped = source.chars().count() > 4096;
    let normalized = scanned
        .split(['\t', '\n', '\x0C', '\r', ' '])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if normalized.is_empty() {
        return None;
    }
    let name: String = normalized.chars().take(max_label_chars.min(1024)).collect();
    let truncated = source_clipped || normalized.chars().count() > name.chars().count();
    Some(format!(
        "Source aria-label{}: {name}",
        if truncated { " (truncated)" } else { "" }
    ))
}

/// Parsed value from a bounded JS/JSON-like source literal (`src/source-literal.ts`).
#[derive(Debug, Clone, PartialEq)]
pub enum SourceLiteralValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<SourceLiteralValue>),
    Object(Vec<(String, SourceLiteralValue)>),
}

struct LiteralParser<'a> {
    source: &'a [u8],
    offset: usize,
    values: usize,
}

impl<'a> LiteralParser<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source: source.as_bytes(),
            offset: 0,
            values: 0,
        }
    }

    fn parse(&mut self) -> Result<SourceLiteralValue, String> {
        let val = self.value(0)?;
        self.whitespace();
        if self.offset != self.source.len() {
            return Err(format!(
                "Unsupported source literal syntax at offset {}",
                self.offset
            ));
        }
        Ok(val)
    }

    fn whitespace(&mut self) {
        while self.offset < self.source.len()
            && matches!(self.source[self.offset], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.offset += 1;
        }
    }

    fn take(&mut self, byte: u8) -> bool {
        self.whitespace();
        if self.offset < self.source.len() && self.source[self.offset] == byte {
            self.offset += 1;
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Result<SourceLiteralValue, String> {
        if depth > 16 {
            return Err("Source literal depth limit exceeded".to_owned());
        }
        self.values += 1;
        if self.values > 4096 {
            return Err("Source literal values limit exceeded".to_owned());
        }
        self.whitespace();
        let Some(&first) = self.source.get(self.offset) else {
            return Err(format!(
                "Unsupported source literal syntax at offset {}",
                self.offset
            ));
        };
        if first == b'[' {
            self.offset += 1;
            return self.array(depth);
        }
        if first == b'{' {
            self.offset += 1;
            return self.object(depth);
        }
        if first == b'"' || first == b'\'' {
            return self.string().map(SourceLiteralValue::String);
        }
        let rest = std::str::from_utf8(&self.source[self.offset..]).unwrap_or("");
        for (word, result) in [
            ("true", SourceLiteralValue::Bool(true)),
            ("false", SourceLiteralValue::Bool(false)),
            ("null", SourceLiteralValue::Null),
        ] {
            if rest.starts_with(word) {
                self.offset += word.len();
                return Ok(result);
            }
        }
        let num_len = Self::scan_json_number(rest).ok_or_else(|| {
            format!(
                "Unsupported source literal syntax at offset {}",
                self.offset
            )
        })?;
        let raw = &rest[..num_len];
        let number: f64 = raw.parse().map_err(|_| {
            format!(
                "Unsupported source literal syntax at offset {}",
                self.offset
            )
        })?;
        if !number.is_finite() || (number.fract() == 0.0 && number.abs() > 9_007_199_254_740_991.0)
        {
            return Err(format!(
                "Unsupported source literal syntax at offset {}",
                self.offset
            ));
        }
        self.offset += num_len;
        Ok(SourceLiteralValue::Number(number))
    }

    fn scan_json_number(s: &str) -> Option<usize> {
        let bytes = s.as_bytes();
        let mut i = 0;
        if bytes.get(i) == Some(&b'-') {
            i += 1;
        }
        match bytes.get(i)? {
            b'0' => i += 1,
            b'1'..=b'9' => {
                i += 1;
                while matches!(bytes.get(i), Some(b'0'..=b'9')) {
                    i += 1;
                }
            }
            _ => return None,
        }
        if bytes.get(i) == Some(&b'.') {
            i += 1;
            if !matches!(bytes.get(i), Some(b'0'..=b'9')) {
                return None;
            }
            while matches!(bytes.get(i), Some(b'0'..=b'9')) {
                i += 1;
            }
        }
        if matches!(bytes.get(i), Some(b'e' | b'E')) {
            i += 1;
            if matches!(bytes.get(i), Some(b'+' | b'-')) {
                i += 1;
            }
            if !matches!(bytes.get(i), Some(b'0'..=b'9')) {
                return None;
            }
            while matches!(bytes.get(i), Some(b'0'..=b'9')) {
                i += 1;
            }
        }
        Some(i)
    }

    fn array(&mut self, depth: usize) -> Result<SourceLiteralValue, String> {
        let mut result = Vec::new();
        if self.take(b']') {
            return Ok(SourceLiteralValue::Array(result));
        }
        loop {
            if result.len() >= 256 {
                return Err("Source literal entries limit exceeded".to_owned());
            }
            result.push(self.value(depth + 1)?);
            if self.take(b']') {
                return Ok(SourceLiteralValue::Array(result));
            }
            if !self.take(b',') {
                return Err(format!(
                    "Unsupported source literal syntax at offset {}",
                    self.offset
                ));
            }
            if self.take(b']') {
                return Ok(SourceLiteralValue::Array(result));
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<SourceLiteralValue, String> {
        let mut entries: Vec<(String, SourceLiteralValue)> = Vec::new();
        if self.take(b'}') {
            return Ok(SourceLiteralValue::Object(entries));
        }
        loop {
            if entries.len() >= 256 {
                return Err("Source literal entries limit exceeded".to_owned());
            }
            self.whitespace();
            let key = if matches!(self.source.get(self.offset), Some(b'"' | b'\'')) {
                self.string()?
            } else {
                let start = self.offset;
                if !matches!(
                    self.source.get(start),
                    Some(b'A'..=b'Z' | b'a'..=b'z' | b'_' | b'$')
                ) {
                    return Err(format!(
                        "Unsupported source literal syntax at offset {}",
                        self.offset
                    ));
                }
                self.offset += 1;
                while matches!(
                    self.source.get(self.offset),
                    Some(b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'$')
                ) {
                    self.offset += 1;
                }
                let ident = std::str::from_utf8(&self.source[start..self.offset])
                    .unwrap_or("")
                    .to_owned();
                if ident.encode_utf16().count() > 4096 {
                    return Err("Source literal string limit exceeded".to_owned());
                }
                ident
            };
            if matches!(key.as_str(), "__proto__" | "prototype" | "constructor")
                || entries.iter().any(|(k, _)| k == &key)
                || !self.take(b':')
            {
                return Err(format!(
                    "Unsupported source literal syntax at offset {}",
                    self.offset
                ));
            }
            let val = self.value(depth + 1)?;
            entries.push((key, val));
            if self.take(b'}') {
                return Ok(SourceLiteralValue::Object(entries));
            }
            if !self.take(b',') {
                return Err(format!(
                    "Unsupported source literal syntax at offset {}",
                    self.offset
                ));
            }
            if self.take(b'}') {
                return Ok(SourceLiteralValue::Object(entries));
            }
        }
    }

    fn string(&mut self) -> Result<String, String> {
        let quote = self.source[self.offset];
        self.offset += 1;
        let mut result = String::new();
        let rest = std::str::from_utf8(&self.source[self.offset..]).map_err(|_| {
            format!(
                "Unsupported source literal syntax at offset {}",
                self.offset
            )
        })?;
        let mut chars = rest.char_indices();
        while let Some((idx, ch)) = chars.next() {
            if ch as u32 == u32::from(quote) {
                self.offset += idx + 1;
                return Ok(result);
            }
            if (ch as u32) < 0x20 {
                return Err("Control character in source literal string".to_owned());
            }
            let appended = if ch == '\\' {
                let (_, esc) = chars
                    .next()
                    .ok_or_else(|| "Unterminated escape in source literal".to_owned())?;
                match esc {
                    '"' => '"',
                    '\'' => '\'',
                    '\\' => '\\',
                    '/' => '/',
                    'b' => '\u{0008}',
                    'f' => '\u{000C}',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'u' => {
                        let mut hex = String::with_capacity(4);
                        for _ in 0..4 {
                            let (_, h) = chars
                                .next()
                                .ok_or_else(|| "Incomplete unicode escape".to_owned())?;
                            if !h.is_ascii_hexdigit() {
                                return Err("Invalid unicode escape".to_owned());
                            }
                            hex.push(h);
                        }
                        let code = u16::from_str_radix(&hex, 16)
                            .map_err(|_| "Invalid unicode escape".to_owned())?;
                        char::from_u32(u32::from(code))
                            .ok_or_else(|| "Invalid surrogate escape".to_owned())?
                    }
                    _ => return Err("Unsupported escape sequence".to_owned()),
                }
            } else {
                ch
            };
            result.push(appended);
            if result.encode_utf16().count() > 4096 {
                return Err("Source literal string limit exceeded".to_owned());
            }
        }
        Err("Unterminated string in source literal".to_owned())
    }
}

/// Parses a bounded JS/JSON-like source literal (`src/source-literal.ts`).
pub fn parse_source_literal(source: &str) -> Result<SourceLiteralValue, String> {
    if source.encode_utf16().count() > 65_536 {
        return Err("Source literal input limit exceeded".to_owned());
    }
    LiteralParser::new(source).parse()
}

/// Decoded CBOR item with start and end byte offsets (`src/source-cbor.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceCborValue {
    Unsigned {
        value: u64,
        start: usize,
        end: usize,
    },
    Negative {
        value: i128,
        start: usize,
        end: usize,
    },
    Bytes {
        value: Vec<u8>,
        start: usize,
        end: usize,
    },
    Text {
        value: String,
        start: usize,
        end: usize,
    },
    Array {
        items: Vec<SourceCborValue>,
        start: usize,
        end: usize,
    },
    Map {
        entries: Vec<(SourceCborValue, SourceCborValue)>,
        start: usize,
        end: usize,
    },
    Boolean {
        value: bool,
        start: usize,
        end: usize,
    },
    Null {
        start: usize,
        end: usize,
    },
}

struct CborDecoder<'a> {
    bytes: &'a [u8],
    offset: usize,
    values: usize,
}

impl<'a> CborDecoder<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            offset: 0,
            values: 0,
        }
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], String> {
        if self.offset + count > self.bytes.len() {
            return Err("Truncated CBOR input".to_owned());
        }
        let slice = &self.bytes[self.offset..self.offset + count];
        self.offset += count;
        Ok(slice)
    }

    fn argument(&mut self, additional: u8) -> Result<u64, String> {
        if additional < 24 {
            return Ok(u64::from(additional));
        }
        let width = match additional {
            24 => 1,
            25 => 2,
            26 => 4,
            27 => 8,
            _ => return Err("Invalid CBOR additional information".to_owned()),
        };
        let raw = self.take(width)?;
        let mut val = 0u64;
        for &b in raw {
            val = (val << 8) | u64::from(b);
        }
        let min_expected = match width {
            1 => 24,
            2 => 256,
            4 => 65_536,
            8 => 4_294_967_296,
            _ => 0,
        };
        if val < min_expected {
            return Err("Non-minimal CBOR integer encoding".to_owned());
        }
        Ok(val)
    }

    fn key_identity(val: &SourceCborValue) -> Result<String, String> {
        match val {
            SourceCborValue::Unsigned { value, .. } => Ok(format!("u:{value}")),
            SourceCborValue::Negative { value, .. } => Ok(format!("n:{value}")),
            SourceCborValue::Text { value, .. } => Ok(format!("t:{value}")),
            SourceCborValue::Bytes { value, .. } => Ok(format!("b:{value:?}")),
            SourceCborValue::Boolean { value, .. } => Ok(format!("bool:{value}")),
            SourceCborValue::Null { .. } => Ok("null".to_owned()),
            _ => Err("Unsupported CBOR map key type".to_owned()),
        }
    }

    fn read(&mut self, depth: usize) -> Result<SourceCborValue, String> {
        self.values += 1;
        if self.values > 4096 {
            return Err("CBOR value limit exceeded".to_owned());
        }
        let start = self.offset;
        let header = self.take(1)?[0];
        let major = header >> 5;
        let additional = header & 31;
        if major == 7 {
            return match additional {
                20 | 21 => Ok(SourceCborValue::Boolean {
                    value: additional == 21,
                    start,
                    end: self.offset,
                }),
                22 => Ok(SourceCborValue::Null {
                    start,
                    end: self.offset,
                }),
                _ => Err("Unsupported CBOR simple/float value".to_owned()),
            };
        }
        if additional == 31 {
            return Err("Indefinite-length CBOR items are not supported".to_owned());
        }
        let arg = self.argument(additional)?;
        match major {
            0 => Ok(SourceCborValue::Unsigned {
                value: arg,
                start,
                end: self.offset,
            }),
            1 => Ok(SourceCborValue::Negative {
                value: -1i128 - i128::from(arg),
                start,
                end: self.offset,
            }),
            2 => {
                let len = usize::try_from(arg).map_err(|_| "CBOR length overflow".to_owned())?;
                if len > 16_384 {
                    return Err("CBOR string byte limit exceeded".to_owned());
                }
                let bytes = self.take(len)?.to_vec();
                Ok(SourceCborValue::Bytes {
                    value: bytes,
                    start,
                    end: self.offset,
                })
            }
            3 => {
                let len = usize::try_from(arg).map_err(|_| "CBOR length overflow".to_owned())?;
                if len > 16_384 {
                    return Err("CBOR string byte limit exceeded".to_owned());
                }
                let bytes = self.take(len)?;
                let text = std::str::from_utf8(bytes)
                    .map_err(|_| "Invalid UTF-8 in CBOR text string".to_owned())?
                    .to_owned();
                Ok(SourceCborValue::Text {
                    value: text,
                    start,
                    end: self.offset,
                })
            }
            4 => {
                if depth >= 16 {
                    return Err("CBOR depth limit exceeded".to_owned());
                }
                let count = usize::try_from(arg).map_err(|_| "CBOR count overflow".to_owned())?;
                if count > 256 {
                    return Err("CBOR container entry limit exceeded".to_owned());
                }
                let mut items = Vec::with_capacity(count);
                for _ in 0..count {
                    items.push(self.read(depth + 1)?);
                }
                Ok(SourceCborValue::Array {
                    items,
                    start,
                    end: self.offset,
                })
            }
            5 => {
                if depth >= 16 {
                    return Err("CBOR depth limit exceeded".to_owned());
                }
                let count = usize::try_from(arg).map_err(|_| "CBOR count overflow".to_owned())?;
                if count > 256 {
                    return Err("CBOR container entry limit exceeded".to_owned());
                }
                let mut entries = Vec::with_capacity(count);
                let mut seen = std::collections::HashSet::new();
                for _ in 0..count {
                    let key = self.read(depth + 1)?;
                    let id = Self::key_identity(&key)?;
                    if !seen.insert(id) {
                        return Err("Duplicate CBOR map key".to_owned());
                    }
                    let val = self.read(depth + 1)?;
                    entries.push((key, val));
                }
                Ok(SourceCborValue::Map {
                    entries,
                    start,
                    end: self.offset,
                })
            }
            _ => Err("Unsupported CBOR major type".to_owned()),
        }
    }
}

/// Decodes a deterministic CBOR payload with byte span tracking (`src/source-cbor.ts`).
pub fn decode_source_cbor(input: &[u8]) -> Result<SourceCborValue, String> {
    if input.is_empty() || input.len() > 65_536 {
        return Err("Invalid CBOR input length".to_owned());
    }
    let mut decoder = CborDecoder::new(input);
    let value = decoder.read(0)?;
    if decoder.offset != input.len() {
        return Err("Trailing bytes after CBOR root value".to_owned());
    }
    Ok(value)
}

/// Match span returned by [`find_search_matches`] (`src/search-pattern.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchMatch {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

/// Finds case-sensitive or case-insensitive substring/pattern matches with a work budget (`src/search-pattern.ts`).
pub fn find_search_matches(
    haystack: &str,
    pattern: &str,
    case_insensitive: bool,
    max_matches: usize,
) -> Result<Vec<SearchMatch>, String> {
    if pattern.is_empty() {
        return Err("Search pattern must not be empty".to_owned());
    }
    if pattern.len() > 1024 {
        return Err("Search pattern length limit exceeded".to_owned());
    }
    let needle = if case_insensitive {
        pattern.to_ascii_lowercase()
    } else {
        pattern.to_owned()
    };
    let target = if case_insensitive {
        haystack.to_ascii_lowercase()
    } else {
        haystack.to_owned()
    };
    let mut matches = Vec::new();
    let mut search_from = 0;
    while let Some(pos) = target[search_from..].find(&needle) {
        let start = search_from + pos;
        let end = start + needle.len();
        matches.push(SearchMatch {
            start,
            end,
            text: haystack[start..end].to_owned(),
        });
        if matches.len() >= max_matches {
            break;
        }
        search_from = end;
    }
    Ok(matches)
}

/// Extracted ARIA table source metadata (`src/aria-table-source.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AriaTableSourceMetadata {
    pub kind: &'static str,
    pub tag: String,
    pub role: String,
    pub attributes: BTreeMap<String, String>,
}

fn aria_table_allowed_attributes(role: &str) -> Option<&'static [&'static str]> {
    match role {
        "table" => Some(&[
            "id",
            "role",
            "aria-label",
            "aria-labelledby",
            "aria-describedby",
            "aria-owns",
            "aria-colcount",
            "aria-rowcount",
        ]),
        "rowgroup" => Some(&[
            "id",
            "role",
            "aria-label",
            "aria-labelledby",
            "aria-describedby",
            "aria-owns",
        ]),
        "row" => Some(&[
            "id",
            "role",
            "aria-label",
            "aria-labelledby",
            "aria-describedby",
            "aria-owns",
            "aria-colindex",
            "aria-rowindex",
        ]),
        "cell" | "columnheader" | "rowheader" => Some(&[
            "id",
            "role",
            "aria-label",
            "aria-labelledby",
            "aria-describedby",
            "aria-owns",
            "aria-colindex",
            "aria-rowindex",
            "aria-colspan",
            "aria-rowspan",
        ]),
        _ => None,
    }
}

/// Resolves the ARIA table role (`table`, `rowgroup`, `row`, `cell`, `columnheader`, `rowheader`) (`src/aria-table-source.ts`).
pub fn aria_table_source_role(attributes: &BTreeMap<String, String>) -> Option<&'static str> {
    let raw = attributes.get("role")?;
    let trimmed = raw.trim_matches(['\t', '\n', '\x0C', '\r', ' ']);
    match trimmed {
        "table" => Some("table"),
        "rowgroup" => Some("rowgroup"),
        "row" => Some("row"),
        "cell" => Some("cell"),
        "columnheader" => Some("columnheader"),
        "rowheader" => Some("rowheader"),
        _ => None,
    }
}

/// Checks whether an attribute is part of the ARIA table source contract for `role` (`src/aria-table-source.ts`).
pub fn is_aria_table_source_attribute(role: &str, attribute: &str) -> bool {
    aria_table_allowed_attributes(role).is_some_and(|list| list.contains(&attribute))
}

/// Extracts ARIA table metadata from a tag and attribute map (`src/aria-table-source.ts`).
pub fn extract_aria_table_source(
    tag_name: &str,
    attributes: &BTreeMap<String, String>,
) -> Result<Option<AriaTableSourceMetadata>, String> {
    let Some(role) = aria_table_source_role(attributes) else {
        return Ok(None);
    };
    let allowed = aria_table_allowed_attributes(role).unwrap_or(&[]);
    let mut selected = BTreeMap::new();
    for &name in allowed {
        if let Some(val) = attributes.get(name) {
            if val.len() > 4096 {
                return Err("Extraction ARIA table attribute limit exceeded".to_owned());
            }
            selected.insert(name.to_owned(), val.clone());
        }
    }
    Ok(Some(AriaTableSourceMetadata {
        kind: "native-aria-table-source-v1",
        tag: tag_name.to_owned(),
        role: role.to_owned(),
        attributes: selected,
    }))
}

/// CTAP2 authenticator capability configuration state (`src/ctap-get-info.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CtapConfiguredCapability {
    Unsupported,
    Unconfigured,
    Configured,
}

/// CTAP2 `authenticatorGetInfo` options block (`src/ctap-get-info.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CtapGetInfoOptions {
    pub platform: bool,
    pub resident_key: bool,
    pub user_presence: bool,
    pub client_pin: CtapConfiguredCapability,
    pub user_verification: CtapConfiguredCapability,
}

impl Default for CtapGetInfoOptions {
    fn default() -> Self {
        Self {
            platform: false,
            resident_key: false,
            user_presence: true,
            client_pin: CtapConfiguredCapability::Unsupported,
            user_verification: CtapConfiguredCapability::Unsupported,
        }
    }
}

/// Decoded CTAP2 `authenticatorGetInfo` structure (`src/ctap-get-info.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CtapGetInfo {
    pub versions: Vec<String>,
    pub extensions: Option<Vec<String>>,
    pub aaguid: [u8; 16],
    pub options: CtapGetInfoOptions,
    pub max_message_size: Option<u64>,
    pub pin_protocols: Option<Vec<u64>>,
}

/// Result of decoding a CTAP2 `authenticatorGetInfo` response (`src/ctap-get-info.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CtapGetInfoResult {
    Info(CtapGetInfo),
    CtapError { status: u8 },
}

/// Returns the 1-byte CTAP2 `authenticatorGetInfo` request frame (`0x04`) (`src/ctap-get-info.ts`).
pub fn encode_ctap_get_info_request() -> [u8; 1] {
    [0x04]
}

/// Decodes a CTAP2 `authenticatorGetInfo` response payload (`src/ctap-get-info.ts`).
pub fn decode_ctap_get_info_response(input: &[u8]) -> Result<CtapGetInfoResult, String> {
    if input.is_empty() {
        return Err("Invalid CTAP GetInfo response.".to_owned());
    }
    let status = input[0];
    if status != 0 && input.len() == 1 {
        return Ok(CtapGetInfoResult::CtapError { status });
    }
    let root = decode_source_cbor(&input[1..])?;
    let SourceCborValue::Map { entries, .. } = root else {
        return Err("Invalid CTAP GetInfo response.".to_owned());
    };
    if status != 0 {
        return Ok(CtapGetInfoResult::CtapError { status });
    }
    let mut versions: Option<Vec<String>> = None;
    let mut extensions: Option<Vec<String>> = None;
    let mut aaguid: Option<[u8; 16]> = None;
    let mut options = CtapGetInfoOptions::default();
    let mut max_message_size: Option<u64> = None;
    let mut pin_protocols: Option<Vec<u64>> = None;

    let parse_strings = |val: &SourceCborValue| -> Result<Vec<String>, String> {
        let SourceCborValue::Array { items, .. } = val else {
            return Err("Invalid CTAP GetInfo response.".to_owned());
        };
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let SourceCborValue::Text { value, .. } = item else {
                return Err("Invalid CTAP GetInfo response.".to_owned());
            };
            out.push(value.clone());
        }
        Ok(out)
    };

    for (k, v) in &entries {
        let SourceCborValue::Unsigned { value: field, .. } = k else {
            continue;
        };
        match *field {
            1 => versions = Some(parse_strings(v)?),
            2 => extensions = Some(parse_strings(v)?),
            3 => {
                let SourceCborValue::Bytes { value: bytes, .. } = v else {
                    return Err("Invalid CTAP GetInfo response.".to_owned());
                };
                let arr: [u8; 16] = bytes
                    .as_slice()
                    .try_into()
                    .map_err(|_| "Invalid CTAP GetInfo response.".to_owned())?;
                aaguid = Some(arr);
            }
            4 => {
                let SourceCborValue::Map {
                    entries: opt_entries,
                    ..
                } = v
                else {
                    return Err("Invalid CTAP GetInfo response.".to_owned());
                };
                for (ok, ov) in opt_entries {
                    let SourceCborValue::Text { value: name, .. } = ok else {
                        continue;
                    };
                    let SourceCborValue::Boolean { value: flag, .. } = ov else {
                        return Err("Invalid CTAP GetInfo response.".to_owned());
                    };
                    match name.as_str() {
                        "plat" => options.platform = *flag,
                        "rk" => options.resident_key = *flag,
                        "up" => options.user_presence = *flag,
                        "clientPin" => {
                            options.client_pin = if *flag {
                                CtapConfiguredCapability::Configured
                            } else {
                                CtapConfiguredCapability::Unconfigured
                            }
                        }
                        "uv" => {
                            options.user_verification = if *flag {
                                CtapConfiguredCapability::Configured
                            } else {
                                CtapConfiguredCapability::Unconfigured
                            }
                        }
                        _ => {}
                    }
                }
            }
            5 => {
                let SourceCborValue::Unsigned { value: sz, .. } = v else {
                    return Err("Invalid CTAP GetInfo response.".to_owned());
                };
                max_message_size = Some(*sz);
            }
            6 => {
                let SourceCborValue::Array { items, .. } = v else {
                    return Err("Invalid CTAP GetInfo response.".to_owned());
                };
                let mut protos = Vec::with_capacity(items.len());
                for item in items {
                    let SourceCborValue::Unsigned { value: p, .. } = item else {
                        return Err("Invalid CTAP GetInfo response.".to_owned());
                    };
                    protos.push(*p);
                }
                pin_protocols = Some(protos);
            }
            _ => {}
        }
    }
    let (Some(versions), Some(aaguid)) = (versions, aaguid) else {
        return Err("Invalid CTAP GetInfo response.".to_owned());
    };
    Ok(CtapGetInfoResult::Info(CtapGetInfo {
        versions,
        extensions,
        aaguid,
        options,
        max_message_size,
        pin_protocols,
    }))
}

/// Finds the first `<summary>` child of a `<details>` element (`src/details.ts`).
pub fn first_details_summary(tree: &DocumentTree, details_id: NodeId) -> Option<NodeId> {
    let details = tree.get(details_id).ok()?;
    if details.kind != NodeKind::Element || !details.tag_name.eq_ignore_ascii_case("details") {
        return None;
    }
    for &child_id in &details.children {
        if let Ok(child) = tree.get(child_id) {
            if child.kind == NodeKind::Element && child.tag_name.eq_ignore_ascii_case("summary") {
                return Some(child_id);
            }
        }
    }
    None
}

/// Returns the owning `<details>` node id if `summary_id` is its first `<summary>` child (`src/details.ts`).
pub fn summary_details(tree: &DocumentTree, summary_id: NodeId) -> Option<NodeId> {
    let summary = tree.get(summary_id).ok()?;
    if summary.kind != NodeKind::Element || !summary.tag_name.eq_ignore_ascii_case("summary") {
        return None;
    }
    let parent_id = summary.parent?;
    if first_details_summary(tree, parent_id) == Some(summary_id) {
        Some(parent_id)
    } else {
        None
    }
}

/// Returns `true` if `node_id` is a non-controlling child of a closed `<details>` element (`src/details.ts`).
pub fn closed_details_child(tree: &DocumentTree, node_id: NodeId) -> bool {
    let Ok(node) = tree.get(node_id) else {
        return false;
    };
    let Some(parent_id) = node.parent else {
        return false;
    };
    let Ok(parent) = tree.get(parent_id) else {
        return false;
    };
    parent.kind == NodeKind::Element
        && parent.tag_name.eq_ignore_ascii_case("details")
        && parent.get_attribute("open").is_none()
        && first_details_summary(tree, parent_id) != Some(node_id)
}

/// Reads the `nonce` attribute of a DOM node (`src/document-nonce.ts`).
pub fn document_nonce(tree: &DocumentTree, id: NodeId) -> String {
    tree.get(id)
        .ok()
        .and_then(|n| n.get_attribute("nonce"))
        .unwrap_or("")
        .to_owned()
}

/// Sets the `nonce` attribute of a DOM node (`src/document-nonce.ts`).
pub fn set_document_nonce(
    tree: &mut DocumentTree,
    id: NodeId,
    value: &str,
) -> Result<(), DomError> {
    tree.set_attribute(id, "nonce", value)
}

/// Normalizes an HTML attribute name by converting ASCII uppercase `A-Z` to lowercase `a-z` (`src/html-attribute-name.ts`).
pub fn html_attribute_name(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// Element-only traversal helper (`firstElementChild`, `lastElementChild`, `childElementCount`, `previousElementSibling`, `nextElementSibling`) (`src/element-traversal.ts`).
pub struct ElementTraversal<'a> {
    tree: &'a DocumentTree,
}

impl<'a> ElementTraversal<'a> {
    pub fn new(tree: &'a DocumentTree) -> Self {
        Self { tree }
    }

    pub fn first(&self, parent_id: NodeId) -> Option<NodeId> {
        let parent = self.tree.get(parent_id).ok()?;
        for &child_id in &parent.children {
            if let Ok(child) = self.tree.get(child_id) {
                if child.kind == NodeKind::Element {
                    return Some(child_id);
                }
            }
        }
        None
    }

    pub fn last(&self, parent_id: NodeId) -> Option<NodeId> {
        let parent = self.tree.get(parent_id).ok()?;
        for &child_id in parent.children.iter().rev() {
            if let Ok(child) = self.tree.get(child_id) {
                if child.kind == NodeKind::Element {
                    return Some(child_id);
                }
            }
        }
        None
    }

    pub fn count(&self, parent_id: NodeId) -> usize {
        let Ok(parent) = self.tree.get(parent_id) else {
            return 0;
        };
        parent
            .children
            .iter()
            .filter(|&&c| self.tree.get(c).is_ok_and(|n| n.kind == NodeKind::Element))
            .count()
    }

    pub fn previous(&self, id: NodeId) -> Option<NodeId> {
        let node = self.tree.get(id).ok()?;
        let parent_id = node.parent?;
        let parent = self.tree.get(parent_id).ok()?;
        let mut prev_el = None;
        for &child_id in &parent.children {
            if child_id == id {
                return prev_el;
            }
            if self
                .tree
                .get(child_id)
                .is_ok_and(|n| n.kind == NodeKind::Element)
            {
                prev_el = Some(child_id);
            }
        }
        None
    }

    pub fn next(&self, id: NodeId) -> Option<NodeId> {
        let node = self.tree.get(id).ok()?;
        let parent_id = node.parent?;
        let parent = self.tree.get(parent_id).ok()?;
        let mut seen = false;
        for &child_id in &parent.children {
            if child_id == id {
                seen = true;
                continue;
            }
            if seen
                && self
                    .tree
                    .get(child_id)
                    .is_ok_and(|n| n.kind == NodeKind::Element)
            {
                return Some(child_id);
            }
        }
        None
    }
}

/// Decoded FIDO2 USB HID report packet (`src/fido-hid-packets.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FidoHidPacket {
    Initialization {
        channel: [u8; 4],
        command: u8,
        payload_length: usize,
        data: Vec<u8>,
    },
    Continuation {
        channel: [u8; 4],
        sequence: u8,
        data: Vec<u8>,
    },
}

/// Computes the maximum payload bytes that can be carried across 1 initialization + 128 continuation FIDO HID reports (`src/fido-hid-packets.ts`).
pub fn fido_hid_maximum_payload(report_bytes: usize) -> Result<usize, String> {
    if !(7..=64).contains(&report_bytes) {
        return Err("Invalid FIDO HID packet input.".to_owned());
    }
    Ok((report_bytes - 7) + 128 * (report_bytes - 5))
}

/// Encodes a FIDO2 USB HID command payload into fixed-size HID reports (`src/fido-hid-packets.ts`).
pub fn encode_fido_hid_message(
    channel: [u8; 4],
    command: u8,
    payload: &[u8],
    report_bytes: usize,
) -> Result<Vec<Vec<u8>>, String> {
    let max_payload = fido_hid_maximum_payload(report_bytes)?;
    if command > 127 || channel == [0, 0, 0, 0] {
        return Err("Invalid FIDO HID packet input.".to_owned());
    }
    if payload.len() > max_payload {
        return Err("FIDO HID payload exceeds the packet limit.".to_owned());
    }
    let mut reports = Vec::new();
    let mut payload_offset = 0usize;
    let mut sequence = 0u8;
    loop {
        let mut report = vec![0u8; report_bytes];
        report[0..4].copy_from_slice(&channel);
        let initial = reports.is_empty();
        let data_offset = if initial {
            report[4] = command | 0x80;
            report[5] = ((payload.len() >> 8) & 0xff) as u8;
            report[6] = (payload.len() & 0xff) as u8;
            7
        } else {
            report[4] = sequence;
            sequence = sequence.wrapping_add(1);
            5
        };
        let count = (report_bytes - data_offset).min(payload.len() - payload_offset);
        report[data_offset..data_offset + count]
            .copy_from_slice(&payload[payload_offset..payload_offset + count]);
        payload_offset += count;
        reports.push(report);
        if payload_offset >= payload.len() {
            break;
        }
    }
    Ok(reports)
}

/// Decodes a single FIDO2 USB HID report into an initialization or continuation packet (`src/fido-hid-packets.ts`).
pub fn decode_fido_hid_packet(report: &[u8], report_bytes: usize) -> Result<FidoHidPacket, String> {
    fido_hid_maximum_payload(report_bytes)?;
    if report.len() != report_bytes || report[0..4] == [0, 0, 0, 0] {
        return Err("Invalid FIDO HID packet input.".to_owned());
    }
    let mut channel = [0u8; 4];
    channel.copy_from_slice(&report[0..4]);
    if (report[4] & 0x80) != 0 {
        Ok(FidoHidPacket::Initialization {
            channel,
            command: report[4] & 0x7f,
            payload_length: (usize::from(report[5]) << 8) | usize::from(report[6]),
            data: report[7..report_bytes].to_vec(),
        })
    } else {
        Ok(FidoHidPacket::Continuation {
            channel,
            sequence: report[4],
            data: report[5..report_bytes].to_vec(),
        })
    }
}

/// Discovered document heading entry (`src/heading-discovery.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadingTarget {
    pub node_id: NodeId,
    pub level: u32,
    pub title: String,
    pub title_truncated: bool,
    pub tag_name: String,
}

/// Collects visible HTML `<h1..h6>` and optional ARIA `role="heading"` targets in document order (`src/heading-discovery.ts`).
pub fn collect_heading_targets(
    tree: &DocumentTree,
    include_aria_headings: bool,
    max_title_chars: usize,
) -> Vec<HeadingTarget> {
    let mut out = Vec::new();
    fn walk(
        tree: &DocumentTree,
        id: NodeId,
        include_aria: bool,
        max_chars: usize,
        out: &mut Vec<HeadingTarget>,
    ) {
        let Ok(node) = tree.get(id) else {
            return;
        };
        if node.kind == NodeKind::Element {
            if node.get_attribute("hidden").is_some()
                || node
                    .get_attribute("aria-hidden")
                    .is_some_and(|v| v.eq_ignore_ascii_case("true"))
            {
                return;
            }
            let attrs: BTreeMap<String, String> = node.attributes.iter().cloned().collect();
            if let Some((level, _)) = document_heading_level(&node.tag_name, &attrs, include_aria) {
                let raw_text = tree.text_content(id).unwrap_or_default();
                let normalized = raw_text.split_whitespace().collect::<Vec<_>>().join(" ");
                if !normalized.is_empty() {
                    let total_chars = normalized.chars().count();
                    let title: String = normalized.chars().take(max_chars.max(1)).collect();
                    out.push(HeadingTarget {
                        node_id: id,
                        level,
                        title,
                        title_truncated: total_chars > max_chars.max(1),
                        tag_name: node.tag_name.to_ascii_lowercase(),
                    });
                }
            }
        }
        for &child in &node.children {
            walk(tree, child, include_aria, max_chars, out);
        }
    }
    walk(
        tree,
        tree.root(),
        include_aria_headings,
        max_title_chars,
        &mut out,
    );
    out
}

/// Sniffs the HTML document character encoding from the first 1024 bytes (`src/html-encoding.ts`).
pub fn html_encoding(bytes: &[u8], fallback: &str) -> String {
    let head = &bytes[..bytes.len().min(1024)];
    let text = head.iter().map(|&b| b as char).collect::<String>();
    let lower = text.to_ascii_lowercase();
    let mut cursor = 0usize;
    while let Some(pos) = lower[cursor..].find("<meta") {
        let start = cursor + pos;
        let Some(end_rel) = lower[start..].find('>') else {
            break;
        };
        let tag_slice = &lower[start..start + end_rel + 1];
        cursor = start + end_rel + 1;
        let label = if let Some(cs_idx) = tag_slice.find("charset") {
            let after_cs = tag_slice[cs_idx + 7..].trim_start();
            if let Some(after_eq) = after_cs.strip_prefix('=') {
                let trimmed = after_eq.trim_start();
                let unquoted = trimmed
                    .strip_prefix('"')
                    .and_then(|s| s.split('"').next())
                    .or_else(|| {
                        trimmed
                            .strip_prefix('\'')
                            .and_then(|s| s.split('\'').next())
                    })
                    .unwrap_or_else(|| {
                        trimmed
                            .split([' ', '\t', '\r', '\n', ';', '>', '/'])
                            .next()
                            .unwrap_or("")
                    });
                Some(unquoted.trim())
            } else {
                None
            }
        } else {
            None
        };
        let Some(raw_label) = label.filter(|s| !s.is_empty()) else {
            continue;
        };
        if raw_label == "x-user-defined" {
            return "windows-1252".to_owned();
        }
        if raw_label.starts_with("utf-16") {
            return "utf-8".to_owned();
        }
        return match raw_label {
            "utf-8" | "utf8" | "unicode-1-1-utf-8" => "utf-8".to_owned(),
            "windows-1252" | "iso-8859-1" | "latin1" | "us-ascii" | "ascii" => {
                "windows-1252".to_owned()
            }
            _ => fallback.to_owned(),
        };
    }
    fallback.to_owned()
}

/// Parses an `<input>` value string into a numeric `valueAsNumber` (`src/input-value-number.ts`).
pub fn input_value_as_number(input_type: &str, value: &str) -> f64 {
    match input_type {
        "number" | "range" => {
            if valid_number_value(value) {
                value.parse::<f64>().unwrap_or(f64::NAN)
            } else {
                f64::NAN
            }
        }
        _ => parse_calendar_units(input_type, value).map_or(f64::NAN, |n| n as f64),
    }
}

/// Formats a numeric `valueAsNumber` into an `<input>` value string (`src/input-value-number.ts`).
pub fn input_number_value(input_type: &str, value: f64) -> Result<String, String> {
    if value.is_infinite() {
        return Err("valueAsNumber cannot be infinite".to_owned());
    }
    if !matches!(
        input_type,
        "number" | "range" | "date" | "month" | "week" | "time" | "datetime-local"
    ) {
        return Err("valueAsNumber does not apply to this input type".to_owned());
    }
    if value.is_nan() {
        return Ok(String::new());
    }
    match input_type {
        "number" | "range" => Ok(if value == 0.0 {
            "0".to_owned()
        } else if !(1e-6..1e21).contains(&value.abs()) {
            let scientific = format!("{value:e}");
            if value.abs() >= 1e21 {
                scientific.replace('e', "e+")
            } else {
                scientific
            }
        } else {
            value.to_string()
        }),
        "month" => {
            let rounded = value.round() as i64;
            let year = 1970 + rounded.div_euclid(12);
            let month = rounded.rem_euclid(12) + 1;
            if !(1..=275_760).contains(&year) {
                return Ok(String::new());
            }
            Ok(format!("{year:04}-{month:02}"))
        }
        "time" => {
            let rounded = value.trunc().rem_euclid(DAY_MS as f64) as i64;
            let hour = rounded / 3_600_000;
            let minute = (rounded / 60_000) % 60;
            let second = (rounded / 1000) % 60;
            let fraction = rounded % 1000;
            let mut out = format!("{hour:02}:{minute:02}");
            if second != 0 || fraction != 0 {
                out.push_str(&format!(":{second:02}"));
            }
            if fraction != 0 {
                let frac_str = format!("{fraction:03}");
                out.push('.');
                out.push_str(frac_str.trim_end_matches('0'));
            }
            Ok(out)
        }
        "date" | "week" | "datetime-local" => {
            if value.abs() > 8.64e15 {
                return Ok(String::new());
            }
            let ms = value.trunc() as i64;
            let day = ms.div_euclid(DAY_MS);
            let (year, month, dom) = calendar_date(day);
            if year < 1 {
                return Ok(String::new());
            }
            if input_type == "week" {
                let monday = day - (day + 3).rem_euclid(7);
                let (week_year, _, _) = calendar_date(monday + 3);
                let week = (monday - first_iso_monday(week_year)) / 7 + 1;
                return Ok(format!("{week_year:04}-W{week:02}"));
            }
            let date = format!("{year:04}-{month:02}-{dom:02}");
            if input_type == "date" {
                return Ok(date);
            }
            Ok(format!(
                "{date}T{}",
                input_number_value("time", ms.rem_euclid(DAY_MS) as f64)?
            ))
        }
        _ => Ok(String::new()),
    }
}

/// Bounded script loading configuration (`src/script-loading-options.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScriptLoadingOptions {
    pub max_scripts: Option<usize>,
    pub max_external: Option<usize>,
    pub max_source_bytes: Option<usize>,
    pub navigation_timeout_ms: Option<u64>,
}

/// Validate script loading limits against maximum bounds (`src/script-loading-options.ts`).
pub fn validate_script_loading_options(
    options: ScriptLoadingOptions,
) -> Result<ScriptLoadingOptions, String> {
    if let Some(v) = options.max_scripts
        && !(1..=256).contains(&v)
    {
        return Err("Invalid script loading options".to_owned());
    }
    if let Some(v) = options.max_external
        && !(1..=64).contains(&v)
    {
        return Err("Invalid script loading options".to_owned());
    }
    if let Some(v) = options.max_source_bytes
        && !(1..=8_388_608).contains(&v)
    {
        return Err("Invalid script loading options".to_owned());
    }
    if let Some(v) = options.navigation_timeout_ms
        && !(1..=300_000).contains(&v)
    {
        return Err("Invalid script loading options".to_owned());
    }
    Ok(options)
}

/// Timed `<select>` typeahead state machine (`src/select-typeahead.ts`).
#[derive(Debug, Clone, Default)]
pub struct SelectTypeahead {
    active_id: Option<NodeId>,
    last_time_ms: f64,
    buffer: String,
    repeating_key: Option<String>,
}

fn fold_typeahead_label(value: &str) -> String {
    value.chars().map(|c| c.to_ascii_lowercase()).collect()
}

impl SelectTypeahead {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.active_id = None;
        self.last_time_ms = 0.0;
        self.buffer.clear();
        self.repeating_key = None;
    }

    #[must_use]
    pub fn is_active(&self, select_id: NodeId, time_ms: f64) -> bool {
        self.active_id == Some(select_id)
            && time_ms >= self.last_time_ms
            && (time_ms - self.last_time_ms) <= 1000.0
    }

    /// Match the next enabled option `(NodeId, label, disabled)` for a printable `key` (`src/select-typeahead.ts`).
    pub fn find_match(
        &mut self,
        select_id: NodeId,
        key: &str,
        time_ms: f64,
        options: &[(NodeId, String, bool)],
        selected: Option<NodeId>,
    ) -> Result<Option<NodeId>, String> {
        if !time_ms.is_finite() {
            return Err("Invalid typeahead time".to_owned());
        }
        if self.active_id == Some(select_id) && time_ms < self.last_time_ms {
            return Ok(None);
        }
        let was_active = self.is_active(select_id, time_ms);
        let next_buffer = if was_active {
            format!("{}{key}", self.buffer)
        } else {
            key.to_owned()
        };
        if next_buffer.len() > 128 {
            return Err("Select typeahead prefix limit exceeded".to_owned());
        }
        let cycling = was_active && self.repeating_key.as_deref() == Some(key);
        let prefix = fold_typeahead_label(if cycling { key } else { &next_buffer });
        let current_idx = selected.and_then(|sel| options.iter().position(|(id, _, _)| *id == sel));
        let start = match current_idx {
            None => 0,
            Some(idx) => idx + usize::from(!(was_active && !cycling)),
        };
        let mut scanned = 0usize;
        let mut matched = None;
        if !prefix.is_empty() && !options.is_empty() {
            for offset in 0..options.len() {
                let (opt_id, label, disabled) = &options[(start + offset) % options.len()];
                if *disabled {
                    continue;
                }
                scanned += label.len();
                if label.len() > 4096 || scanned > 65_536 {
                    return Err("Select typeahead label limit exceeded".to_owned());
                }
                let collapsed: String = label
                    .split(['\t', '\n', '\u{000c}', '\r', ' '])
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                if fold_typeahead_label(&collapsed).starts_with(&prefix) {
                    matched = Some(*opt_id);
                    break;
                }
            }
        }
        self.active_id = Some(select_id);
        self.last_time_ms = time_ms;
        self.buffer = next_buffer;
        self.repeating_key = if !was_active || cycling {
            Some(key.to_owned())
        } else {
            None
        };
        Ok(matched)
    }
}

/// Resolve `<select>` keyboard navigation (`ArrowDown`, `ArrowRight`, `ArrowUp`, `ArrowLeft`, `Home`, `End`)
/// across `(NodeId, disabled)` options (`src/select-keyboard.ts`).
pub fn select_keyboard_next_option(
    key: &str,
    options: &[(NodeId, bool)],
    selected: Option<NodeId>,
) -> Result<Option<NodeId>, String> {
    if options.len() > 5000 {
        return Err("Select keyboard option limit exceeded".to_owned());
    }
    if !matches!(
        key,
        "ArrowDown" | "ArrowRight" | "ArrowUp" | "ArrowLeft" | "Home" | "End"
    ) {
        return Ok(None);
    }
    if options.is_empty() {
        return Ok(None);
    }
    let current = selected.and_then(|sel| options.iter().position(|(id, _)| *id == sel));
    let backwards = matches!(key, "ArrowUp" | "ArrowLeft" | "End");
    let step: isize = if backwards { -1 } else { 1 };
    let mut index: isize = match key {
        "Home" => 0,
        "End" => options.len() as isize - 1,
        _ => match current {
            None => {
                if backwards {
                    options.len() as isize - 1
                } else {
                    0
                }
            }
            Some(idx) => idx as isize + step,
        },
    };
    while index >= 0 && (index as usize) < options.len() {
        let (opt_id, disabled) = options[index as usize];
        if !disabled {
            return Ok(if Some(opt_id) == selected {
                None
            } else {
                Some(opt_id)
            });
        }
        index += step;
    }
    Ok(None)
}

/// Decoded CTAP2 registration authenticator data header (`src/ctap-registration-authenticator-data.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CtapRegistrationAuthDataHeader {
    pub rp_id_hash: [u8; 32],
    pub flags: u8,
    pub signature_counter: u32,
    pub aaguid: [u8; 16],
    pub credential_id: Vec<u8>,
    pub public_key_and_extensions_offset: usize,
}

/// Decode and validate a CTAP2 registration authenticator data prefix (`src/ctap-registration-authenticator-data.ts`).
pub fn decode_ctap_registration_auth_data_header(
    input: &[u8],
) -> Result<CtapRegistrationAuthDataHeader, String> {
    if input.len() < 55 {
        return Err("Invalid CTAP registration authenticator data.".to_owned());
    }
    let flags = input[32];
    if (flags & 0x40) == 0 || (flags & 0x18) == 0x10 {
        return Err("Invalid CTAP registration authenticator data.".to_owned());
    }
    let credential_len = (usize::from(input[53]) << 8) | usize::from(input[54]);
    if credential_len > 1023 {
        return Err("CTAP registration authenticator data limit exceeded.".to_owned());
    }
    if credential_len == 0 || input.len() <= 55 + credential_len {
        return Err("Invalid CTAP registration authenticator data.".to_owned());
    }
    let mut rp_id_hash = [0u8; 32];
    rp_id_hash.copy_from_slice(&input[0..32]);
    let signature_counter = u32::from_be_bytes([input[33], input[34], input[35], input[36]]);
    let mut aaguid = [0u8; 16];
    aaguid.copy_from_slice(&input[37..53]);
    let credential_id = input[55..55 + credential_len].to_vec();
    Ok(CtapRegistrationAuthDataHeader {
        rp_id_hash,
        flags,
        signature_counter,
        aaguid,
        credential_id,
        public_key_and_extensions_offset: 55 + credential_len,
    })
}

/// USB HID report descriptor short item category (`src/hid-short-items.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HidShortItemType {
    Main,
    Global,
    Local,
}

/// Tokenized USB HID report descriptor short item (`src/hid-short-items.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HidShortItem {
    pub offset: usize,
    pub header: u8,
    pub item_type: HidShortItemType,
    pub tag: u8,
    pub data: Vec<u8>,
}

/// Tokenize USB HID short items with byte/item bounds (`src/hid-short-items.ts`).
pub fn tokenize_hid_short_items(
    bytes: &[u8],
    max_bytes: usize,
    max_items: usize,
) -> Result<Vec<HidShortItem>, String> {
    if !(1..=4096).contains(&max_bytes) || !(1..=4096).contains(&max_items) {
        return Err("Invalid HID short-item input.".to_owned());
    }
    if bytes.len() > max_bytes {
        return Err("HID descriptor byte limit exceeded.".to_owned());
    }
    let mut items = Vec::new();
    let mut offset = 0usize;
    while offset < bytes.len() {
        if items.len() >= max_items {
            return Err("HID item count limit exceeded.".to_owned());
        }
        let header = bytes[offset];
        let tag = header >> 4;
        if tag == 15 {
            return Err("Long HID items are unsupported.".to_owned());
        }
        let item_type = match (header >> 2) & 3 {
            0 => HidShortItemType::Main,
            1 => HidShortItemType::Global,
            2 => HidShortItemType::Local,
            _ => return Err("Reserved HID item types are unsupported.".to_owned()),
        };
        let size = match header & 3 {
            0 => 0usize,
            1 => 1usize,
            2 => 2usize,
            _ => 4usize,
        };
        if bytes.len() - offset - 1 < size {
            return Err("Invalid HID short-item input.".to_owned());
        }
        let data = bytes[offset + 1..offset + 1 + size].to_vec();
        items.push(HidShortItem {
            offset,
            header,
            item_type,
            tag,
            data,
        });
        offset += 1 + size;
    }
    Ok(items)
}

/// Decoded FIDO HID keepalive or error control frame (`src/fido-hid-response-control.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FidoHidResponseControl {
    Keepalive {
        channel: [u8; 4],
        code: u8,
        status: &'static str,
    },
    Error {
        channel: [u8; 4],
        code: u8,
        error: &'static str,
    },
}

/// Decode a FIDO HID keepalive (`0x3b`) or error (`0x3f`) response control payload
/// (`src/fido-hid-response-control.ts`).
pub fn decode_fido_hid_response_control(
    channel: [u8; 4],
    command: u8,
    payload: &[u8],
) -> Result<FidoHidResponseControl, String> {
    if (command != 0x3b && command != 0x3f)
        || channel == [0, 0, 0, 0]
        || channel == [0xff, 0xff, 0xff, 0xff]
        || payload.len() != 1
    {
        return Err("Invalid FIDO HID response control input.".to_owned());
    }
    let code = payload[0];
    if command == 0x3b {
        let status = match code {
            1 => "STATUS_PROCESSING",
            2 => "STATUS_UPNEEDED",
            _ => "unknown",
        };
        return Ok(FidoHidResponseControl::Keepalive {
            channel,
            code,
            status,
        });
    }
    let error = match code {
        0x01 => "ERR_INVALID_CMD",
        0x02 => "ERR_INVALID_PAR",
        0x03 => "ERR_INVALID_LEN",
        0x04 => "ERR_INVALID_SEQ",
        0x05 => "ERR_MSG_TIMEOUT",
        0x06 => "ERR_CHANNEL_BUSY",
        0x0a => "ERR_LOCK_REQUIRED",
        0x0b => "ERR_INVALID_CHANNEL",
        0x7f => "ERR_OTHER",
        _ => "unknown",
    };
    Ok(FidoHidResponseControl::Error {
        channel,
        code,
        error,
    })
}

/// Decoded FIDO HID channel allocation (`CTAPHID_INIT`) response (`src/fido-hid-allocation.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FidoHidAllocation {
    pub channel: [u8; 4],
    pub protocol_version: u8,
    pub device_version: (u8, u8, u8),
    pub capabilities: u8,
    pub wink: bool,
    pub cbor: bool,
    pub msg: bool,
    pub extensions: Vec<u8>,
}

/// Encode a FIDO HID broadcast allocation request (`0x06`) (`src/fido-hid-allocation.ts`).
pub fn encode_fido_hid_allocation_request(
    nonce: [u8; 8],
    report_bytes: usize,
) -> Result<Vec<Vec<u8>>, String> {
    encode_fido_hid_message([0xff, 0xff, 0xff, 0xff], 0x06, &nonce, report_bytes)
}

/// Decode a FIDO HID broadcast allocation response (`0x06`) (`src/fido-hid-allocation.ts`).
pub fn decode_fido_hid_allocation_response(
    channel: [u8; 4],
    command: u8,
    payload: &[u8],
    expected_nonce: [u8; 8],
) -> Result<Option<FidoHidAllocation>, String> {
    let max_payload = fido_hid_maximum_payload(64)?;
    if channel != [0xff, 0xff, 0xff, 0xff]
        || command != 0x06
        || payload.len() < 17
        || payload.len() > max_payload
    {
        return Err("Invalid FIDO HID allocation input.".to_owned());
    }
    if payload[0..8] != expected_nonce {
        return Ok(None);
    }
    let assigned = [payload[8], payload[9], payload[10], payload[11]];
    if assigned == [0, 0, 0, 0] || assigned == [0xff, 0xff, 0xff, 0xff] {
        return Err("Invalid FIDO HID allocation input.".to_owned());
    }
    let capabilities = payload[16];
    Ok(Some(FidoHidAllocation {
        channel: assigned,
        protocol_version: payload[12],
        device_version: (payload[13], payload[14], payload[15]),
        capabilities,
        wink: (capabilities & 0x01) != 0,
        cbor: (capabilities & 0x04) != 0,
        msg: (capabilities & 0x08) == 0,
        extensions: payload[17..].to_vec(),
    }))
}

/// Reassembled multi-packet FIDO HID message (`src/fido-hid-message.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FidoHidMessage {
    pub channel: [u8; 4],
    pub command: u8,
    pub payload: Vec<u8>,
}

/// Stateful multi-packet FIDO HID report assembler (`src/fido-hid-message.ts`).
#[derive(Debug, Clone)]
pub struct FidoHidMessageAssembler {
    channel: [u8; 4],
    report_bytes: usize,
    maximum_payload: usize,
    payload: Option<Vec<u8>>,
    command: u8,
    next_sequence: u8,
    closed: bool,
}

impl FidoHidMessageAssembler {
    pub fn new(channel: [u8; 4], report_bytes: usize) -> Result<Self, String> {
        if channel == [0, 0, 0, 0] {
            return Err("Invalid FIDO HID packet input.".to_owned());
        }
        let maximum_payload = fido_hid_maximum_payload(report_bytes)?;
        Ok(Self {
            channel,
            report_bytes,
            maximum_payload,
            payload: None,
            command: 0,
            next_sequence: 0,
            closed: false,
        })
    }

    pub fn accept(&mut self, report: &[u8]) -> Result<Option<FidoHidMessage>, String> {
        if self.closed {
            return Err("FIDO HID message assembler closed".to_owned());
        }
        let packet = match decode_fido_hid_packet(report, self.report_bytes) {
            Ok(p) => p,
            Err(e) => {
                self.close();
                return Err(e);
            }
        };
        match packet {
            FidoHidPacket::Initialization {
                channel,
                command,
                payload_length,
                data,
            } => {
                if channel != self.channel {
                    return Ok(None);
                }
                if self.payload.is_some() {
                    self.close();
                    return Err("Invalid FIDO HID message packet sequence".to_owned());
                }
                if payload_length > self.maximum_payload {
                    self.close();
                    return Err("FIDO HID message payload limit exceeded".to_owned());
                }
                self.command = command;
                let mut buf = Vec::with_capacity(payload_length);
                let take = data.len().min(payload_length);
                buf.extend_from_slice(&data[..take]);
                if buf.len() == payload_length {
                    let msg = FidoHidMessage {
                        channel: self.channel,
                        command: self.command,
                        payload: buf,
                    };
                    self.close();
                    return Ok(Some(msg));
                }
                self.payload = Some(buf);
                self.next_sequence = 0;
                Ok(None)
            }
            FidoHidPacket::Continuation {
                channel,
                sequence,
                data,
            } => {
                if channel != self.channel {
                    return Ok(None);
                }
                let Some(buf) = self.payload.as_mut() else {
                    self.close();
                    return Err("FIDO HID message requires an initialization packet".to_owned());
                };
                if sequence != self.next_sequence {
                    self.close();
                    return Err("Invalid FIDO HID message packet sequence".to_owned());
                }
                self.next_sequence = self.next_sequence.wrapping_add(1);
                let remaining = buf.capacity() - buf.len();
                let take = data.len().min(remaining);
                buf.extend_from_slice(&data[..take]);
                if buf.len() == buf.capacity() {
                    let completed = self.payload.take().unwrap_or_default();
                    let msg = FidoHidMessage {
                        channel: self.channel,
                        command: self.command,
                        payload: completed,
                    };
                    self.close();
                    return Ok(Some(msg));
                }
                Ok(None)
            }
        }
    }

    pub fn close(&mut self) {
        self.closed = true;
        self.payload = None;
        self.command = 0;
        self.next_sequence = 0;
    }
}

/// Prepend the report ID byte for Linux `hidraw` output reports (`src/linux-hidraw-reports.ts`).
pub fn encode_linux_hidraw_output_report(
    report: &[u8],
    report_bytes: usize,
    report_id: u8,
) -> Result<Vec<u8>, String> {
    fido_hid_maximum_payload(report_bytes)
        .map_err(|_| "Invalid Linux hidraw report input.".to_owned())?;
    if report.len() != report_bytes {
        return Err("Invalid Linux hidraw report input.".to_owned());
    }
    let mut out = Vec::with_capacity(report_bytes + 1);
    out.push(report_id);
    out.extend_from_slice(report);
    Ok(out)
}

/// Strip and validate the optional report ID byte from Linux `hidraw` input reports (`src/linux-hidraw-reports.ts`).
pub fn decode_linux_hidraw_input_report(
    bytes: &[u8],
    report_bytes: usize,
    report_id: u8,
) -> Result<Vec<u8>, String> {
    fido_hid_maximum_payload(report_bytes)
        .map_err(|_| "Invalid Linux hidraw report input.".to_owned())?;
    let offset = usize::from(report_id != 0);
    if bytes.len() != report_bytes + offset {
        return Err("Invalid Linux hidraw report input.".to_owned());
    }
    if offset != 0 && bytes[0] != report_id {
        return Err("Invalid Linux hidraw report input.".to_owned());
    }
    Ok(bytes[offset..].to_vec())
}

/// Step an `<input>` value (`stepUp` / `stepDown`) across `number`, `range`, `date`, `month`,
/// `week`, `time`, and `datetime-local` types (`src/input-stepping.ts`).
#[allow(clippy::too_many_arguments)]
pub fn step_input_value(
    input_type: &str,
    raw: &str,
    min_attr: Option<&str>,
    max_attr: Option<&str>,
    step_attr: Option<&str>,
    default_value_attr: Option<&str>,
    direction: i32,
    count: i32,
) -> Result<Option<String>, String> {
    let Some(InputLimits {
        minimum,
        maximum,
        base,
        interval: Some(interval),
    }) = input_limits(
        input_type,
        min_attr,
        max_attr,
        step_attr,
        default_value_attr,
    )
    else {
        return Err("This input does not have an allowed value step".to_owned());
    };
    if let (Some(min_v), Some(max_v)) = (minimum, maximum)
        && min_v > max_v
    {
        return Ok(None);
    }
    let current_num = input_value_as_number(input_type, raw);
    let invalid = current_num.is_nan();
    let current = if invalid { 0.0 } else { current_num };
    let total_steps = f64::from(count) * f64::from(direction);
    if !interval.is_finite() || interval <= 0.0 {
        return Ok(None);
    }
    // Calculate on the decimal grid when it fits in binary64's integer precision.
    // This keeps, for example, 1.2 - 0.3 at 0.9 when serialized.
    let decimals = |value: f64| {
        if value.fract() == 0.0 {
            return 0;
        }
        let repr = value.to_string();
        repr.split_once('.')
            .map_or(0, |(_, tail)| tail.len() as i32)
    };
    let values = [
        base,
        current,
        interval,
        minimum.unwrap_or(0.0),
        maximum.unwrap_or(0.0),
    ];
    let scale = 10_f64.powi(values.iter().copied().map(decimals).max().unwrap_or(0));
    let scaled = values
        .iter()
        .all(|v| (v * scale).abs() < (1_u64 << 52) as f64);
    let units = |v: f64| if scaled { (v * scale).round() } else { v };
    let origin = units(base);
    let spacing = units(interval);
    let index = |v: f64| (units(v) - origin) / spacing;
    let pos = index(current);
    let mut next = if pos.fract() == 0.0 {
        pos + total_steps
    } else if direction > 0 {
        pos.ceil()
    } else {
        pos.floor()
    };
    let first = minimum.map_or(f64::NEG_INFINITY, |m| index(m).ceil());
    let last = maximum.map_or(f64::INFINITY, |m| index(m).floor());
    if first > last {
        return Ok(None);
    }
    next = next.clamp(first, last);
    let target = (origin + next * spacing) / if scaled { scale } else { 1.0 };
    if !target.is_finite()
        || (!invalid
            && ((total_steps >= 0.0 && target < current)
                || (total_steps <= 0.0 && target > current)))
    {
        return Ok(None);
    }
    input_number_value(input_type, target).map(Some)
}

/// Compute the next `<input type="range">` value for a keyboard navigation key (`src/range-keyboard.ts`).
#[must_use]
pub fn range_keyboard_value(
    raw: &str,
    min_attr: Option<&str>,
    max_attr: Option<&str>,
    step_attr: Option<&str>,
    key: &str,
) -> String {
    let min_val = min_attr
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|n| n.is_finite())
        .unwrap_or(0.0);
    let max_val = max_attr
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|n| n.is_finite())
        .unwrap_or(100.0);
    let default_mid = if max_val < min_val {
        min_val
    } else {
        min_val + (max_val - min_val) * 0.5
    };
    let current = raw
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
        .unwrap_or(default_mid)
        .clamp(min_val, max_val.max(min_val));
    if max_val <= min_val {
        return format_number_clean(current);
    }
    let step_any = step_attr.is_some_and(|s| s.trim().eq_ignore_ascii_case("any"));
    let step = if step_any {
        (max_val - min_val) / 100.0
    } else {
        step_attr
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|n| *n > 0.0 && n.is_finite())
            .unwrap_or(1.0)
    };
    let mult = match key {
        "ArrowRight" | "ArrowUp" => 1.0,
        "ArrowLeft" | "ArrowDown" => -1.0,
        "PageUp" => 10.0,
        "PageDown" => -10.0,
        "Home" => return format_number_clean(min_val),
        "End" => {
            let last = if step_any {
                max_val
            } else {
                max_val - ((max_val - min_val) % step + step) % step
            };
            return format_number_clean(last);
        }
        _ => return format_number_clean(current),
    };
    let next = (current + mult * step).clamp(min_val, max_val);
    format_number_clean(next)
}

fn format_number_clean(val: f64) -> String {
    if (val.fract()).abs() < 1e-9 {
        format!("{}", val.round() as i64)
    } else {
        format!("{val}")
    }
}

/// Single document match from a Pagefind CBOR search (`src/source-pagefind.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PagefindSourceSearchMatch {
    pub document_id: usize,
    pub fragment_hash: String,
    pub word_count: u64,
}

/// Result of a Pagefind CBOR source chunk search (`src/source-pagefind.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PagefindSourceSearchResult {
    pub version: &'static str,
    pub total_documents: usize,
    pub terms: Vec<String>,
    pub missing_terms: Vec<String>,
    pub total_matches: usize,
    pub truncated: bool,
    pub results: Vec<PagefindSourceSearchMatch>,
}

/// Search Pagefind 1.5.2 CBOR metadata and index chunks for literal stored terms (`src/source-pagefind.ts`).
pub fn search_pagefind_cbor_chunks(
    metadata_bytes: &[u8],
    chunks: &[(&str, &[u8])],
    terms: &[&str],
    limit: usize,
) -> Result<PagefindSourceSearchResult, String> {
    if !(1..=100).contains(&limit)
        || terms.is_empty()
        || terms.len() > 32
        || chunks.is_empty()
        || chunks.len() > 16
    {
        return Err("Invalid Pagefind source input.".to_owned());
    }
    let meta = decode_source_cbor(metadata_bytes)?;
    let SourceCborValue::Array { items: fields, .. } = meta else {
        return Err("Invalid Pagefind source input.".to_owned());
    };
    if fields.len() != 6 {
        return Err("Invalid Pagefind source input.".to_owned());
    }
    let SourceCborValue::Text { value: ver, .. } = &fields[0] else {
        return Err("Invalid Pagefind source input.".to_owned());
    };
    if ver != "1.5.2" {
        return Err("Unsupported Pagefind source version.".to_owned());
    }
    let SourceCborValue::Array {
        items: doc_items, ..
    } = &fields[1]
    else {
        return Err("Invalid Pagefind source input.".to_owned());
    };
    let mut documents = Vec::with_capacity(doc_items.len());
    for item in doc_items {
        let SourceCborValue::Array { items: pair, .. } = item else {
            return Err("Invalid Pagefind source input.".to_owned());
        };
        if pair.len() != 2 {
            return Err("Invalid Pagefind source input.".to_owned());
        }
        let (
            SourceCborValue::Text { value: hash, .. },
            SourceCborValue::Unsigned { value: words, .. },
        ) = (&pair[0], &pair[1])
        else {
            return Err("Invalid Pagefind source input.".to_owned());
        };
        documents.push((hash.clone(), *words));
    }
    let mut memberships: std::collections::BTreeMap<String, std::collections::BTreeSet<usize>> =
        std::collections::BTreeMap::new();
    for &t in terms {
        memberships.insert(t.to_owned(), std::collections::BTreeSet::new());
    }
    let mut observed = std::collections::BTreeSet::new();
    for (_, chunk_bytes) in chunks {
        let root = decode_source_cbor(chunk_bytes)?;
        let SourceCborValue::Array {
            items: root_items, ..
        } = root
        else {
            return Err("Invalid Pagefind source input.".to_owned());
        };
        if root_items.len() != 1 {
            return Err("Invalid Pagefind source input.".to_owned());
        }
        let SourceCborValue::Array { items: records, .. } = &root_items[0] else {
            return Err("Invalid Pagefind source input.".to_owned());
        };
        for rec in records {
            let SourceCborValue::Array {
                items: rec_fields, ..
            } = rec
            else {
                return Err("Invalid Pagefind source input.".to_owned());
            };
            if rec_fields.len() != 3 {
                return Err("Invalid Pagefind source input.".to_owned());
            }
            let SourceCborValue::Text { value: term, .. } = &rec_fields[0] else {
                return Err("Invalid Pagefind source input.".to_owned());
            };
            let SourceCborValue::Array {
                items: postings, ..
            } = &rec_fields[1]
            else {
                return Err("Invalid Pagefind source input.".to_owned());
            };
            if let Some(set) = memberships.get_mut(term) {
                observed.insert(term.clone());
                let mut doc_id = 0usize;
                for post in postings {
                    let SourceCborValue::Array {
                        items: p_fields, ..
                    } = post
                    else {
                        return Err("Invalid Pagefind source input.".to_owned());
                    };
                    if p_fields.len() != 3 {
                        return Err("Invalid Pagefind source input.".to_owned());
                    }
                    let SourceCborValue::Unsigned { value: delta, .. } = p_fields[0] else {
                        return Err("Invalid Pagefind source input.".to_owned());
                    };
                    doc_id += delta as usize;
                    if doc_id >= documents.len() {
                        return Err("Invalid Pagefind source input.".to_owned());
                    }
                    set.insert(doc_id);
                }
            }
        }
    }
    let missing_terms: Vec<String> = terms
        .iter()
        .filter(|&&t| !observed.contains(t))
        .map(|&t| t.to_owned())
        .collect();
    let mut results = Vec::new();
    let mut total_matches = 0usize;
    for (doc_id, (hash, word_count)) in documents.iter().enumerate() {
        if memberships.values().all(|set| set.contains(&doc_id)) {
            total_matches += 1;
            if results.len() < limit {
                results.push(PagefindSourceSearchMatch {
                    document_id: doc_id,
                    fragment_hash: hash.clone(),
                    word_count: *word_count,
                });
            }
        }
    }
    Ok(PagefindSourceSearchResult {
        version: "1.5.2",
        total_documents: documents.len(),
        terms: terms.iter().map(|&t| t.to_owned()).collect(),
        missing_terms,
        total_matches,
        truncated: total_matches > results.len(),
        results,
    })
}

/// Direction of a chunked browser state transfer (`src/state-transfer.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateTransferDirection {
    Import,
    Export,
}

/// Metadata snapshot of an active browser state transfer (`src/state-transfer.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateTransferInfo {
    pub id: String,
    pub direction: StateTransferDirection,
    pub bytes: usize,
    pub received_bytes: usize,
}

/// Chunked browser state import/export transfer buffer (`src/state-transfer.ts`).
#[derive(Debug, Clone)]
pub struct StateTransferBuffer {
    info: StateTransferInfo,
    content: Vec<u8>,
    max_chunk_bytes: usize,
}

impl StateTransferBuffer {
    pub fn begin_import(
        id: &str,
        total_bytes: usize,
        max_chunk_bytes: usize,
    ) -> Result<Self, String> {
        if total_bytes == 0 || max_chunk_bytes == 0 {
            return Err("Invalid state transfer limits".to_owned());
        }
        Ok(Self {
            info: StateTransferInfo {
                id: id.to_owned(),
                direction: StateTransferDirection::Import,
                bytes: total_bytes,
                received_bytes: 0,
            },
            content: vec![0u8; total_bytes],
            max_chunk_bytes,
        })
    }

    pub fn append_chunk(
        &mut self,
        offset: usize,
        chunk: &[u8],
    ) -> Result<StateTransferInfo, String> {
        if self.info.direction != StateTransferDirection::Import {
            return Err("Invalid state transfer direction".to_owned());
        }
        if offset != self.info.received_bytes {
            return Err("State chunk offset is not the next import offset".to_owned());
        }
        if chunk.len() > self.max_chunk_bytes || offset + chunk.len() > self.info.bytes {
            return Err("State chunk exceeds the remaining import size".to_owned());
        }
        self.content[offset..offset + chunk.len()].copy_from_slice(chunk);
        self.info.received_bytes += chunk.len();
        Ok(self.info.clone())
    }

    pub fn commit_utf8(self) -> Result<String, String> {
        if self.info.received_bytes != self.info.bytes {
            return Err("State import is incomplete".to_owned());
        }
        String::from_utf8(self.content).map_err(|_| "Invalid state import JSON or UTF-8".to_owned())
    }
}

/// Kind of text-based semantic locator (`src/text-locator.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextTargetLocatorKind {
    Text,
    Label,
    Placeholder,
    AltText,
    Title,
}

/// Text-based semantic target locator specification (`src/text-locator.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextTargetLocator {
    pub kind: TextTargetLocatorKind,
    pub value: String,
    pub exact: bool,
}

/// Normalize text locator strings by stripping zero-width/soft-hyphen characters (`\u{200b}`, `\u{00ad}`)
/// and collapsing whitespace (`src/text-locator.ts`).
#[must_use]
pub fn normalize_text_locator_value(value: &str) -> String {
    let filtered: String = value
        .chars()
        .filter(|&c| c != '\u{200b}' && c != '\u{00ad}')
        .collect();
    filtered.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Evaluate whether `candidate` matches `locator` (`src/text-locator.ts`).
#[must_use]
pub fn matches_text_locator(locator: &TextTargetLocator, candidate: &str) -> bool {
    let normalize = matches!(
        locator.kind,
        TextTargetLocatorKind::Text | TextTargetLocatorKind::Label
    );
    let query = if normalize {
        normalize_text_locator_value(&locator.value)
    } else {
        locator.value.clone()
    };
    let actual = if normalize {
        normalize_text_locator_value(candidate)
    } else {
        candidate.to_owned()
    };
    if locator.exact {
        actual == query
    } else {
        actual.to_lowercase().contains(&query.to_lowercase())
    }
}

/// File size specification for a staged multi-file upload transfer (`src/upload-commands.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadTransferFileSpec {
    pub name: String,
    pub bytes: usize,
}

/// Stateful client progress tracker for multi-file staged uploads (`src/upload-commands.ts`).
#[derive(Debug, Clone)]
pub struct UploadClientProgressTracker {
    files: Vec<UploadTransferFileSpec>,
    file_index: usize,
    file_offset: usize,
    received_bytes: usize,
    total_bytes: usize,
}

impl UploadClientProgressTracker {
    #[must_use]
    pub fn new(files: Vec<UploadTransferFileSpec>) -> Self {
        let total_bytes = files.iter().map(|f| f.bytes).sum();
        let mut file_index = 0;
        while file_index < files.len() && files[file_index].bytes == 0 {
            file_index += 1;
        }
        Self {
            files,
            file_index,
            file_offset: 0,
            received_bytes: 0,
            total_bytes,
        }
    }

    #[must_use]
    pub const fn progress(&self) -> (usize, usize, usize, usize) {
        (
            self.file_index,
            self.file_offset,
            self.received_bytes,
            self.total_bytes,
        )
    }

    pub fn write_chunk(
        &mut self,
        file: usize,
        offset: usize,
        chunk_len: usize,
    ) -> Result<(usize, usize, usize), String> {
        if file != self.file_index
            || offset != self.file_offset
            || file >= self.files.len()
            || offset + chunk_len > self.files[file].bytes
        {
            return Err("Upload client chunk is out of order".to_owned());
        }
        let mut next_index = file;
        let mut next_offset = offset + chunk_len;
        while next_index < self.files.len() && next_offset == self.files[next_index].bytes {
            next_index += 1;
            next_offset = 0;
        }
        self.file_index = next_index;
        self.file_offset = next_offset;
        self.received_bytes += chunk_len;
        Ok((self.file_index, self.file_offset, self.received_bytes))
    }

    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.received_bytes == self.total_bytes && self.file_index == self.files.len()
    }
}

/// Checks whether a CLI/session command is allowed during confidential secret entry (`src/secret-commands.ts`).
#[must_use]
pub fn allows_confidential_action(command: &str) -> bool {
    matches!(
        command,
        "fill-secret"
            | "fill"
            | "type"
            | "click"
            | "press"
            | "check"
            | "uncheck"
            | "select"
            | "hover"
            | "goto"
            | "go-back"
            | "go-forward"
            | "reload"
    )
}

/// Returns the canonical redacted error message for confidential secret command failures (`src/secret-commands.ts`).
#[must_use]
pub const fn confidential_failure_message() -> &'static str {
    "Confidential command did not complete; details withheld"
}

/// Secret provider origin binding specification (`src/secret-providers.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretBinding {
    pub name: String,
    pub provider: String,
    pub key: String,
    pub origins: Vec<String>,
}

/// Secret broker configuration (`src/secret-providers.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretBrokerConfig {
    pub providers: Vec<String>,
    pub bindings: Vec<SecretBinding>,
}

fn is_valid_secret_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() && first != '_' {
        return false;
    }
    if name.len() > 64 {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn is_literal_https_origin(origin: &str) -> bool {
    if origin.len() > 2048 || origin.contains('*') || !origin.starts_with("https://") {
        return false;
    }
    let rest = &origin["https://".len()..];
    if rest.is_empty()
        || rest.contains('/')
        || rest.contains('@')
        || rest.contains('?')
        || rest.contains('#')
    {
        return false;
    }
    true
}

/// Validates a `SecretBrokerConfig` against provider/binding/origin security bounds (`src/secret-providers.ts`).
pub fn validate_secret_broker_config(config: &SecretBrokerConfig) -> Result<(), &'static str> {
    if config.providers.len() > 1024 || config.bindings.len() > 1024 {
        return Err("Invalid secret configuration");
    }
    for provider in &config.providers {
        if !is_valid_secret_identifier(provider) {
            return Err("Invalid secret configuration");
        }
    }
    for binding in &config.bindings {
        if !is_valid_secret_identifier(&binding.name)
            || !config.providers.contains(&binding.provider)
            || binding.key.is_empty()
            || binding.key.len() > 1024
            || binding.key.chars().any(char::is_control)
            || binding.origins.is_empty()
            || binding.origins.len() > 64
            || !binding.origins.iter().all(|o| is_literal_https_origin(o))
        {
            return Err("Invalid secret configuration");
        }
    }
    Ok(())
}

/// Checks whether a `secret:<name>` reference is allowed for the given HTTPS origin (`src/secret-providers.ts`).
#[must_use]
pub fn secret_broker_allows(config: &SecretBrokerConfig, reference: &str, origin: &str) -> bool {
    let Some(name) = reference.strip_prefix("secret:") else {
        return false;
    };
    if !is_valid_secret_identifier(name) || !is_literal_https_origin(origin) {
        return false;
    }
    config
        .bindings
        .iter()
        .find(|b| b.name == name)
        .is_some_and(|b| b.origins.iter().any(|o| o == origin))
}

/// Validated file upload target descriptor (`src/upload-protocol.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadTargetSpec {
    pub document_id: String,
    pub reference: String,
    pub version: u64,
}

fn is_lowercase_hex_uuid(value: &str) -> bool {
    let parts: Vec<&str> = value.split('-').collect();
    if parts.len() != 5 {
        return false;
    }
    let lengths = [8, 4, 4, 4, 12];
    parts.iter().zip(lengths.iter()).all(|(part, &len)| {
        part.len() == len && part.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
    })
}

/// Validates an upload session identifier (`src/upload-protocol.ts`).
pub fn validate_upload_session_id(value: &str) -> Result<(), &'static str> {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return Err("Invalid upload session");
    };
    if !first.is_ascii_alphanumeric()
        || value.len() > 64
        || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err("Invalid upload session");
    }
    Ok(())
}

/// Validates an upload document UUID identity (`src/upload-protocol.ts`).
pub fn validate_upload_document_id(value: &str) -> Result<(), &'static str> {
    if !is_lowercase_hex_uuid(value) {
        return Err("Invalid upload document identity");
    }
    Ok(())
}

/// Validates an `upload-<uuid>` transfer identity (`src/upload-protocol.ts`).
pub fn validate_upload_transfer_id(value: &str) -> Result<(), &'static str> {
    let Some(uuid) = value.strip_prefix("upload-") else {
        return Err("Invalid upload transfer identity");
    };
    if !is_lowercase_hex_uuid(uuid) {
        return Err("Invalid upload transfer identity");
    }
    Ok(())
}

/// Validates an upload target (`document_id`, `reference`, `version`) (`src/upload-protocol.ts`).
pub fn validate_upload_target(
    document_id: &str,
    reference: &str,
    version: u64,
) -> Result<UploadTargetSpec, &'static str> {
    validate_upload_document_id(document_id)?;
    let Some(digits) = reference.strip_prefix('e') else {
        return Err("Invalid upload element reference");
    };
    if digits.is_empty()
        || digits.len() > 16
        || digits.starts_with('0')
        || !digits.chars().all(|c| c.is_ascii_digit())
    {
        return Err("Invalid upload element reference");
    }
    Ok(UploadTargetSpec {
        document_id: document_id.to_owned(),
        reference: reference.to_owned(),
        version,
    })
}

/// Validated trace review accessibility snapshot entry (`src/trace-review.ts` & `src/trace-view.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceReviewEntry {
    pub reference: String,
    pub role: String,
    pub name: String,
    pub depth: u32,
}

/// Validated trace review snapshot frame (`src/trace-review.ts` & `src/trace-view.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceReviewSnapshot {
    pub document: String,
    pub scope: String,
    pub revision: u64,
    pub truncated: bool,
    pub entries: Vec<TraceReviewEntry>,
}

/// Validates a trace review snapshot against reference uniqueness and length limits (`src/trace-review.ts`).
pub fn validate_trace_review_snapshot(snapshot: &TraceReviewSnapshot) -> Result<(), &'static str> {
    if snapshot.document.is_empty()
        || snapshot.document.len() > 128
        || snapshot.scope.is_empty()
        || snapshot.scope.len() > 128
        || snapshot.entries.len() > 256
    {
        return Err("Invalid or unsupported trace review data");
    }
    let mut seen = std::collections::HashSet::new();
    for entry in &snapshot.entries {
        if entry.reference.is_empty()
            || entry.reference.len() > 128
            || entry.role.len() > 128
            || entry.name.len() > 256
            || entry.depth > 1024
            || !seen.insert(entry.reference.as_str())
        {
            return Err("Invalid or unsupported trace review data");
        }
    }
    Ok(())
}

/// Decoded CTAP registration authenticator data (`src/ctap-registration-authenticator-data.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CtapRegistrationAuthenticatorData {
    pub rp_id_hash: [u8; 32],
    pub flags: u8,
    pub signature_counter: u32,
    pub aaguid: [u8; 16],
    pub credential_id: Vec<u8>,
    pub credential_public_key: CtapCredentialPublicKey,
    pub credential_public_key_bytes: Vec<u8>,
}

/// Decodes CTAP registration authenticator data (`src/ctap-registration-authenticator-data.ts`).
pub fn decode_ctap_registration_authenticator_data(
    input: &[u8],
) -> Result<CtapRegistrationAuthenticatorData, &'static str> {
    if input.len() < 55 {
        return Err("Invalid CTAP registration authenticator data.");
    }
    let flags = input[32];
    if (flags & 0x40) == 0 || (flags & 0x18) == 0x10 || (flags & 0x80) != 0 {
        return Err("Invalid CTAP registration authenticator data.");
    }
    let credential_length = u16::from_be_bytes([input[53], input[54]]) as usize;
    if credential_length > 1023 {
        return Err("CTAP registration authenticator data limit exceeded.");
    }
    if credential_length == 0 || input.len() <= 55 + credential_length {
        return Err("Invalid CTAP registration authenticator data.");
    }
    let key_start = 55 + credential_length;
    let key_bytes = &input[key_start..];
    let public_key = decode_ctap_credential_public_key(key_bytes)?;
    let mut rp_id_hash = [0u8; 32];
    rp_id_hash.copy_from_slice(&input[0..32]);
    let signature_counter = u32::from_be_bytes([input[33], input[34], input[35], input[36]]);
    let mut aaguid = [0u8; 16];
    aaguid.copy_from_slice(&input[37..53]);
    Ok(CtapRegistrationAuthenticatorData {
        rp_id_hash,
        flags,
        signature_counter,
        aaguid,
        credential_id: input[55..key_start].to_vec(),
        credential_public_key: public_key,
        credential_public_key_bytes: key_bytes.to_vec(),
    })
}

/// Projects an attestation object to `"none"` attestation unless it is a valid packed self-attestation (`src/passkey-none-attestation.ts`).
pub fn project_none_attestation_object(input: &[u8]) -> Result<Vec<u8>, &'static str> {
    let root = decode_ctap_cbor(input)?;
    let CtapCborValue::Map(entries) = root else {
        return Err("Invalid none attestation object");
    };
    if entries.len() != 3 {
        return Err("Invalid none attestation object");
    }
    let mut fmt: Option<String> = None;
    let mut auth_data: Option<Vec<u8>> = None;
    let mut att_stmt: Option<Vec<(CtapCborValue, CtapCborValue)>> = None;
    for (k, v) in entries {
        let CtapCborValue::Text(key) = k else {
            return Err("Invalid none attestation object");
        };
        match (key.as_str(), v) {
            ("fmt", CtapCborValue::Text(s)) => fmt = Some(s),
            ("authData", CtapCborValue::Bytes(b)) => auth_data = Some(b),
            ("attStmt", CtapCborValue::Map(m)) => att_stmt = Some(m),
            _ => return Err("Invalid none attestation object"),
        }
    }
    let fmt = fmt.ok_or("Invalid none attestation object")?;
    if fmt.is_empty() {
        return Err("Invalid none attestation object");
    }
    if fmt.len() > 64 {
        return Err("None attestation object exceeds limits");
    }
    let auth_data = auth_data.ok_or("Invalid none attestation object")?;
    let att_stmt = att_stmt.ok_or("Invalid none attestation object")?;
    let registration = decode_ctap_registration_authenticator_data(&auth_data)?;
    let has_x5c = att_stmt
        .iter()
        .any(|(k, _)| matches!(k, CtapCborValue::Text(s) if s == "x5c"));
    let retain = fmt == "packed" && registration.aaguid.iter().all(|&b| b == 0) && !has_x5c;
    if retain {
        let mut alg: Option<i64> = None;
        let mut sig: Option<Vec<u8>> = None;
        for (k, v) in &att_stmt {
            let CtapCborValue::Text(key) = k else {
                return Err("Unsupported none attestation object");
            };
            match (key.as_str(), v) {
                ("alg", CtapCborValue::Unsigned(n)) => alg = i64::try_from(*n).ok(),
                ("alg", CtapCborValue::Negative(n)) => alg = Some(*n),
                ("sig", CtapCborValue::Bytes(b)) => sig = Some(b.clone()),
                _ => return Err("Unsupported none attestation object"),
            }
        }
        let expected_alg = match &registration.credential_public_key {
            CtapCredentialPublicKey::Ec2 { algorithm, .. }
            | CtapCredentialPublicKey::Okp { algorithm, .. }
            | CtapCredentialPublicKey::Rsa { algorithm, .. } => *algorithm as i64,
        };
        if alg != Some(expected_alg) || sig.as_ref().is_none_or(|b| b.is_empty()) {
            return Err("Invalid none attestation object");
        }
        Ok(input.to_vec())
    } else {
        encode_ctap_cbor(&CtapCborValue::Map(vec![
            (
                CtapCborValue::Text("fmt".to_owned()),
                CtapCborValue::Text("none".to_owned()),
            ),
            (
                CtapCborValue::Text("authData".to_owned()),
                CtapCborValue::Bytes(auth_data),
            ),
            (
                CtapCborValue::Text("attStmt".to_owned()),
                CtapCborValue::Map(Vec::new()),
            ),
        ]))
    }
}

/// Maximum input/output code units for `page_btoa` and `page_atob` (`src/page-base64.ts`).
pub const PAGE_BASE64_MAX_CODE_UNITS: usize = 262_144;

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encodes a Latin-1 string into standard Base64 (`src/page-base64.ts`).
pub fn page_btoa(input: &str) -> Result<String, &'static str> {
    let chars: Vec<u16> = input.encode_utf16().collect();
    if chars.len() > PAGE_BASE64_MAX_CODE_UNITS {
        return Err("Base64 input exceeds its limit");
    }
    if chars.len().div_ceil(3) * 4 > PAGE_BASE64_MAX_CODE_UNITS {
        return Err("Base64 output exceeds its limit");
    }
    let mut output = String::with_capacity(chars.len().div_ceil(3) * 4);
    let mut offset = 0;
    while offset < chars.len() {
        let first = chars[offset];
        let second = if offset + 1 < chars.len() {
            chars[offset + 1]
        } else {
            0
        };
        let third = if offset + 2 < chars.len() {
            chars[offset + 2]
        } else {
            0
        };
        if first > 255 || second > 255 || third > 255 {
            return Err("Invalid base64 character or encoding");
        }
        output.push(BASE64_ALPHABET[(first >> 2) as usize] as char);
        output.push(BASE64_ALPHABET[(((first & 3) << 4) | (second >> 4)) as usize] as char);
        if offset + 1 < chars.len() {
            output.push(BASE64_ALPHABET[(((second & 15) << 2) | (third >> 6)) as usize] as char);
        } else {
            output.push('=');
        }
        if offset + 2 < chars.len() {
            output.push(BASE64_ALPHABET[(third & 63) as usize] as char);
        } else {
            output.push('=');
        }
        offset += 3;
    }
    Ok(output)
}

/// Decodes a standard Base64 string into a Latin-1 string (`src/page-base64.ts`).
pub fn page_atob(input: &str) -> Result<String, &'static str> {
    if input.encode_utf16().count() > PAGE_BASE64_MAX_CODE_UNITS {
        return Err("Base64 input exceeds its limit");
    }
    let mut cleaned: String = input
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' '))
        .collect();
    if cleaned.len().is_multiple_of(4) {
        if cleaned.ends_with("==") {
            cleaned.truncate(cleaned.len() - 2);
        } else if cleaned.ends_with('=') {
            cleaned.truncate(cleaned.len() - 1);
        }
    }
    if cleaned.len() % 4 == 1 {
        return Err("Invalid base64 character or encoding");
    }
    if (cleaned.len() * 6) / 8 > PAGE_BASE64_MAX_CODE_UNITS {
        return Err("Base64 output exceeds its limit");
    }
    let mut output = String::with_capacity((cleaned.len() * 6) / 8);
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for byte in cleaned.bytes() {
        let val = match byte {
            b'A'..=b'Z' => (byte - b'A') as u32,
            b'a'..=b'z' => (byte - b'a' + 26) as u32,
            b'0'..=b'9' => (byte - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            _ => return Err("Invalid base64 character or encoding"),
        };
        buffer = (buffer << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            let ch = ((buffer >> bits) & 0xff) as u8 as char;
            output.push(ch);
            buffer &= (1 << bits) - 1;
        }
    }
    Ok(output)
}

/// Canonical profile name for the native semantic research reader (`src/research-reader-info.ts`).
pub const RESEARCH_READER_PROFILE: &str = "native-semantic-reader-v1";

/// Research reader hidden-content visibility policy (`src/research-reader-info.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResearchReaderVisibilityPolicy {
    SourceHiddenV1,
    SourceHiddenInlineV1,
}

/// Validates a research reader visibility policy (`src/research-reader-info.ts`).
pub fn validate_research_reader_visibility_policy(
    value: Option<&str>,
) -> Result<Option<ResearchReaderVisibilityPolicy>, &'static str> {
    match value {
        None => Ok(None),
        Some("source-hidden-v1") => Ok(Some(ResearchReaderVisibilityPolicy::SourceHiddenV1)),
        Some("source-hidden-inline-v1") => {
            Ok(Some(ResearchReaderVisibilityPolicy::SourceHiddenInlineV1))
        }
        Some(_) => Err("Invalid reader visibility policy"),
    }
}

/// Returns the hidden-content semantics descriptor for a visibility policy (`src/research-reader-info.ts`).
#[must_use]
pub fn research_reader_hidden_content_semantics(
    policy: Option<ResearchReaderVisibilityPolicy>,
) -> Option<&'static str> {
    match policy {
        Some(ResearchReaderVisibilityPolicy::SourceHiddenInlineV1) => {
            Some("source-attributes-and-inline-display")
        }
        Some(ResearchReaderVisibilityPolicy::SourceHiddenV1) => Some("source-attributes"),
        None => None,
    }
}

/// Returns the markdown header notice for a research reader visibility policy (`src/research-reader-info.ts`).
#[must_use]
pub fn research_reader_notice_for(policy: Option<ResearchReaderVisibilityPolicy>) -> &'static str {
    match policy {
        Some(ResearchReaderVisibilityPolicy::SourceHiddenInlineV1) => {
            "# Partial research reader: scripts/styles/SVG/MathML omitted; forms inert; hidden/aria-hidden/inert and inline display:none subtrees omitted"
        }
        Some(ResearchReaderVisibilityPolicy::SourceHiddenV1) => {
            "# Partial research reader: scripts/styles/SVG/MathML omitted; forms inert; hidden/aria-hidden/inert subtrees omitted"
        }
        None => {
            "# Partial research reader: scripts/styles/SVG/MathML omitted; forms inert; hidden-content semantics ignored"
        }
    }
}

/// Single JSON-LD `isAccessibleForFree` declaration entry (`src/research-source-access.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResearchSourceAccessEntry {
    pub offset: usize,
    pub path: String,
    pub is_accessible_for_free: bool,
}

/// Aggregated JSON-LD free-access declarations for a document (`src/research-source-access.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResearchSourceAccess {
    pub kind: &'static str,
    pub scope: &'static str,
    pub partial: bool,
    pub verified: bool,
    pub truncated: bool,
    pub entries: Vec<ResearchSourceAccessEntry>,
}

/// Collector for JSON-LD `isAccessibleForFree` declarations (`src/research-source-access.ts`).
#[derive(Debug, Default)]
pub struct ResearchSourceAccessCollector {
    blocks: usize,
    units: usize,
    truncated: bool,
    entries: Vec<ResearchSourceAccessEntry>,
}

impl ResearchSourceAccessCollector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_jsonld_block(&mut self, json_block: &str, offset: usize) {
        self.blocks += 1;
        let block_units = json_block.encode_utf16().count();
        self.units += block_units;
        if self.blocks > 8 || block_units > 65_536 || self.units > 262_144 {
            self.truncated = true;
            return;
        }
        let has_schema_ctx =
            json_block.contains("http://schema.org") || json_block.contains("https://schema.org");
        if !has_schema_ctx || !json_block.contains("\"isAccessibleForFree\"") {
            return;
        }
        if let Some(pos) = json_block.find("\"isAccessibleForFree\"") {
            let after = &json_block[pos + "\"isAccessibleForFree\"".len()..];
            let trimmed = after.trim_start_matches([' ', '\t', '\r', '\n', ':']);
            let lower = trimmed.to_ascii_lowercase();
            let parsed = if lower.starts_with("true") || lower.starts_with("\"true\"") {
                Some(true)
            } else if lower.starts_with("false") || lower.starts_with("\"false\"") {
                Some(false)
            } else {
                None
            };
            if let Some(val) = parsed {
                if self.entries.len() < 16 {
                    self.entries.push(ResearchSourceAccessEntry {
                        offset,
                        path: "$".to_owned(),
                        is_accessible_for_free: val,
                    });
                } else {
                    self.truncated = true;
                }
            }
        }
    }

    #[must_use]
    pub fn finish(self) -> Option<ResearchSourceAccess> {
        if self.entries.is_empty() {
            None
        } else {
            Some(ResearchSourceAccess {
                kind: "jsonld-free-access-declarations-v1",
                scope: "document-source",
                partial: true,
                verified: false,
                truncated: self.truncated,
                entries: self.entries,
            })
        }
    }
}

/// Storage mutation event queued for cross-document broadcast (`src/storage-events.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageEventRecord {
    pub kind: String,
    pub key: Option<String>,
    pub old_value: Option<String>,
    pub new_value: Option<String>,
    pub url: String,
    pub origin: String,
    pub tab_id: String,
    pub source_document_id: u64,
}

/// Bounded limits for `PageStorageEventQueue` (`src/storage-events.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageStorageEventQueueLimits {
    pub max_documents: usize,
    pub max_pending: usize,
    pub max_pending_bytes: usize,
    pub max_events: usize,
}

impl Default for PageStorageEventQueueLimits {
    fn default() -> Self {
        Self {
            max_documents: 256,
            max_pending: 128,
            max_pending_bytes: 1_048_576,
            max_events: 4096,
        }
    }
}

/// Telemetry metrics for `PageStorageEventQueue` (`src/storage-events.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageStorageEventMetrics {
    pub accepted: usize,
    pub delivered: usize,
    pub canceled: usize,
    pub dropped: usize,
    pub retained_bytes: usize,
    pub peak_bytes: usize,
}

#[derive(Debug, Clone)]
struct StorageEventRecipient {
    document_id: u64,
    tab_id: String,
    origin: String,
}

#[derive(Debug, Clone)]
struct QueuedStorageNotification {
    recipient_document_id: u64,
    event: StorageEventRecord,
    bytes: usize,
}

/// Bounded storage event broadcast queue across same-origin documents (`src/storage-events.ts`).
#[derive(Debug, Clone)]
pub struct PageStorageEventQueue {
    limits: PageStorageEventQueueLimits,
    recipients: Vec<StorageEventRecipient>,
    queue: Vec<QueuedStorageNotification>,
    accepted: usize,
    delivered: usize,
    canceled: usize,
    dropped: usize,
    retained_bytes: usize,
    peak_bytes: usize,
}

impl PageStorageEventQueue {
    pub fn new(limits: PageStorageEventQueueLimits) -> Result<Self, &'static str> {
        if limits.max_documents == 0
            || limits.max_documents > 256
            || limits.max_pending == 0
            || limits.max_pending > 128
            || limits.max_pending_bytes == 0
            || limits.max_pending_bytes > 1_048_576
            || limits.max_events == 0
            || limits.max_events > 4096
        {
            return Err("Invalid storage event limits");
        }
        Ok(Self {
            limits,
            recipients: Vec::new(),
            queue: Vec::new(),
            accepted: 0,
            delivered: 0,
            canceled: 0,
            dropped: 0,
            retained_bytes: 0,
            peak_bytes: 0,
        })
    }

    pub fn register(
        &mut self,
        document_id: u64,
        tab_id: &str,
        origin: &str,
    ) -> Result<(), &'static str> {
        if tab_id.is_empty()
            || tab_id.len() > 64
            || origin.is_empty()
            || self.recipients.iter().any(|r| r.document_id == document_id)
        {
            return Err("Invalid storage event document");
        }
        if self.recipients.len() >= self.limits.max_documents {
            return Err("Storage event document limit exceeded");
        }
        self.recipients.push(StorageEventRecipient {
            document_id,
            tab_id: tab_id.to_owned(),
            origin: origin.to_owned(),
        });
        Ok(())
    }

    pub fn publish(&mut self, mutation: &StorageEventRecord) {
        let bytes = 64
            + 2 * (mutation.url.len()
                + mutation.key.as_ref().map_or(0, String::len)
                + mutation.old_value.as_ref().map_or(0, String::len)
                + mutation.new_value.as_ref().map_or(0, String::len));
        for recipient in &self.recipients {
            if recipient.document_id == mutation.source_document_id
                || recipient.origin != mutation.origin
                || (mutation.kind == "session" && recipient.tab_id != mutation.tab_id)
            {
                continue;
            }
            if self.accepted >= self.limits.max_events
                || self.queue.len() >= self.limits.max_pending
                || self.retained_bytes + bytes > self.limits.max_pending_bytes
            {
                self.dropped += 1;
                continue;
            }
            self.queue.push(QueuedStorageNotification {
                recipient_document_id: recipient.document_id,
                event: mutation.clone(),
                bytes,
            });
            self.accepted += 1;
            self.retained_bytes += bytes;
            self.peak_bytes = self.peak_bytes.max(self.retained_bytes);
        }
    }

    pub fn drain_for_document(&mut self, document_id: u64) -> Vec<StorageEventRecord> {
        let mut out = Vec::new();
        let mut remaining = Vec::with_capacity(self.queue.len());
        for item in self.queue.drain(..) {
            if item.recipient_document_id == document_id {
                self.retained_bytes = self.retained_bytes.saturating_sub(item.bytes);
                self.delivered += 1;
                out.push(item.event);
            } else {
                remaining.push(item);
            }
        }
        self.queue = remaining;
        out
    }

    #[must_use]
    pub fn metrics(&self) -> PageStorageEventMetrics {
        PageStorageEventMetrics {
            accepted: self.accepted,
            delivered: self.delivered,
            canceled: self.canceled,
            dropped: self.dropped,
            retained_bytes: self.retained_bytes,
            peak_bytes: self.peak_bytes,
        }
    }
}

/// Options for `inspect_dom` (`src/dom-inspection.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomInspectionOptions {
    pub root: Option<NodeId>,
    pub max_depth: usize,
    pub max_nodes: usize,
    pub max_code_units: usize,
}

impl Default for DomInspectionOptions {
    fn default() -> Self {
        Self {
            root: None,
            max_depth: 4,
            max_nodes: 256,
            max_code_units: 32_768,
        }
    }
}

/// Inspected DOM attribute entry (`src/dom-inspection.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectedDomAttribute {
    pub name: String,
    pub value: String,
    pub truncated: bool,
}

/// Inspected DOM node entry (`src/dom-inspection.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectedDomNode {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub depth: usize,
    pub name: String,
    pub child_count: usize,
    pub returned_children: usize,
    pub children_truncated: bool,
    pub attributes: Vec<InspectedDomAttribute>,
    pub text: Option<String>,
    pub is_protected: bool,
}

/// Bounded DOM inspection result (`src/dom-inspection.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomInspection {
    pub partial: bool,
    pub root: NodeId,
    pub nodes: Vec<InspectedDomNode>,
    pub truncated: bool,
    pub charged_code_units: usize,
}

/// Inspects a bounded DOM subtree with automatic redaction for password/file inputs (`src/dom-inspection.ts`).
pub fn inspect_dom(
    tree: &DocumentTree,
    options: &DomInspectionOptions,
) -> Result<DomInspection, &'static str> {
    if options.max_depth > 64
        || options.max_nodes == 0
        || options.max_nodes > 2048
        || options.max_code_units < 1024
        || options.max_code_units > 262_144
    {
        return Err("Invalid DOM inspection limit");
    }
    let root_id = options.root.unwrap_or_else(|| tree.root());
    let root_node = tree
        .get(root_id)
        .map_err(|_| "Invalid DOM inspection root")?;
    let _ = root_node;
    let mut nodes = Vec::new();
    let mut truncated = false;
    let mut charged_code_units = 256usize;
    let mut stack = vec![(root_id, 0usize)];

    while let Some((node_id, depth)) = stack.pop() {
        let Ok(node) = tree.get(node_id) else {
            continue;
        };
        if nodes.len() >= options.max_nodes || charged_code_units + 512 > options.max_code_units {
            truncated = true;
            break;
        }
        charged_code_units += 512;
        let is_protected = node.tag_name.eq_ignore_ascii_case("input")
            && node
                .attributes
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("type"))
                .is_some_and(|(_, v)| {
                    v.eq_ignore_ascii_case("password") || v.eq_ignore_ascii_case("file")
                });
        let name = if node.tag_name.is_empty() {
            format!("#{:?}", node.kind).to_ascii_lowercase()
        } else {
            node.tag_name.to_ascii_lowercase()
        };
        charged_code_units += name.len();
        let mut attributes = Vec::new();
        for (k, v) in &node.attributes {
            if attributes.len() >= 64 || charged_code_units + 64 > options.max_code_units {
                truncated = true;
                break;
            }
            charged_code_units += 64;
            let raw_val = if is_protected && k.eq_ignore_ascii_case("value") {
                "[redacted]"
            } else {
                v.as_str()
            };
            let clipped: String = raw_val.chars().take(2048).collect();
            let attr_trunc = clipped.len() != raw_val.len();
            if attr_trunc {
                truncated = true;
            }
            charged_code_units += k.len() + clipped.len();
            attributes.push(InspectedDomAttribute {
                name: k.clone(),
                value: clipped,
                truncated: attr_trunc,
            });
        }
        let text = if node.data.is_empty() {
            None
        } else {
            let clipped: String = node.data.chars().take(2048).collect();
            if clipped.len() != node.data.len() {
                truncated = true;
            }
            charged_code_units += clipped.len();
            Some(clipped)
        };
        let mut returned_children = 0usize;
        let mut children_truncated = false;
        if depth < options.max_depth {
            for &child_id in node.children.iter().rev() {
                stack.push((child_id, depth + 1));
                returned_children += 1;
            }
        } else if !node.children.is_empty() {
            children_truncated = true;
            truncated = true;
        }
        nodes.push(InspectedDomNode {
            id: node_id,
            parent: node.parent,
            depth,
            name,
            child_count: node.children.len(),
            returned_children,
            children_truncated,
            attributes,
            text,
            is_protected,
        });
    }

    Ok(DomInspection {
        partial: true,
        root: root_id,
        nodes,
        truncated,
        charged_code_units,
    })
}

/// Resolves the synchronized `<selectedcontent>` text for a non-multiple `<select>` (`src/document-selectedcontent.ts`).
pub fn sync_selected_content_text(
    tree: &DocumentTree,
    select_id: NodeId,
) -> Result<Option<String>, &'static str> {
    let select = tree.get(select_id).map_err(|_| "Invalid select node")?;
    if !select.tag_name.eq_ignore_ascii_case("select")
        || select
            .attributes
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("multiple"))
    {
        return Ok(None);
    }
    let mut has_selectedcontent = false;
    let mut selected_option_text: Option<String> = None;
    let mut first_option_text: Option<String> = None;
    let mut stack: Vec<NodeId> = select.children.iter().rev().copied().collect();
    while let Some(id) = stack.pop() {
        let Ok(node) = tree.get(id) else {
            continue;
        };
        if node.tag_name.eq_ignore_ascii_case("selectedcontent") {
            has_selectedcontent = true;
        } else if node.tag_name.eq_ignore_ascii_case("option") {
            let text = tree.text_content(id).unwrap_or_default();
            if first_option_text.is_none() {
                first_option_text = Some(text.clone());
            }
            if node.control.selected == Some(true)
                || node
                    .attributes
                    .iter()
                    .any(|(k, _)| k.eq_ignore_ascii_case("selected"))
            {
                selected_option_text = Some(text);
            }
        }
        for &child in node.children.iter().rev() {
            stack.push(child);
        }
    }
    if !has_selectedcontent {
        return Ok(None);
    }
    Ok(selected_option_text.or(first_option_text))
}

/// Tracks blocking parser `document.write()` ownership (`src/document-write.ts`).
#[derive(Debug, Default, Clone)]
pub struct DocumentWriteSession {
    active_writer: bool,
    buffer: String,
}

impl DocumentWriteSession {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn enter_writer(&mut self) -> Result<(), &'static str> {
        if self.active_writer {
            return Err("Nested parser writer ownership is not supported");
        }
        self.active_writer = true;
        Ok(())
    }

    pub fn exit_writer(&mut self) {
        self.active_writer = false;
    }

    pub fn write(&mut self, text: &str) -> Result<(), &'static str> {
        if !self.active_writer {
            return Err("Document writes outside a blocking parser script are not implemented");
        }
        self.buffer.push_str(text);
        Ok(())
    }

    pub fn take_buffer(&mut self) -> String {
        std::mem::take(&mut self.buffer)
    }
}

/// Maximum nodes scanned during an editable paragraph merge (`src/editable-block-merge.ts`).
pub const EDITABLE_BLOCK_MERGE_MAX_NODES: usize = 4096;
/// Maximum subtree depth scanned during an editable paragraph merge (`src/editable-block-merge.ts`).
pub const EDITABLE_BLOCK_MERGE_MAX_DEPTH: usize = 256;

/// Outcome of planning an adjacent `<p>` / `<div>` editable block merge (`src/editable-block-merge.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditableBlockMergeKind {
    Edge,
    Merge,
}

const SAFE_EDITABLE_INLINE_TAGS: [&str; 18] = [
    "a", "abbr", "b", "br", "cite", "code", "em", "i", "mark", "q", "s", "small", "span", "strike",
    "strong", "sub", "sup", "u",
];

fn is_safe_editable_block_subtree(
    tree: &DocumentTree,
    block_id: NodeId,
) -> Result<(bool, usize), &'static str> {
    let root = tree.get(block_id).map_err(
        |_| "Paragraph merging requires adjacent editable p/div siblings with safe inline content",
    )?;
    let tag_lower = root.tag_name.to_ascii_lowercase();
    if root.kind != NodeKind::Element || (tag_lower != "p" && tag_lower != "div") {
        return Ok((false, 1));
    }
    let mut stack = vec![(block_id, 0usize)];
    let mut count = 0usize;
    while let Some((id, depth)) = stack.pop() {
        count += 1;
        if count > EDITABLE_BLOCK_MERGE_MAX_NODES || depth > EDITABLE_BLOCK_MERGE_MAX_DEPTH {
            return Err("Paragraph merge scan limit exceeded");
        }
        let Ok(node) = tree.get(id) else {
            return Ok((false, count));
        };
        if id != block_id && node.kind == NodeKind::Element {
            let t = node.tag_name.to_ascii_lowercase();
            if !SAFE_EDITABLE_INLINE_TAGS.contains(&t.as_str())
                || node.attributes.iter().any(|(k, _)| {
                    k.eq_ignore_ascii_case("hidden") || k.eq_ignore_ascii_case("inert")
                })
            {
                return Ok((false, count));
            }
        }
        for &child in node.children.iter().rev() {
            stack.push((child, depth + 1));
        }
    }
    Ok((true, count))
}

/// Validates whether two adjacent `<p>` / `<div>` sibling blocks inside an editable host can be merged (`src/editable-block-merge.ts`).
pub fn inspect_editable_block_merge_candidate(
    tree: &DocumentTree,
    left_block: NodeId,
    right_block: NodeId,
) -> Result<EditableBlockMergeKind, &'static str> {
    let left = tree.get(left_block).map_err(
        |_| "Paragraph merging requires adjacent editable p/div siblings with safe inline content",
    )?;
    let right = tree.get(right_block).map_err(
        |_| "Paragraph merging requires adjacent editable p/div siblings with safe inline content",
    )?;
    if left.parent.is_none() || left.parent != right.parent {
        return Err(
            "Paragraph merging requires adjacent editable p/div siblings with safe inline content",
        );
    }
    let parent = tree.get(left.parent.unwrap()).map_err(
        |_| "Paragraph merging requires adjacent editable p/div siblings with safe inline content",
    )?;
    let Some(left_pos) = parent.children.iter().position(|&c| c == left_block) else {
        return Err(
            "Paragraph merging requires adjacent editable p/div siblings with safe inline content",
        );
    };
    if parent.children.get(left_pos + 1) != Some(&right_block) {
        return Ok(EditableBlockMergeKind::Edge);
    }
    let (ok_left, count_left) = is_safe_editable_block_subtree(tree, left_block)?;
    let (ok_right, count_right) = is_safe_editable_block_subtree(tree, right_block)?;
    if count_left + count_right > EDITABLE_BLOCK_MERGE_MAX_NODES {
        return Err("Paragraph merge scan limit exceeded");
    }
    if !ok_left || !ok_right {
        return Err(
            "Paragraph merging requires adjacent editable p/div siblings with safe inline content",
        );
    }
    Ok(EditableBlockMergeKind::Merge)
}

const NON_EDITABLE_FILL_CONTAINERS: [&str; 20] = [
    "input", "textarea", "select", "area", "base", "br", "col", "embed", "hr", "img", "link",
    "meta", "param", "source", "track", "wbr", "basefont", "bgsound", "frame", "keygen",
];

/// Resolves the outermost `contenteditable` fill host for `id` (`src/editable-fill.ts`).
#[must_use]
pub fn editable_fill_host(tree: &DocumentTree, id: NodeId) -> Option<NodeId> {
    let target = tree.get(id).ok()?;
    let tag_lower = target.tag_name.to_ascii_lowercase();
    if target.kind != NodeKind::Element
        || NON_EDITABLE_FILL_CONTAINERS.contains(&tag_lower.as_str())
    {
        return None;
    }
    let mut ancestor = Some(id);
    let mut host = None;
    while let Some(curr_id) = ancestor {
        let node = tree.get(curr_id).ok()?;
        let ce = node
            .attributes
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("contenteditable"))
            .map(|(_, v)| v.trim().to_ascii_lowercase());
        match ce.as_deref() {
            Some("false") => break,
            Some("true" | "" | "plaintext-only") => host = Some(curr_id),
            _ => {}
        }
        ancestor = node.parent;
    }
    host
}

const DEFAULT_ZERO_TABINDEX_TAGS: [&str; 9] = [
    "a", "area", "button", "frame", "iframe", "input", "object", "select", "textarea",
];

/// Parses the integer prefix of a node's `tabindex` attribute (`src/element-focus.ts`).
#[must_use]
pub fn parsed_tab_index(node: &DocumentNode) -> Option<i32> {
    if node.kind != NodeKind::Element {
        return None;
    }
    let raw = node
        .attributes
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("tabindex"))?
        .1
        .trim_start_matches(['\t', '\n', '\x0c', '\r', ' ']);
    let mut end = 0usize;
    for (idx, ch) in raw.char_indices() {
        if (idx == 0 && (ch == '+' || ch == '-')) || ch.is_ascii_digit() {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 || (end == 1 && (raw.starts_with('+') || raw.starts_with('-'))) {
        return None;
    }
    raw[..end].parse::<i32>().ok()
}

/// Computes the effective DOM `tabIndex` property for an element (`src/element-focus.ts`).
#[must_use]
pub fn element_tab_index(tree: &DocumentTree, id: NodeId) -> i32 {
    let Ok(node) = tree.get(id) else {
        return -1;
    };
    if node.kind != NodeKind::Element {
        return -1;
    }
    if let Some(parsed) = parsed_tab_index(node) {
        return parsed;
    }
    let tag = node.tag_name.to_ascii_lowercase();
    if DEFAULT_ZERO_TABINDEX_TAGS.contains(&tag.as_str()) {
        return 0;
    }
    if tag == "summary"
        && let Some(parent_id) = node.parent
        && let Ok(parent) = tree.get(parent_id)
        && parent.tag_name.eq_ignore_ascii_case("details")
    {
        return 0;
    }
    -1
}

/// Single event dispatch descriptor in an interaction action sequence (`src/event-actions.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventDispatchStep {
    pub target: NodeId,
    pub event_type: String,
}

/// Executes a sequence of DOM event dispatch steps and returns each step's allow/not-canceled flag (`src/event-actions.ts`).
pub fn evaluate_event_action_steps(
    steps: &[EventDispatchStep],
    mut dispatch: impl FnMut(NodeId, &str) -> bool,
) -> Vec<bool> {
    steps
        .iter()
        .map(|s| dispatch(s.target, s.event_type.as_str()))
        .collect()
}

/// Content focus landmark selection policy (`src/extraction-content-focus.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentFocusPolicy {
    MainContentV1,
    MainContentV2,
    MainContentV3,
}

/// Metadata describing landmark content focus selection (`src/extraction-content-focus.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentFocusMetadata {
    pub policy: ContentFocusPolicy,
    pub selected: &'static str,
    pub reason: &'static str,
    pub main_candidates: usize,
    pub article_candidates: usize,
    pub scanned_nodes: usize,
}

/// Selects the primary `<main>` or `<article>` landmark root for content extraction (`src/extraction-content-focus.ts`).
pub fn select_content_focus(
    tree: &DocumentTree,
    policy: ContentFocusPolicy,
    max_nodes: usize,
    max_depth: usize,
) -> Result<(NodeId, ContentFocusMetadata), &'static str> {
    let mut scanned_nodes = 0usize;
    let mut main_candidates = 0usize;
    let mut article_candidates = 0usize;
    let mut main_root = tree.root();
    let mut article_root = tree.root();
    let mut stack = vec![(tree.root(), 0usize)];

    while let Some((id, depth)) = stack.pop() {
        scanned_nodes += 1;
        if scanned_nodes > max_nodes || depth > max_depth {
            return Err("Content focus scan limit exceeded");
        }
        let Ok(node) = tree.get(id) else {
            continue;
        };
        if node.kind == NodeKind::Element {
            let tag = node.tag_name.to_ascii_lowercase();
            let role_attr = node
                .attributes
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("role"))
                .map(|(_, v)| v.trim().to_ascii_lowercase());
            let is_main = tag == "main" || role_attr.as_deref() == Some("main");
            let is_article = tag == "article" || role_attr.as_deref() == Some("article");
            let has_text = !tree.text_content(id).unwrap_or_default().trim().is_empty();
            if has_text {
                if is_main {
                    main_candidates += 1;
                    main_root = id;
                } else if is_article {
                    article_candidates += 1;
                    article_root = id;
                }
            }
        }
        for &child in node.children.iter().rev() {
            stack.push((child, depth + 1));
        }
    }

    let (selected_root, selected, reason) = if main_candidates == 1 {
        (main_root, "main", "unique-main")
    } else if main_candidates > 1 {
        (tree.root(), "document", "ambiguous-main")
    } else if article_candidates == 1 {
        (article_root, "article", "unique-article")
    } else if article_candidates > 1 {
        (tree.root(), "document", "ambiguous-article")
    } else {
        (tree.root(), "document", "no-nonempty-landmark")
    };

    Ok((
        selected_root,
        ContentFocusMetadata {
            policy,
            selected,
            reason,
            main_candidates,
            article_candidates,
            scanned_nodes,
        },
    ))
}

/// Fallback metadata for bounded plain-text prefix extraction (`src/extraction-prefix.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractionContentFallback {
    pub policy: &'static str,
    pub representation: &'static str,
    pub source_code_units: usize,
    pub retained_code_units: usize,
    pub truncated: bool,
}

/// Computes the longest 4-space indented plain-text prefix fitting within `max_bytes` (`src/extraction-prefix.ts`).
#[must_use]
pub fn bounded_extraction_text_prefix(
    plain_text: &str,
    max_bytes: usize,
) -> Option<(String, ExtractionContentFallback)> {
    if max_bytes == 0 || plain_text.trim().is_empty() {
        return None;
    }
    let chars: Vec<char> = plain_text.chars().collect();
    let source_code_units: usize = chars.iter().map(|c| c.len_utf16()).sum();
    let mut best: Option<(String, ExtractionContentFallback)> = None;
    let mut low = 1usize;
    let mut high = chars.len();
    while low <= high {
        let mid = low + (high - low) / 2;
        let prefix: String = chars[..mid].iter().collect();
        let indented = format!("    {}\n", prefix.replace('\n', "\n    "));
        if indented.len() <= max_bytes {
            let retained_code_units: usize = chars[..mid].iter().map(|c| c.len_utf16()).sum();
            if !prefix.trim().is_empty() {
                best = Some((
                    indented,
                    ExtractionContentFallback {
                        policy: "text-prefix-v1",
                        representation: "indented-plain-text",
                        source_code_units,
                        retained_code_units,
                        truncated: retained_code_units < source_code_units,
                    },
                ));
            }
            low = mid + 1;
        } else {
            if mid == 0 {
                break;
            }
            high = mid - 1;
        }
    }
    best
}

/// Tracks active form `requestSubmit` and `reset` cycles to guard against recursion (`src/form-actions.ts`).
#[derive(Debug, Clone, Default)]
pub struct FormSubmitCycleTracker {
    submitting: std::collections::HashSet<NodeId>,
    resetting: std::collections::HashSet<NodeId>,
}

impl FormSubmitCycleTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn enter_submit(&mut self, form_id: NodeId) -> bool {
        self.submitting.insert(form_id)
    }

    pub fn exit_submit(&mut self, form_id: NodeId) {
        self.submitting.remove(&form_id);
    }

    pub fn enter_reset(&mut self, form_id: NodeId) -> bool {
        self.resetting.insert(form_id)
    }

    pub fn exit_reset(&mut self, form_id: NodeId) {
        self.resetting.remove(&form_id);
    }
}

/// Returns whether constraint validation should run for a form submission (`src/form-actions.ts`).
#[must_use]
pub fn should_validate_form_submission(
    tree: &DocumentTree,
    form_id: NodeId,
    submitter_id: Option<NodeId>,
) -> bool {
    let Ok(form) = tree.get(form_id) else {
        return false;
    };
    if form
        .attributes
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("novalidate"))
    {
        return false;
    }
    if let Some(sub_id) = submitter_id
        && let Ok(sub) = tree.get(sub_id)
        && sub
            .attributes
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("formnovalidate"))
    {
        return false;
    }
    true
}

/// Maximum HTML source code units for `selectHtmlJsonSource` (`src/html-source-json.ts`).
pub const HTML_SOURCE_JSON_MAX_SOURCE_CODE_UNITS: usize = 2_000_000;
/// Maximum script payload code units for `selectHtmlJsonSource` (`src/html-source-json.ts`).
pub const HTML_SOURCE_JSON_MAX_SCRIPT_CODE_UNITS: usize = 524_288;

/// Validated `<script type="application/json">` source selection (`src/html-source-json.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlJsonSourceSelection {
    pub script_id: String,
    pub pointer: String,
}

/// Validates an `HtmlJsonSourceSelection` (`src/html-source-json.ts`).
pub fn validate_html_json_source_selection(
    script_id: &str,
    pointer: &str,
) -> Result<HtmlJsonSourceSelection, &'static str> {
    if script_id.is_empty()
        || script_id.encode_utf16().count() > 256
        || script_id
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("Invalid HTML JSON source selection");
    }
    if !pointer.is_empty() && !pointer.starts_with('/') {
        return Err("Invalid JSON pointer");
    }
    Ok(HtmlJsonSourceSelection {
        script_id: script_id.to_owned(),
        pointer: pointer.to_owned(),
    })
}

/// Extracts the raw JSON text of a unique inline `<script id="...">` element (`src/html-source-json.ts`).
pub fn extract_html_json_script_by_id(
    tree: &DocumentTree,
    selection: &HtmlJsonSourceSelection,
) -> Result<String, &'static str> {
    let mut found: Option<String> = None;
    let mut stack = vec![tree.root()];
    while let Some(id) = stack.pop() {
        let Ok(node) = tree.get(id) else {
            continue;
        };
        if node.kind == NodeKind::Element {
            let id_match = node
                .attributes
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("id"))
                .is_some_and(|(_, v)| v == &selection.script_id);
            if id_match {
                if found.is_some() {
                    return Err("Ambiguous HTML JSON script identity");
                }
                if !node.tag_name.eq_ignore_ascii_case("script")
                    || node
                        .attributes
                        .iter()
                        .any(|(k, _)| k.eq_ignore_ascii_case("src"))
                {
                    return Err("Invalid HTML JSON script element");
                }
                let text = tree.text_content(id).unwrap_or_default();
                if text.encode_utf16().count() > HTML_SOURCE_JSON_MAX_SCRIPT_CODE_UNITS {
                    return Err("HTML JSON script limit exceeded");
                }
                found = Some(text);
            }
        }
        for &child in node.children.iter().rev() {
            stack.push(child);
        }
    }
    found.ok_or("Missing HTML JSON script element")
}

pub const HTML_SOURCE_JSON_BINDING_MAX_BINDING_CODE_UNITS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlJsonBindingSourceSelection {
    pub script_id: String,
    pub binding: String,
    pub pointer: String,
}

const RESTRICTED_JS_BINDINGS: &[&str] = &[
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "new",
    "null",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "let",
    "yield",
    "await",
    "implements",
    "interface",
    "package",
    "private",
    "protected",
    "public",
    "static",
    "eval",
    "arguments",
];

pub fn validate_html_json_binding_source_selection(
    selection: &HtmlJsonBindingSourceSelection,
) -> Result<(), &'static str> {
    validate_html_json_source_selection(&selection.script_id, &selection.pointer)?;
    let b = selection.binding.as_str();
    if b.is_empty()
        || b.encode_utf16().count() > HTML_SOURCE_JSON_BINDING_MAX_BINDING_CODE_UNITS
        || RESTRICTED_JS_BINDINGS.contains(&b)
    {
        return Err("Invalid HTML JSON binding source selection");
    }
    let mut chars = b.chars();
    let Some(first) = chars.next() else {
        return Err("Invalid HTML JSON binding source selection");
    };
    if !(first.is_ascii_alphabetic() || first == '_' || first == '$')
        || !chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '$')
    {
        return Err("Invalid HTML JSON binding source selection");
    }
    Ok(())
}

pub fn extract_html_json_binding_literal(
    tree: &DocumentTree,
    selection: &HtmlJsonBindingSourceSelection,
) -> Result<String, &'static str> {
    validate_html_json_binding_source_selection(selection)?;
    let script = extract_html_json_script_by_id(
        tree,
        &HtmlJsonSourceSelection {
            script_id: selection.script_id.clone(),
            pointer: selection.pointer.clone(),
        },
    )?;
    let prefix = format!("const {}", selection.binding);
    let rest = script
        .trim()
        .strip_prefix(&prefix)
        .ok_or("Missing expected const JSON binding declaration")?
        .trim_start();
    let after_eq = rest
        .strip_prefix('=')
        .ok_or("Missing '=' in const JSON binding declaration")?
        .trim();
    let literal = after_eq.strip_suffix(';').unwrap_or(after_eq).trim();
    if !(literal.starts_with('{') || literal.starts_with('[')) {
        return Err("Invalid JSON binding literal root");
    }
    Ok(literal.to_string())
}

pub const JSON_SOURCE_SELECTION_MAX_POINTER_CODE_UNITS: usize = 4096;
pub const JSON_SOURCE_SELECTION_MAX_POINTER_SEGMENTS: usize = 128;

pub fn validate_json_source_pointer(pointer: &str) -> Result<String, &'static str> {
    if pointer.encode_utf16().count() > JSON_SOURCE_SELECTION_MAX_POINTER_CODE_UNITS {
        return Err("JSON pointer exceeds the code-unit limit");
    }
    if !pointer.is_empty() && !pointer.starts_with('/') {
        return Err("JSON pointer must start with /");
    }
    let bytes = pointer.as_bytes();
    let mut segments = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'/' {
            segments += 1;
            if segments > JSON_SOURCE_SELECTION_MAX_POINTER_SEGMENTS {
                return Err("JSON pointer exceeds the segment limit");
            }
        } else if bytes[i] == b'~' {
            i += 1;
            if i >= bytes.len() || (bytes[i] != b'0' && bytes[i] != b'1') {
                return Err("Invalid JSON pointer escape");
            }
        }
        i += 1;
    }
    Ok(pointer.to_string())
}

fn has_text_alignment_hint(tree: &DocumentTree, node_id: NodeId) -> bool {
    let Ok(node) = tree.get(node_id) else {
        return false;
    };
    node.kind == NodeKind::Element
        && matches!(
            node.tag_name.to_ascii_lowercase().as_str(),
            "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
        )
}

pub fn node_html_text_alignment(
    tree: &DocumentTree,
    node_id: NodeId,
) -> Result<Option<&'static str>, &'static str> {
    if !has_text_alignment_hint(tree, node_id) {
        return Ok(None);
    }
    let Ok(node) = tree.get(node_id) else {
        return Ok(None);
    };
    let align_attr = node
        .attributes
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("align"))
        .map(|(_, v)| v.as_str());
    html_text_alignment(&node.tag_name, align_attr)
        .map_err(|_| "HTML alignment attribute limit exceeded")
}

pub fn supports_text_alignment_hint(tree: &DocumentTree, node_id: NodeId) -> bool {
    has_text_alignment_hint(tree, node_id)
        && node_html_text_alignment(tree, node_id).ok().flatten() != Some("justify")
}

pub fn supports_cell_padding_hint(tree: &DocumentTree, node_id: NodeId) -> bool {
    tree.get(node_id).is_ok_and(|node| {
        node.kind == NodeKind::Element && node.tag_name.eq_ignore_ascii_case("table")
    })
}

pub fn previous_utf16_offset(value: &str, offset: usize) -> usize {
    let units: Vec<u16> = value.encode_utf16().collect();
    let clamped = offset.min(units.len());
    if clamped > 1
        && (0xDC00..=0xDFFF).contains(&units[clamped - 1])
        && (0xD800..=0xDBFF).contains(&units[clamped - 2])
    {
        clamped - 2
    } else {
        clamped.saturating_sub(1)
    }
}

pub fn next_utf16_offset(value: &str, offset: usize) -> usize {
    let units: Vec<u16> = value.encode_utf16().collect();
    if offset >= units.len() {
        return units.len();
    }
    let step = if offset + 1 < units.len()
        && (0xD800..=0xDBFF).contains(&units[offset])
        && (0xDC00..=0xDFFF).contains(&units[offset + 1])
    {
        2
    } else {
        1
    };
    (offset + step).min(units.len())
}

pub const KEYBOARD_SCROLL_LINE_PIXELS: f64 = 40.0;
pub const KEYBOARD_SCROLL_PAGE_FRACTION: f64 = 0.875;
pub const KEYBOARD_SCROLL_MAX_ANCESTORS: usize = 1024;

pub fn resolve_keyboard_scroll_delta(
    key: &str,
    shift: bool,
    viewport_width: f64,
    viewport_height: f64,
    max_scroll_y: f64,
    current_scroll_y: f64,
) -> Option<(f64, f64)> {
    let page_y = (viewport_height * KEYBOARD_SCROLL_PAGE_FRACTION).max(KEYBOARD_SCROLL_LINE_PIXELS);
    let _ = viewport_width;
    match (key, shift) {
        ("ArrowLeft", false) => Some((-KEYBOARD_SCROLL_LINE_PIXELS, 0.0)),
        ("ArrowRight", false) => Some((KEYBOARD_SCROLL_LINE_PIXELS, 0.0)),
        ("ArrowUp", false) => Some((0.0, -KEYBOARD_SCROLL_LINE_PIXELS)),
        ("ArrowDown", false) => Some((0.0, KEYBOARD_SCROLL_LINE_PIXELS)),
        ("PageUp", false) | (" ", true) => Some((0.0, -page_y)),
        ("PageDown", false) | (" ", false) => Some((0.0, page_y)),
        ("Home", false) => Some((0.0, -current_scroll_y)),
        ("End", false) => Some((0.0, max_scroll_y - current_scroll_y)),
        _ => None,
    }
}

/// Paragraph editing limits and plans (`src/editable-paragraph.ts`).
pub const EDITABLE_PARAGRAPH_MAX_NODES: usize = 4096;
pub const EDITABLE_PARAGRAPH_MAX_DEPTH: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditableParagraphInputType {
    InsertLineBreak,
    InsertParagraph,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditableParagraphPlan {
    pub input_type: EditableParagraphInputType,
    pub plaintext: bool,
}

pub fn plan_editable_paragraph_action(
    tree: &DocumentTree,
    host_id: NodeId,
    shift_enter: bool,
) -> Result<EditableParagraphPlan, &'static str> {
    if is_inert_subtree(tree, host_id) {
        return Err("Paragraph editing requires non-inert editable host");
    }
    let node = tree.get(host_id).map_err(|_| "Missing editable host")?;
    let state = content_editable_state(node);
    match state {
        ContentEditableState::PlaintextOnly => Ok(EditableParagraphPlan {
            input_type: EditableParagraphInputType::InsertLineBreak,
            plaintext: true,
        }),
        ContentEditableState::True => Ok(EditableParagraphPlan {
            input_type: if shift_enter {
                EditableParagraphInputType::InsertLineBreak
            } else {
                EditableParagraphInputType::InsertParagraph
            },
            plaintext: false,
        }),
        _ => Err("Paragraph editing requires an active editable host"),
    }
}

/// Native text-control caret selection (`src/native-control-caret.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeControlSelection {
    pub anchor: usize,
    pub focus: usize,
    pub start: usize,
    pub end: usize,
    pub value_length: usize,
}

pub fn resolve_native_control_selection(
    value: &str,
    anchor: usize,
    focus: usize,
) -> NativeControlSelection {
    let value_length = value.encode_utf16().count();
    let clamped_anchor = anchor.min(value_length);
    let clamped_focus = focus.min(value_length);
    NativeControlSelection {
        anchor: clamped_anchor,
        focus: clamped_focus,
        start: clamped_anchor.min(clamped_focus),
        end: clamped_anchor.max(clamped_focus),
        value_length,
    }
}

/// Select keyboard navigation limits and index resolution (`src/select-keyboard.ts`).
pub const SELECT_KEYBOARD_MAX_OPTIONS: usize = 5000;

pub fn resolve_select_keyboard_next_index(
    key: &str,
    enabled_flags: &[bool],
    current_index: Option<usize>,
) -> Result<Option<usize>, &'static str> {
    if enabled_flags.len() > SELECT_KEYBOARD_MAX_OPTIONS {
        return Err("Select keyboard option limit exceeded");
    }
    if enabled_flags.is_empty() {
        return Ok(None);
    }
    let len = enabled_flags.len();
    match key {
        "Home" => Ok(enabled_flags.iter().position(|&en| en)),
        "End" => Ok(enabled_flags.iter().rposition(|&en| en)),
        "ArrowDown" | "ArrowRight" => {
            let start = current_index.map_or(0, |i| i.saturating_add(1));
            Ok((start..len).find(|&idx| enabled_flags[idx]))
        }
        "ArrowUp" | "ArrowLeft" => {
            let end = current_index.unwrap_or(len);
            Ok((0..end.min(len)).rev().find(|&idx| enabled_flags[idx]))
        }
        _ => Ok(None),
    }
}

/// `data-json` source table extraction (`src/research-source-data-tables.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResearchSourceDataTable {
    pub tag: String,
    pub id: Option<String>,
    pub raw_json: String,
}

pub fn extract_research_source_data_json_tables(
    tree: &DocumentTree,
) -> Vec<ResearchSourceDataTable> {
    let mut out = Vec::new();
    let mut stack = vec![tree.root()];
    while let Some(id) = stack.pop() {
        let Ok(node) = tree.get(id) else {
            continue;
        };
        if node.kind == NodeKind::Element {
            if let Some((_, raw_json)) = node
                .attributes
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("data-json"))
            {
                let elem_id = node
                    .attributes
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("id"))
                    .map(|(_, v)| v.clone());
                out.push(ResearchSourceDataTable {
                    tag: node.tag_name.to_ascii_lowercase(),
                    id: elem_id,
                    raw_json: raw_json.clone(),
                });
            }
        }
        for &child in node.children.iter().rev() {
            stack.push(child);
        }
    }
    out
}

/// Upload transfer protocol metadata validation (`src/upload-protocol.ts`).
pub const UPLOAD_PROTOCOL_MAX_CHUNK_BYTES: usize = 32_768;
pub const UPLOAD_PROTOCOL_MAX_METADATA_CODE_UNITS: usize = 65_536;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadFileMetadata {
    pub name: String,
    pub mime_type: Option<String>,
    pub bytes: usize,
}

pub fn validate_upload_protocol_metadata(
    files: &[UploadFileMetadata],
) -> Result<usize, &'static str> {
    if files.is_empty() {
        return Err("Upload metadata requires at least one file");
    }
    let mut total_bytes = 0usize;
    let mut total_units = 0usize;
    for file in files {
        if file.name.is_empty()
            || file.name.contains('/')
            || file.name.contains('\\')
            || file.name.contains('\0')
        {
            return Err("Invalid upload file name");
        }
        total_units = total_units
            .saturating_add(file.name.encode_utf16().count())
            .saturating_add(
                file.mime_type
                    .as_deref()
                    .map_or(0, |m| m.encode_utf16().count()),
            );
        if total_units > UPLOAD_PROTOCOL_MAX_METADATA_CODE_UNITS {
            return Err("Upload metadata code unit limit exceeded");
        }
        total_bytes = total_bytes
            .checked_add(file.bytes)
            .ok_or("Upload file byte size overflow")?;
    }
    Ok(total_bytes)
}

/// Pagefind source chunk limits and validation (`src/source-pagefind.ts`).
pub const SOURCE_PAGEFIND_MAX_BYTES: usize = 2_000_000;
pub const SOURCE_PAGEFIND_MAX_CHUNKS: usize = 16;
pub const SOURCE_PAGEFIND_MAX_HASH_CODE_UNITS: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PagefindSourceChunk {
    pub hash: String,
    pub bytes: Vec<u8>,
}

pub fn validate_pagefind_source_chunks(
    chunks: &[PagefindSourceChunk],
) -> Result<usize, &'static str> {
    if chunks.is_empty() || chunks.len() > SOURCE_PAGEFIND_MAX_CHUNKS {
        return Err("Invalid Pagefind source chunk count");
    }
    let mut total_bytes = 0usize;
    for chunk in chunks {
        if chunk.hash.is_empty()
            || chunk.hash.encode_utf16().count() > SOURCE_PAGEFIND_MAX_HASH_CODE_UNITS
            || !chunk
                .hash
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
        {
            return Err("Invalid Pagefind chunk hash");
        }
        total_bytes = total_bytes.saturating_add(chunk.bytes.len());
        if total_bytes > SOURCE_PAGEFIND_MAX_BYTES {
            return Err("Pagefind source byte limit exceeded");
        }
    }
    Ok(total_bytes)
}

/// Inline style display visibility and template fallback visibility (`src/research-inline-visibility.ts`, `src/research-source-template-fallbacks.ts`).
pub fn source_inline_display_hidden(style: Option<&str>) -> bool {
    let Some(style) = style else {
        return false;
    };
    if style.len() > 8192 || style.contains('\\') || style.contains('{') || style.contains('}') {
        return false;
    }
    let mut hidden = false;
    let mut important = false;
    let mut count = 0usize;
    for decl in style.split(';') {
        let trimmed = decl.trim();
        if trimmed.is_empty() {
            continue;
        }
        count += 1;
        if count > 128 {
            return false;
        }
        let Some((prop, val)) = trimmed.split_once(':') else {
            return false;
        };
        let prop = prop.trim().to_ascii_lowercase();
        if prop == "all" {
            return false;
        }
        if prop != "display" {
            continue;
        }
        let val_trimmed = val.trim();
        let (kw, next_important) = if let Some(prefix) = val_trimmed.strip_suffix("!important") {
            (prefix.trim().to_ascii_lowercase(), true)
        } else {
            (val_trimmed.to_ascii_lowercase(), false)
        };
        if !matches!(
            kw.as_str(),
            "none"
                | "contents"
                | "block"
                | "inline"
                | "inline-block"
                | "list-item"
                | "flex"
                | "inline-flex"
                | "grid"
                | "inline-grid"
                | "flow-root"
                | "table"
                | "inline-table"
                | "table-row"
                | "table-cell"
        ) {
            return false;
        }
        if !important || next_important {
            hidden = kw == "none";
            important = next_important;
        }
    }
    hidden
}

pub fn source_template_fallback_hidden(tree: &DocumentTree, node_id: NodeId) -> bool {
    let Ok(node) = tree.get(node_id) else {
        return false;
    };
    for (k, v) in &node.attributes {
        if k.eq_ignore_ascii_case("hidden") || k.eq_ignore_ascii_case("inert") {
            return true;
        }
        if k.eq_ignore_ascii_case("aria-hidden") && v.eq_ignore_ascii_case("true") {
            return true;
        }
        if k.eq_ignore_ascii_case("style") && source_inline_display_hidden(Some(v.as_str())) {
            return true;
        }
    }
    false
}

/// Streamed content response validation (`src/streamed-content-loader.ts`).
pub const STREAMED_CONTENT_MAX_RESPONSE_BYTES: usize = 16_000_000;
pub const STREAMED_CONTENT_MAX_TEXT_CODE_UNITS: usize = 16_000_000;
pub const STREAMED_CONTENT_MAX_NODES: usize = 50_000;
pub const STREAMED_CONTENT_MAX_DEPTH: usize = 128;

pub fn validate_streamed_content_response(
    content_type_headers: &[String],
    body_byte_length: usize,
) -> Result<(), &'static str> {
    if content_type_headers.len() != 1 {
        return Err("Streamed content requires explicit HTML");
    }
    let mime = content_type_headers[0]
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if mime != "text/html" {
        return Err("Streamed content requires explicit HTML");
    }
    if body_byte_length > STREAMED_CONTENT_MAX_RESPONSE_BYTES {
        return Err("Streamed content response limit exceeded");
    }
    Ok(())
}

/// Browser state replacement record and array validators (`src/state-replacement.ts`).
pub fn validate_state_record_fields(
    present_keys: &[&str],
    required_fields: &[&str],
) -> Result<(), &'static str> {
    if present_keys.len() != required_fields.len() {
        return Err("Invalid browser state record");
    }
    for &req in required_fields {
        if !present_keys.contains(&req) {
            return Err("Invalid browser state field");
        }
    }
    Ok(())
}

pub fn validate_state_array_len(length: usize, limit: usize) -> Result<usize, &'static str> {
    if length > limit {
        return Err("Storage state count limit exceeded");
    }
    Ok(length)
}

/// Text document MIME validation and `<pre>` tree construction (`src/text-document-info.ts`, `src/text-loader.ts`).
pub fn is_supported_text_document_mime(mime: &str) -> bool {
    let m = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if matches!(
        m.as_str(),
        "text/plain"
            | "text/markdown"
            | "text/csv"
            | "application/json"
            | "text/xml"
            | "application/xml"
            | "application/rss+xml"
            | "application/atom+xml"
    ) {
        return true;
    }
    if let Some(rest) = m.strip_prefix("application/")
        && let Some(sub) = rest.strip_suffix("+json")
    {
        return !sub.is_empty()
            && sub.chars().all(|c| {
                c.is_ascii_alphanumeric()
                    || matches!(c, '!' | '#' | '$' | '&' | '^' | '_' | '.' | '+' | '-')
            });
    }
    false
}

pub fn load_text_document_tree(
    url: &str,
    content_type_header: &str,
    text: &str,
) -> Result<(DocumentTree, TextDocumentInfo), &'static str> {
    let mime = content_type_header
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !is_supported_text_document_mime(&mime) {
        return Err(
            "This loader supports plain text, Markdown, CSV, JSON and literal XML feeds, not HTML or executable documents",
        );
    }
    let mut tree = DocumentTree::new(url, None).map_err(|_| "Invalid document URL")?;
    let pre = tree
        .create_element("pre")
        .map_err(|_| "Failed to create <pre> element")?;
    tree.append(tree.root(), pre)
        .map_err(|_| "Failed to append <pre> element")?;
    let text_node = tree
        .create_text(text)
        .map_err(|_| "Decoded text document limit exceeded")?;
    tree.append(pre, text_node)
        .map_err(|_| "Failed to append text node")?;
    Ok((tree, TextDocumentInfo { text_node, mime }))
}

/// Source search index document matching (`src/source-search-index.ts`).
pub const SOURCE_SEARCH_INDEX_MAX_DOCUMENTS: usize = 10_000;
pub const SOURCE_SEARCH_INDEX_MAX_TERMS: usize = 8;
pub const SOURCE_SEARCH_INDEX_MAX_TERM_CODE_UNITS: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceIndexSearchDocument {
    pub doc_id: usize,
    pub docname: String,
    pub title: String,
    pub title_matches: usize,
}

pub fn search_source_index_documents(
    documents: &[(String, String)],
    terms: &[&str],
    limit: usize,
) -> Result<Vec<SourceIndexSearchDocument>, &'static str> {
    if documents.len() > SOURCE_SEARCH_INDEX_MAX_DOCUMENTS {
        return Err("Source search index document limit exceeded");
    }
    if terms.is_empty() || terms.len() > SOURCE_SEARCH_INDEX_MAX_TERMS {
        return Err("Invalid source search index term count");
    }
    let mut normalized_terms = Vec::with_capacity(terms.len());
    for &t in terms {
        let trimmed = t.trim().to_ascii_lowercase();
        if trimmed.is_empty()
            || trimmed.encode_utf16().count() > SOURCE_SEARCH_INDEX_MAX_TERM_CODE_UNITS
        {
            return Err("Invalid source search index term");
        }
        normalized_terms.push(trimmed);
    }
    let mut out = Vec::new();
    for (doc_id, (docname, title)) in documents.iter().enumerate() {
        let lower_title = title.to_ascii_lowercase();
        let lower_doc = docname.to_ascii_lowercase();
        if normalized_terms
            .iter()
            .all(|term| lower_title.contains(term) || lower_doc.contains(term))
        {
            let title_matches = normalized_terms
                .iter()
                .filter(|term| lower_title.contains(term.as_str()))
                .count();
            out.push(SourceIndexSearchDocument {
                doc_id,
                docname: docname.clone(),
                title: title.clone(),
                title_matches,
            });
            if out.len() >= limit.clamp(1, 100) {
                break;
            }
        }
    }
    Ok(out)
}

/// Script node brand matching and element URL reflection attributes (`src/script-dom-brands.ts`, `src/script-urls.ts`).
pub fn script_node_brand_matches(
    kind: NodeKind,
    namespace: Option<&str>,
    tag_name: Option<&str>,
    brand_name: &str,
) -> bool {
    let ns = namespace.unwrap_or(HTML_NAMESPACE);
    match brand_name {
        "Node" => true,
        "Element" => kind == NodeKind::Element,
        "HTMLElement" => kind == NodeKind::Element && ns == HTML_NAMESPACE,
        "HTMLFormElement" => {
            kind == NodeKind::Element
                && ns == HTML_NAMESPACE
                && tag_name.is_some_and(|t| t.eq_ignore_ascii_case("form"))
        }
        "SVGElement" => kind == NodeKind::Element && ns == SVG_NAMESPACE,
        "Document" => kind == NodeKind::Document,
        "DocumentFragment" => kind == NodeKind::Fragment,
        "CharacterData" => matches!(
            kind,
            NodeKind::Text | NodeKind::CData | NodeKind::Comment | NodeKind::ProcessingInstruction
        ),
        "Text" => kind.is_text(),
        "CDATASection" => kind == NodeKind::CData,
        "ProcessingInstruction" => kind == NodeKind::ProcessingInstruction,
        "Comment" => kind == NodeKind::Comment,
        "DocumentType" => kind == NodeKind::Doctype,
        _ => false,
    }
}

pub fn element_url_reflection_attribute(tag_name: &str) -> Option<&'static str> {
    let lower = tag_name.trim().to_ascii_lowercase();
    match lower.as_str() {
        "a" | "area" | "link" | "base" => Some("href"),
        "script" | "img" | "iframe" | "input" | "source" | "video" | "audio" | "embed"
        | "track" => Some("src"),
        "form" => Some("action"),
        "button" => Some("formaction"),
        "q" | "blockquote" | "ins" | "del" => Some("cite"),
        "object" => Some("data"),
        _ => None,
    }
}

/// Document observer limits, script ready-state, foreign SVG/MathML adjustments, form-associated tags, and HTML scope tags (`src/document-observers.ts`, `src/document-script-state.ts`, `src/html-foreign.ts`, `src/html-form-association.ts`, `src/html-formatting.ts`, `src/html-scope.ts`).
pub const DOCUMENT_OBSERVER_MAX_OBSERVERS: usize = 256;
pub const DOCUMENT_OBSERVER_MAX_REGISTRATIONS: usize = 2048;
pub const DOCUMENT_OBSERVER_MAX_RECORDS_PER_OBSERVER: usize = 1024;
pub const DOCUMENT_OBSERVER_MAX_RECORDS: usize = 4096;

pub fn validate_document_observer_limits(
    max_observers: Option<usize>,
    max_registrations: Option<usize>,
    max_records: Option<usize>,
) -> Result<(usize, usize, usize), &'static str> {
    let obs = max_observers.unwrap_or(DOCUMENT_OBSERVER_MAX_OBSERVERS);
    let regs = max_registrations.unwrap_or(DOCUMENT_OBSERVER_MAX_REGISTRATIONS);
    let recs = max_records.unwrap_or(DOCUMENT_OBSERVER_MAX_RECORDS);
    if obs == 0 || regs == 0 || recs == 0 {
        return Err("Invalid observer limit");
    }
    Ok((obs, regs, recs))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentReadyState {
    Loading,
    Interactive,
    Complete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptLoadMode {
    Classic,
    ClassicAndModule,
}

pub fn adjust_foreign_svg_tag_name(name: &str) -> &str {
    match name {
        "altglyph" => "altGlyph",
        "altglyphdef" => "altGlyphDef",
        "altglyphitem" => "altGlyphItem",
        "animatecolor" => "animateColor",
        "animatemotion" => "animateMotion",
        "animatetransform" => "animateTransform",
        "clippath" => "clipPath",
        "feblend" => "feBlend",
        "fecolormatrix" => "feColorMatrix",
        "fecomponenttransfer" => "feComponentTransfer",
        "fecomposite" => "feComposite",
        "feconvolvematrix" => "feConvolveMatrix",
        "fediffuselighting" => "feDiffuseLighting",
        "fedisplacementmap" => "feDisplacementMap",
        "fedistantlight" => "feDistantLight",
        "fedropshadow" => "feDropShadow",
        "feflood" => "feFlood",
        "fefunca" => "feFuncA",
        "fefuncb" => "feFuncB",
        "fefuncg" => "feFuncG",
        "fefuncr" => "feFuncR",
        "fegaussianblur" => "feGaussianBlur",
        "feimage" => "feImage",
        "femerge" => "feMerge",
        "femergenode" => "feMergeNode",
        "femorphology" => "feMorphology",
        "feoffset" => "feOffset",
        "fepointlight" => "fePointLight",
        "fespecularlighting" => "feSpecularLighting",
        "fespotlight" => "feSpotLight",
        "fetile" => "feTile",
        "feturbulence" => "feTurbulence",
        "foreignobject" => "foreignObject",
        "glyphref" => "glyphRef",
        "lineargradient" => "linearGradient",
        "radialgradient" => "radialGradient",
        "textpath" => "textPath",
        _ => name,
    }
}

pub fn adjust_foreign_attribute_name<'a>(name: &'a str, namespace: &str) -> &'a str {
    if namespace == SVG_NAMESPACE {
        match name {
            "attributename" => "attributeName",
            "attributetype" => "attributeType",
            "basefrequency" => "baseFrequency",
            "baseprofile" => "baseProfile",
            "calcmode" => "calcMode",
            "clippathunits" => "clipPathUnits",
            "diffuseconstant" => "diffuseConstant",
            "edgemode" => "edgeMode",
            "filterunits" => "filterUnits",
            "glyphref" => "glyphRef",
            "gradienttransform" => "gradientTransform",
            "gradientunits" => "gradientUnits",
            "kernelmatrix" => "kernelMatrix",
            "kernelunitlength" => "kernelUnitLength",
            "keypoints" => "keyPoints",
            "keysplines" => "keySplines",
            "keytimes" => "keyTimes",
            "lengthadjust" => "lengthAdjust",
            "limitingconeangle" => "limitingConeAngle",
            "markerheight" => "markerHeight",
            "markerunits" => "markerUnits",
            "markerwidth" => "markerWidth",
            "maskcontentunits" => "maskContentUnits",
            "maskunits" => "maskUnits",
            "numoctaves" => "numOctaves",
            "pathlength" => "pathLength",
            "patterncontentunits" => "patternContentUnits",
            "patterntransform" => "patternTransform",
            "patternunits" => "patternUnits",
            "pointsatx" => "pointsAtX",
            "pointsaty" => "pointsAtY",
            "pointsatz" => "pointsAtZ",
            "preservealpha" => "preserveAlpha",
            "preserveaspectratio" => "preserveAspectRatio",
            "primitiveunits" => "primitiveUnits",
            "refx" => "refX",
            "refy" => "refY",
            "repeatcount" => "repeatCount",
            "repeatdur" => "repeatDur",
            "requiredextensions" => "requiredExtensions",
            "requiredfeatures" => "requiredFeatures",
            "specularconstant" => "specularConstant",
            "specularexponent" => "specularExponent",
            "spreadmethod" => "spreadMethod",
            "startoffset" => "startOffset",
            "stddeviation" => "stdDeviation",
            "stitchtiles" => "stitchTiles",
            "surfacescale" => "surfaceScale",
            "systemlanguage" => "systemLanguage",
            "tablevalues" => "tableValues",
            "targetx" => "targetX",
            "targety" => "targetY",
            "textlength" => "textLength",
            "viewbox" => "viewBox",
            "viewtarget" => "viewTarget",
            "xchannelselector" => "xChannelSelector",
            "ychannelselector" => "yChannelSelector",
            "zoomandpan" => "zoomAndPan",
            _ => name,
        }
    } else if namespace == MATHML_NAMESPACE && name == "definitionurl" {
        "definitionURL"
    } else {
        name
    }
}

pub fn is_foreign_html_breakout_tag(tag: &str) -> bool {
    matches!(
        tag,
        "b" | "big"
            | "blockquote"
            | "body"
            | "br"
            | "center"
            | "code"
            | "dd"
            | "div"
            | "dl"
            | "dt"
            | "em"
            | "embed"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "head"
            | "hr"
            | "i"
            | "img"
            | "li"
            | "listing"
            | "menu"
            | "meta"
            | "nobr"
            | "ol"
            | "p"
            | "pre"
            | "ruby"
            | "s"
            | "small"
            | "span"
            | "strong"
            | "strike"
            | "sub"
            | "sup"
            | "table"
            | "tt"
            | "u"
            | "ul"
            | "var"
    )
}

pub fn is_html_scope_boundary_tag(tag: &str) -> bool {
    matches!(
        tag,
        "applet"
            | "caption"
            | "html"
            | "table"
            | "td"
            | "th"
            | "marquee"
            | "object"
            | "select"
            | "template"
    )
}

pub fn is_implied_end_tag(tag: &str) -> bool {
    matches!(
        tag,
        "dd" | "dt" | "li" | "optgroup" | "option" | "p" | "rb" | "rp" | "rt" | "rtc"
    )
}

pub fn is_body_end_allowed_tag(tag: &str) -> bool {
    is_implied_end_tag(tag)
        || matches!(
            tag,
            "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" | "body" | "html"
        )
}

/// Button default type resolution, proleptic Gregorian days-before-year, and action-wait polling bounds (`src/button-type.ts`, `src/calendar-validity.ts`, `src/action-wait.ts`).
pub fn resolve_button_type(
    type_attr: Option<&str>,
    has_command_or_commandfor: bool,
    parent_is_select: bool,
) -> &'static str {
    if let Some(raw) = type_attr {
        let lower = raw.to_ascii_lowercase();
        if lower == "submit" {
            return "submit";
        }
        if lower == "reset" {
            return "reset";
        }
        if lower == "button" {
            return "button";
        }
    }
    if has_command_or_commandfor || parent_is_select {
        "button"
    } else {
        "submit"
    }
}

pub fn is_submit_button_element(
    tag_name: &str,
    type_attr: Option<&str>,
    has_command_or_commandfor: bool,
    parent_is_select: bool,
) -> bool {
    if tag_name.eq_ignore_ascii_case("button") {
        resolve_button_type(type_attr, has_command_or_commandfor, parent_is_select) == "submit"
    } else if tag_name.eq_ignore_ascii_case("input") {
        matches!(
            type_attr.unwrap_or("text").to_ascii_lowercase().as_str(),
            "submit" | "image"
        )
    } else {
        false
    }
}

pub fn days_before_year(year: i64) -> i64 {
    let previous = year - 1;
    previous * 365 + previous / 4 - previous / 100 + previous / 400
}

pub fn validate_action_wait_limits(
    interval_ms: Option<usize>,
    max_polls: Option<usize>,
) -> Result<(usize, usize), &'static str> {
    let interval = interval_ms.unwrap_or(25);
    let polls = max_polls.unwrap_or(2048);
    if !(1..=1000).contains(&interval) || !(1..=10_000).contains(&polls) {
        return Err("Invalid action wait limits");
    }
    Ok((interval, polls))
}

/// Generated control target limits and reference validation (`src/generated-controls.ts`).
pub const GENERATED_CONTROL_MAX_TARGETS: usize = 4096;

pub fn validate_generated_control_reference(
    reference: &str,
) -> Result<(usize, usize), &'static str> {
    if reference.is_empty() || reference.len() > 80 {
        return Err("Invalid generated control reference");
    }
    let Some(rest) = reference.strip_prefix('u') else {
        return Err("Invalid generated control reference");
    };
    let Some((root_str, owner_str)) = rest.split_once("-details-") else {
        return Err("Invalid generated control reference");
    };
    let valid_pos_int = |s: &str| {
        !s.is_empty()
            && !s.starts_with('0')
            && s.bytes().all(|b| b.is_ascii_digit())
            && s.parse::<usize>().is_ok()
    };
    if !valid_pos_int(root_str) || !valid_pos_int(owner_str) {
        return Err("Invalid generated control reference");
    }
    Ok((
        root_str.parse::<usize>().unwrap(),
        owner_str.parse::<usize>().unwrap(),
    ))
}

/// Select typeahead limits, React Flight data script detection, and rustdoc line-number anchor ID validation (`src/select-typeahead.ts`, `src/react-streaming.ts`, `src/rustdoc-code-gutters.ts`).
pub const SELECT_TYPEAHEAD_TIMEOUT_MS: u64 = 1000;
pub const SELECT_TYPEAHEAD_MAX_PREFIX_CODE_UNITS: usize = 128;
pub const SELECT_TYPEAHEAD_MAX_LABEL_CODE_UNITS: usize = 4096;
pub const SELECT_TYPEAHEAD_MAX_SCANNED_CODE_UNITS: usize = 65_536;

pub fn is_flight_data_push_script(source: &str) -> bool {
    let trimmed = source
        .strip_suffix(';')
        .map(str::trim)
        .unwrap_or_else(|| source.trim());
    let rest = trimmed
        .strip_prefix("self.__next_f.push(")
        .or_else(|| trimmed.strip_prefix("(self.__next_f=self.__next_f||[]).push("));
    let Some(inner) = rest.and_then(|s| s.strip_suffix(')')) else {
        return false;
    };
    let arr = inner
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'));
    let Some(body) = arr.map(str::trim) else {
        return false;
    };
    if body.is_empty() {
        return false;
    }
    if let Some((first, second)) = body.split_once(',') {
        let first_ok = first.trim().parse::<f64>().is_ok_and(f64::is_finite);
        let s = second.trim();
        let second_ok = s.len() >= 2 && s.starts_with('"') && s.ends_with('"');
        first_ok && second_ok
    } else {
        body.parse::<f64>().is_ok_and(f64::is_finite)
    }
}

pub fn is_rustdoc_line_number_anchor_id(id_attr: &str, href_attr: &str, label_text: &str) -> bool {
    if id_attr.is_empty()
        || id_attr.len() > 9
        || id_attr.starts_with('0')
        || !id_attr.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    label_text == id_attr && href_attr.strip_prefix('#') == Some(id_attr)
}

/// HTML doctype token parsing (`src/html-doctype.ts`), document origin (`src/html-document-family.ts`),
/// selector validity control tags (`src/selector-validity.ts`), and root scroll properties (`src/root-scroll.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlDoctypeToken {
    pub name: Option<String>,
    pub public_id: Option<String>,
    pub system_id: Option<String>,
    pub force_quirks: bool,
}

pub fn read_html_doctype(source: &str) -> HtmlDoctypeToken {
    let trimmed = source.trim();
    let inner = trimmed
        .strip_prefix("<!DOCTYPE")
        .or_else(|| trimmed.strip_prefix("<!doctype"))
        .and_then(|s| s.strip_suffix('>'))
        .map(str::trim);
    let Some(body) = inner else {
        return HtmlDoctypeToken {
            name: None,
            public_id: None,
            system_id: None,
            force_quirks: true,
        };
    };
    if body.is_empty() {
        return HtmlDoctypeToken {
            name: None,
            public_id: None,
            system_id: None,
            force_quirks: true,
        };
    }
    let name = body
        .split_ascii_whitespace()
        .next()
        .map(str::to_ascii_lowercase);
    let force_quirks = name.as_deref() != Some("html");
    HtmlDoctypeToken {
        name,
        public_id: None,
        system_id: None,
        force_quirks,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentOrigin {
    pub serialized: String,
    pub opaque: bool,
}

pub fn resolve_document_origin(url: &str) -> DocumentOrigin {
    if let Some((scheme, rest)) = url.split_once("://") {
        let sch = scheme.to_ascii_lowercase();
        if matches!(sch.as_str(), "http" | "https" | "ws" | "wss") {
            let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
            if !authority.is_empty() {
                return DocumentOrigin {
                    serialized: format!("{sch}://{authority}"),
                    opaque: false,
                };
            }
        }
    }
    DocumentOrigin {
        serialized: "null".to_owned(),
        opaque: true,
    }
}

pub fn is_selector_validity_control_tag(tag_name: &str) -> bool {
    matches!(
        tag_name.to_ascii_lowercase().as_str(),
        "input" | "select" | "textarea" | "button"
    )
}

pub const ROOT_SCROLL_PROPERTIES: [&str; 4] =
    ["scrollTop", "scrollLeft", "scrollWidth", "scrollHeight"];

/// Canvas intrinsic dimensions & budget limits (`src/document-canvases.ts`),
/// document image limits (`src/document-images.ts`), and shared document resources (`src/document-resources.ts`).
pub const CANVAS_MAX_CONTEXTS: usize = 64;
pub const CANVAS_MAX_SAVED_STATES: usize = 64;
pub const DOCUMENT_IMAGE_MAX_ELEMENTS: usize = 256;
pub const DOCUMENT_IMAGE_MAX_REQUESTS: usize = 128;
pub const DOCUMENT_IMAGE_MAX_CONCURRENT: usize = 4;
pub const DOCUMENT_IMAGE_MAX_RESPONSE_BYTES: usize = 8_388_608;
pub const DOCUMENT_IMAGE_TIMEOUT_MS: usize = 10_000;
pub const DOCUMENT_RESOURCE_MAX_DOCUMENTS: usize = 16;
pub const DOCUMENT_RESOURCE_MAX_NODES: usize = 50_000;
pub const DOCUMENT_RESOURCE_MAX_TEXT_CODE_UNITS: usize = 2_000_000;

pub fn parse_canvas_dimension(raw: Option<&str>, fallback: u32) -> u32 {
    let Some(s) = raw else {
        return fallback;
    };
    let trimmed = s.trim_start_matches(['\t', '\n', '\x0c', '\r', ' ']);
    let digits = trimmed.strip_prefix('+').unwrap_or(trimmed);
    let prefix = &digits[..digits.bytes().take_while(u8::is_ascii_digit).count()];
    if prefix.is_empty() {
        return fallback;
    }
    prefix
        .parse::<u64>()
        .ok()
        .filter(|&v| v <= 2_147_483_647)
        .map_or(fallback, |v| v as u32)
}

pub fn resolve_canvas_intrinsic_size(
    width_attr: Option<&str>,
    height_attr: Option<&str>,
) -> (u32, u32) {
    (
        parse_canvas_dimension(width_attr, 300),
        parse_canvas_dimension(height_attr, 150),
    )
}

pub fn validate_document_image_limits(
    max_elements: Option<usize>,
    max_requests: Option<usize>,
    max_concurrent: Option<usize>,
) -> Result<(usize, usize, usize), &'static str> {
    let elements = max_elements.unwrap_or(DOCUMENT_IMAGE_MAX_ELEMENTS);
    let requests = max_requests.unwrap_or(DOCUMENT_IMAGE_MAX_REQUESTS);
    let concurrent = max_concurrent.unwrap_or(DOCUMENT_IMAGE_MAX_CONCURRENT);
    if elements == 0
        || elements > DOCUMENT_IMAGE_MAX_ELEMENTS
        || requests == 0
        || requests > DOCUMENT_IMAGE_MAX_REQUESTS
        || concurrent == 0
        || concurrent > DOCUMENT_IMAGE_MAX_CONCURRENT
    {
        return Err("Invalid image owner limit");
    }
    Ok((elements, requests, concurrent))
}

pub fn validate_document_resource_limits(
    max_documents: Option<usize>,
    max_nodes: Option<usize>,
    max_text_code_units: Option<usize>,
) -> Result<(usize, usize, usize), &'static str> {
    let docs = max_documents.unwrap_or(DOCUMENT_RESOURCE_MAX_DOCUMENTS);
    let nodes = max_nodes.unwrap_or(DOCUMENT_RESOURCE_MAX_NODES);
    let text = max_text_code_units.unwrap_or(DOCUMENT_RESOURCE_MAX_TEXT_CODE_UNITS);
    if docs == 0 || docs > DOCUMENT_RESOURCE_MAX_DOCUMENTS || nodes == 0 || text == 0 {
        return Err("Invalid document resource limit");
    }
    Ok((docs, nodes, text))
}

/// Document body tag check (`src/document-elements.ts`), child hierarchy validation (`src/document-hierarchy.ts`),
/// and select option count validation (`src/document-selection.ts`).
pub const SELECT_SELECTION_MAX_OPTIONS: usize = 50_000;

#[must_use]
pub fn is_document_body_tag(tag_name: &str) -> bool {
    matches!(tag_name.to_ascii_lowercase().as_str(), "body" | "frameset")
}

pub fn validate_document_child_hierarchy(child_kinds: &[&str]) -> Result<(), &'static str> {
    let mut elements = 0_usize;
    let mut doctypes = 0_usize;
    for &kind in child_kinds {
        if kind == "element" {
            elements += 1;
        }
        if kind == "doctype" {
            doctypes += 1;
        }
        if kind == "text" || elements > 1 || doctypes > 1 || (kind == "doctype" && elements > 0) {
            return Err("Invalid document child hierarchy");
        }
    }
    Ok(())
}

pub fn validate_select_selection_count(
    selected_count: usize,
    has_multiple: bool,
) -> Result<usize, &'static str> {
    if selected_count > SELECT_SELECTION_MAX_OPTIONS {
        return Err("Invalid select selection");
    }
    if !has_multiple && selected_count > 1 {
        return Err("Single select requires at most one option");
    }
    Ok(selected_count)
}

/// Keyboard chord parsing & held limits (`src/keyboard-state.ts`) and text cursor offsets (`src/keyboard-text.ts`).
pub const KEYBOARD_MAX_HELD_KEYS: usize = 64;
pub const KEYBOARD_MAX_KEY_CODE_UNITS: usize = 128;

#[must_use]
pub fn previous_text_offset(value: &str, byte_offset: usize) -> usize {
    let clamped = byte_offset.min(value.len());
    value[..clamped]
        .char_indices()
        .next_back()
        .map_or(0, |(idx, _)| idx)
}

#[must_use]
pub fn next_text_offset(value: &str, byte_offset: usize) -> usize {
    let clamped = byte_offset.min(value.len());
    let mut iter = value[clamped..].char_indices();
    let _ = iter.next();
    iter.next().map_or(value.len(), |(idx, _)| clamped + idx)
}

pub fn parse_keyboard_chord(input: &str) -> Result<Vec<String>, &'static str> {
    if input.is_empty() || input.len() > KEYBOARD_MAX_KEY_CODE_UNITS {
        return Err("Invalid keyboard key");
    }
    let parts: Vec<&str> = if input == "+" {
        vec!["+"]
    } else if let Some(prefix) = input.strip_suffix("++") {
        let mut v: Vec<&str> = prefix.split('+').collect();
        v.push("+");
        v
    } else {
        input.split('+').collect()
    };
    let mut out = Vec::with_capacity(parts.len());
    for (idx, &part) in parts.iter().enumerate() {
        if part.is_empty() {
            return Err("Invalid keyboard key");
        }
        let lower = part.to_ascii_lowercase();
        let is_mod = matches!(
            lower.as_str(),
            "shift"
                | "shiftleft"
                | "shiftright"
                | "control"
                | "controlleft"
                | "controlright"
                | "alt"
                | "altleft"
                | "altright"
                | "meta"
                | "metaleft"
                | "metaright"
        );
        if idx + 1 < parts.len() && !is_mod {
            return Err("Invalid keyboard modifier combination");
        }
        out.push(part.to_owned());
    }
    Ok(out)
}

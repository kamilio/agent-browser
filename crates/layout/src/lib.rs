mod color_mix;
pub mod font_face;
mod relative_color;
mod flex_layout;
mod grid_line;
mod grid_template;
pub use grid_template::{grid_components, serialize_grid};
mod translation;
mod transform;
pub use transform::parse_absolute_transform;
pub mod box_model;
pub mod image_decoder;
mod properties;
pub use properties::StyleProperties;
pub mod raster;
pub mod snapshot;
pub mod media;
pub mod style;

pub use box_model::{LayoutTree, Rect};
pub use image_decoder::{
    DecodedImage, ImageFormat, adler32, crc32, decode_base64, decode_data_url_image, decode_gif,
    decode_image, decode_jpeg, decode_png, decode_svg_image, inflate_zlib,
};
pub use raster::{
    Framebuffer, bitmap_glyph, parse_rgba, render_page_to_framebuffer, render_page_to_pdf,
};
pub use snapshot::{
    AccessibilityNode, DocumentFeedEntry, DocumentMetadata, ExtractedTable, ExtractedTableCell,
    ExtractedTableRow, FormSubmission, GeneratedLocator, MarkdownHttpResponse,
    MarkdownRenderOptions, MarkdownSourceHeading, MarkdownSourceLink, MarkdownSourceOutline,
    PageSnapshot, SnapshotSearchContextLine, SnapshotSearchMatch, SnapshotSearchOptions,
    SnapshotSearchResult, TargetLocator, discover_markdown_outline, discover_markdown_source_links,
    extract_document_metadata, extract_heading_section_markdown, extract_markdown, extract_tables,
    extract_visible_text, extract_visible_text_from_node, generate_playwright_locator,
    parse_target_locator, render_page_as_markdown, resolve_target_locator, serialize_form,
    serve_page_as_markdown,
};
pub use style::{
    ComputedStyle, Display, EdgeSizes, FlexDirection, Position, TextTransform, Visibility,
    apply_text_transform, compute_styles, compute_styles_with_viewport, evaluate_media_query, resolve_css_variables,
};

pub mod svg;
pub use svg::{
    SvgGradientStop, SvgLinearGradient, SvgPathCommand, SvgSpreadMethod, flatten_svg_path,
    parse_svg_path, rasterize_svg_subtree, svg_path_bounds,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceIndexSearchDocument {
    pub doc_id: usize,
    pub docname: String,
    pub title: String,
    pub title_matches: usize,
    pub body_matches: usize,
    pub snippet: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceIndexSearchResult {
    pub kind: &'static str,
    pub semantics: &'static str,
    pub terms: Vec<String>,
    pub total_matches: usize,
    pub truncated: bool,
    pub documents: Vec<SourceIndexSearchDocument>,
}

/// Searches a page's heading-delimited Markdown sections using literal term-intersection
/// semantics (`source-only-literal-term-intersection`), mirroring `src/source-search-index.ts`.
pub fn search_page_markdown_index(
    tree: &agent_browser_dom::DocumentTree,
    layout: &LayoutTree,
    terms: &[&str],
    limit: usize,
) -> SourceIndexSearchResult {
    let normalized_terms: Vec<String> = terms
        .iter()
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    let full_md = render_page_as_markdown(tree, layout, &MarkdownRenderOptions::default());
    let outline = discover_markdown_outline(&full_md);

    let mut sections: Vec<(String, String, String)> = Vec::new();
    if outline.entries.is_empty() {
        sections.push(("root".to_owned(), "Document".to_owned(), full_md));
    } else {
        for entry in &outline.entries {
            let slug = entry
                .title
                .to_ascii_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect::<String>();
            let body = extract_heading_section_markdown(tree, layout, &entry.title)
                .unwrap_or_else(|| full_md.clone());
            sections.push((slug, entry.title.clone(), body));
        }
    }

    let mut matched = Vec::new();
    for (doc_id, (slug, title, body)) in sections.into_iter().enumerate() {
        if normalized_terms.is_empty() {
            continue;
        }
        let title_lower = title.to_ascii_lowercase();
        let body_lower = body.to_ascii_lowercase();
        let all_present = normalized_terms
            .iter()
            .all(|term| title_lower.contains(term) || body_lower.contains(term));
        if !all_present {
            continue;
        }
        let title_matches: usize = normalized_terms
            .iter()
            .map(|term| title_lower.matches(term.as_str()).count())
            .sum();
        let body_matches: usize = normalized_terms
            .iter()
            .map(|term| body_lower.matches(term.as_str()).count())
            .sum();
        let snippet: String = body
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(160)
            .collect();
        matched.push(SourceIndexSearchDocument {
            doc_id,
            docname: slug,
            title,
            title_matches,
            body_matches,
            snippet,
        });
    }

    matched.sort_by(|a, b| {
        b.title_matches
            .cmp(&a.title_matches)
            .then_with(|| b.body_matches.cmp(&a.body_matches))
            .then_with(|| a.doc_id.cmp(&b.doc_id))
    });

    let total_matches = matched.len();
    let effective_limit = limit.clamp(1, 100);
    let truncated = matched.len() > effective_limit;
    matched.truncate(effective_limit);

    SourceIndexSearchResult {
        kind: "source-index-search-v1",
        semantics: "source-only-literal-term-intersection",
        terms: normalized_terms,
        total_matches,
        truncated,
        documents: matched,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeSourceAttribute {
    pub tag: String,
    pub class_name: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeSourceRange {
    pub kind: &'static str,
    pub tag: String,
    pub class_token: Option<String>,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeSourceBlock {
    pub node_id: agent_browser_dom::NodeId,
    pub text: String,
    pub text_code_units: usize,
    pub attributes: Vec<CodeSourceAttribute>,
    pub ranges: Vec<CodeSourceRange>,
}

/// Extracts `<pre>` code blocks along with `<pre>`/`<code>` class attributes and
/// inline `<span>`/`<strong>`/`<em>` syntax ranges in UTF-16 code units.
///
/// Mirrors `src/code-source-context.ts` (`extractCodeSourceContexts`).
pub fn extract_code_source_contexts(
    tree: &agent_browser_dom::DocumentTree,
) -> Vec<CodeSourceBlock> {
    use agent_browser_dom::NodeKind;

    let mut blocks = Vec::new();
    let mut stack = vec![tree.root()];
    while let Some(curr) = stack.pop() {
        let Ok(node) = tree.get(curr) else {
            continue;
        };
        if node.kind == NodeKind::Element && node.tag_name.eq_ignore_ascii_case("pre") {
            let mut text = String::new();
            let mut attributes = Vec::new();
            let mut ranges = Vec::new();

            fn walk_pre(
                tree: &agent_browser_dom::DocumentTree,
                id: agent_browser_dom::NodeId,
                text: &mut String,
                attributes: &mut Vec<CodeSourceAttribute>,
                ranges: &mut Vec<CodeSourceRange>,
            ) {
                let Ok(n) = tree.get(id) else {
                    return;
                };
                match n.kind {
                    NodeKind::Text | NodeKind::CData => {
                        text.push_str(&n.data);
                    }
                    NodeKind::Element => {
                        let tag = n.tag_name.to_ascii_lowercase();
                        let start = text.encode_utf16().count();
                        let class_attr = n
                            .attributes
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case("class"))
                            .map(|(_, v)| v.clone());
                        for &child in &n.children {
                            walk_pre(tree, child, text, attributes, ranges);
                        }
                        let end = text.encode_utf16().count();
                        if end > start {
                            if (tag == "pre" || tag == "code") && class_attr.is_some() {
                                attributes.push(CodeSourceAttribute {
                                    tag,
                                    class_name: class_attr.unwrap_or_default(),
                                    start,
                                    end,
                                });
                            } else if matches!(tag.as_str(), "span" | "strong" | "b" | "em" | "i") {
                                let kind = if tag == "span" { "class" } else { "emphasis" };
                                ranges.push(CodeSourceRange {
                                    kind,
                                    tag,
                                    class_token: class_attr,
                                    start,
                                    end,
                                });
                            }
                        }
                    }
                    _ => {
                        for &child in &n.children {
                            walk_pre(tree, child, text, attributes, ranges);
                        }
                    }
                }
            }

            walk_pre(tree, curr, &mut text, &mut attributes, &mut ranges);
            let text_code_units = text.encode_utf16().count();
            blocks.push(CodeSourceBlock {
                node_id: curr,
                text,
                text_code_units,
                attributes,
                ranges,
            });
            continue;
        }
        for &child in node.children.iter().rev() {
            stack.push(child);
        }
    }
    blocks
}

/// Validates an RFC 6901 JSON Pointer (`""` or `"/segment/..."`).
///
/// Mirrors `src/json-source-selection.ts` (`validateJsonSourcePointer`).
pub fn validate_json_source_pointer(pointer: &str) -> Result<Vec<String>, String> {
    if pointer.len() > 4096 {
        return Err("JSON pointer exceeds the code-unit limit".to_owned());
    }
    if pointer.is_empty() {
        return Ok(Vec::new());
    }
    if !pointer.starts_with('/') {
        return Err("JSON pointer must start with /".to_owned());
    }
    let mut segments = Vec::new();
    for raw_seg in pointer[1..].split('/') {
        if segments.len() >= 128 {
            return Err("JSON pointer exceeds the segment limit".to_owned());
        }
        let mut unescaped = String::with_capacity(raw_seg.len());
        let mut chars = raw_seg.chars();
        while let Some(ch) = chars.next() {
            if ch == '~' {
                match chars.next() {
                    Some('0') => unescaped.push('~'),
                    Some('1') => unescaped.push('/'),
                    _ => return Err("Invalid JSON pointer escape".to_owned()),
                }
            } else {
                unescaped.push(ch);
            }
        }
        segments.push(unescaped);
    }
    Ok(segments)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CollapsedTableBorderKind {
    Table = 1,
    ColumnGroup = 2,
    Column = 3,
    RowGroup = 4,
    Row = 5,
    Cell = 6,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CollapsedBorderStyle {
    None = 0,
    Groove = 1,
    Dashed = 2,
    Solid = 3,
    Hidden = 4,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CollapsedTableBorderCandidate {
    pub style: CollapsedBorderStyle,
    pub width: f32,
    pub color: [u8; 4],
    pub kind: CollapsedTableBorderKind,
}

/// Resolves competing collapsed table borders per CSS 2.1 §17.6.2 (`border-collapse: collapse`):
/// 1. `border-style: hidden` suppresses all borders (`None`).
/// 2. Wider border wins (`width`).
/// 3. Style priority (`Solid > None`).
/// 4. Element specificity (`Cell > Row > RowGroup > Column > ColumnGroup > Table`).
///
/// Mirrors `src/table-collapsed-borders.ts`.
pub fn resolve_collapsed_table_border(
    candidates: &[CollapsedTableBorderCandidate],
) -> Option<CollapsedTableBorderCandidate> {
    if candidates
        .iter()
        .any(|c| c.style == CollapsedBorderStyle::Hidden)
    {
        return None;
    }
    candidates
        .iter()
        .filter(|c| c.style != CollapsedBorderStyle::None && c.width > 0.0)
        .max_by(|a, b| {
            a.width
                .partial_cmp(&b.width)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.style.cmp(&b.style))
                .then_with(|| a.kind.cmp(&b.kind))
        })
        .cloned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextLineTarget {
    pub line: usize,
    pub column: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextLineDiscovery {
    pub entries: Vec<TextLineTarget>,
    pub total_lines: usize,
    pub matched_lines: usize,
    pub source_code_units: usize,
    pub truncated: bool,
}

/// Discovers 1-based `(line, column)` occurrences of `query` in `source` using bounded entry limits.
///
/// Mirrors `src/text-line-discovery.ts` (`discoverTextLines`).
pub fn discover_text_lines(
    source: &str,
    query: &str,
    max_entries: usize,
) -> Result<TextLineDiscovery, String> {
    if query.is_empty() || query.len() > 256 || query.contains('\n') || query.contains('\r') {
        return Err("Invalid text line discovery query".to_owned());
    }
    let limit = max_entries.clamp(1, 200);
    let source_code_units = source.encode_utf16().count();
    let lines: Vec<&str> = source.lines().collect();
    let total_lines = lines.len().max(1);
    let mut entries = Vec::new();
    let mut matched_lines = 0usize;
    let mut truncated = false;

    for (idx, line_str) in lines.iter().enumerate() {
        if let Some(byte_pos) = line_str.find(query) {
            matched_lines += 1;
            if entries.len() < limit {
                let col_utf16 = line_str[..byte_pos].encode_utf16().count() + 1;
                entries.push(TextLineTarget {
                    line: idx + 1,
                    column: col_utf16,
                });
            } else {
                truncated = true;
            }
        }
    }

    Ok(TextLineDiscovery {
        entries,
        total_lines,
        matched_lines,
        source_code_units,
        truncated,
    })
}

/// Extracts a 1-based inclusive line range `[start_line..=end_line]` from `source`.
///
/// Mirrors `src/text-line-extraction.ts`.
pub fn extract_text_line_range(source: &str, start_line: usize, end_line: usize) -> Option<String> {
    if start_line == 0 || end_line < start_line {
        return None;
    }
    let lines: Vec<&str> = source.lines().collect();
    if start_line > lines.len() {
        return None;
    }
    let end_clamped = end_line.min(lines.len());
    Some(lines[start_line - 1..end_clamped].join("\n"))
}

/// Computes UTF-16 code unit grapheme cluster boundary offsets (`0..=len_utf16`),
/// keeping surrogate pairs, variation selectors, combining marks, and ZWJ sequences
/// grouped together.
///
/// Mirrors `src/text-grapheme-boundaries.ts` (`textGraphemeBoundaries`).
pub fn text_grapheme_boundaries(text: &str) -> Result<Vec<usize>, String> {
    let total_utf16 = text.encode_utf16().count();
    if total_utf16 > 500_000 {
        return Err("Grapheme text length limit exceeded".to_owned());
    }
    let mut boundaries = vec![0usize];
    let mut utf16_offset = 0usize;
    let mut prev_was_zwj = false;
    let mut prev_was_cr = false;

    for (idx, ch) in text.chars().enumerate() {
        let ch_utf16 = ch.len_utf16();
        let is_combining = matches!(
            ch as u32,
            0x0300..=0x036F
                | 0x1AB0..=0x1AFF
                | 0x1DC0..=0x1DFF
                | 0x20D0..=0x20FF
                | 0xFE00..=0xFE0F
                | 0xFE20..=0xFE2F
                | 0x1F3FB..=0x1F3FF
        );
        let is_zwj = ch == '\u{200D}';
        let is_lf_after_cr = prev_was_cr && ch == '\n';

        if idx > 0 && !is_combining && !is_zwj && !prev_was_zwj && !is_lf_after_cr {
            boundaries.push(utf16_offset);
        }
        utf16_offset += ch_utf16;
        prev_was_zwj = is_zwj;
        prev_was_cr = ch == '\r';
    }
    if total_utf16 > 0 {
        boundaries.push(total_utf16);
    }
    Ok(boundaries)
}

/// Computes character advance adjusted by CSS `word-spacing` for ASCII space (`' '`)
/// and NBSP (`'\u{00A0}'`), rejecting non-native separator glyphs or negative total advances.
///
/// Mirrors `src/word-spacing.ts` (`wordSpacingAdvance`).
pub fn word_spacing_advance(ch: char, advance: f32, spacing: f32) -> Result<f32, String> {
    if !advance.is_finite() || advance < 0.0 || !spacing.is_finite() {
        return Err("Invalid layout number for word spacing".to_owned());
    }
    if spacing == 0.0 || advance == 0.0 {
        return Ok(advance);
    }
    if matches!(ch as u32, 0x1361 | 0x10100 | 0x10101 | 0x1039F | 0x1091F) {
        return Err("Word spacing for non-native separator glyphs is unsupported".to_owned());
    }
    if ch != ' ' && ch != '\u{00A0}' {
        return Ok(advance);
    }
    let result = advance + spacing;
    if result < 0.0 {
        return Err("Word spacing with a backwards separator advance is unsupported".to_owned());
    }
    Ok(result)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CornerRadii {
    pub top_left: f32,
    pub top_right: f32,
    pub bottom_right: f32,
    pub bottom_left: f32,
}

/// Parses CSS `border-radius` shorthand (`1..=4` length tokens in `px`) into four corners.
///
/// Mirrors `src/css-radius.ts` (`parseRadiusDeclarations` / `expandCorners`).
pub fn parse_border_radius(raw: &str) -> Option<CornerRadii> {
    let before_slash = raw.split('/').next().unwrap_or(raw).trim();
    if before_slash.is_empty() {
        return None;
    }
    let vals: Vec<f32> = before_slash
        .split_whitespace()
        .map(|tok| tok.trim_end_matches("px").parse::<f32>().ok())
        .collect::<Option<Vec<f32>>>()?;
    if vals.is_empty() || vals.len() > 4 || vals.iter().any(|&v| !v.is_finite() || v < 0.0) {
        return None;
    }
    let tl = vals[0];
    let tr = vals.get(1).copied().unwrap_or(tl);
    let br = vals.get(2).copied().unwrap_or(tl);
    let bl = vals.get(3).copied().unwrap_or(tr);
    Some(CornerRadii {
        top_left: tl,
        top_right: tr,
        bottom_right: br,
        bottom_left: bl,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CssContentValue {
    pub value: String,
    pub text: Option<String>,
}

/// Parses CSS `content` property (`normal`, `none`, or quoted string with `\` escapes).
///
/// Mirrors `src/css-content.ts` (`parseCssContent`).
pub fn parse_css_content(source: &str) -> Option<CssContentValue> {
    let trimmed = source.trim();
    if trimmed.eq_ignore_ascii_case("normal") || trimmed.eq_ignore_ascii_case("none") {
        return Some(CssContentValue {
            value: trimmed.to_ascii_lowercase(),
            text: None,
        });
    }
    let quote = trimmed.chars().next()?;
    if (quote != '"' && quote != '\'') || !trimmed.ends_with(quote) || trimmed.len() < 2 {
        return None;
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    let mut text = String::new();
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let mut hex = String::new();
            while hex.len() < 6 {
                if let Some(&next_ch) = chars.peek() {
                    if next_ch.is_ascii_hexdigit() {
                        hex.push(next_ch);
                        chars.next();
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            }
            if !hex.is_empty() {
                if matches!(chars.peek(), Some(' ' | '\t')) {
                    chars.next();
                }
                let code = u32::from_str_radix(&hex, 16).unwrap_or(0xFFFD);
                text.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
            } else if let Some(escaped) = chars.next() {
                text.push(escaped);
            }
        } else {
            text.push(ch);
        }
    }
    Some(CssContentValue {
        value: format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\"")),
        text: Some(text),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CssDiagnosticSample {
    pub id: usize,
    pub code: String,
    pub scope: &'static str,
    pub property: Option<String>,
    pub value: Option<String>,
    pub selector: Option<String>,
    pub applicable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CssDiagnosticSnapshot {
    pub issues: std::collections::BTreeMap<String, usize>,
    pub applicable_issues: std::collections::BTreeMap<String, usize>,
    pub samples: Vec<CssDiagnosticSample>,
    pub sampled_occurrences: usize,
    pub omitted_occurrences: usize,
    pub truncated: bool,
}

/// Collects structured CSS diagnostics (`invalid-css-declaration`, `unimplemented-css-property`, etc.).
///
/// Mirrors `src/css-diagnostics.ts` (`CssDiagnosticCollector`).
#[derive(Clone, Debug, Default)]
pub struct CssDiagnosticCollector {
    max_samples: usize,
    issues: std::collections::BTreeMap<String, usize>,
    applicable_issues: std::collections::BTreeMap<String, usize>,
    samples: Vec<CssDiagnosticSample>,
    omitted: usize,
}

impl CssDiagnosticCollector {
    pub fn new(max_samples: usize) -> Self {
        Self {
            max_samples: max_samples.clamp(1, 256),
            issues: std::collections::BTreeMap::new(),
            applicable_issues: std::collections::BTreeMap::new(),
            samples: Vec::new(),
            omitted: 0,
        }
    }

    pub fn record(
        &mut self,
        code: &str,
        scope: &'static str,
        property: Option<&str>,
        value: Option<&str>,
        selector: Option<&str>,
        applicable: bool,
    ) {
        *self.issues.entry(code.to_owned()).or_insert(0) += 1;
        if applicable {
            *self.applicable_issues.entry(code.to_owned()).or_insert(0) += 1;
        }
        if self.samples.len() < self.max_samples {
            let id = self.samples.len() + 1;
            self.samples.push(CssDiagnosticSample {
                id,
                code: code.to_owned(),
                scope,
                property: property.map(str::to_owned),
                value: value.map(str::to_owned),
                selector: selector.map(str::to_owned),
                applicable,
            });
        } else {
            self.omitted += 1;
        }
    }

    pub fn snapshot(&self) -> CssDiagnosticSnapshot {
        CssDiagnosticSnapshot {
            issues: self.issues.clone(),
            applicable_issues: self.applicable_issues.clone(),
            samples: self.samples.clone(),
            sampled_occurrences: self.samples.len(),
            omitted_occurrences: self.omitted,
            truncated: self.omitted > 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CssImportRule {
    pub url: String,
    pub media: String,
}

/// Parses leading `@import` rules (`@import "style.css" screen;` or `@import url("style.css");`).
///
/// Mirrors `src/css-imports.ts` (`parseCssImports`).
pub fn parse_css_imports(css: &str) -> Vec<CssImportRule> {
    let mut imports = Vec::new();
    for statement in css.split(';') {
        let trimmed = statement.trim();
        if trimmed.is_empty() || trimmed.starts_with("@charset") {
            continue;
        }
        let Some(rest) = trimmed.strip_prefix("@import") else {
            break;
        };
        let rest = rest.trim();
        let (url, media) = if let Some(after_url) = rest.strip_prefix("url(") {
            if let Some(close_idx) = after_url.find(')') {
                let raw_u = after_url[..close_idx]
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'');
                let rem = after_url[close_idx + 1..].trim();
                (raw_u.to_owned(), rem.to_owned())
            } else {
                continue;
            }
        } else if let Some(quote) = rest.chars().next().filter(|&c| c == '"' || c == '\'') {
            let after_q = &rest[1..];
            if let Some(end_q) = after_q.find(quote) {
                let raw_u = &after_q[..end_q];
                let rem = after_q[end_q + 1..].trim();
                (raw_u.to_owned(), rem.to_owned())
            } else {
                continue;
            }
        } else {
            continue;
        };
        if !url.is_empty() && imports.len() < 64 {
            imports.push(CssImportRule { url, media });
        }
    }
    imports
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableSlotCellInput {
    pub id: usize,
    pub col_span: usize,
    pub row_span: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableSlotCell {
    pub id: usize,
    pub col_start: usize,
    pub col_end: usize,
    pub row_start: usize,
    pub row_end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableSlotPlacement {
    pub cells: Vec<TableSlotCell>,
    pub column_count: usize,
    pub row_count: usize,
}

/// Places HTML table cells with `colspan` and `rowspan` onto a 2D occupancy grid,
/// skipping slots already occupied by downward-growing `rowspan` cells from earlier rows.
///
/// Mirrors `src/table-slot-placement.ts` (`placeTableSlots`).
pub fn place_table_slots(rows: &[Vec<TableSlotCellInput>]) -> TableSlotPlacement {
    use std::collections::BTreeSet;
    let mut occupied: BTreeSet<(usize, usize)> = BTreeSet::new();
    let mut cells = Vec::new();
    let mut max_col = 0usize;
    let mut max_row = rows.len();

    for (row_idx, row_cells) in rows.iter().enumerate() {
        let mut col_cursor = 0usize;
        for cell in row_cells {
            let cspan = cell.col_span.clamp(1, 1000);
            let rspan = cell.row_span.clamp(1, 1000);
            while (0..cspan).any(|dc| occupied.contains(&(row_idx, col_cursor + dc))) {
                col_cursor += 1;
            }
            let col_start = col_cursor;
            let col_end = col_start + cspan;
            let row_start = row_idx;
            let row_end = row_start + rspan;
            for r in row_start..row_end {
                for c in col_start..col_end {
                    occupied.insert((r, c));
                }
            }
            max_col = max_col.max(col_end);
            max_row = max_row.max(row_end);
            cells.push(TableSlotCell {
                id: cell.id,
                col_start,
                col_end,
                row_start,
                row_end,
            });
            col_cursor = col_end;
        }
    }

    TableSlotPlacement {
        cells,
        column_count: max_col,
        row_count: max_row,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TableColumnContribution {
    pub column: usize,
    pub span: usize,
    pub min_content: f32,
    pub max_content: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TableColumnSizing {
    pub sizes: Vec<f32>,
    pub offsets: Vec<f32>,
    pub min_content_width: f32,
    pub max_content_width: f32,
    pub used_width: f32,
}

/// Computes table column widths and x-offsets from cell `min_content` / `max_content` contributions,
/// `available_width`, and `border_spacing`.
///
/// Mirrors `src/table-column-sizing.ts` (`computeTableColumnSizing`).
pub fn compute_table_column_sizing(
    column_count: usize,
    contributions: &[TableColumnContribution],
    available_width: f32,
    border_spacing: f32,
) -> TableColumnSizing {
    if column_count == 0 {
        return TableColumnSizing {
            sizes: Vec::new(),
            offsets: Vec::new(),
            min_content_width: 0.0,
            max_content_width: 0.0,
            used_width: 0.0,
        };
    }
    let mut mins = vec![0.0f32; column_count];
    let mut maxs = vec![0.0f32; column_count];
    for contrib in contributions {
        if contrib.column >= column_count {
            continue;
        }
        let span = contrib.span.clamp(1, column_count - contrib.column);
        let per_col_min = contrib.min_content / (span as f32);
        let per_col_max = contrib.max_content.max(contrib.min_content) / (span as f32);
        for c in contrib.column..contrib.column + span {
            mins[c] = mins[c].max(per_col_min);
            maxs[c] = maxs[c].max(per_col_max);
        }
    }
    let total_spacing = border_spacing.max(0.0) * ((column_count + 1) as f32);
    let min_sum: f32 = mins.iter().sum();
    let max_sum: f32 = maxs.iter().sum();
    let distributable = (available_width - total_spacing).max(min_sum);
    let mut sizes = mins.clone();
    if distributable > min_sum {
        let extra = distributable - min_sum;
        let slack: f32 = maxs
            .iter()
            .zip(&mins)
            .map(|(mx, mn)| (mx - mn).max(0.0))
            .sum();
        if slack > 0.0 {
            for i in 0..column_count {
                let col_slack = (maxs[i] - mins[i]).max(0.0);
                sizes[i] += extra * (col_slack / slack);
            }
        } else {
            let per_col = extra / (column_count as f32);
            for s in &mut sizes {
                *s += per_col;
            }
        }
    }
    let mut offsets = Vec::with_capacity(column_count);
    let mut cursor = border_spacing.max(0.0);
    for &w in &sizes {
        offsets.push(cursor);
        cursor += w + border_spacing.max(0.0);
    }
    TableColumnSizing {
        sizes,
        offsets,
        min_content_width: min_sum + total_spacing,
        max_content_width: max_sum + total_spacing,
        used_width: cursor,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableVerticalAlign {
    Baseline,
    Top,
    Middle,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TableRowContribution {
    pub id: usize,
    pub row: usize,
    pub span: usize,
    pub height: f32,
    pub baseline: Option<f32>,
    pub vertical_align: TableVerticalAlign,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TableRowCellSizing {
    pub id: usize,
    pub area_height: f32,
    pub offset: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TableRowSizing {
    pub sizes: Vec<f32>,
    pub offsets: Vec<f32>,
    pub baselines: Vec<Option<f32>>,
    pub cells: Vec<TableRowCellSizing>,
    pub natural_height: f32,
    pub used_height: f32,
}

/// Computes table row heights, vertical offsets, row baselines, and cell alignment offsets.
///
/// Mirrors `src/table-row-sizing.ts` (`sizeTableRows`).
pub fn compute_table_row_sizing(
    row_count: usize,
    contributions: &[TableRowContribution],
    border_spacing: f32,
    table_height: Option<f32>,
) -> TableRowSizing {
    let spacing = border_spacing.max(0.0);
    if row_count == 0 {
        return TableRowSizing {
            sizes: Vec::new(),
            offsets: Vec::new(),
            baselines: Vec::new(),
            cells: Vec::new(),
            natural_height: 0.0,
            used_height: table_height.unwrap_or(0.0).max(0.0),
        };
    }

    let mut baselines: Vec<Option<f32>> = vec![None; row_count];
    for c in contributions {
        if c.row < row_count && c.vertical_align == TableVerticalAlign::Baseline {
            if let Some(b) = c.baseline {
                baselines[c.row] = Some(baselines[c.row].map_or(b, |prev| prev.max(b)));
            }
        }
    }

    let mut sizes = vec![0.0f32; row_count];
    for c in contributions {
        if c.row >= row_count {
            continue;
        }
        let span = c.span.clamp(1, row_count - c.row);
        let req_h = if c.vertical_align == TableVerticalAlign::Baseline {
            if let (Some(row_b), Some(cell_b)) = (baselines[c.row], c.baseline) {
                (row_b - cell_b).max(0.0) + c.height
            } else {
                c.height
            }
        } else {
            c.height
        };
        if span == 1 {
            sizes[c.row] = sizes[c.row].max(req_h);
        } else {
            let current_sum: f32 =
                sizes[c.row..c.row + span].iter().sum::<f32>() + spacing * ((span - 1) as f32);
            if req_h > current_sum {
                let add = (req_h - current_sum) / (span as f32);
                for s in &mut sizes[c.row..c.row + span] {
                    *s += add;
                }
            }
        }
    }

    let total_spacing = spacing * ((row_count + 1) as f32);
    let natural_height: f32 = sizes.iter().sum::<f32>() + total_spacing;
    let used_height = table_height.map_or(natural_height, |th| th.max(natural_height));
    if used_height > natural_height {
        let add = (used_height - natural_height) / (row_count as f32);
        for s in &mut sizes {
            *s += add;
        }
    }

    let mut offsets = Vec::with_capacity(row_count);
    let mut cursor = spacing;
    for &h in &sizes {
        offsets.push(cursor);
        cursor += h + spacing;
    }

    let mut cells = Vec::with_capacity(contributions.len());
    for c in contributions {
        if c.row >= row_count {
            continue;
        }
        let span = c.span.clamp(1, row_count - c.row);
        let area_height: f32 =
            sizes[c.row..c.row + span].iter().sum::<f32>() + spacing * ((span - 1) as f32);
        let slack = (area_height - c.height).max(0.0);
        let offset = match c.vertical_align {
            TableVerticalAlign::Top => 0.0,
            TableVerticalAlign::Middle => slack * 0.5,
            TableVerticalAlign::Bottom => slack,
            TableVerticalAlign::Baseline => {
                if let (Some(row_b), Some(cell_b)) = (baselines[c.row], c.baseline) {
                    (row_b - cell_b).clamp(0.0, slack)
                } else {
                    0.0
                }
            }
        };
        cells.push(TableRowCellSizing {
            id: c.id,
            area_height,
            offset,
        });
    }

    TableRowSizing {
        sizes,
        offsets,
        baselines,
        cells,
        natural_height,
        used_height,
    }
}

/// Bounded style selector match cache (`maxEntries: 1024`, `maxRetainedUnits: 32_768`,
/// `maxSelectorCodeUnits: 65_536`).
///
/// Mirrors `src/style-selector-cache.ts` (`StyleSelectorCache`).
#[derive(Clone, Debug, Default)]
pub struct StyleSelectorCache {
    entries: std::collections::BTreeMap<String, Vec<agent_browser_dom::NodeId>>,
    retained_units: usize,
    selector_code_units: usize,
}

impl StyleSelectorCache {
    pub const MAX_ENTRIES: usize = 1024;
    pub const MAX_RETAINED_UNITS: usize = 32_768;
    pub const MAX_SELECTOR_CODE_UNITS: usize = 65_536;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, selector: &str) -> Option<&[agent_browser_dom::NodeId]> {
        self.entries.get(selector).map(Vec::as_slice)
    }

    pub fn set(&mut self, selector: &str, matches: Vec<agent_browser_dom::NodeId>) {
        if self.entries.contains_key(selector) {
            return;
        }
        let sel_units = selector.encode_utf16().count();
        let units = 1 + matches.len();
        if self.entries.len() >= Self::MAX_ENTRIES
            || self.retained_units + units > Self::MAX_RETAINED_UNITS
            || self.selector_code_units + sel_units > Self::MAX_SELECTOR_CODE_UNITS
        {
            return;
        }
        self.entries.insert(selector.to_owned(), matches);
        self.retained_units += units;
        self.selector_code_units += sel_units;
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Resolves a map of CSS custom properties (`--*`) against inherited custom properties,
/// detecting `var(--*)` dependency cycles (`--a: var(--b); --b: var(--a)`) and returning
/// `None` (guaranteed-invalid) for cyclic custom properties.
///
/// Mirrors `src/css-variables.ts` and `src/css-variable-resolution-cache.ts`.
pub fn resolve_custom_properties_with_cycle_detection(
    specified: &std::collections::BTreeMap<String, String>,
    parent: &std::collections::BTreeMap<String, String>,
) -> std::collections::BTreeMap<String, Option<String>> {
    use std::collections::{BTreeMap, BTreeSet};

    let mut combined: BTreeMap<String, String> = parent.clone();
    for (k, v) in specified {
        if k.starts_with("--") {
            combined.insert(k.clone(), v.clone());
        }
    }

    fn evaluate_var(
        name: &str,
        raw_map: &BTreeMap<String, String>,
        visiting: &mut BTreeSet<String>,
        memo: &mut BTreeMap<String, Option<String>>,
    ) -> Option<String> {
        if let Some(cached) = memo.get(name) {
            return cached.clone();
        }
        if !visiting.insert(name.to_owned()) {
            memo.insert(name.to_owned(), None);
            return None;
        }
        let Some(raw_val) = raw_map.get(name) else {
            visiting.remove(name);
            memo.insert(name.to_owned(), None);
            return None;
        };
        let resolved = expand_expr(raw_val, raw_map, visiting, memo);
        visiting.remove(name);
        memo.insert(name.to_owned(), resolved.clone());
        resolved
    }

    fn expand_expr(
        expr: &str,
        raw_map: &BTreeMap<String, String>,
        visiting: &mut BTreeSet<String>,
        memo: &mut BTreeMap<String, Option<String>>,
    ) -> Option<String> {
        let mut current = expr.to_owned();
        for _ in 0..32 {
            let Some(start) = current.find("var(") else {
                return Some(current);
            };
            let rest = &current[start + 4..];
            let mut depth = 1usize;
            let mut close_rel = None;
            for (i, ch) in rest.char_indices() {
                if ch == '(' {
                    depth += 1;
                } else if ch == ')' {
                    depth -= 1;
                    if depth == 0 {
                        close_rel = Some(i);
                        break;
                    }
                }
            }
            let end_idx = close_rel?;
            let inner = &rest[..end_idx];
            let (var_name, fallback) = match inner.split_once(',') {
                Some((n, fb)) => (n.trim(), Some(fb.trim())),
                None => (inner.trim(), None),
            };
            let sub = match evaluate_var(var_name, raw_map, visiting, memo) {
                Some(v) => v,
                None => {
                    let fb_str = fallback?;
                    expand_expr(fb_str, raw_map, visiting, memo)?
                }
            };
            current = format!("{}{}{}", &current[..start], sub, &rest[end_idx + 1..]);
        }
        None
    }

    let mut memo: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut visiting: BTreeSet<String> = BTreeSet::new();
    let keys: Vec<String> = combined.keys().cloned().collect();
    for k in keys {
        let _ = evaluate_var(&k, &combined, &mut visiting, &mut memo);
    }
    memo
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockAlignmentPosition {
    Start,
    Center,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockAlignmentOverflow {
    Safe,
    Unsafe,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockContentAlignment {
    pub position: BlockAlignmentPosition,
    pub overflow: BlockAlignmentOverflow,
}

/// Resolves CSS `align-content` on block containers (`start`, `center`, `end`, `safe center`, `unsafe end`, etc.).
///
/// Mirrors `src/block-content-alignment.ts` (`resolveBlockContentAlignment`).
pub fn resolve_block_content_alignment(value: &str) -> Option<BlockContentAlignment> {
    let trimmed = value.trim().to_ascii_lowercase();
    if trimmed == "normal" {
        return None;
    }
    if trimmed == "stretch" || trimmed == "space-between" {
        return Some(BlockContentAlignment {
            position: BlockAlignmentPosition::Start,
            overflow: BlockAlignmentOverflow::Safe,
        });
    }
    if trimmed == "space-around" || trimmed == "space-evenly" {
        return Some(BlockContentAlignment {
            position: BlockAlignmentPosition::Center,
            overflow: BlockAlignmentOverflow::Safe,
        });
    }
    let (overflow, pos_tok) = if let Some(rest) = trimmed.strip_prefix("unsafe ") {
        (BlockAlignmentOverflow::Unsafe, rest.trim())
    } else if let Some(rest) = trimmed.strip_prefix("safe ") {
        (BlockAlignmentOverflow::Safe, rest.trim())
    } else {
        (BlockAlignmentOverflow::Safe, trimmed.as_str())
    };
    let position = match pos_tok {
        "start" | "flex-start" => BlockAlignmentPosition::Start,
        "center" => BlockAlignmentPosition::Center,
        "end" | "flex-end" => BlockAlignmentPosition::End,
        _ => return None,
    };
    Some(BlockContentAlignment { position, overflow })
}

/// Computes the vertical block-content offset given `used_height` and `natural_height`.
pub fn block_content_alignment_offset(
    alignment: BlockContentAlignment,
    used_height: f32,
    natural_height: f32,
) -> f32 {
    let free = used_height - natural_height;
    if alignment.overflow == BlockAlignmentOverflow::Safe && free < 0.0 {
        return 0.0;
    }
    match alignment.position {
        BlockAlignmentPosition::Start => 0.0,
        BlockAlignmentPosition::Center => free * 0.5,
        BlockAlignmentPosition::End => free,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockWidthInput {
    pub containing_width: f32,
    pub specified_width: Option<f32>,
    pub min_width: Option<f32>,
    pub max_width: Option<f32>,
    pub padding_left: f32,
    pub padding_right: f32,
    pub border_left: f32,
    pub border_right: f32,
    pub margin_left: Option<f32>,
    pub margin_right: Option<f32>,
    pub border_box: bool,
    pub rtl: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockWidthResolution {
    pub content_width: f32,
    pub border_box_width: f32,
    pub margin_left: f32,
    pub margin_right: f32,
    pub content_offset: f32,
}

/// Resolves CSS 2.1 §10.3.3 block width and `auto` horizontal margins (`margin: 0 auto`).
///
/// Mirrors `src/block-width.ts` (`resolveBlockWidth`).
pub fn resolve_block_width(input: BlockWidthInput) -> BlockWidthResolution {
    let edges = input.border_left + input.padding_left + input.padding_right + input.border_right;
    let to_content = |w: f32| -> f32 {
        if input.border_box {
            (w - edges).max(0.0)
        } else {
            w.max(0.0)
        }
    };
    let mut content_w = match input.specified_width {
        Some(w) => to_content(w),
        None => {
            let ml = input.margin_left.unwrap_or(0.0);
            let mr = input.margin_right.unwrap_or(0.0);
            (input.containing_width - edges - ml - mr).max(0.0)
        }
    };
    if let Some(max_w) = input.max_width {
        content_w = content_w.min(to_content(max_w));
    }
    if let Some(min_w) = input.min_width {
        content_w = content_w.max(to_content(min_w));
    }
    let border_box_width = content_w + edges;
    let remaining = input.containing_width - border_box_width;
    let (margin_left, margin_right) = match (input.margin_left, input.margin_right) {
        (None, None) => {
            if remaining >= 0.0 {
                (remaining * 0.5, remaining * 0.5)
            } else if input.rtl {
                (remaining, 0.0)
            } else {
                (0.0, remaining)
            }
        }
        (None, Some(mr)) => (remaining - mr, mr),
        (Some(ml), None) => (ml, remaining - ml),
        (Some(ml), Some(mr)) => {
            if input.specified_width.is_some() {
                if input.rtl {
                    (remaining - mr, mr)
                } else {
                    (ml, remaining - ml)
                }
            } else {
                (ml, mr)
            }
        }
    };
    let content_offset = margin_left + input.border_left + input.padding_left;
    BlockWidthResolution {
        content_width: content_w,
        border_box_width,
        margin_left,
        margin_right,
        content_offset,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OutlineSpec {
    pub width: f32,
    pub offset: f32,
    pub color: [u8; 4],
}

/// Parses CSS `outline` / `outline-width` / `outline-style` / `outline-color` / `outline-offset`.
///
/// Mirrors `src/css-outline.ts`.
pub fn parse_css_outline_from_properties(
    props: &std::collections::BTreeMap<String, String>,
    current_color: &str,
) -> Option<OutlineSpec> {
    let mut width = 0.0f32;
    let mut style_str = "none".to_owned();
    let mut color_str = current_color.to_owned();
    if let Some(shorthand) = props.get("outline") {
        for tok in shorthand.split_whitespace() {
            let low = tok.to_ascii_lowercase();
            if matches!(
                low.as_str(),
                "none" | "solid" | "auto" | "dashed" | "dotted" | "double"
            ) {
                style_str = low;
            } else if let Ok(px) = tok.trim_end_matches("px").parse::<f32>() {
                width = px;
            } else {
                color_str = crate::style::normalize_css_color(tok);
            }
        }
    }
    if let Some(s) = props.get("outline-style") {
        style_str = s.trim().to_ascii_lowercase();
    }
    if style_str == "none" {
        return None;
    }
    if width == 0.0 {
        width = 3.0;
    }
    if let Some(w) = props
        .get("outline-width")
        .and_then(|v| v.trim_end_matches("px").parse::<f32>().ok())
    {
        width = w;
    }
    if let Some(c) = props.get("outline-color") {
        if !c.trim().eq_ignore_ascii_case("auto") {
            color_str = crate::style::normalize_css_color(c);
        }
    }
    let offset = props
        .get("outline-offset")
        .and_then(|v| v.trim_end_matches("px").parse::<f32>().ok())
        .unwrap_or(0.0);
    Some(OutlineSpec {
        width,
        offset,
        color: crate::raster::parse_rgba(&color_str),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListStyleSpec {
    pub style_type: String,
    pub position: String,
}

/// Parses CSS `list-style` shorthand or `list-style-type` / `list-style-position` values,
/// and formats 1-based list markers (`disc`, `circle`, `square`, `decimal`, `decimal-leading-zero`).
///
/// Mirrors `src/css-list.ts` (`parseListDeclarations`).
pub fn parse_css_list_style(raw: &str) -> Option<ListStyleSpec> {
    let valid_types = [
        "none",
        "disc",
        "circle",
        "square",
        "disclosure-open",
        "disclosure-closed",
        "decimal",
        "decimal-leading-zero",
    ];
    let mut style_type: Option<&str> = None;
    let mut position: Option<&str> = None;
    let mut none_count = 0usize;

    for tok in raw.split_whitespace() {
        let low = tok.to_ascii_lowercase();
        if low == "none" {
            none_count += 1;
        } else if low == "inside" || low == "outside" {
            if position.is_some() {
                return None;
            }
            position = Some(if low == "inside" { "inside" } else { "outside" });
        } else if let Some(&matched) = valid_types.iter().find(|&&t| t == low) {
            if style_type.is_some() {
                return None;
            }
            style_type = Some(matched);
        } else {
            return None;
        }
    }
    if none_count > 2 || (none_count > 1 && style_type.is_some()) {
        return None;
    }
    Some(ListStyleSpec {
        style_type: style_type
            .unwrap_or(if none_count > 0 { "none" } else { "disc" })
            .to_owned(),
        position: position.unwrap_or("outside").to_owned(),
    })
}

pub fn format_list_item_marker(style_type: &str, index_1_based: usize) -> String {
    match style_type {
        "none" => String::new(),
        "circle" => "◦ ".to_owned(),
        "square" => "▪ ".to_owned(),
        "disclosure-open" => "▾ ".to_owned(),
        "disclosure-closed" => "▸ ".to_owned(),
        "decimal" => format!("{index_1_based}. "),
        "decimal-leading-zero" => format!("{index_1_based:02}. "),
        _ => "• ".to_owned(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextIndentSpec {
    pub size_px: f32,
    pub hanging: bool,
    pub each_line: bool,
}

/// Parses CSS `text-indent` (`24px`, `2em hanging`, `16px hanging each-line`, `10%`).
///
/// Mirrors `src/text-indent.ts`.
pub fn parse_css_text_indent(
    raw: &str,
    font_size: f32,
    containing_width: f32,
) -> Option<TextIndentSpec> {
    let parts: Vec<&str> = raw.split_whitespace().collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let mut size_px: Option<f32> = None;
    let mut hanging = false;
    let mut each_line = false;
    for part in parts {
        let low = part.to_ascii_lowercase();
        if low == "hanging" {
            if hanging {
                return None;
            }
            hanging = true;
        } else if low == "each-line" {
            if each_line {
                return None;
            }
            each_line = true;
        } else if size_px.is_none() {
            let val = if let Some(pct) = low.strip_suffix('%') {
                pct.parse::<f32>()
                    .ok()
                    .map(|v| (v / 100.0) * containing_width)
            } else if let Some(em) = low.strip_suffix("em") {
                em.parse::<f32>().ok().map(|v| v * font_size)
            } else if let Some(rem) = low.strip_suffix("rem") {
                rem.parse::<f32>().ok().map(|v| v * 16.0)
            } else {
                low.trim_end_matches("px").parse::<f32>().ok()
            }?;
            if !val.is_finite() {
                return None;
            }
            size_px = Some(val);
        } else {
            return None;
        }
    }
    Some(TextIndentSpec {
        size_px: size_px?,
        hanging,
        each_line,
    })
}

pub use style::{canonical_css_property, unicode_titlecase_mapping};

/// Computes the UTF-16 caret offset (`0..=len_utf16`) when clicking inside a text control
/// (`<input>` or `<textarea>`) at relative content-box coordinates `(rel_x, rel_y)`.
///
/// Mirrors `src/control-pointer.ts` and `src/control-text-layout.ts` (`hitControlText`).
pub fn hit_test_control_caret_offset(
    text: &str,
    font_size: f32,
    word_spacing: f32,
    rel_x: f32,
    rel_y: f32,
) -> usize {
    let char_w = (font_size * 0.5).max(6.0);
    let line_h = (font_size * 1.25).max(14.0);
    let lines: Vec<&str> = text.split('\n').collect();
    if lines.is_empty() {
        return 0;
    }
    let target_line_idx = ((rel_y.max(0.0) / line_h).floor() as usize).min(lines.len() - 1);
    let mut utf16_before_line = 0usize;
    for &l in &lines[..target_line_idx] {
        utf16_before_line += l.encode_utf16().count() + 1; // +1 for '\n'
    }
    let target_line = lines[target_line_idx];
    let mut cursor_x = 0.0f32;
    let mut line_utf16 = 0usize;
    for ch in target_line.chars() {
        let adv = if ch == ' ' || ch == '\u{00A0}' {
            (char_w + word_spacing).max(1.0)
        } else {
            char_w
        };
        if rel_x < cursor_x + adv * 0.5 {
            break;
        }
        cursor_x += adv;
        line_utf16 += ch.len_utf16();
    }
    utf16_before_line + line_utf16
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerEventsStyle {
    Auto,
    None,
}

/// Parses CSS `pointer-events` (`auto` | `none`), mirroring `src/css-interaction.ts`.
pub fn parse_pointer_events(raw: &str) -> Option<PointerEventsStyle> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => Some(PointerEventsStyle::Auto),
        "none" => Some(PointerEventsStyle::None),
        _ => None,
    }
}

/// Validates and normalizes a CSS `cursor` keyword, mirroring `src/css-interaction.ts`.
pub fn parse_cursor_keyword(raw: &str) -> Option<String> {
    let token = raw.trim().to_ascii_lowercase();
    match token.as_str() {
        "auto" | "default" | "none" | "context-menu" | "help" | "pointer" | "progress" | "wait"
        | "cell" | "crosshair" | "text" | "vertical-text" | "alias" | "copy" | "move"
        | "no-drop" | "not-allowed" | "grab" | "grabbing" | "all-scroll" | "col-resize"
        | "row-resize" | "n-resize" | "e-resize" | "s-resize" | "w-resize" | "ne-resize"
        | "nw-resize" | "se-resize" | "sw-resize" | "ew-resize" | "ns-resize" | "nesw-resize"
        | "nwse-resize" | "zoom-in" | "zoom-out" => Some(token),
        _ => None,
    }
}

/// CSS `linear-gradient(...)` descriptor (`angle_deg` and `[u8; 4]` stops).
#[derive(Clone, Debug, PartialEq)]
pub struct CssGradient {
    pub angle_deg: f32,
    pub stops: Vec<(f32, [u8; 4])>,
}

/// Parses `linear-gradient(...)` into `CssGradient`.
pub fn parse_css_gradient(raw: &str) -> Option<CssGradient> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("linear-gradient(") || !trimmed.ends_with(')') {
        return None;
    }
    let inner = &trimmed["linear-gradient(".len()..trimmed.len() - 1];
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.is_empty() {
        return None;
    }
    let mut angle_deg = 180.0f32;
    let mut start_idx = 0usize;
    let first_low = parts[0].to_ascii_lowercase();
    if let Some(deg_str) = first_low.strip_suffix("deg") {
        if let Ok(a) = deg_str.trim().parse::<f32>() {
            angle_deg = a;
            start_idx = 1;
        }
    } else if first_low == "to right" {
        angle_deg = 90.0;
        start_idx = 1;
    } else if first_low == "to bottom" {
        angle_deg = 180.0;
        start_idx = 1;
    }
    let stop_parts = &parts[start_idx..];
    if stop_parts.len() < 2 {
        return None;
    }
    let mut stops = Vec::with_capacity(stop_parts.len());
    let denom = (stop_parts.len() - 1) as f32;
    for (idx, &sp) in stop_parts.iter().enumerate() {
        let tok = sp.split_whitespace().next().unwrap_or(sp);
        let rgba = crate::raster::parse_rgba(tok);
        stops.push(((idx as f32) / denom, rgba));
    }
    Some(CssGradient { angle_deg, stops })
}

/// Samples a `CssGradient` at normalized coordinate `t` (`0.0..=1.0`).
pub fn sample_linear_gradient(grad: &CssGradient, t: f32) -> [u8; 4] {
    if grad.stops.is_empty() {
        return [0, 0, 0, 0];
    }
    let clamped = t.clamp(0.0, 1.0);
    if clamped <= grad.stops[0].0 {
        return grad.stops[0].1;
    }
    for pair in grad.stops.windows(2) {
        let (t0, c0) = pair[0];
        let (t1, c1) = pair[1];
        if clamped <= t1 {
            let span = (t1 - t0).max(1e-5);
            let f = ((clamped - t0) / span).clamp(0.0, 1.0);
            let lerp =
                |a: u8, b: u8| -> u8 { ((a as f32) + ((b as f32) - (a as f32)) * f).round() as u8 };
            return [
                lerp(c0[0], c1[0]),
                lerp(c0[1], c1[1]),
                lerp(c0[2], c1[2]),
                lerp(c0[3], c1[3]),
            ];
        }
    }
    grad.stops.last().map_or([0, 0, 0, 0], |s| s.1)
}

/// Parses `background-image: url(...)` and extracts the inner URL string, mirroring `src/css-background.ts`.
pub fn parse_background_image_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("none") {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("url(") || !trimmed.ends_with(')') {
        return None;
    }
    let inner = trimmed[4..trimmed.len() - 1].trim();
    if inner.is_empty() {
        return None;
    }
    let unquoted = if (inner.starts_with('"') && inner.ends_with('"') && inner.len() >= 2)
        || (inner.starts_with('\'') && inner.ends_with('\'') && inner.len() >= 2)
    {
        &inner[1..inner.len() - 1]
    } else {
        inner
    };
    if unquoted.trim().is_empty() {
        None
    } else {
        Some(unquoted.to_owned())
    }
}

/// Resolves CSS `background-position` into `(offset_x, offset_y)` within a box of `(box_w, box_h)`
/// for an image of `(img_w, img_h)`, mirroring `src/css-background.ts` (`resolveBackgroundPosition`).
pub fn parse_background_position(
    raw: &str,
    box_w: f32,
    box_h: f32,
    img_w: f32,
    img_h: f32,
) -> Option<(f32, f32)> {
    let tokens: Vec<String> = raw
        .split_whitespace()
        .map(|t| t.to_ascii_lowercase())
        .collect();
    if tokens.is_empty() || tokens.len() > 2 {
        return None;
    }
    let resolve_axis = |tok: &str, span: f32, is_x: bool| -> Option<f32> {
        match tok {
            "left" if is_x => Some(0.0),
            "right" if is_x => Some(span),
            "top" if !is_x => Some(0.0),
            "bottom" if !is_x => Some(span),
            "center" => Some(span * 0.5),
            _ if tok.ends_with('%') => {
                let pct = tok.trim_end_matches('%').parse::<f32>().ok()?;
                Some(span * (pct / 100.0))
            }
            _ => tok.trim_end_matches("px").parse::<f32>().ok(),
        }
    };
    let span_x = box_w - img_w;
    let span_y = box_h - img_h;
    if tokens.len() == 1 {
        let t = tokens[0].as_str();
        if t == "top" || t == "bottom" {
            return Some((span_x * 0.5, resolve_axis(t, span_y, false)?));
        }
        return Some((resolve_axis(t, span_x, true)?, span_y * 0.5));
    }
    let mut first = tokens[0].as_str();
    let mut second = tokens[1].as_str();
    if matches!(first, "top" | "bottom") || matches!(second, "left" | "right") {
        std::mem::swap(&mut first, &mut second);
    }
    Some((
        resolve_axis(first, span_x, true)?,
        resolve_axis(second, span_y, false)?,
    ))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaptionedTableWidth {
    pub content_width: f32,
    pub border_box_width: f32,
    pub containing_width: f32,
    pub margin_left: f32,
    pub margin_right: f32,
}

/// Resolves the width of a table wrapped with a `<caption>` element, mirroring `src/table-caption.ts`
/// (`resolveCaptionedTableWidth`).
#[allow(clippy::too_many_arguments)]
pub fn resolve_captioned_table_width(
    specified_width: Option<f32>,
    box_sizing_border_box: bool,
    padding_horizontal: f32,
    border_horizontal: f32,
    wrapper_margin_left: Option<f32>,
    wrapper_margin_right: Option<f32>,
    containing_width: f32,
    min_content_width: f32,
    max_content_width: f32,
    minimum_border_width: f32,
) -> CaptionedTableWidth {
    let edges = padding_horizontal + border_horizontal;
    let make_input = |spec_w: Option<f32>, ml: Option<f32>, mr: Option<f32>| -> BlockWidthInput {
        BlockWidthInput {
            containing_width,
            specified_width: spec_w,
            min_width: None,
            max_width: None,
            padding_left: padding_horizontal * 0.5,
            padding_right: padding_horizontal * 0.5,
            border_left: border_horizontal * 0.5,
            border_right: border_horizontal * 0.5,
            margin_left: ml,
            margin_right: mr,
            border_box: box_sizing_border_box,
            rtl: false,
        }
    };
    let specified = resolve_block_width(make_input(specified_width, Some(0.0), Some(0.0)));
    let available =
        resolve_block_width(make_input(None, wrapper_margin_left, wrapper_margin_right));
    let target_content = match specified_width {
        None => max_content_width.min(available.content_width),
        Some(_) => specified.content_width,
    };
    let content = min_content_width
        .max(minimum_border_width - edges)
        .max(target_content);
    let used_spec = content + if box_sizing_border_box { edges } else { 0.0 };
    let used = resolve_block_width(make_input(Some(used_spec), Some(0.0), Some(0.0)));
    CaptionedTableWidth {
        content_width: used.content_width,
        border_box_width: used.border_box_width,
        containing_width: used.border_box_width,
        margin_left: 0.0,
        margin_right: 0.0,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickBlockedReason {
    NoBox,
    OutsideViewport,
    Covered,
    AriaDisabled,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClickTargetResult {
    pub point: Option<(f32, f32)>,
    pub blocked: Option<ClickBlockedReason>,
    pub intercepting_node: Option<agent_browser_dom::NodeId>,
    pub sampled_points: usize,
}

/// Returns whether `hit` is `target` or a descendant of `target` within `tree`,
/// mirroring `src/click-target.ts` (`clickTargetContains`).
pub fn click_target_contains(
    tree: &agent_browser_dom::DocumentTree,
    target: agent_browser_dom::NodeId,
    hit: Option<agent_browser_dom::NodeId>,
) -> bool {
    let mut current = hit;
    let mut depth = 0usize;
    while let Some(id) = current {
        depth += 1;
        if depth > 1024 {
            return false;
        }
        if id == target {
            return true;
        }
        current = tree.get(id).ok().and_then(|n| n.parent);
    }
    false
}

/// Evaluates pointer actionability and finds an unobstructed receiving point for `click` (`requires_enabled = true`)
/// or `hover` (`requires_enabled = false`), mirroring `src/click-target.ts`.
pub fn find_click_point(
    tree: &agent_browser_dom::DocumentTree,
    layout: &LayoutTree,
    target: agent_browser_dom::NodeId,
    requires_enabled: bool,
) -> ClickTargetResult {
    if requires_enabled && agent_browser_dom::inherited_aria_disabled(tree, target) {
        return ClickTargetResult {
            point: None,
            blocked: Some(ClickBlockedReason::AriaDisabled),
            intercepting_node: None,
            sampled_points: 0,
        };
    }
    if !layout.is_visible(target) {
        return ClickTargetResult {
            point: None,
            blocked: Some(ClickBlockedReason::NoBox),
            intercepting_node: None,
            sampled_points: 0,
        };
    }
    let rect = layout.rect_of(target);
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return ClickTargetResult {
            point: None,
            blocked: Some(ClickBlockedReason::NoBox),
            intercepting_node: None,
            sampled_points: 0,
        };
    }
    if rect.right() <= 0.0
        || rect.bottom() <= 0.0
        || rect.x >= layout.viewport_width
        || rect.y >= layout.viewport_height
    {
        return ClickTargetResult {
            point: None,
            blocked: Some(ClickBlockedReason::OutsideViewport),
            intercepting_node: None,
            sampled_points: 0,
        };
    }
    let inset_x = (rect.width * 0.2).clamp(0.5, 4.0);
    let inset_y = (rect.height * 0.2).clamp(0.5, 4.0);
    let (cx, cy) = rect.center();
    let candidates = [
        (cx, cy),
        (rect.x + inset_x, rect.y + inset_y),
        (rect.right() - inset_x, rect.y + inset_y),
        (rect.x + inset_x, rect.bottom() - inset_y),
        (rect.right() - inset_x, rect.bottom() - inset_y),
    ];
    let mut last_intercept = None;
    let mut sampled = 0usize;
    for (px, py) in candidates {
        if px < 0.0 || py < 0.0 || px >= layout.viewport_width || py >= layout.viewport_height {
            continue;
        }
        sampled += 1;
        let hit = layout.element_from_point(px, py);
        if click_target_contains(tree, target, hit) {
            return ClickTargetResult {
                point: Some((px, py)),
                blocked: None,
                intercepting_node: None,
                sampled_points: sampled,
            };
        }
        if hit.is_some() {
            last_intercept = hit;
        }
    }
    ClickTargetResult {
        point: None,
        blocked: Some(ClickBlockedReason::Covered),
        intercepting_node: last_intercept,
        sampled_points: sampled,
    }
}

/// Finds an unobstructed receiving point for `hover` (`requires_enabled = false`),
/// mirroring `src/click-target.ts` (`findHoverPoint`).
pub fn find_hover_point(
    tree: &agent_browser_dom::DocumentTree,
    layout: &LayoutTree,
    target: agent_browser_dom::NodeId,
) -> ClickTargetResult {
    find_click_point(tree, layout, target, false)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StylesheetInput {
    pub url: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedStylesheet {
    pub url: String,
    pub media: String,
    pub sheet: Option<Box<StylesheetSource>>,
    pub cycle: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StylesheetSource {
    pub url: String,
    pub text: String,
    pub imports: Vec<ImportedStylesheet>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StylesheetImportLimits {
    pub max_sheets: usize,
    pub max_imports: usize,
    pub max_code_units: usize,
    pub max_depth: usize,
}

impl Default for StylesheetImportLimits {
    fn default() -> Self {
        Self {
            max_sheets: 64,
            max_imports: 64,
            max_code_units: 524_288,
            max_depth: 16,
        }
    }
}

/// Recursively resolves `@import` rules across a map of stylesheet sources with cycle detection
/// and depth/sheet/code-unit bounds, mirroring `src/stylesheet-imports.ts` (`loadStylesheetImports`).
pub fn load_stylesheet_imports_recursive(
    root: &StylesheetInput,
    available_sheets: &std::collections::BTreeMap<String, String>,
    limits: Option<StylesheetImportLimits>,
) -> Result<StylesheetSource, String> {
    let lim = limits.unwrap_or_default();
    let mut sheets_count = 0usize;
    let mut imports_count = 0usize;
    let mut code_units_count = 0usize;
    let mut ancestors = std::collections::BTreeSet::new();
    ancestors.insert(root.url.clone());
    load_sheet_inner(
        root,
        available_sheets,
        &lim,
        0,
        &mut sheets_count,
        &mut imports_count,
        &mut code_units_count,
        &mut ancestors,
    )
}

#[allow(clippy::too_many_arguments)]
fn load_sheet_inner(
    current: &StylesheetInput,
    available_sheets: &std::collections::BTreeMap<String, String>,
    lim: &StylesheetImportLimits,
    depth: usize,
    sheets_count: &mut usize,
    imports_count: &mut usize,
    code_units_count: &mut usize,
    ancestors: &mut std::collections::BTreeSet<String>,
) -> Result<StylesheetSource, String> {
    *sheets_count += 1;
    if *sheets_count > lim.max_sheets {
        return Err("Stylesheet count limit exceeded".to_owned());
    }
    *code_units_count += current.text.encode_utf16().count();
    if *code_units_count > lim.max_code_units {
        return Err("Stylesheet code unit limit exceeded".to_owned());
    }
    let parsed_imports = parse_css_imports(&current.text);
    let mut resolved_imports = Vec::with_capacity(parsed_imports.len());
    for imp in parsed_imports {
        *imports_count += 1;
        if *imports_count > lim.max_imports {
            return Err("Stylesheet @import limit exceeded".to_owned());
        }
        if depth + 1 > lim.max_depth {
            return Err("Stylesheet @import depth limit exceeded".to_owned());
        }
        let resolved_url = resolve_stylesheet_import_url(&current.url, &imp.url);
        if ancestors.contains(&resolved_url) {
            resolved_imports.push(ImportedStylesheet {
                url: resolved_url,
                media: imp.media,
                sheet: None,
                cycle: true,
            });
            continue;
        }
        if let Some(child_text) = available_sheets.get(&resolved_url) {
            ancestors.insert(resolved_url.clone());
            let child_input = StylesheetInput {
                url: resolved_url.clone(),
                text: child_text.clone(),
            };
            let child_source = load_sheet_inner(
                &child_input,
                available_sheets,
                lim,
                depth + 1,
                sheets_count,
                imports_count,
                code_units_count,
                ancestors,
            )?;
            ancestors.remove(&resolved_url);
            resolved_imports.push(ImportedStylesheet {
                url: resolved_url,
                media: imp.media,
                sheet: Some(Box::new(child_source)),
                cycle: false,
            });
        } else {
            resolved_imports.push(ImportedStylesheet {
                url: resolved_url,
                media: imp.media,
                sheet: None,
                cycle: false,
            });
        }
    }
    Ok(StylesheetSource {
        url: current.url.clone(),
        text: current.text.clone(),
        imports: resolved_imports,
    })
}

fn resolve_stylesheet_import_url(base_url: &str, rel_url: &str) -> String {
    let trimmed = rel_url.trim().split('#').next().unwrap_or("").trim();
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        return trimmed.to_owned();
    }
    if let Some((scheme_host_dir, _)) = base_url.rsplit_once('/') {
        format!("{scheme_host_dir}/{}", trimmed.trim_start_matches("./"))
    } else {
        trimmed.to_owned()
    }
}

/// Flattens a `StylesheetSource` tree in CSS cascade order (imported sheets before parent rules).
pub fn flatten_stylesheet_source(source: &StylesheetSource) -> String {
    let mut out = String::new();
    for imp in &source.imports {
        if let Some(sheet) = &imp.sheet {
            out.push_str(&flatten_stylesheet_source(sheet));
            out.push('\n');
        }
    }
    out.push_str(&source.text);
    out
}

/// Evaluates a CSS `@supports` / `CSS.supports(...)` query (`not`, `and`, `or`, `selector(...)`,
/// and `(property: value)`), mirroring `src/css-supports.ts` (`evaluateCssSupports`).
pub fn evaluate_css_supports(source: &str, allow_bare_declaration: bool) -> bool {
    if source.encode_utf16().count() > 65_536 {
        return false;
    }
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Some(res) = eval_supports_condition(trimmed, 0) {
        return res;
    }
    if allow_bare_declaration {
        return eval_supports_declaration(trimmed);
    }
    false
}

fn eval_supports_condition<'a>(expr: &'a str, depth: usize) -> Option<bool> {
    if depth > 32 {
        return None;
    }
    let s = expr.trim();
    if s.is_empty() {
        return None;
    }
    let keyword = |s: &'a str, word: &str| {
        s.get(..word.len())
            .filter(|v| v.eq_ignore_ascii_case(word))?;
        let rest = &s[word.len()..];
        rest.starts_with(char::is_whitespace)
            .then(|| rest.trim_start())
    };
    if let Some(rest) = keyword(s, "not") {
        let (term_val, rem) = eval_supports_term(rest.trim(), depth + 1)?;
        if rem.trim().is_empty() {
            return Some(!term_val);
        }
        return None;
    }
    let (mut acc, mut rem) = eval_supports_term(s, depth + 1)?;
    let mut active_op: Option<&str> = None;
    while !rem.trim().is_empty() {
        let r = rem.trim_start();
        let (op, after_op) = if let Some(after) = keyword(r, "and") {
            ("and", after.trim_start())
        } else {
            let after = keyword(r, "or")?;
            ("or", after.trim_start())
        };
        if let Some(prev) = active_op
            && prev != op
        {
            // CSS Conditional Rules §3: mixing `and` and `or` at the same level without parentheses is invalid
            return None;
        }
        active_op = Some(op);
        let (next_val, next_rem) = eval_supports_term(after_op, depth + 1)?;
        acc = if op == "and" {
            acc && next_val
        } else {
            acc || next_val
        };
        rem = next_rem;
    }
    Some(acc)
}

fn eval_supports_term(s: &str, depth: usize) -> Option<(bool, &str)> {
    let trimmed = s.trim_start();
    if trimmed.starts_with('(') {
        let close_idx = find_matching_paren(trimmed)?;
        let inner = &trimmed[1..close_idx];
        let after = &trimmed[close_idx + 1..];
        let val = eval_supports_condition(inner, depth + 1)
            .unwrap_or_else(|| eval_supports_declaration(inner));
        return Some((val, after));
    }
    let (name, _) = trimmed.split_once('(')?;
    if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphabetic() || c == b'-') {
        return None;
    }
    let close = find_matching_paren(&trimmed[name.len()..])? + name.len();
    let args = trimmed[name.len() + 1..close].trim();
    let supported = if name.eq_ignore_ascii_case("selector") {
        agent_browser_dom::selectors::supports_selector(args)
    } else if name.eq_ignore_ascii_case("at-rule") {
        ["@supports", "@media", "@layer"]
            .iter()
            .any(|rule| args.eq_ignore_ascii_case(rule))
    } else {
        false
    };
    Some((supported, &trimmed[close + 1..]))
}

fn find_matching_paren(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.first().copied() != Some(b'(') {
        return None;
    }
    let mut depth = 0usize;
    let mut quote = 0u8;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' {
            i += 2;
            continue;
        }
        if quote != 0 {
            if b == quote {
                quote = 0;
            }
        } else if b == b'"' || b == b'\'' {
            quote = b;
        } else if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn eval_supports_declaration(decl: &str) -> bool {
    let trimmed = decl.trim();
    let Some((prop_raw, val_raw)) = trimmed.split_once(':') else {
        return false;
    };
    supports_css_value(prop_raw.trim(), val_raw)
}

/// The two-argument CSS.supports overload receives a property name, not a declaration.
pub fn supports_css_value(prop: &str, value: &str) -> bool {
    if prop.len() > 65_536 || value.len() > 65_536 {
        return false;
    }
    let val = value.trim();
    let prop = style::ascii_lowercase(prop);
    let canonical = canonical_css_property(&prop);
    let is_css_name_char =
        |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii();
    let custom = prop
        .strip_prefix("--")
        .is_some_and(|name| !name.is_empty() && name.chars().all(is_css_name_char));
    if !custom && (val.is_empty() || !supports_css_property(canonical)) {
        return false;
    }
    if val.eq_ignore_ascii_case("inherit") {
        return true;
    }
    let mut closers = Vec::new();
    let mut quote = None;
    let mut escaped = false;
    let mut variable = false;
    for (i, c) in val.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if let Some(q) = quote {
            if c == q {
                quote = None;
            } else if c == '\n' {
                return false;
            }
        } else {
            match c {
                '"' | '\'' => quote = Some(c),
                '(' => {
                    let prefix = &val[..i];
                    variable |= prefix
                        .get(i.saturating_sub(3)..)
                        .is_some_and(|f| f.eq_ignore_ascii_case("var"))
                        && prefix[..i.saturating_sub(3)]
                            .chars()
                            .next_back()
                            .is_none_or(|c| !is_css_name_char(c))
                        && val[i + 1..]
                            .trim_start()
                            .strip_prefix("--")
                            .is_some_and(|s| s.starts_with(is_css_name_char));
                    closers.push(')');
                }
                '[' => closers.push(']'),
                '{' => closers.push('}'),
                ')' | ']' | '}' if closers.pop() != Some(c) => return false,
                ';' | '!' if closers.is_empty() => return false,
                _ => (),
            }
        }
    }
    if escaped || quote.is_some() || !closers.is_empty() {
        return false;
    }
    let lower = style::ascii_lowercase(val);
    let val = lower.as_ref();
    if custom
        || variable
        || matches!(
            val,
            "initial" | "inherit" | "unset" | "revert" | "revert-layer"
        )
    {
        return true;
    }
    match canonical {
        name if matches!(name,"gap"|"column-gap"|"row-gap") || name.starts_with("margin") || name.starts_with("padding") || name.starts_with("contain-intrinsic-") =>
            spacing_components(name, val).is_some(),
        "grid-template-columns" | "grid-template-rows" | "grid-auto-columns" | "grid-auto-rows" =>
            grid_template::valid(canonical, val),
        "grid-row-start" | "grid-row-end" | "grid-column-start" | "grid-column-end" => grid_line::value(value.trim(), false).is_some(),
        "grid-area" | "grid-column" | "grid-row" | "grid" | "grid-template" => grid_components(canonical, value.trim()).is_some(),
        "place-self" | "align-self" | "justify-self" => self_alignment_components(canonical,val).is_some(),
        "grid-auto-flow" => grid_template::flow_value(val).is_some(),
        "grid-template-areas" => val == "none" || grid_template::areas(value.trim(), |_, _, _| {}).is_some(),
        "grid-lanes-direction" => style::lane_direction(val).is_some(),
        "fit-tolerance" => matches!(val, "normal" | "infinite") || spacing_components("padding-top", val).is_some(),
        "display" => Display::parse(val).is_some(),
        "visibility" => Visibility::parse(val).is_some(),
        "opacity" => opacity_value(val).is_some(),
        "content-visibility" => matches!(val, "visible" | "hidden" | "auto"),
        "flex-direction" => FlexDirection::parse(val).is_some(),
        "position" | "overflow" | "overflow-x" | "overflow-y" | "z-index" | "float" | "clear" => {
            parse_flow_declarations(canonical, val).is_some()
        }
        "width" | "height" | "inline-size" | "block-size" | "min-width" | "min-height"
        | "max-width" | "max-height" => {
            if is_css_length_math(val) {
                return evaluate_css_length_math(val, 100.0, 16.0, 16.0, (1280.0, 720.0)).is_some();
            }
            match val {
                "auto" => !canonical.starts_with("max-"),
                "none" => canonical.starts_with("max-"),
                _ if val.contains(char::is_whitespace) => false,
                _ if let Some(pct) = val.strip_suffix('%') => {
                    pct.parse::<f32>().is_ok_and(|v| v.is_finite() && v >= 0.0)
                }
                _ if let Ok(n) = val.parse::<f32>() => n == 0.0,
                _ => style::parse_px(val, 16.0).is_some_and(|n| n.is_finite() && n >= 0.0),
            }
        }
        "pointer-events" | "cursor" => parse_interaction_value(val, canonical).is_some(),
        "outline" => parse_outline_declarations(canonical, val).is_some(),
        "border-radius" => parse_radius_declarations(canonical, val).is_some(),
        "flex-flow" | "flex" => parse_flex_declarations(canonical, val).is_some(),
        _ if is_css_paint_property(canonical) => parse_paint_value(canonical, val).is_some(),
        _ => true,
    }
}

/// The supported longhands, in CSSOM enumeration order.
pub const CSS_LONGHANDS: &[&str] = &[
    "accent-color",
    "align-items",
    "align-self",
    "background-color",
    "background-image",
    "block-size",
    "border-collapse",
    "bottom",
    "box-sizing",
    "caret-color",
    "clear",
    "color",
    "column-gap",
    "contain-intrinsic-block-size",
    "contain-intrinsic-height",
    "contain-intrinsic-inline-size",
    "contain-intrinsic-width",
    "content",
    "content-visibility",
    "cursor",
    "display",
    "fit-tolerance",
    "flex-direction",
    "float",
    "font-family",
    "font-size",
    "font-weight",
    "grid-auto-columns",
    "grid-auto-flow",
    "grid-auto-rows",
    "grid-column-end",
    "grid-column-start",
    "grid-lanes-direction",
    "grid-row-end",
    "grid-row-start",
    "grid-template-areas",
    "grid-template-columns",
    "grid-template-rows",
    "height",
    "inline-size",
    "justify-content",
    "justify-self",
    "left",
    "line-height",
    "list-style-type",
    "margin-block-end",
    "margin-block-start",
    "margin-bottom",
    "margin-inline-end",
    "margin-inline-start",
    "margin-left",
    "margin-right",
    "margin-top",
    "max-height",
    "max-width",
    "min-height",
    "min-width",
    "opacity",
    "outline-color",
    "outline-offset",
    "outline-style",
    "outline-width",
    "overflow-wrap",
    "overflow-x",
    "overflow-y",
    "padding-block-end",
    "padding-block-start",
    "padding-bottom",
    "padding-inline-end",
    "padding-inline-start",
    "padding-left",
    "padding-right",
    "padding-top",
    "pointer-events",
    "position",
    "right",
    "row-gap",
    "text-align",
    "text-decoration-color",
    "text-decoration-line",
    "text-decoration-thickness",
    "text-indent",
    "text-transform",
    "text-underline-offset",
    "top",
    "visibility",
    "width",
    "word-spacing",
    "z-index",
];

pub const CSS_SHORTHANDS: &[&str] = &[
    "background",
    "background-position",
    "border",
    "border-color",
    "border-radius",
    "border-style",
    "border-width",
    "contain-intrinsic-size",
    "flex",
    "flex-flow",
    "gap",
    "grid",
    "grid-area",
    "grid-column",
    "grid-row",
    "grid-template",
    "list-style",
    "margin",
    "margin-block",
    "margin-inline",
    "outline",
    "overflow",
    "padding",
    "padding-block",
    "padding-inline",
    "place-self",
    "text-decoration",
];

fn supports_css_property(canonical: &str) -> bool {
    CSS_LONGHANDS.binary_search(&canonical).is_ok()
        || CSS_SHORTHANDS.binary_search(&canonical).is_ok()
}

#[derive(Clone, Debug, PartialEq)]
pub struct ControlTextLayoutState {
    pub kind: String,
    pub origin_x: f32,
    pub origin_y: f32,
    pub width: f32,
    pub height: f32,
    pub columns: u32,
    pub rows: u32,
    pub text: String,
    pub placeholder: String,
    pub fingerprint: String,
}

/// Computes the editable text-box geometry, value, placeholder, and layout fingerprint for an
/// enabled `<input>` (`text`/`search`/`url`/`tel`/`password`) or `<textarea>`,
/// mirroring `src/control-text-state.ts` (`controlTextState`).
pub fn resolve_control_text_state(
    tree: &agent_browser_dom::DocumentTree,
    layout: &LayoutTree,
    node_id: agent_browser_dom::NodeId,
) -> Option<ControlTextLayoutState> {
    let node = tree.get(node_id).ok()?;
    if node.kind != agent_browser_dom::NodeKind::Element
        || !tree.is_connected(node_id)
        || tree.is_disabled(node_id)
        || !layout.is_visible(node_id)
    {
        return None;
    }
    let tag = node.tag_name.to_ascii_lowercase();
    let input_type = node
        .get_attribute("type")
        .unwrap_or("text")
        .trim()
        .to_ascii_lowercase();
    let kind = if tag == "textarea" {
        "textarea"
    } else if tag == "input"
        && matches!(
            input_type.as_str(),
            "text" | "search" | "url" | "tel" | "password"
        )
    {
        "text"
    } else {
        return None;
    };
    let style = layout.style_of(node_id)?;
    let rect = layout.rect_of(node_id);
    let origin_x = rect.x + style.border.left + style.padding.left;
    let origin_y = rect.y + style.border.top + style.padding.top;
    let content_w = (rect.width - style.border.horizontal() - style.padding.horizontal()).max(0.0);
    let content_h = (rect.height - style.border.vertical() - style.padding.vertical()).max(0.0);
    if content_w <= 0.0 || content_h <= 0.0 {
        return None;
    }
    let text = tree.control_value(node_id).unwrap_or_default();
    let placeholder = node.get_attribute("placeholder").unwrap_or("").to_owned();
    let fingerprint = format!(
        "{tag}|{input_type}|{kind}|{text}|{:.1}|{placeholder}|{:.1}|{:.1}|{:.1}|{:.1}",
        style.font_size, origin_x, origin_y, content_w, content_h
    );
    Some(ControlTextLayoutState {
        kind: kind.to_owned(),
        origin_x,
        origin_y,
        width: content_w,
        height: content_h,
        columns: content_w.ceil() as u32,
        rows: content_h.ceil() as u32,
        text,
        placeholder,
        fingerprint,
    })
}

/// Expands CSS-wide keywords (`initial`, `inherit`, `unset`, `revert`) on the `font` shorthand
/// into individual font property declarations, mirroring `src/css-font.ts` (`parseFontWideDeclarations`).
pub fn parse_font_wide_declarations(source: &str) -> Option<Vec<(&'static str, String)>> {
    let val = source.trim().to_ascii_lowercase();
    if !matches!(val.as_str(), "initial" | "inherit" | "unset" | "revert") {
        return None;
    }
    Some(vec![
        ("font-family", val.clone()),
        ("font-size", val.clone()),
        ("font-style", val.clone()),
        ("font-weight", val.clone()),
        ("line-height", val),
    ])
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CssFontShorthand {
    pub font_style: String,
    pub font_weight: String,
    pub font_size: String,
    pub line_height: String,
    pub font_family: String,
}

/// Parses a CSS `font` shorthand (`[italic|normal] [bold|400|700] <font-size>[/<line-height>] <font-family>`),
/// mirroring `src/css-font.ts`.
pub fn parse_css_font_shorthand(source: &str) -> Option<CssFontShorthand> {
    let tokens: Vec<&str> = source.split_whitespace().collect();
    if tokens.len() < 2 {
        return None;
    }
    let mut font_style = "normal".to_owned();
    let mut font_weight = "400".to_owned();
    let mut idx = 0usize;
    while idx + 1 < tokens.len() {
        let low = tokens[idx].to_ascii_lowercase();
        if matches!(low.as_str(), "italic" | "oblique" | "normal") {
            font_style = low;
            idx += 1;
        } else if matches!(
            low.as_str(),
            "bold"
                | "bolder"
                | "lighter"
                | "100"
                | "200"
                | "300"
                | "400"
                | "500"
                | "600"
                | "700"
                | "800"
                | "900"
        ) {
            font_weight = if low == "bold" { "700".to_owned() } else { low };
            idx += 1;
        } else {
            break;
        }
    }
    if idx + 1 >= tokens.len() {
        return None;
    }
    let size_token = tokens[idx];
    let (font_size, line_height) = if let Some((sz, lh)) = size_token.split_once('/') {
        (sz.trim().to_owned(), lh.trim().to_owned())
    } else {
        (size_token.trim().to_owned(), "normal".to_owned())
    };
    if !font_size.chars().next()?.is_ascii_digit()
        && resolve_absolute_font_size_px(&font_size).is_none()
    {
        return None;
    }
    let font_family = tokens[idx + 1..].join(" ").trim().to_owned();
    if font_family.is_empty() {
        return None;
    }
    Some(CssFontShorthand {
        font_style,
        font_weight,
        font_size,
        line_height,
        font_family,
    })
}

/// Screen dimensions in CSS pixels, shared by the top page and its child viewports.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenMetrics {
    pub width: f32,
    pub height: f32,
    pub pixel_ratio: f32,
}

impl ScreenMetrics {
    pub fn new(width: f32, height: f32, pixel_ratio: f32) -> Self {
        Self { width, height, pixel_ratio }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MediaViewport {
    pub width: f32,
    pub height: f32,
    pub color_scheme: String,
    pub reduced_motion: bool,
    pub device_pixel_ratio: f32,
}

impl Default for MediaViewport {
    fn default() -> Self {
        Self {
            width: 1280.0,
            height: 720.0,
            color_scheme: "light".to_owned(),
            reduced_motion: false,
            device_pixel_ratio: 1.0,
        }
    }
}

/// Evaluates a CSS `@media` query against `MediaViewport`, supporting Media Queries Level 4
/// range syntax (`(width >= 600px)`, `(400px <= width <= 1200px)`), `aspect-ratio`, `resolution`,
/// `orientation`, `prefers-color-scheme`, `prefers-reduced-motion`, and `color`/`monochrome`,
/// mirroring `src/css-media.ts`.
pub fn evaluate_css_media_query(query: &str, viewport: &MediaViewport) -> bool {
    media::matches(query, viewport, false, (viewport.width, viewport.height))
}

fn parse_media_length(value: &str, viewport: &MediaViewport) -> Option<f32> {
    let dimension = |token: &str| {
        // Media queries have no associated element, so use the initial horizontal writing mode.
        if token.ends_with(['i', 'b']) {
            let number = token.trim_end_matches(|c: char| c.is_ascii_alphabetic());
            let axis = match &token[number.len()..] {
                "vi" | "svi" | "lvi" | "dvi" => viewport.width,
                "vb" | "svb" | "lvb" | "dvb" => viewport.height,
                _ => return None,
            };
            return number
                .parse::<f32>()
                .ok()
                .filter(|n| n.is_finite())
                .map(|n| n * (axis / 100.));
        }
        length_dimension(token, None, 16., 16., (viewport.width, viewport.height))
    };
    if value.contains('(') {
        evaluate_dimension_math(value, dimension)
    } else {
        dimension(value).or_else(|| value.parse::<f32>().ok().filter(|n| *n == 0.))
    }
}

fn parse_media_ratio(s: &str) -> Option<f32> {
    let number = |s: &str| {
        s.trim()
            .parse::<f32>()
            .ok()
            .filter(|n| n.is_finite() && *n >= 0.)
    };
    let (num, den) = s.split_once('/').unwrap_or((s, "1"));
    Some(number(num)? / number(den)?)
}

fn parse_media_resolution(s: &str) -> Option<f32> {
    if s.contains('(') {
        return evaluate_dimension_math(s, resolution_dimension).map(|n| n.max(0.));
    }
    resolution_dimension(s).filter(|n| *n >= 0.)
}

fn resolution_dimension(s: &str) -> Option<f32> {
    let number = s.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let scale = match &s[number.len()..] {
        "x" | "dppx" => 1.,
        "dpi" => 1. / 96.,
        "dpcm" => 2.54 / 96.,
        _ => return None,
    };
    number
        .parse::<f32>()
        .ok()
        .filter(|n| n.is_finite())
        .map(|n| n * scale)
}

/// Resolves the used `display` value for a `<button>` element (`src/button-layout.ts` `buttonUsedDisplay`).
pub fn button_used_display(display: &str) -> String {
    let low = display.trim().to_ascii_lowercase();
    if matches!(
        low.as_str(),
        "flex" | "inline-flex" | "grid" | "inline-grid"
    ) {
        return low;
    }
    if low.starts_with("inline") {
        "inline-block".to_owned()
    } else {
        "flow-root".to_owned()
    }
}

/// Computes CSS 2.1 §10.3.5 shrink-to-fit width: `min(max(min_content, available), max_content)`,
/// mirroring `src/shrink-to-fit.ts` and `src/button-layout.ts`.
pub fn resolve_shrink_to_fit_width(
    min_content_width: f32,
    max_content_width: f32,
    available_width: f32,
) -> f32 {
    min_content_width
        .max(available_width.max(0.0))
        .min(max_content_width.max(min_content_width))
}

/// Validates and normalizes a CSS flow property (`position`, `float`, `clear`, `overflow-x`, `overflow-y`, `z-index`),
/// normalizing `overflow: overlay` to `"auto"`, mirroring `src/css-flow.ts` (`parseFlowValue`).
pub fn parse_flow_value(name: &str, source: &str) -> Option<String> {
    let prop = name.trim().to_ascii_lowercase();
    let val = source.trim().to_ascii_lowercase();
    if matches!(val.as_str(), "initial" | "inherit" | "unset" | "revert") {
        return Some(val);
    }
    match prop.as_str() {
        "position" => matches!(
            val.as_str(),
            "static" | "relative" | "absolute" | "fixed" | "sticky"
        )
        .then_some(val),
        "float" => matches!(
            val.as_str(),
            "none" | "left" | "right" | "inline-start" | "inline-end"
        )
        .then_some(val),
        "clear" => matches!(
            val.as_str(),
            "none" | "left" | "right" | "both" | "inline-start" | "inline-end"
        )
        .then_some(val),
        "overflow-x" | "overflow-y" => {
            if val == "overlay" {
                Some("auto".to_owned())
            } else if matches!(
                val.as_str(),
                "visible" | "hidden" | "clip" | "scroll" | "auto"
            ) {
                Some(val)
            } else {
                None
            }
        }
        "z-index" => {
            if val == "auto" {
                Some(val)
            } else {
                val.parse::<i64>().ok().map(|n| n.to_string())
            }
        }
        _ => None,
    }
}

/// Expands `overflow` shorthand or validates a flow property declaration (`src/css-flow.ts` `parseFlowDeclarations`).
pub fn parse_flow_declarations(name: &str, source: &str) -> Option<Vec<(&'static str, String)>> {
    let prop = name.trim().to_ascii_lowercase();
    if prop == "overflow" {
        let tokens: Vec<String> = source
            .split_whitespace()
            .map(|t| t.to_ascii_lowercase())
            .collect();
        if tokens.is_empty() || tokens.len() > 2 {
            return None;
        }
        if tokens.len() > 1
            && tokens
                .iter()
                .any(|t| matches!(t.as_str(), "initial" | "inherit" | "unset" | "revert"))
        {
            return None;
        }
        let ox = parse_flow_value("overflow-x", &tokens[0])?;
        let oy = parse_flow_value("overflow-y", tokens.get(1).unwrap_or(&tokens[0]))?;
        return Some(vec![("overflow-x", ox), ("overflow-y", oy)]);
    }
    let canonical = match prop.as_str() {
        "position" => "position",
        "float" => "float",
        "clear" => "clear",
        "overflow-x" => "overflow-x",
        "overflow-y" => "overflow-y",
        "z-index" => "z-index",
        _ => return None,
    };
    let val = parse_flow_value(canonical, source)?;
    Some(vec![(canonical, val)])
}

/// Returns whether `property` is a recognized CSS paint property (`src/css-paint.ts`).
pub fn is_css_paint_property(property: &str) -> bool {
    let p = property.trim().to_ascii_lowercase();
    matches!(
        p.as_str(),
        "border-top-color"
            | "border-right-color"
            | "border-bottom-color"
            | "border-left-color"
            | "color"
            | "opacity"
            | "caret-color"
            | "accent-color"
            | "stop-color"
            | "stop-opacity"
            | "fill"
            | "fill-opacity"
            | "fill-rule"
            | "clip-path"
            | "clip-rule"
            | "stroke"
            | "stroke-opacity"
            | "stroke-width"
            | "stroke-linecap"
            | "stroke-linejoin"
            | "stroke-miterlimit"
            | "background-color"
            | "background-image"
            | "background-repeat"
            | "background-position"
            | "background-size"
            | "background-origin"
            | "background-clip"
            | "background-attachment"
    )
}

fn opacity_value(value: &str) -> Option<(f64, bool)> {
    if let Some(percent) = value.strip_suffix('%') {
        return Some((css_double(percent)?, true));
    }
    if !value.contains('(') { return Some((css_double(value)?, false)); }
    let (n, power, angles) = evaluate_css_math_double(value, |s| Some((css_double(s.strip_suffix('%')?)?, 1)))?;
    (angles == 0 && matches!(power, 0 | 1)).then_some((n, power == 1))
}

/// Validates and normalizes a CSS paint property value (`src/css-paint.ts` `parsePaintValue`).
pub fn parse_paint_value(property: &str, value: &str) -> Option<String> {
    let p = property.trim().to_ascii_lowercase();
    let v = value.trim();
    if v.is_empty() {
        return None;
    }
    let lower = v.to_ascii_lowercase();
    if matches!(lower.as_str(), "initial" | "inherit" | "unset" | "revert") {
        return Some(lower);
    }
    match p.as_str() {
        "opacity" | "stop-opacity" | "fill-opacity" | "stroke-opacity" => {
            if let Some(pct) = lower.strip_suffix('%') {
                let n: f32 = pct.trim().parse().ok()?;
                if n.is_finite() {
                    return Some(format!("{n}%"));
                }
                return None;
            }
            let n: f32 = lower.parse().ok()?;
            if n.is_finite() {
                return Some(format!("{n}"));
            }
            None
        }
        "fill-rule" | "clip-rule" => {
            if matches!(lower.as_str(), "nonzero" | "evenodd") {
                Some(lower)
            } else {
                None
            }
        }
        "stroke-linecap" => {
            if matches!(lower.as_str(), "butt" | "round" | "square") {
                Some(lower)
            } else {
                None
            }
        }
        "stroke-linejoin" => {
            if matches!(lower.as_str(), "miter" | "round" | "bevel") {
                Some(lower)
            } else {
                None
            }
        }
        "stroke-miterlimit" => {
            let n: f32 = lower.parse().ok()?;
            if n.is_finite() && n >= 1.0 {
                Some(format!("{n}"))
            } else {
                None
            }
        }
        "caret-color" | "accent-color" => {
            if lower == "auto" {
                Some("auto".to_owned())
            } else {
                is_valid_css_color(&lower).then_some(lower)
            }
        }
        "fill" | "stroke" => {
            if lower == "none" || lower == "currentcolor" || lower.starts_with("url(") {
                Some(v.to_owned())
            } else {
                is_valid_css_color(&lower).then_some(lower)
            }
        }
        "color"
        | "stop-color"
        | "background-color"
        | "border-top-color"
        | "border-right-color"
        | "border-bottom-color"
        | "border-left-color" => {
            if lower == "currentcolor" {
                Some("currentcolor".to_owned())
            } else {
                is_valid_css_color(&lower).then_some(lower)
            }
        }
        _ => None,
    }
}

/// Returns whether `display` establishes a flex container (`src/css-flex.ts` `isFlexDisplay`).
pub fn is_flex_display(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "flex" | "inline-flex" | "block flex" | "inline flex"
    )
}

/// Blockifies a `display` keyword for flex/grid items (`src/css-flex.ts` `blockifyDisplay`).
pub fn blockify_display(value: &str) -> String {
    let v = value.trim().to_ascii_lowercase();
    if matches!(v.as_str(), "none" | "contents") {
        return v;
    }
    if matches!(v.as_str(), "inline-block" | "inline flow-root") {
        return "block".to_owned();
    }
    if matches!(v.as_str(), "inline-table" | "inline table") {
        return "table".to_owned();
    }
    if matches!(v.as_str(), "inline-flex" | "inline flex") {
        return "flex".to_owned();
    }
    if matches!(v.as_str(), "inline-grid" | "inline grid") {
        return "grid".to_owned();
    }
    if matches!(v.as_str(), "inline" | "inline flow") || v.starts_with("table-") {
        return "block".to_owned();
    }
    v
}

/// Expands `flex`, `flex-flow`, or `gap` shorthands (`src/css-flex.ts` `parseFlexDeclarations`).
pub fn parse_flex_declarations(property: &str, value: &str) -> Option<Vec<(&'static str, String)>> {
    let prop = property.trim().to_ascii_lowercase();
    let val = value.trim().to_ascii_lowercase();
    if val.is_empty() {
        return None;
    }
    let wide = matches!(val.as_str(), "initial" | "inherit" | "unset" | "revert");
    match prop.as_str() {
        "gap" => {
            if wide {
                return Some(vec![("row-gap", val.clone()), ("column-gap", val)]);
            }
            let parts: Vec<&str> = val.split_whitespace().collect();
            if parts.is_empty() || parts.len() > 2 {
                return None;
            }
            let r = parts[0].to_owned();
            let c = (*parts.get(1).unwrap_or(&parts[0])).to_owned();
            Some(vec![("row-gap", r), ("column-gap", c)])
        }
        "flex-flow" => {
            if wide {
                return Some(vec![("flex-direction", val.clone()), ("flex-wrap", val)]);
            }
            let mut dir = None;
            let mut wrap = None;
            for part in val.split_whitespace() {
                if matches!(part, "row" | "row-reverse" | "column" | "column-reverse")
                    && dir.is_none()
                {
                    dir = Some(part.to_owned());
                } else if matches!(part, "nowrap" | "wrap" | "wrap-reverse") && wrap.is_none() {
                    wrap = Some(part.to_owned());
                } else {
                    return None;
                }
            }
            Some(vec![
                ("flex-direction", dir.unwrap_or_else(|| "row".to_owned())),
                ("flex-wrap", wrap.unwrap_or_else(|| "nowrap".to_owned())),
            ])
        }
        "flex" => {
            if wide {
                return Some(vec![
                    ("flex-grow", val.clone()),
                    ("flex-shrink", val.clone()),
                    ("flex-basis", val),
                ]);
            }
            if val == "none" {
                return Some(vec![
                    ("flex-grow", "0".to_owned()),
                    ("flex-shrink", "0".to_owned()),
                    ("flex-basis", "auto".to_owned()),
                ]);
            }
            if val == "auto" {
                return Some(vec![
                    ("flex-grow", "1".to_owned()),
                    ("flex-shrink", "1".to_owned()),
                    ("flex-basis", "auto".to_owned()),
                ]);
            }
            // The grow and shrink factors are a pair; the basis may precede
            // or follow that pair but cannot split it.
            let components = split_length_components(&val)?;
            let parts: Vec<_> = components.iter().map(String::as_str).collect();
            let factor = |s: &str| s.parse::<f32>().is_ok_and(|n| n.is_finite() && n >= 0.0);
            let basis = |s: &str| {
                if let Ok(n) = s.parse::<f32>() {
                    return n == 0.0;
                }
                if matches!(
                    s,
                    "auto" | "content" | "min-content" | "max-content" | "fit-content" | "stretch"
                ) {
                    return true;
                }
                if s.ends_with(')') {
                    return is_css_length_math(s) || s.starts_with("fit-content(");
                }
                let num = s.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
                factor(num)
                    && matches!(
                        &s[num.len()..],
                        "%" | "px"
                            | "em"
                            | "rem"
                            | "ex"
                            | "ch"
                            | "cap"
                            | "ic"
                            | "lh"
                            | "rlh"
                            | "cm"
                            | "mm"
                            | "q"
                            | "in"
                            | "pt"
                            | "pc"
                            | "vw"
                            | "vh"
                            | "vmin"
                            | "vmax"
                            | "vi"
                            | "vb"
                            | "dvh"
                            | "svh"
                            | "lvh"
                            | "dvw"
                            | "svw"
                            | "lvw"
                    )
            };
            let (grow, shrink, basis) = match parts.as_slice() {
                [g] if factor(g) => (*g, "1", "0%"),
                [b] if basis(b) => ("1", "1", *b),
                [g, s] if factor(g) && factor(s) => (*g, *s, "0%"),
                [g, b] if factor(g) && basis(b) => (*g, "1", *b),
                [b, g] if basis(b) && factor(g) => (*g, "1", *b),
                [g, s, b] if factor(g) && factor(s) && basis(b) => (*g, *s, *b),
                [b, g, s] if b.parse::<f32>().is_err() && basis(b) && factor(g) && factor(s) => {
                    (*g, *s, *b)
                }
                _ => return None,
            };
            Some(vec![
                ("flex-grow", grow.to_owned()),
                ("flex-shrink", shrink.to_owned()),
                ("flex-basis", basis.to_owned()),
            ])
        }
        _ => None,
    }
}

/// Returns whether `display` establishes a grid container (`src/css-grid.ts` `isGridDisplay`).
pub fn is_grid_display(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "grid" | "inline-grid" | "block grid" | "inline grid"
    )
}

/// Expands `grid-row`, `grid-column`, or `grid-area` placement shorthands (`src/css-grid.ts` `parseGridDeclarations`).
pub fn parse_grid_declarations(property: &str, value: &str) -> Option<Vec<(&'static str, String)>> {
    let prop = property.trim().to_ascii_lowercase();
    Some(grid_line::sides(&prop)?.iter().copied().zip(grid_components(&prop,value.trim())?).collect())
}

fn is_valid_css_color(lower: &str) -> bool {
    style::parse_color(lower, Some("black")).is_some()
}

/// Normalizes a CSS border width value (`src/css-border.ts` `normalizeBorderWidth`).
pub fn normalize_border_width(value: &str) -> Option<String> {
    let v = value.trim().to_ascii_lowercase();
    if matches!(v.as_str(), "initial" | "inherit" | "unset" | "revert") {
        return Some(v);
    }
    match v.as_str() {
        "thin" => return Some("1px".to_owned()),
        "medium" => return Some("3px".to_owned()),
        "thick" => return Some("5px".to_owned()),
        "0" => return Some("0px".to_owned()),
        _ => {}
    }
    for unit in [
        "vmin", "vmax", "rem", "px", "em", "ex", "cm", "mm", "in", "pt", "pc", "vw", "vh", "q",
    ] {
        if let Some(num_str) = v.strip_suffix(unit) {
            let n: f32 = num_str.trim().parse().ok()?;
            if n.is_finite() && n >= 0.0 {
                return Some(format!("{n}{unit}"));
            }
            return None;
        }
    }
    None
}

/// Normalizes a CSS border style keyword (`src/css-border.ts` `normalizeBorderStyle`).
pub fn normalize_border_style(value: &str) -> Option<String> {
    let v = value.trim().to_ascii_lowercase();
    if matches!(
        v.as_str(),
        "initial"
            | "inherit"
            | "unset"
            | "revert"
            | "none"
            | "hidden"
            | "solid"
            | "dashed"
            | "groove"
    ) {
        Some(v)
    } else {
        None
    }
}

/// Returns whether `name` is a border shorthand (`src/css-border.ts` `isBorderShorthand`).
pub fn is_border_shorthand(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "border"
            | "border-width"
            | "border-style"
            | "border-color"
            | "border-top"
            | "border-right"
            | "border-bottom"
            | "border-left"
    )
}

/// Expands a CSS border shorthand (`border`, `border-top`, `border-width`, etc.) into longhands (`src/css-border.ts`).
pub fn parse_border_shorthand(property: &str, value: &str) -> Option<Vec<(String, String)>> {
    if value.len() > 4096 {
        return None;
    }
    let prop = property.trim().to_ascii_lowercase();
    let sides = ["top", "right", "bottom", "left"];
    let parts: Vec<&str> = value.split_whitespace().collect();
    if parts.is_empty() {
        return None;
    }
    if let Some(suffix) = prop.strip_prefix("border-") {
        if matches!(suffix, "width" | "style" | "color") {
            if parts.len() > 4 {
                return None;
            }
            let mut vals = Vec::with_capacity(parts.len());
            for part in &parts {
                let norm = match suffix {
                    "width" => normalize_border_width(part)?,
                    "style" => normalize_border_style(part)?,
                    "color" => {
                        let low = part.to_ascii_lowercase();
                        if low == "currentcolor" || is_valid_css_color(&low) {
                            low
                        } else {
                            return None;
                        }
                    }
                    _ => unreachable!(),
                };
                vals.push(norm);
            }
            let top = vals[0].clone();
            let right = vals.get(1).unwrap_or(&vals[0]).clone();
            let bottom = vals.get(2).unwrap_or(&vals[0]).clone();
            let left = vals
                .get(3)
                .unwrap_or(vals.get(1).unwrap_or(&vals[0]))
                .clone();
            let expanded = [top, right, bottom, left];
            return Some(
                sides
                    .iter()
                    .enumerate()
                    .map(|(i, s)| (format!("border-{s}-{suffix}"), expanded[i].clone()))
                    .collect(),
            );
        }
    }
    let target_sides: Vec<&str> = if prop == "border" {
        sides.to_vec()
    } else {
        let s = prop.strip_prefix("border-")?;
        if sides.contains(&s) {
            vec![s]
        } else {
            return None;
        }
    };
    let mut width = None;
    let mut style = None;
    let mut color = None;
    for part in parts {
        let low = part.to_ascii_lowercase();
        if width.is_none()
            && let Some(w) = normalize_border_width(&low)
        {
            width = Some(w);
        } else if style.is_none()
            && let Some(s) = normalize_border_style(&low)
        {
            style = Some(s);
        } else if color.is_none() && (low == "currentcolor" || is_valid_css_color(&low)) {
            color = Some(low);
        } else {
            return None;
        }
    }
    let w = width.unwrap_or_else(|| "3px".to_owned());
    let s = style.unwrap_or_else(|| "none".to_owned());
    let c = color.unwrap_or_else(|| "currentcolor".to_owned());
    let mut out = Vec::with_capacity(target_sides.len() * 3);
    for side in target_sides {
        out.push((format!("border-{side}-width"), w.clone()));
        out.push((format!("border-{side}-style"), s.clone()));
        out.push((format!("border-{side}-color"), c.clone()));
    }
    Some(out)
}

/// Expands `text-decoration` or validates a text-decoration longhand (`src/css-text-decoration.ts`).
pub fn parse_text_decoration_declarations(
    property: &str,
    source: &str,
) -> Option<Vec<(&'static str, String)>> {
    if source.is_empty()
        || source.len() > 4096
        || !property.trim().eq_ignore_ascii_case("text-decoration")
    {
        return None;
    }
    let val = source.trim().to_ascii_lowercase();
    if val.is_empty() {
        return None;
    }
    if matches!(val.as_str(), "initial" | "inherit" | "unset" | "revert") {
        return Some(vec![
            ("text-decoration-line", val.clone()),
            ("text-decoration-thickness", val.clone()),
            ("text-decoration-style", val.clone()),
            ("text-decoration-color", val),
        ]);
    }
    let mut line_parts = Vec::new();
    let mut thickness = None;
    let mut style = None;
    let mut color = None;
    let mut end_of_lines = false;
    let mut rest = val.as_str();
    while !rest.is_empty() {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let part = &rest[..end];
        let mut consumed = end;
        if matches!(
            part,
            "none" | "underline" | "overline" | "line-through" | "blink"
        ) {
            if end_of_lines || line_parts.contains(&part) {
                return None;
            }
            line_parts.push(part);
            rest = rest[end..].trim_start();
            continue;
        } else if style.is_none()
            && matches!(part, "solid" | "double" | "dotted" | "dashed" | "wavy")
        {
            style = Some(part.to_owned());
        } else if thickness.is_none()
            && (matches!(part, "auto" | "from-font")
                || part
                    .strip_suffix('%')
                    .is_some_and(|n| n.parse::<f32>().is_ok_and(|n| n.is_finite()))
                || !part.starts_with(char::is_alphabetic) && normalize_border_width(part).is_some())
        {
            thickness = Some(part.to_owned());
        } else if color.is_none() {
            if part != "currentcolor" {
                consumed = color::parse_color_prefix(rest).ok()?.0;
                if !rest[consumed..].is_empty()
                    && !rest[consumed..].starts_with(char::is_whitespace)
                {
                    return None;
                }
            }
            color = Some(rest[..consumed].to_owned());
        } else {
            return None;
        }
        end_of_lines = !line_parts.is_empty();
        rest = rest[consumed..].trim_start();
    }
    let line_str = if line_parts.is_empty() || line_parts == ["none"] {
        "none".to_owned()
    } else if line_parts.contains(&"none") {
        return None;
    } else {
        let mut canonical = Vec::new();
        for candidate in ["underline", "overline", "line-through", "blink"] {
            if line_parts.contains(&candidate) {
                canonical.push(candidate);
            }
        }
        canonical.join(" ")
    };
    Some(vec![
        ("text-decoration-line", line_str),
        (
            "text-decoration-thickness",
            thickness.unwrap_or_else(|| "auto".to_owned()),
        ),
        (
            "text-decoration-style",
            style.unwrap_or_else(|| "solid".to_owned()),
        ),
        (
            "text-decoration-color",
            color.unwrap_or_else(|| "currentcolor".to_owned()),
        ),
    ])
}

/// Resolves an absolute CSS `font-size` keyword (`xx-small`..`xxx-large`) to pixels (`src/css-text.ts`).
pub fn resolve_absolute_font_size_px(keyword: &str) -> Option<f32> {
    match keyword.trim().to_ascii_lowercase().as_str() {
        "xx-small" => Some((16.0 * 3.0) / 5.0),
        "x-small" => Some((16.0 * 3.0) / 4.0),
        "small" => Some((16.0 * 8.0) / 9.0),
        "medium" => Some(16.0),
        "large" => Some((16.0 * 6.0) / 5.0),
        "x-large" => Some((16.0 * 3.0) / 2.0),
        "xx-large" => Some(32.0),
        "xxx-large" => Some(48.0),
        _ => None,
    }
}

/// Parses a CSS `font-weight` value (`normal`, `bold`, `bolder`, `lighter`, or `1..=1000`) (`src/font-weight.ts`).
pub fn parse_font_weight(value: &str) -> Option<String> {
    let v = value.trim().to_ascii_lowercase();
    if matches!(v.as_str(), "normal" | "bold" | "bolder" | "lighter") {
        return Some(v);
    }
    let n: f32 = v.parse().ok()?;
    if n.is_finite() && (1.0..=1000.0).contains(&n) {
        Some(format!("{n}"))
    } else {
        None
    }
}

/// Resolves a CSS `font-weight` against an inherited numeric `parent` weight (`src/font-weight.ts` `computeFontWeight`).
pub fn compute_font_weight(value: &str, parent: &str) -> Option<String> {
    let specified = parse_font_weight(value)?;
    match specified.as_str() {
        "normal" => return Some("400".to_owned()),
        "bold" => return Some("700".to_owned()),
        "bolder" | "lighter" => {}
        _ => return Some(specified),
    }
    let inherited: f32 = parent.trim().parse().ok()?;
    if !inherited.is_finite() || !(1.0..=1000.0).contains(&inherited) {
        return None;
    }
    if specified == "bolder" {
        if inherited < 350.0 {
            Some("400".to_owned())
        } else if inherited < 550.0 {
            Some("700".to_owned())
        } else if inherited < 900.0 {
            Some("900".to_owned())
        } else {
            Some(format!("{inherited}"))
        }
    } else if inherited < 100.0 {
        Some(format!("{inherited}"))
    } else if inherited < 550.0 {
        Some("100".to_owned())
    } else if inherited < 750.0 {
        Some("400".to_owned())
    } else {
        Some("700".to_owned())
    }
}

/// Maps a numeric font weight (`1..=1000`) to one of the two native bitmap weights (`400` or `700`) (`src/font-weight.ts`).
pub fn match_font_weight(weight: f32) -> Option<u16> {
    if !weight.is_finite() || !(1.0..=1000.0).contains(&weight) {
        return None;
    }
    Some(if weight <= 500.0 { 400 } else { 700 })
}

/// Parsed CSS `text-indent` value with optional `hanging` and `each-line` modifiers (`src/text-indent.ts`).
#[derive(Debug, Clone, PartialEq)]
pub struct TextIndent {
    pub length: String,
    pub hanging: bool,
    pub each_line: bool,
}

/// Parses and normalizes a CSS `text-indent` value (`src/text-indent.ts` `parseTextIndent`).
pub fn parse_text_indent(value: &str) -> Option<String> {
    if value.len() > 1024 {
        return None;
    }
    let parts: Vec<&str> = value.split_whitespace().collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let mut numeric = None;
    let mut hanging = false;
    let mut each_line = false;
    for raw in parts {
        let p = raw.to_ascii_lowercase();
        if p == "hanging" {
            if hanging {
                return None;
            }
            hanging = true;
        } else if p == "each-line" {
            if each_line {
                return None;
            }
            each_line = true;
        } else {
            if numeric.is_some() {
                return None;
            }
            if p == "0" {
                numeric = Some("0px".to_owned());
                continue;
            }
            let mut matched = None;
            for unit in [
                "vmin", "vmax", "rem", "px", "em", "ex", "cm", "mm", "in", "pt", "pc", "vw", "vh",
                "q", "%",
            ] {
                if let Some(num_str) = p.strip_suffix(unit) {
                    let n: f32 = num_str.trim().parse().ok()?;
                    if n.is_finite() {
                        matched = Some(format!("{n}{unit}"));
                        break;
                    }
                }
            }
            numeric = Some(matched?);
        }
    }
    let len = numeric?;
    let mut out = len;
    if hanging {
        out.push_str(" hanging");
    }
    if each_line {
        out.push_str(" each-line");
    }
    Some(out)
}

/// Normalizes a CSS `font-family` list (`src/font-family.ts` `normalizeFontFamily`).
pub fn normalize_font_family(value: &str) -> Option<String> {
    if value.len() > 4096 {
        return None;
    }
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "initial" | "inherit" | "unset" | "revert") {
        return Some(lower);
    }
    let generics = [
        "serif",
        "sans-serif",
        "monospace",
        "cursive",
        "fantasy",
        "system-ui",
        "ui-serif",
        "ui-sans-serif",
        "ui-monospace",
        "ui-rounded",
        "emoji",
        "math",
        "fangsong",
    ];
    let mut out = Vec::new();
    for raw_item in trimmed.split(',') {
        let item = raw_item.trim();
        if item.is_empty() {
            return None;
        }
        if (item.starts_with('"') && item.ends_with('"') && item.len() >= 2)
            || (item.starts_with("'") && item.ends_with("'") && item.len() >= 2)
        {
            let inner = &item[1..item.len() - 1];
            out.push(format!(r#""{}""#, inner.replace('"', r#"\""#)));
        } else {
            let clean = item.split_whitespace().collect::<Vec<_>>().join(" ");
            let low = clean.to_ascii_lowercase();
            if generics.contains(&low.as_str()) {
                out.push(low);
            } else {
                out.push(format!(r#""{clean}""#));
            }
        }
    }
    Some(out.join(", "))
}

/// Expands `outline` shorthand or validates an outline longhand (`src/css-outline.ts` `parseOutlineDeclarations`).
pub fn parse_outline_declarations(
    property: &str,
    value: &str,
) -> Option<Vec<(&'static str, String)>> {
    let prop = property.trim().to_ascii_lowercase();
    let val = value.trim().to_ascii_lowercase();
    if val.is_empty() || value.len() > 4096 {
        return None;
    }
    let wide = matches!(val.as_str(), "initial" | "inherit" | "unset" | "revert");
    if prop != "outline" {
        return None;
    }
    if wide {
        return Some(vec![
            ("outline-width", val.clone()),
            ("outline-style", val.clone()),
            ("outline-color", val),
        ]);
    }
    let mut width = None;
    let mut style = None;
    let mut color = None;
    let mut auto_count = 0usize;
    for part in val.split_whitespace() {
        if matches!(part, "initial" | "inherit" | "unset" | "revert") {
            return None;
        }
        if part == "auto" {
            auto_count += 1;
            continue;
        }
        if width.is_none()
            && let Some(w) = normalize_border_width(part)
        {
            width = Some(w);
        } else if style.is_none()
            && matches!(part, "none" | "solid" | "dashed" | "dotted" | "double")
        {
            style = Some(part.to_owned());
        } else if color.is_none() && (part == "currentcolor" || is_valid_css_color(part)) {
            color = Some(part.to_owned());
        } else {
            return None;
        }
    }
    if auto_count > 0 && style.is_none() {
        style = Some("auto".to_owned());
        auto_count -= 1;
    }
    if auto_count > 0 && color.is_none() {
        color = Some("auto".to_owned());
        auto_count -= 1;
    }
    if auto_count > 0 {
        return None;
    }
    Some(vec![
        ("outline-width", width.unwrap_or_else(|| "3px".to_owned())),
        ("outline-style", style.unwrap_or_else(|| "none".to_owned())),
        ("outline-color", color.unwrap_or_else(|| "auto".to_owned())),
    ])
}

/// Expands `border-radius` (including elliptical `h / v` syntax) into four corner longhands (`src/css-radius.ts`).
pub fn parse_radius_declarations(
    property: &str,
    value: &str,
) -> Option<Vec<(&'static str, String)>> {
    let prop = property.trim().to_ascii_lowercase();
    if prop != "border-radius" || value.len() > 1024 {
        return None;
    }
    let val = value.trim().to_ascii_lowercase();
    let corners = [
        "border-top-left-radius",
        "border-top-right-radius",
        "border-bottom-right-radius",
        "border-bottom-left-radius",
    ];
    if matches!(val.as_str(), "initial" | "inherit" | "unset" | "revert") {
        return Some(corners.into_iter().map(|c| (c, val.clone())).collect());
    }
    let expand_side = |segment: &str| -> Option<[String; 4]> {
        let parts: Vec<&str> = segment.split_whitespace().collect();
        if parts.is_empty() || parts.len() > 4 {
            return None;
        }
        let mut norm = Vec::with_capacity(parts.len());
        for p in parts {
            if p == "0" {
                norm.push("0px".to_owned());
            } else if let Some(pct) = p.strip_suffix('%') {
                let n: f32 = pct.parse().ok()?;
                if n < 0.0 || !n.is_finite() {
                    return None;
                }
                norm.push(format!("{n}%"));
            } else {
                norm.push(normalize_border_width(p)?);
            }
        }
        let tl = norm[0].clone();
        let tr = norm.get(1).unwrap_or(&norm[0]).clone();
        let br = norm.get(2).unwrap_or(&norm[0]).clone();
        let bl = norm
            .get(3)
            .unwrap_or(norm.get(1).unwrap_or(&norm[0]))
            .clone();
        Some([tl, tr, br, bl])
    };
    let (h, v) = if let Some((left, right)) = val.split_once('/') {
        if right.contains('/') {
            return None;
        }
        (expand_side(left)?, expand_side(right)?)
    } else {
        let s = expand_side(&val)?;
        (s.clone(), s)
    };
    Some(
        corners
            .into_iter()
            .enumerate()
            .map(|(i, name)| {
                let pair = if h[i] == v[i] {
                    h[i].clone()
                } else {
                    format!("{} {}", h[i], v[i])
                };
                (name, pair)
            })
            .collect(),
    )
}

/// Expands `list-style` shorthand (`src/css-list.ts` `parseListDeclarations`).
pub fn parse_list_style_declarations(
    property: &str,
    value: &str,
) -> Option<Vec<(&'static str, String)>> {
    if !property.trim().eq_ignore_ascii_case("list-style") {
        return None;
    }
    let val = value.trim().to_ascii_lowercase();
    if matches!(val.as_str(), "initial" | "inherit" | "unset" | "revert") {
        return Some(vec![
            ("list-style-position", val.clone()),
            ("list-style-image", val.clone()),
            ("list-style-type", val),
        ]);
    }
    let mut pos = None;
    let mut img = None;
    let mut ty = None;
    let mut none_count = 0usize;
    for part in val.split_whitespace() {
        if part == "none" {
            none_count += 1;
        } else if pos.is_none() && matches!(part, "inside" | "outside") {
            pos = Some(part.to_owned());
        } else if ty.is_none()
            && matches!(
                part,
                "disc"
                    | "circle"
                    | "square"
                    | "decimal"
                    | "lower-alpha"
                    | "upper-alpha"
                    | "lower-roman"
                    | "upper-roman"
            )
        {
            ty = Some(part.to_owned());
        } else {
            return None;
        }
    }
    if none_count > 2 || (none_count == 2 && ty.is_some()) {
        return None;
    }
    if none_count == 1 {
        if ty.is_none() {
            ty = Some("none".to_owned());
        } else {
            img = Some("none".to_owned());
        }
    } else if none_count == 2 {
        ty = Some("none".to_owned());
        img = Some("none".to_owned());
    }
    Some(vec![
        (
            "list-style-position",
            pos.unwrap_or_else(|| "outside".to_owned()),
        ),
        ("list-style-image", img.unwrap_or_else(|| "none".to_owned())),
        ("list-style-type", ty.unwrap_or_else(|| "disc".to_owned())),
    ])
}

/// Validates and normalizes a CSS table layout property (`src/css-table.ts` `parseTableValue`).
pub fn parse_table_value(name: &str, source: &str) -> Option<String> {
    let prop = name.trim().to_ascii_lowercase();
    let val = source.trim().to_ascii_lowercase();
    if matches!(val.as_str(), "initial" | "inherit" | "unset" | "revert") {
        return Some(val);
    }
    match prop.as_str() {
        "table-layout" => matches!(val.as_str(), "auto" | "fixed").then_some(val),
        "border-collapse" => matches!(val.as_str(), "separate" | "collapse").then_some(val),
        "caption-side" => matches!(val.as_str(), "top" | "bottom").then_some(val),
        "empty-cells" => matches!(val.as_str(), "show" | "hide").then_some(val),
        "vertical-align" => {
            matches!(val.as_str(), "baseline" | "top" | "middle" | "bottom").then_some(val)
        }
        "border-spacing" => {
            if val.contains('%') {
                return None;
            }
            let parts: Vec<&str> = val.split_whitespace().collect();
            if parts.is_empty() || parts.len() > 2 {
                return None;
            }
            let mut out = Vec::with_capacity(parts.len());
            for p in parts {
                out.push(normalize_border_width(p)?);
            }
            Some(out.join(" "))
        }
        _ => None,
    }
}

/// Maps a CSS logical spacing property (`margin-block-start`, `padding-inline-end`, etc.) to its
/// `horizontal-tb` physical counterpart (`src/css-logical-box.ts`).
pub fn logical_spacing_physical_property(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "margin-block-start" => Some("margin-top"),
        "margin-block-end" => Some("margin-bottom"),
        "padding-block-start" => Some("padding-top"),
        "padding-block-end" => Some("padding-bottom"),
        "margin-inline-start" => Some("margin-left"),
        "margin-inline-end" => Some("margin-right"),
        "padding-inline-start" => Some("padding-left"),
        "padding-inline-end" => Some("padding-right"),
        _ => None,
    }
}

/// Expands `margin-block`, `padding-block`, `margin-inline`, `padding-inline`, or logical spacing
/// longhands (`src/css-logical-box.ts` `parseLogicalSpacingDeclarations`).
pub fn parse_logical_spacing_declarations(
    name: &str,
    value: &str,
) -> Option<Vec<(&'static str, String)>> {
    let prop = name.trim().to_ascii_lowercase();
    let val = value.trim().to_ascii_lowercase();
    if val.is_empty() {
        return None;
    }
    let components: Option<[&'static str; 2]> = match prop.as_str() {
        "margin-block" => Some(["margin-block-start", "margin-block-end"]),
        "padding-block" => Some(["padding-block-start", "padding-block-end"]),
        "margin-inline" => Some(["margin-inline-start", "margin-inline-end"]),
        "padding-inline" => Some(["padding-inline-start", "padding-inline-end"]),
        _ => None,
    };
    if let Some([start_prop, end_prop]) = components {
        if matches!(val.as_str(), "initial" | "inherit" | "unset" | "revert") {
            return Some(vec![(start_prop, val.clone()), (end_prop, val)]);
        }
        let parts: Vec<&str> = val.split_whitespace().collect();
        if parts.is_empty() || parts.len() > 2 {
            return None;
        }
        let norm_part = |raw: &str| -> Option<String> {
            if raw == "auto" && prop.starts_with("margin-") {
                return Some("auto".to_owned());
            }
            if let Some(pct) = raw.strip_suffix('%') {
                let n: f32 = pct.parse().ok()?;
                if n.is_finite() && (!prop.starts_with("padding-") || n >= 0.0) {
                    return Some(format!("{n}%"));
                }
                return None;
            }
            normalize_border_width(raw)
        };
        let first = norm_part(parts[0])?;
        let second = if let Some(p1) = parts.get(1) {
            norm_part(p1)?
        } else {
            first.clone()
        };
        return Some(vec![(start_prop, first), (end_prop, second)]);
    }
    let canonical = match prop.as_str() {
        "margin-block-start" => "margin-block-start",
        "margin-block-end" => "margin-block-end",
        "padding-block-start" => "padding-block-start",
        "padding-block-end" => "padding-block-end",
        "margin-inline-start" => "margin-inline-start",
        "margin-inline-end" => "margin-inline-end",
        "padding-inline-start" => "padding-inline-start",
        "padding-inline-end" => "padding-inline-end",
        _ => return None,
    };
    let single = if val == "auto" && canonical.starts_with("margin-") {
        "auto".to_owned()
    } else {
        normalize_border_width(&val)?
    };
    Some(vec![(canonical, single)])
}

/// Resolves vendor-prefixed and legacy CSS property aliases (`src/css-property-aliases.ts`).
pub fn resolve_css_property_alias(name: &str) -> &str {
    canonical_css_property(name.trim())
}

/// Input row for HTML table grid slot placement (`src/table-slot-placement.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableSlotRowInput {
    pub id: usize,
    pub cells: Vec<TableSlotCellInput>,
}

/// Input row-group (`thead`, `tbody`, `tfoot`) for HTML table grid slot placement (`src/table-slot-placement.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableSlotGroupInput {
    pub id: usize,
    pub rows: Vec<TableSlotRowInput>,
}

/// Places HTML table cells across row groups, respecting `colspan`, `rowspan` (including `rowspan=0`
/// group-spanning cells), and rejecting overlapping cells (`src/table-slot-placement.ts` `placeTableCells`).
pub fn place_table_cells(groups: &[TableSlotGroupInput]) -> Result<TableSlotPlacement, String> {
    const MAX_COLUMNS: usize = 1000;
    const MAX_ROWS: usize = 4096;
    let mut occupied = std::collections::HashSet::new();
    let mut placed_cells: Vec<TableSlotCell> = Vec::new();
    let mut column_count = 0usize;
    let mut current_row_base = 0usize;

    for group in groups {
        let mut group_row_end = current_row_base + group.rows.len();
        for (row_idx, row) in group.rows.iter().enumerate() {
            for cell in &row.cells {
                if cell.col_span == 0 || cell.col_span > 1000 || cell.row_span > 65_534 {
                    return Err("Invalid table cell span".to_owned());
                }
                let height = cell.row_span.max(1);
                let cell_end = current_row_base + row_idx + height;
                if cell_end > MAX_ROWS {
                    return Err("Table row limit exceeded".to_owned());
                }
                group_row_end = group_row_end.max(cell_end);
            }
        }
        let mut downward_indices: Vec<usize> = Vec::new();
        for row_abs in current_row_base..group_row_end {
            for &cell_idx in &downward_indices {
                let c = &mut placed_cells[cell_idx];
                for col in c.col_start..c.col_end {
                    let slot = row_abs * MAX_COLUMNS + col;
                    if !occupied.insert(slot) {
                        return Err("Unsupported table-model overlap".to_owned());
                    }
                }
                c.row_end = row_abs + 1;
            }
            let Some(row) = group.rows.get(row_abs - current_row_base) else {
                continue;
            };
            let mut cursor = 0usize;
            for input in &row.cells {
                while occupied.contains(&(row_abs * MAX_COLUMNS + cursor)) {
                    cursor += 1;
                    if cursor >= MAX_COLUMNS {
                        return Err("Table column limit exceeded".to_owned());
                    }
                }
                let col_end = cursor + input.col_span;
                if col_end > MAX_COLUMNS {
                    return Err("Table column limit exceeded".to_owned());
                }
                let row_end = row_abs + input.row_span.max(1);
                for r in row_abs..row_end {
                    for c in cursor..col_end {
                        let slot = r * MAX_COLUMNS + c;
                        if !occupied.insert(slot) {
                            return Err("Unsupported table-model overlap".to_owned());
                        }
                    }
                }
                let idx = placed_cells.len();
                placed_cells.push(TableSlotCell {
                    id: input.id,
                    col_start: cursor,
                    col_end,
                    row_start: row_abs,
                    row_end,
                });
                if input.row_span == 0 {
                    downward_indices.push(idx);
                }
                column_count = column_count.max(col_end);
                cursor = col_end;
            }
        }
        current_row_base = group_row_end;
    }

    Ok(TableSlotPlacement {
        cells: placed_cells,
        column_count,
        row_count: current_row_base,
    })
}

/// Computes the native bitmap font `x`-height in pixels (`src/font-metrics.ts` `nativeFontXHeight`).
pub fn native_font_x_height(font_size: f32, font_weight: f32) -> Option<f32> {
    let w = match_font_weight(font_weight)?;
    let rows = bitmap_glyph('x', w == 700);
    let first = rows.iter().position(|&r| r != 0)?;
    let last = rows.iter().rposition(|&r| r != 0)?;
    let ink_height = (last - first + 1) as f32;
    Some((font_size * ink_height) / 8.0)
}

/// Parses a CSS `font-style` keyword (`normal`, `italic`, `oblique`) (`src/font-style.ts` `parseFontStyle`).
pub fn parse_font_style(value: &str) -> Option<&'static str> {
    if value.len() > 4096 {
        return None;
    }
    match value.trim().to_ascii_lowercase().as_str() {
        "normal" => Some("normal"),
        "italic" => Some("italic"),
        "oblique" => Some("oblique"),
        _ => None,
    }
}

/// Returns the synthetic italic/oblique shear slope (`tan(14 deg)`) (`src/font-style.ts` `fontStyleSlope`).
pub fn font_style_slope(style: &str) -> Option<f32> {
    match parse_font_style(style)? {
        "normal" => Some(0.0),
        "italic" | "oblique" => Some((14.0f32.to_radians()).tan()),
        _ => None,
    }
}

/// Parses and canonicalizes a CSS `text-transform` value (`none` or `[casing] [full-width] [full-size-kana]`) (`src/text-transform-style.ts`).
pub fn parse_text_transform_style(value: &str) -> Option<String> {
    if value.len() > 4096
        || value
            .chars()
            .any(|c| !(c.is_ascii_alphabetic() || c.is_ascii_whitespace() || c == '-'))
    {
        return None;
    }
    let parts: Vec<String> = value
        .split_whitespace()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    if parts.len() == 1 && parts[0] == "none" {
        return Some("none".to_owned());
    }
    let mut casing = None;
    let mut full_width = false;
    let mut full_size_kana = false;
    for part in parts {
        if matches!(part.as_str(), "capitalize" | "uppercase" | "lowercase") {
            if casing.is_some() {
                return None;
            }
            casing = Some(part);
        } else if part == "full-width" {
            if full_width {
                return None;
            }
            full_width = true;
        } else if part == "full-size-kana" {
            if full_size_kana {
                return None;
            }
            full_size_kana = true;
        } else {
            return None;
        }
    }
    let mut out = Vec::new();
    if let Some(c) = casing {
        out.push(c);
    }
    if full_width {
        out.push("full-width".to_owned());
    }
    if full_size_kana {
        out.push("full-size-kana".to_owned());
    }
    Some(out.join(" "))
}

/// Returns whether `value` starts with `calc(`, `min(`, `max(`, or `clamp(` (`src/css-math.ts`).
pub fn is_css_length_math(value: &str) -> bool {
    let lower = value.trim().to_ascii_lowercase();
    lower.starts_with("calc(")
        || lower.starts_with("min(")
        || lower.starts_with("max(")
        || lower.starts_with("clamp(")
}

/// Splits a whitespace-separated CSS shorthand value into at most 4 components while respecting
/// balanced parentheses up to depth 32 (`src/css-math.ts` `splitLengthComponents`).
pub fn split_length_components(value: &str) -> Option<Vec<String>> {
    if value.len() > 4096 {
        return None;
    }
    let bytes = value.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0i32;
    for idx in 0..=bytes.len() {
        if idx < bytes.len() {
            if bytes[idx] == b'(' {
                depth += 1;
                if depth > 32 {
                    return None;
                }
            } else if bytes[idx] == b')' {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
            }
        }
        if idx == bytes.len() || (depth == 0 && bytes[idx].is_ascii_whitespace()) {
            if depth != 0 {
                return None;
            }
            if idx > start {
                parts.push(value[start..idx].to_owned());
                if parts.len() > 4 {
                    return None;
                }
            }
            start = idx + 1;
        }
    }
    (!parts.is_empty()).then_some(parts)
}

fn length_percentage_unit(unit: &str) -> bool {
    let viewport_unit = unit.strip_prefix(['s', 'l', 'd']).unwrap_or(unit);
    matches!(
        unit,
        "px" | "%"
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
            | "cm"
            | "mm"
            | "q"
            | "in"
            | "pt"
            | "pc"
            | "cqw"
            | "cqh"
            | "cqi"
            | "cqb"
            | "cqmin"
            | "cqmax"
    ) || matches!(viewport_unit, "vw" | "vh" | "vi" | "vb" | "vmin" | "vmax")
}

fn specified_dimension(token: &str) -> Option<f32> {
    let n = token.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
    length_percentage_unit(&token[n.len()..]).then(|| css_number(n))?
}

fn self_alignment_components(name: &str, raw: &str) -> Option<Vec<String>> {
    if grid_template::wide(raw) {
        return Some(vec![raw.to_ascii_lowercase()]);
    }
    let mut parser = cssparser::Parser::new(raw);
    let component = |parser: &mut cssparser::Parser, justify| {
        let first = parser.expect_ident().ok()?.to_ascii_lowercase();
        if matches!(first.as_str(), "first" | "last") {
            parser.expect_ident_matching("baseline").ok()?;
            return Some(if first == "first" {
                "baseline".into()
            } else {
                "last baseline".into()
            });
        }
        let safe = matches!(first.as_str(), "safe" | "unsafe");
        let pos = if safe {
            parser.expect_ident().ok()?.to_ascii_lowercase()
        } else {
            first.clone()
        };
        (matches!(
            pos.as_str(),
            "normal"
                | "center"
                | "start"
                | "end"
                | "self-start"
                | "self-end"
                | "flow-start"
                | "flow-end"
                | "flex-start"
                | "flex-end"
        ) || (justify && matches!(pos.as_str(), "left" | "right"))
            || (!safe
                && matches!(
                    pos.as_str(),
                    "stretch" | "baseline" | "auto" | "anchor-center"
                )))
        .then(|| if safe { format!("{first} {pos}") } else { pos })
    };
    let first = component(&mut parser, name == "justify-self")?;
    let second = if name == "place-self" && !parser.is_exhausted() {
        Some(component(&mut parser, true)?)
    } else {
        None
    };
    if !parser.is_exhausted() {
        return None;
    }
    Some(std::iter::once(first).chain(second).collect())
}

/// Validate and normalize specified spacing or intrinsic-size components before shorthand expansion.
pub fn spacing_components(name: &str, value: &str) -> Option<Vec<String>> {
    if matches!(name, "place-self" | "align-self" | "justify-self") {
        return self_alignment_components(name, value);
    }
    // Syntax does not depend on the element's font, viewport or containing block.
    let mut parts = split_length_components(value)?;
    let intrinsic = name.starts_with("contain-intrinsic-");
    let limit = match name {
        "margin" | "padding" | "contain-intrinsic-size" => 4,
        _ if intrinsic => 2,
        "gap" | "margin-block" | "margin-inline" | "padding-block" | "padding-inline" => 2,
        _ => 1,
    };
    if parts.len() > limit {
        return None;
    }
    let single = parts.len() == 1;
    let margin = name.starts_with("margin");
    for part in &mut parts {
        let lower = part.to_ascii_lowercase();
        if lower.contains('(')
            && ["var(", "env(", "attr(", "if(", "random-item("]
                .iter()
                .any(|f| {
                    lower.match_indices(f).any(|(i, _)| {
                        i == 0
                            || !lower.as_bytes()[i - 1].is_ascii_alphanumeric()
                                && !matches!(lower.as_bytes()[i - 1], b'-' | b'_')
                    })
                })
        {
            // The substituted tokens determine the type at computed-value time.
            continue;
        }
        if matches!(
            lower.as_str(),
            "initial" | "inherit" | "unset" | "revert" | "revert-layer"
        ) {
            if !single {
                return None;
            }
            *part = lower;
        } else if intrinsic && lower.contains('%') {
            return None;
        } else if matches!(name, "gap" | "row-gap" | "column-gap") && lower == "normal" {
            *part = lower;
        } else if margin && lower == "auto" || intrinsic && matches!(lower.as_str(), "none" | "auto") {
            *part = lower;
        } else if is_css_length_math(&lower) {
            evaluate_dimension_math(&lower, specified_dimension)?;
        } else if css_number(&lower) == Some(0.) {
            *part = "0px".into();
        } else {
            let number = specified_dimension(&lower)?;
            if number < 0. && !margin {
                return None;
            }
            *part = lower;
        }
    }
    if intrinsic {
        let mut axes = Vec::new();
        let mut tokens = parts.into_iter();
        while let Some(mut token) = tokens.next() {
            if token == "auto" {
                let length = tokens.next()?;
                if length == "auto" { return None; }
                token.push(' ');
                token.push_str(&length);
            }
            axes.push(token);
        }
        return (axes.len() <= if name == "contain-intrinsic-size" { 2 } else { 1 }).then_some(axes);
    }
    Some(parts)
}

/// Evaluates a CSS math expression (`calc(...)`, `min(...)`, `max(...)`, `clamp(...)`) to pixels (`src/css-math.ts`).
pub fn evaluate_css_length_math(
    expr: &str,
    basis_px: f32,
    font_size_px: f32,
    root_font_size_px: f32,
    viewport: (f32, f32),
) -> Option<f32> {
    evaluate_dimension_math(expr, |token| {
        length_dimension(
            token,
            Some(basis_px),
            font_size_px,
            root_font_size_px,
            viewport,
        )
    })
}

fn length_dimension(
    token: &str,
    basis: Option<f32>,
    em: f32,
    rem: f32,
    viewport: (f32, f32),
) -> Option<f32> {
    let number = token.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
    let factor = match &token[number.len()..] {
        "px" => 1.,
        "em" => em,
        "rem" => rem,
        "ex" => em * 0.625,
        "ch" => em * 0.5,
        "ic" => em,
        "vw" | "svw" | "lvw" | "dvw" => viewport.0 / 100.,
        "vh" | "svh" | "lvh" | "dvh" => viewport.1 / 100.,
        "vmin" | "svmin" | "lvmin" | "dvmin" => viewport.0.min(viewport.1) / 100.,
        "vmax" | "svmax" | "lvmax" | "dvmax" => viewport.0.max(viewport.1) / 100.,
        "cm" => 96. / 2.54,
        "mm" => 96. / 25.4,
        "in" => 96.,
        "pt" => 96. / 72.,
        "pc" => 16.,
        "q" => 96. / 101.6,
        "%" => basis? / 100.,
        _ => return None,
    };
    number
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
        .map(|v| v * factor)
}

fn evaluate_dimension_math(expr: &str, dimension: impl Fn(&str) -> Option<f32>) -> Option<f32> {
    if expr.len() > 4096 || !is_css_length_math(expr) {
        return None;
    }
    let (value, power, angles) = evaluate_css_math(expr, |token| dimension(token).map(|v| (v, 1)))?;
    (power == 1 && angles == 0).then_some(value)
}

fn css_number(token: &str) -> Option<f32> {
    css_number_syntax(token)?.parse::<f32>().ok().filter(|v| v.is_finite())
}

fn css_number_syntax(token: &str) -> Option<&str> {
    if let Some((_, fraction)) = token.split_once('.')
        && !fraction.as_bytes().first().is_some_and(u8::is_ascii_digit)
    {
        return None;
    }
    Some(token)
}

fn css_double(token: &str) -> Option<f64> {
    css_number_syntax(token)?.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn css_angle_radians(s: &str) -> Option<f32> {
    let radians = css_angle_double(s)? as f32;
    radians.is_finite().then_some(radians)
}

fn css_angle_double(s: &str) -> Option<f64> {
    for (suffix, scale) in [
        ("grad", std::f64::consts::PI / 200.),
        ("rad", 1.),
        ("deg", std::f64::consts::PI / 180.),
        ("turn", std::f64::consts::TAU),
    ] {
        if let Some(n) = s.strip_suffix(suffix) {
            return Some(css_double(n)? * scale);
        }
    }
    None
}

fn evaluate_css_math(
    expr: &str,
    token_value: impl Fn(&str) -> Option<(f32, i32)>,
) -> Option<(f32, i32, i32)> {
    let (value, power, angles) = evaluate_css_math_double(expr, |s| {
        token_value(s).map(|(n, power)| (f64::from(n), power))
    })?;
    let value = value as f32;
    value.is_finite().then_some((value, power, angles))
}

// Geometry matrices retain double precision, including in CSS math arguments.
fn evaluate_css_math_double(
    expr: &str,
    token_value: impl Fn(&str) -> Option<(f64, i32)>,
) -> Option<(f64, i32, i32)> {
    if expr.len() > 4096
        || !expr
            .trim_start()
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
        || !expr.trim_end().ends_with(')')
    {
        return None;
    }
    #[derive(Clone, Copy)]
    struct Term {
        value: f64,
        // One for a dimension, zero for a number; products and quotients combine powers.
        power: i32,
        angles: i32,
    }

    struct MathParser<'a, F> {
        src: &'a str,
        pos: usize,
        token_value: F,
    }
    impl<F: Fn(&str) -> Option<(f64, i32)>> MathParser<'_, F> {
        fn skip_ws(&mut self) {
            while let Some(b) = self.src.as_bytes().get(self.pos) {
                if b.is_ascii_whitespace() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
        }
        fn parse_sum(&mut self, depth: usize) -> Option<Term> {
            if depth > 32 {
                return None;
            }
            let mut left = self.parse_product(depth)?;
            loop {
                self.skip_ws();
                let Some(&op) = self.src.as_bytes().get(self.pos) else {
                    break;
                };
                if op != b'+' && op != b'-' {
                    break;
                }
                // CSS calc() requires whitespace around + and -
                if self.pos == 0
                    || !self.src.as_bytes()[self.pos - 1].is_ascii_whitespace()
                    || !self
                        .src
                        .as_bytes()
                        .get(self.pos + 1)
                        .is_some_and(u8::is_ascii_whitespace)
                {
                    break;
                }
                self.pos += 1;
                let right = self.parse_product(depth)?;
                if (left.power, left.angles) != (right.power, right.angles) {
                    return None;
                }
                left.value = if op == b'+' {
                    left.value + right.value
                } else {
                    left.value - right.value
                };
                if !left.value.is_finite() {
                    return None;
                }
            }
            Some(left)
        }
        fn parse_product(&mut self, depth: usize) -> Option<Term> {
            let mut left = self.parse_atom(depth)?;
            loop {
                self.skip_ws();
                let Some(&op) = self.src.as_bytes().get(self.pos) else {
                    break;
                };
                if op != b'*' && op != b'/' {
                    break;
                }
                self.pos += 1;
                let right = self.parse_atom(depth)?;
                if op == b'/' && right.value == 0.0 {
                    return None;
                }
                if op == b'*' {
                    left.value *= right.value;
                    left.power += right.power;
                    left.angles += right.angles;
                } else {
                    left.value /= right.value;
                    left.power -= right.power;
                    left.angles -= right.angles;
                }
                if !left.value.is_finite() {
                    return None;
                }
            }
            Some(left)
        }
        fn parse_atom(&mut self, depth: usize) -> Option<Term> {
            if depth > 32 {
                return None;
            }
            self.skip_ws();
            let rest = &self.src[self.pos..];
            if rest.starts_with('(') {
                self.pos += 1;
                let val = self.parse_sum(depth + 1)?;
                self.skip_ws();
                if !self.src[self.pos..].starts_with(')') {
                    return None;
                }
                self.pos += 1;
                return Some(val);
            }
            if rest.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
                let len = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
                if rest.as_bytes().get(len) == Some(&b'(') {
                    let fn_name = &rest[..=len];
                    self.pos += fn_name.len();
                    let mut args = Vec::new();
                    loop {
                        args.push(self.parse_sum(depth + 1)?);
                        self.skip_ws();
                        if self.src[self.pos..].starts_with(',') {
                            self.pos += 1;
                        } else {
                            break;
                        }
                    }
                    if !self.src[self.pos..].starts_with(')') {
                        return None;
                    }
                    self.pos += 1;
                    let first = args[0];
                    if !args
                        .iter()
                        .all(|a| (a.power, a.angles) == (first.power, first.angles))
                    {
                        return None;
                    }
                    let mut angles = first.angles;
                    let value = match fn_name.to_ascii_lowercase().as_str() {
                        "calc(" if args.len() == 1 => first.value,
                        "min(" => args.iter().fold(first.value, |a, b| a.min(b.value)),
                        "max(" => args.iter().fold(first.value, |a, b| a.max(b.value)),
                        "clamp(" if args.len() == 3 => {
                            first.value.max(args[1].value.min(args[2].value))
                        }
                        trig @ ("sin(" | "cos(" | "tan(")
                            if args.len() == 1 && first.power == 0 && matches!(angles, 0 | 1) =>
                        {
                            angles = 0;
                            match trig {
                                "sin(" => first.value.sin(),
                                "cos(" => first.value.cos(),
                                _ => first.value.tan(),
                            }
                        }
                        trig @ ("asin(" | "acos(" | "atan(")
                            if args.len() == 1 && first.power == 0 && angles == 0 =>
                        {
                            angles = 1;
                            match trig {
                                "asin(" => first.value.asin(),
                                "acos(" => first.value.acos(),
                                _ => first.value.atan(),
                            }
                        }
                        "pow(" if args.len() == 2 && first.power == 0 && angles == 0 => {
                            first.value.powf(args[1].value)
                        }
                        _ => return None,
                    };
                    return Some(Term {
                        value,
                        power: first.power,
                        angles,
                    });
                }
            }
            let start = self.pos;
            while let Some(&b) = self.src.as_bytes().get(self.pos) {
                if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-' | b'%') {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            let token = self.src[start..self.pos].to_ascii_lowercase();
            if token.is_empty() {
                return None;
            }
            if let Some((value, power)) = (self.token_value)(&token) {
                return value.is_finite().then_some(Term {
                    value,
                    power,
                    angles: 0,
                });
            }
            if let Some(value) = css_angle_double(&token) {
                return Some(Term {
                    value,
                    power: 0,
                    angles: 1,
                });
            }
            let n: f64 = match token.as_str() {
                "pi" => std::f64::consts::PI,
                "e" => std::f64::consts::E,
                _ => css_double(&token)?,
            };
            n.is_finite().then_some(Term {
                value: n,
                power: 0,
                angles: 0,
            })
        }
    }
    let mut parser = MathParser {
        src: expr.trim(),
        pos: 0,
        token_value,
    };
    let val = parser.parse_atom(0)?;
    parser.skip_ws();
    (parser.pos == parser.src.len() && val.value.is_finite())
        .then_some((val.value, val.power, val.angles))
}

/// Bounded cache for custom property (`--var`) resolution (`src/css-variable-resolution-cache.ts`).
#[derive(Debug, Default)]
pub struct CustomPropertyResolutionCache {
    entries: std::collections::HashMap<
        Vec<(String, String)>,
        std::collections::BTreeMap<String, String>,
    >,
    max_retained: usize,
}

impl CustomPropertyResolutionCache {
    pub fn new(max_retained: usize) -> Self {
        Self {
            entries: std::collections::HashMap::new(),
            max_retained: max_retained.max(1),
        }
    }

    pub fn resolve(
        &mut self,
        declarations: &[(String, String)],
        parent: &std::collections::BTreeMap<String, String>,
    ) -> std::collections::BTreeMap<String, String> {
        let mut key = Vec::with_capacity(parent.len() + declarations.len());
        for (k, v) in parent {
            key.push((k.clone(), v.clone()));
        }
        key.extend_from_slice(declarations);
        if let Some(cached) = self.entries.get(&key) {
            return cached.clone();
        }
        let mut resolved = parent.clone();
        for (prop, val) in declarations {
            if prop.starts_with("--") && prop.len() > 2 {
                resolved.insert(prop.clone(), val.clone());
            }
        }
        if self.entries.len() < self.max_retained {
            self.entries.insert(key, resolved.clone());
        }
        resolved
    }

    pub fn retained_len(&self) -> usize {
        self.entries.len()
    }
}

impl CollapsedBorderStyle {
    fn style_priority(self) -> u8 {
        self as u8
    }
}

/// Candidate border edge on a shared collapsed table grid segment (`src/table-collapsed-borders.ts`).
#[derive(Debug, Clone, PartialEq)]
pub struct CollapsedBorderCandidate {
    pub style: CollapsedBorderStyle,
    pub width: f32,
    pub color: [u8; 4],
    pub owner_id: usize,
    /// Element role priority (`cell = 6`, `row = 5`, `row-group = 4`, `column = 3`, `column-group = 2`, `table = 1`).
    pub role_priority: u8,
}

/// Resolves the winning border between two candidates sharing a collapsed table grid edge
/// per CSS 2.1 §17.6.2.1 (`src/table-collapsed-borders.ts` `prefers`).
pub fn resolve_collapsed_border_winner(
    first: &CollapsedBorderCandidate,
    second: &CollapsedBorderCandidate,
) -> CollapsedBorderCandidate {
    if first.style == CollapsedBorderStyle::Hidden {
        return CollapsedBorderCandidate {
            width: 0.0,
            ..first.clone()
        };
    }
    if second.style == CollapsedBorderStyle::Hidden {
        return CollapsedBorderCandidate {
            width: 0.0,
            ..second.clone()
        };
    }
    let w1 = if first.style == CollapsedBorderStyle::None {
        0.0
    } else {
        first.width
    };
    let w2 = if second.style == CollapsedBorderStyle::None {
        0.0
    } else {
        second.width
    };
    if (w1 - w2).abs() > 1e-5 {
        return if w1 > w2 {
            first.clone()
        } else {
            second.clone()
        };
    }
    if first.style.style_priority() != second.style.style_priority() {
        return if first.style.style_priority() > second.style.style_priority() {
            first.clone()
        } else {
            second.clone()
        };
    }
    if first.role_priority >= second.role_priority {
        first.clone()
    } else {
        second.clone()
    }
}

/// Elliptical horizontal and vertical radii of a single corner (`src/rounded-box.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CornerRadius {
    pub horizontal: f32,
    pub vertical: f32,
}

/// Resolved rounded rectangle with CSS Backgrounds & Borders Level 3 §4.5 corner overlap scaling (`src/rounded-box.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoundedBox {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub radii: [CornerRadius; 4],
}

/// Creates a `RoundedBox` scaling overlapping corner radii proportionally per CSS Backgrounds & Borders Level 3 §4.5 (`src/rounded-box.ts`).
pub fn create_rounded_box(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    radii: [CornerRadius; 4],
) -> RoundedBox {
    let mut factor = 1.0f32;
    for (side, sum) in [
        (width, radii[0].horizontal + radii[1].horizontal),
        (height, radii[1].vertical + radii[2].vertical),
        (width, radii[3].horizontal + radii[2].horizontal),
        (height, radii[0].vertical + radii[3].vertical),
    ] {
        if sum > side && sum > 0.0 {
            factor = factor.min((side / sum).max(0.0));
        }
    }
    let scaled = radii.map(|r| CornerRadius {
        horizontal: (r.horizontal * factor).max(0.0),
        vertical: (r.vertical * factor).max(0.0),
    });
    RoundedBox {
        x,
        y,
        width: width.max(0.0),
        height: height.max(0.0),
        radii: scaled,
    }
}

/// Insets a `RoundedBox` by `EdgeSizes` (`top`, `right`, `bottom`, `left`) (`src/rounded-box.ts` `insetRoundedBox`).
pub fn inset_rounded_box(box_rect: &RoundedBox, insets: EdgeSizes) -> RoundedBox {
    let inset_corner = |r: CornerRadius, h: f32, v: f32| CornerRadius {
        horizontal: (r.horizontal - h).max(0.0),
        vertical: (r.vertical - v).max(0.0),
    };
    create_rounded_box(
        box_rect.x + box_rect.width.min(insets.left),
        box_rect.y + box_rect.height.min(insets.top),
        (box_rect.width - insets.left - insets.right).max(0.0),
        (box_rect.height - insets.top - insets.bottom).max(0.0),
        [
            inset_corner(box_rect.radii[0], insets.left, insets.top),
            inset_corner(box_rect.radii[1], insets.right, insets.top),
            inset_corner(box_rect.radii[2], insets.right, insets.bottom),
            inset_corner(box_rect.radii[3], insets.left, insets.bottom),
        ],
    )
}

/// Computes the horizontal scanline span `(left, right)` of `box_rect` at vertical coordinate `y` (`src/rounded-box.ts`).
pub fn rounded_box_span(box_rect: &RoundedBox, y: f32) -> Option<(f32, f32)> {
    if box_rect.width <= 0.0
        || box_rect.height <= 0.0
        || y < box_rect.y
        || y >= box_rect.y + box_rect.height
    {
        return None;
    }
    let mut left = box_rect.x;
    let mut right = box_rect.x + box_rect.width;
    for (idx, radius) in box_rect.radii.iter().enumerate() {
        if radius.horizontal <= 0.0 || radius.vertical <= 0.0 {
            continue;
        }
        let is_top = idx < 2;
        let center_y = if is_top {
            box_rect.y + radius.vertical
        } else {
            box_rect.y + box_rect.height - radius.vertical
        };
        if if is_top { y >= center_y } else { y <= center_y } {
            continue;
        }
        let dist = (y - center_y) / radius.vertical;
        let extent = radius.horizontal * (1.0 - dist * dist).max(0.0).sqrt();
        if idx == 0 || idx == 3 {
            left = left.max(box_rect.x + radius.horizontal - extent);
        } else {
            right = right.min(box_rect.x + box_rect.width - radius.horizontal + extent);
        }
    }
    (left < right).then_some((left, right))
}

/// Returns whether `(x, y)` lies inside `box_rect` including elliptical corner clipping (`src/rounded-box.ts`).
pub fn rounded_box_contains(box_rect: &RoundedBox, x: f32, y: f32) -> bool {
    rounded_box_span(box_rect, y).is_some_and(|(left, right)| x >= left && x < right)
}

/// Block-level metrics for an atomic inline (`inline-block` / `inline-flex`) box (`src/inline-atomic.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AtomicInlineBlockMetrics {
    pub border_box_height: f32,
    pub margin_top: f32,
    pub margin_bottom: f32,
    pub baseline: Option<f32>,
}

/// Resolves the baseline offset of an atomic inline box, falling back to its bottom margin edge (`src/inline-atomic.ts` `atomicInlineBaseline`).
pub fn atomic_inline_baseline(block: &AtomicInlineBlockMetrics) -> f32 {
    block
        .baseline
        .unwrap_or(block.border_box_height + block.margin_bottom)
}

/// List/disclosure marker specification (`src/disclosure-marker.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisclosureMarker {
    pub marker_type: String,
    pub ordinal: Option<i64>,
}

/// Formats the text of a list/disclosure marker, returning `Ok(None)` for geometric markers (`src/disclosure-marker.ts` `disclosureMarkerText`).
pub fn disclosure_marker_text(marker: &DisclosureMarker) -> Result<Option<String>, String> {
    let t = marker.marker_type.trim();
    if !matches!(
        t,
        "disc"
            | "circle"
            | "square"
            | "decimal"
            | "decimal-leading-zero"
            | "disclosure-open"
            | "disclosure-closed"
    ) {
        return Err("Unsupported disclosure marker type".to_owned());
    }
    if t != "decimal" && t != "decimal-leading-zero" {
        return Ok(None);
    }
    let ord = marker
        .ordinal
        .ok_or_else(|| "Numeric marker requires a safe integer ordinal".to_owned())?;
    let abs_digits = ord.unsigned_abs().to_string();
    let padded = if t == "decimal-leading-zero" && abs_digits.len() < 2 {
        format!("0{abs_digits}")
    } else {
        abs_digits
    };
    let sign = if ord < 0 { "-" } else { "" };
    Ok(Some(format!("{sign}{padded}. ")))
}

/// Vertical font extent and half-leading metrics for inline text layout (`src/text-font.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextFontExtent {
    pub font_size: f32,
    pub advance: f32,
    pub ascent: f32,
    pub above: f32,
    pub below: f32,
}

/// Computes `TextFontExtent` (`advance`, `ascent`, `above`, `below`) for the native 5x8 bitmap font (`src/text-font.ts` `textFontExtent`).
pub fn text_font_extent(font_size_px: f32, line_height_px: Option<f32>) -> TextFontExtent {
    let line_height = line_height_px.unwrap_or(font_size_px * 1.25);
    let scale = font_size_px / 8.0;
    let ascent = 7.0 * scale;
    let descent = 1.0 * scale;
    let half_leading = (line_height - font_size_px) * 0.5;
    TextFontExtent {
        font_size: font_size_px,
        advance: 5.0 * scale,
        ascent,
        above: ascent + half_leading,
        below: descent + half_leading,
    }
}

/// Resolved vertical extents for `vertical-align: top` and `vertical-align: bottom` inline boxes (`src/inline-edge-alignment.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InlineEdgeExtents {
    pub above: f32,
    pub below: f32,
    pub height: f32,
}

/// Computes `InlineEdgeExtents` for top/bottom-aligned inline boxes (`src/inline-edge-alignment.ts`).
pub fn inline_edge_extents(
    above: f32,
    below: f32,
    top_height: f32,
    bottom_height: f32,
) -> InlineEdgeExtents {
    let resolved_above = above.max(bottom_height - below);
    let resolved_below = below.max(top_height - resolved_above);
    InlineEdgeExtents {
        above: resolved_above,
        below: resolved_below,
        height: resolved_above + resolved_below,
    }
}

/// Inline box dimensions for `vertical-align: middle` baseline calculation (`src/inline-middle.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InlineMiddleBox {
    pub border_box_height: f32,
    pub margin_top: f32,
    pub margin_bottom: f32,
}

/// Computes the baseline offset for `vertical-align: middle` (`src/inline-middle.ts`).
pub fn inline_middle_baseline(
    parent_font_size_px: f32,
    parent_font_weight: u16,
    _parent_font_family: &str,
    box_metrics: InlineMiddleBox,
) -> Result<f32, String> {
    let half_height =
        (box_metrics.border_box_height + box_metrics.margin_top + box_metrics.margin_bottom) * 0.5;
    let half_x_height = native_font_x_height(parent_font_size_px, f32::from(parent_font_weight))
        .ok_or_else(|| "Invalid font metrics".to_owned())?
        * 0.5;
    Ok(half_height + half_x_height - box_metrics.margin_top)
}

/// Image alternative text layout descriptor (`src/image-alternative.ts`).
#[derive(Debug, Clone, PartialEq)]
pub struct ImageAlternative {
    pub text: String,
    pub font_size: f32,
    pub width: f32,
    pub height: f32,
}

/// Describes the layout metrics for an image `alt` text fallback (`src/image-alternative.ts`).
pub fn describe_image_alternative(text: &str, font_size: f32) -> Result<ImageAlternative, String> {
    if !font_size.is_finite() || !(0.0..=1024.0).contains(&font_size) {
        return Err("Image alternative font size limit exceeded".to_owned());
    }
    let mut normalized = String::new();
    let mut prev_ws = false;
    for ch in text.chars() {
        if matches!(ch, '\t' | '\n' | '\x0C' | '\r' | ' ') {
            if !prev_ws && !normalized.is_empty() {
                normalized.push(' ');
            }
            prev_ws = true;
        } else {
            normalized.push(ch);
            prev_ws = false;
        }
    }
    if normalized.ends_with(' ') {
        normalized.pop();
    }
    let count = normalized.chars().count() as f32;
    let advance = 5.0 * (font_size / 8.0);
    Ok(ImageAlternative {
        text: normalized,
        font_size,
        width: (advance * count).max(1.0),
        height: font_size.max(1.0),
    })
}

/// Heading entry in a Markdown source outline (`src/markdown-source-outline.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailedMarkdownHeading {
    pub level: usize,
    pub title: String,
    pub title_truncated: bool,
    pub start_line: usize,
    pub end_line: usize,
}

/// Outline extracted from a Markdown document (`src/markdown-source-outline.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailedMarkdownOutline {
    pub source_code_units: usize,
    pub total_lines: usize,
    pub matched_headings: usize,
    pub leading_metadata_lines: usize,
    pub truncated: bool,
    pub entries: Vec<DetailedMarkdownHeading>,
}

fn clean_markdown_heading_title(raw: &str) -> (String, bool) {
    let trimmed = raw.trim_matches([' ', '\t']);
    let without_trailing_hashes = {
        let stripped = trimmed.trim_end_matches('#');
        if stripped.len() < trimmed.len()
            && (stripped.is_empty() || stripped.ends_with([' ', '\t']))
        {
            stripped.trim_end_matches([' ', '\t'])
        } else {
            trimmed
        }
    };
    let mut title = String::new();
    let mut truncated = false;
    for (count, ch) in without_trailing_hashes.chars().enumerate() {
        if count >= 128 {
            truncated = true;
            break;
        }
        if ch.is_control() && ch != '\t' {
            title.push_str(&format!("\\u{{{:x}}}", ch as u32));
        } else {
            title.push(ch);
        }
    }
    (title, truncated)
}

/// Extracts an ATX heading outline (`#` .. `######`) from Markdown source, skipping frontmatter and code fences (`src/markdown-source-outline.ts`).
pub fn outline_markdown_source(source: &str) -> Result<DetailedMarkdownOutline, String> {
    let code_units = source.encode_utf16().count();
    if code_units > 2_000_000 {
        return Err("Markdown source outline limit exceeded".to_owned());
    }
    let lines: Vec<&str> = source
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let total_lines = lines.len().max(1);
    let mut leading_metadata_lines = 0usize;
    if let Some(first) = lines.first() {
        let clean_first = first.strip_prefix('\u{FEFF}').unwrap_or(first);
        if clean_first == "---" || clean_first == "+++" {
            for (idx, line) in lines.iter().enumerate().skip(1).take(127) {
                if *line == clean_first || (clean_first == "---" && *line == "...") {
                    leading_metadata_lines = idx + 1;
                    break;
                }
            }
        }
    }
    let mut entries: Vec<DetailedMarkdownHeading> = Vec::new();
    let mut pending_indices: Vec<usize> = Vec::new();
    let mut matched_headings = 0usize;
    let mut fence: Option<(char, usize)> = None;
    for (idx, raw_line) in lines.iter().enumerate() {
        let line_num = idx + 1;
        if line_num <= leading_metadata_lines {
            continue;
        }
        let text = if line_num == 1 {
            raw_line.strip_prefix('\u{FEFF}').unwrap_or(raw_line)
        } else {
            *raw_line
        };
        let trimmed_lead = text
            .strip_prefix("   ")
            .or_else(|| text.strip_prefix("  "))
            .or_else(|| text.strip_prefix(' '))
            .unwrap_or(text);
        let fence_marker = if trimmed_lead.starts_with("```") {
            Some(('`', trimmed_lead.chars().take_while(|&c| c == '`').count()))
        } else if trimmed_lead.starts_with("~~~") {
            Some(('~', trimmed_lead.chars().take_while(|&c| c == '~').count()))
        } else {
            None
        };
        if let Some((active_char, active_len)) = fence {
            if let Some((m_char, m_len)) = fence_marker
                && m_char == active_char
                && m_len >= active_len
                && trimmed_lead[m_len..].trim_matches([' ', '\t']).is_empty()
            {
                fence = None;
            }
            continue;
        }
        if let Some((m_char, m_len)) = fence_marker {
            let info = &trimmed_lead[m_len..];
            if m_char != '`' || !info.contains('`') {
                fence = Some((m_char, m_len));
                continue;
            }
        }
        let hashes = trimmed_lead.chars().take_while(|&c| c == '#').count();
        if (1..=6).contains(&hashes) {
            let after = &trimmed_lead[hashes..];
            if after.is_empty() || after.starts_with([' ', '\t']) {
                matched_headings += 1;
                while let Some(&last_idx) = pending_indices.last() {
                    if entries[last_idx].level >= hashes {
                        entries[last_idx].end_line = line_num - 1;
                        pending_indices.pop();
                    } else {
                        break;
                    }
                }
                if entries.len() < 128 {
                    let (title, title_truncated) = clean_markdown_heading_title(after);
                    let new_idx = entries.len();
                    entries.push(DetailedMarkdownHeading {
                        level: hashes,
                        title,
                        title_truncated,
                        start_line: line_num,
                        end_line: line_num,
                    });
                    pending_indices.push(new_idx);
                }
            }
        }
    }
    for idx in pending_indices {
        entries[idx].end_line = total_lines;
    }
    Ok(DetailedMarkdownOutline {
        source_code_units: code_units,
        total_lines,
        matched_headings,
        leading_metadata_lines,
        truncated: matched_headings > entries.len(),
        entries,
    })
}

/// User-agent color scheme preference (`src/native-color-scheme.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorSchemePreference {
    Light,
    Dark,
}

/// Parses and validates a color scheme preference (`"light"`, `"dark"`, or `None`) (`src/native-color-scheme.ts`).
pub fn validate_color_scheme_preference(
    preference: Option<&str>,
) -> Result<Option<ColorSchemePreference>, String> {
    match preference {
        None => Ok(None),
        Some("light") => Ok(Some(ColorSchemePreference::Light)),
        Some("dark") => Ok(Some(ColorSchemePreference::Dark)),
        Some(_) => Err("Invalid color scheme preference".to_owned()),
    }
}

/// Resolves the effective user-agent color scheme (`Light` by default) (`src/native-color-scheme.ts`).
pub fn effective_color_scheme(preference: Option<ColorSchemePreference>) -> ColorSchemePreference {
    preference.unwrap_or(ColorSchemePreference::Light)
}

/// CSS `overflow` keyword value (`src/overflow-policy.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowValue {
    Visible,
    Hidden,
    Clip,
    Scroll,
    Auto,
}

impl OverflowValue {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "visible" => Some(Self::Visible),
            "hidden" => Some(Self::Hidden),
            "clip" => Some(Self::Clip),
            "scroll" => Some(Self::Scroll),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }
}

/// Pair of `overflow-x` and `overflow-y` values (`src/overflow-policy.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverflowStyle {
    pub x: OverflowValue,
    pub y: OverflowValue,
}

/// Checks whether an `OverflowValue` clips descendant ink (`src/overflow-policy.ts`).
pub fn clips_overflow(value: OverflowValue) -> bool {
    value != OverflowValue::Visible
}

/// Checks whether an `OverflowValue` establishes a scrollable overflow container (`src/overflow-policy.ts`).
pub fn scrolls_overflow(value: OverflowValue) -> bool {
    matches!(
        value,
        OverflowValue::Hidden | OverflowValue::Scroll | OverflowValue::Auto
    )
}

/// Checks whether an `OverflowValue` permits user-initiated scrolling (`src/overflow-policy.ts`).
pub fn user_scrolls_overflow(value: OverflowValue) -> bool {
    matches!(value, OverflowValue::Scroll | OverflowValue::Auto)
}

/// Checks whether an `OverflowStyle` establishes a scrollport (`src/overflow-policy.ts`).
pub fn establishes_scrollport(overflow: OverflowStyle) -> bool {
    scrolls_overflow(overflow.x) || scrolls_overflow(overflow.y)
}

/// Checks whether a CSS `display` value supports box overflow (`src/overflow-policy.ts`).
pub fn overflow_box_display(display: &str) -> bool {
    matches!(
        display.trim(),
        "block"
            | "block flow"
            | "flow-root"
            | "block flow-root"
            | "list-item"
            | "inline-block"
            | "inline flow-root"
            | "flex"
            | "inline-flex"
            | "block flex"
            | "inline flex"
            | "grid"
            | "inline-grid"
            | "block grid"
            | "inline grid"
    )
}

fn parse_signed_length_or_pct(value: &str, basis: Option<f32>) -> Option<f32> {
    let s = value.trim();
    if s.eq_ignore_ascii_case("auto") || s.is_empty() {
        return None;
    }
    if let Some(pct_str) = s.strip_suffix('%') {
        let b = basis?;
        let pct: f32 = pct_str.trim().parse().ok()?;
        return Some(b * (pct / 100.0));
    }
    let num_str = s.strip_suffix("px").unwrap_or(s);
    num_str.trim().parse::<f32>().ok()
}

/// Resolves CSS `position: relative` `(left, top)` offsets (`src/relative-positioning.ts`).
pub fn resolve_relative_insets(
    left: &str,
    right: &str,
    top: &str,
    bottom: &str,
    containing_width: f32,
    containing_height: Option<f32>,
) -> (f32, f32) {
    let resolve_axis = |start: &str, end: &str, basis: Option<f32>| -> f32 {
        if let Some(leading) = parse_signed_length_or_pct(start, basis) {
            leading
        } else {
            let trailing = parse_signed_length_or_pct(end, basis).unwrap_or(0.0);
            if trailing == 0.0 { 0.0 } else { -trailing }
        }
    };
    (
        resolve_axis(left, right, Some(containing_width)),
        resolve_axis(top, bottom, containing_height),
    )
}

/// Resolved dimensions for a replaced element (`src/replaced-box.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReplacedSize {
    pub content_width: f32,
    pub content_height: f32,
    pub border_box_width: f32,
    pub border_box_height: f32,
}

/// Resolves content and border-box dimensions for a replaced element (`<img>`, `<video>`, `<canvas>`, `<svg>`) (`src/replaced-box.ts`).
#[allow(clippy::too_many_arguments)]
pub fn resolve_replaced_size(
    intrinsic_width: f32,
    intrinsic_height: f32,
    preferred_width: Option<f32>,
    preferred_height: Option<f32>,
    min_width: f32,
    max_width: Option<f32>,
    min_height: f32,
    max_height: Option<f32>,
    horizontal_edges: f32,
    vertical_edges: f32,
    preserve_aspect_ratio: bool,
) -> Result<ReplacedSize, String> {
    if preserve_aspect_ratio && (intrinsic_width <= 0.0 || intrinsic_height <= 0.0) {
        return Err("Replaced content requires positive intrinsic dimensions".to_owned());
    }
    let max_w = max_width.unwrap_or(f32::INFINITY).max(min_width);
    let max_h = max_height.unwrap_or(f32::INFINITY).max(min_height);
    let clamp_w = |v: f32| v.clamp(min_width, max_w);
    let clamp_h = |v: f32| v.clamp(min_height, max_h);
    let (content_width, content_height) = if !preserve_aspect_ratio {
        (
            clamp_w(preferred_width.unwrap_or(intrinsic_width)),
            clamp_h(preferred_height.unwrap_or(intrinsic_height)),
        )
    } else if let Some(pw) = preferred_width {
        let w = clamp_w(pw);
        let h = clamp_h(preferred_height.unwrap_or((w * intrinsic_height) / intrinsic_width));
        (w, h)
    } else if let Some(ph) = preferred_height {
        let h = clamp_h(ph);
        let w = clamp_w((h * intrinsic_width) / intrinsic_height);
        (w, h)
    } else {
        (clamp_w(intrinsic_width), clamp_h(intrinsic_height))
    };
    Ok(ReplacedSize {
        content_width,
        content_height,
        border_box_width: content_width + horizontal_edges,
        border_box_height: content_height + vertical_edges,
    })
}

/// Resolved shrink-to-fit box width metrics (`src/shrink-to-fit.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShrinkToFitWidth {
    pub available_width: f32,
    pub tentative_content_width: f32,
    pub content_width: f32,
    pub border_box_width: f32,
    pub clamped_by: &'static str,
}

/// Computes CSS 2.1 §10.3.5 shrink-to-fit width (`min(max(min_content, available_width), max_content)`) (`src/shrink-to-fit.ts`).
#[allow(clippy::too_many_arguments)]
pub fn resolve_shrink_to_fit_box_width(
    containing_width: f32,
    min_content: f32,
    max_content: f32,
    explicit_width: Option<f32>,
    min_width: f32,
    max_width: Option<f32>,
    horizontal_edges: f32,
    horizontal_margins: f32,
) -> Result<ShrinkToFitWidth, String> {
    if min_content > max_content {
        return Err("Inconsistent intrinsic widths".to_owned());
    }
    let available_width = containing_width - horizontal_edges - horizontal_margins;
    let tentative_content_width =
        explicit_width.unwrap_or_else(|| max_content.min(min_content.max(available_width)));
    let mut content_width = tentative_content_width;
    let mut clamped_by = "none";
    if let Some(max_w) = max_width
        && content_width > max_w
    {
        content_width = max_w;
        clamped_by = "max-width";
    }
    if content_width < min_width {
        content_width = min_width;
        clamped_by = "min-width";
    }
    Ok(ShrinkToFitWidth {
        available_width,
        tentative_content_width,
        content_width,
        border_box_width: content_width + horizontal_edges,
        clamped_by,
    })
}

/// Computes CSS `position: sticky` scroll-clamped movement along one axis (`src/sticky-positioning.ts`).
#[allow(clippy::too_many_arguments)]
pub fn sticky_axis_offset(
    start_inset: Option<f32>,
    end_inset: Option<f32>,
    scroll_start: f32,
    scroll_size: f32,
    border_start: f32,
    border_size: f32,
    containing_start: f32,
    containing_size: f32,
) -> f32 {
    let view_start = scroll_start + start_inset.unwrap_or(0.0);
    let effective_end = end_inset
        .unwrap_or(0.0)
        .min(scroll_size - start_inset.unwrap_or(0.0) - border_size);
    let view_end = scroll_start + scroll_size - effective_end;
    let border_end = border_start + border_size;
    let containing_end = containing_start + containing_size;
    let mut movement = if start_inset.is_some() {
        (view_start - border_start).max(0.0)
    } else {
        0.0
    };
    if end_inset.is_some() {
        movement = movement.min(view_end - border_end);
    }
    if movement > 0.0 {
        movement = movement.min(containing_end - border_end).max(0.0);
    } else if movement < 0.0 {
        movement = movement.max(containing_start - border_start).min(0.0);
    }
    movement
}

/// Checks whether a CSS property is an interaction property (`pointer-events` or `cursor`) (`src/css-interaction.ts`).
pub fn is_css_interaction_property(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "pointer-events" | "cursor"
    )
}

const CSS_CURSOR_KEYWORDS: &[&str] = &[
    "auto",
    "default",
    "none",
    "context-menu",
    "help",
    "pointer",
    "progress",
    "wait",
    "cell",
    "crosshair",
    "text",
    "vertical-text",
    "alias",
    "copy",
    "move",
    "no-drop",
    "not-allowed",
    "grab",
    "grabbing",
    "e-resize",
    "n-resize",
    "ne-resize",
    "nw-resize",
    "s-resize",
    "se-resize",
    "sw-resize",
    "w-resize",
    "ew-resize",
    "ns-resize",
    "nesw-resize",
    "nwse-resize",
    "col-resize",
    "row-resize",
    "all-scroll",
    "zoom-in",
    "zoom-out",
];

/// Parses and normalizes a CSS `pointer-events` or `cursor` value (`src/css-interaction.ts`).
pub fn parse_interaction_value(source: &str, property: &str) -> Option<String> {
    let val = source.trim().to_ascii_lowercase();
    if property.eq_ignore_ascii_case("cursor") {
        if CSS_CURSOR_KEYWORDS.contains(&val.as_str())
            || matches!(val.as_str(), "inherit" | "initial" | "unset" | "revert")
        {
            return Some(val);
        }
        return None;
    }
    if matches!(
        val.as_str(),
        "auto" | "none" | "inherit" | "initial" | "unset" | "revert"
    ) {
        Some(val)
    } else {
        None
    }
}

/// Resolves inherited `pointer-events` (`"auto"` or `"none"`) (`src/css-interaction.ts`).
pub fn compute_pointer_events<'a>(value: Option<&str>, parent: &'a str) -> &'a str {
    match value {
        Some("initial" | "auto") => "auto",
        Some("none") => "none",
        _ => parent,
    }
}

/// Resolves inherited `cursor` keyword (`src/css-interaction.ts`).
pub fn compute_cursor<'a>(value: Option<&'a str>, parent: &'a str) -> &'a str {
    match value {
        Some("initial") => "auto",
        Some(v) if CSS_CURSOR_KEYWORDS.contains(&v) => v,
        _ => parent,
    }
}

/// Returns the user-agent box CSS declarations for `<fieldset>` and `<legend>` (`src/html-fieldset.ts`).
pub fn fieldset_box_defaults(tag_name: &str) -> Option<Vec<(&'static str, &'static str)>> {
    match tag_name.to_ascii_lowercase().as_str() {
        "fieldset" => Some(vec![
            ("margin-left", "2px"),
            ("margin-right", "2px"),
            ("border-top-width", "2px"),
            ("border-right-width", "2px"),
            ("border-bottom-width", "2px"),
            ("border-left-width", "2px"),
            ("border-top-style", "groove"),
            ("border-right-style", "groove"),
            ("border-bottom-style", "groove"),
            ("border-left-style", "groove"),
            ("padding-top", "0.35em"),
            ("padding-right", "0.75em"),
            ("padding-bottom", "0.625em"),
            ("padding-left", "0.75em"),
            ("min-width", "min-content"),
        ]),
        "legend" => Some(vec![("padding-left", "2px"), ("padding-right", "2px")]),
        _ => None,
    }
}

/// Returns the user-agent border paint CSS declarations for `<fieldset>` (`src/html-fieldset.ts`).
pub fn fieldset_paint_defaults(tag_name: &str) -> Option<Vec<(&'static str, &'static str)>> {
    if tag_name.eq_ignore_ascii_case("fieldset") {
        Some(vec![
            ("border-top-color", "rgb(240, 240, 240)"),
            ("border-right-color", "rgb(240, 240, 240)"),
            ("border-bottom-color", "rgb(240, 240, 240)"),
            ("border-left-color", "rgb(240, 240, 240)"),
        ])
    } else {
        None
    }
}

/// Detects when a document declared as `text/markdown` begins with an HTML5 `<!DOCTYPE html><html><head|body>` prefix and returns the prefix length in UTF-16 code units (`src/research-mime-policy.ts`).
pub fn markdown_html_document_prefix(source: &str) -> Option<usize> {
    let prefix: String = source.chars().take(4096).collect();
    let (bom_units, input) = if let Some(rest) = prefix.strip_prefix('\u{FEFF}') {
        (1usize, rest)
    } else {
        (0usize, prefix.as_str())
    };
    let mut start = 0usize;
    let mut indent = 0usize;
    for (idx, ch) in input.char_indices() {
        match ch {
            ' ' => indent += 1,
            '\t' => indent = indent.max(4),
            '\r' | '\n' => indent = 0,
            _ => {
                start = idx;
                break;
            }
        }
    }
    if indent > 3 {
        return None;
    }
    let rest = &input[start..];
    let lower = rest.to_ascii_lowercase();
    if !lower.starts_with("<!doctype") {
        return None;
    }
    let doctype_end = lower.find('>')?;
    let doctype_tag = &lower[..=doctype_end];
    let after_doctype_kw = doctype_tag
        .strip_prefix("<!doctype")?
        .trim_matches(['\t', '\n', '\x0C', '\r', ' ']);
    if after_doctype_kw != "html>" {
        return None;
    }
    let after_dt = rest[doctype_end + 1..].trim_start_matches(['\t', '\n', '\x0C', '\r', ' ']);
    let lower_after_dt = after_dt.to_ascii_lowercase();
    if !lower_after_dt.starts_with("<html") {
        return None;
    }
    let html_end = lower_after_dt.find('>')?;
    if lower_after_dt[..html_end].ends_with('/') {
        return None;
    }
    let after_html = after_dt[html_end + 1..].trim_start_matches(['\t', '\n', '\x0C', '\r', ' ']);
    let lower_after_html = after_html.to_ascii_lowercase();
    let content_end =
        if lower_after_html.starts_with("<head") || lower_after_html.starts_with("<body") {
            let tag_end = lower_after_html.find('>')?;
            if lower_after_html[..tag_end].ends_with('/') {
                return None;
            }
            tag_end + 1
        } else {
            return None;
        };
    let consumed_bytes = (input.len() - after_html.len()) + content_end;
    Some(bom_units + input[..consumed_bytes].encode_utf16().count())
}

/// Parses and canonicalizes CSS `text-transform` (`src/text-transform-style.ts`).
pub fn parse_text_transform(value: &str) -> Option<String> {
    if value.encode_utf16().count() > 4096
        || value
            .chars()
            .any(|c| !matches!(c, 'a'..='z' | 'A'..='Z' | '\t' | '\n' | '\x0C' | '\r' | ' ' | '-'))
    {
        return None;
    }
    let lower = value.to_ascii_lowercase();
    let parts: Vec<&str> = lower
        .split(['\t', '\n', '\x0C', '\r', ' '])
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() == 1 && parts[0] == "none" {
        return Some("none".to_owned());
    }
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let mut casing: Option<&str> = None;
    let mut full_width = false;
    let mut full_size_kana = false;
    for part in parts {
        match part {
            "capitalize" | "uppercase" | "lowercase" => {
                if casing.is_some() {
                    return None;
                }
                casing = Some(part);
            }
            "full-width" => {
                if full_width {
                    return None;
                }
                full_width = true;
            }
            "full-size-kana" => {
                if full_size_kana {
                    return None;
                }
                full_size_kana = true;
            }
            _ => return None,
        }
    }
    let mut out = Vec::new();
    if let Some(c) = casing {
        out.push(c);
    }
    if full_width {
        out.push("full-width");
    }
    if full_size_kana {
        out.push("full-size-kana");
    }
    Some(out.join(" "))
}

/// Resolves a CSS `text-indent` value to `(size_px, hanging, each_line)` (`src/text-indent.ts`).
pub fn resolve_text_indent_px(value: &str, containing_width: f64) -> Option<(f64, bool, bool)> {
    let canonical = parse_text_indent(value)?;
    let mut rest = canonical.as_str();
    let each_line = if let Some(stripped) = rest.strip_suffix(" each-line") {
        rest = stripped;
        true
    } else {
        false
    };
    let hanging = if let Some(stripped) = rest.strip_suffix(" hanging") {
        rest = stripped;
        true
    } else {
        false
    };
    let size = if let Some(pct) = rest.strip_suffix('%') {
        let p: f64 = pct.parse().ok()?;
        containing_width * (p / 100.0)
    } else {
        let px = rest.strip_suffix("px")?;
        px.parse().ok()?
    };
    Some((size, hanging, each_line))
}

/// Page clip rectangle produced by [`paginate_document_pdf_clips`] (`src/document-pdf.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdfClipRect {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

/// Paginates a document's vertical extent into non-line-splitting PDF page clips (`src/document-pdf.ts`).
pub fn paginate_document_pdf_clips(
    viewport_width: usize,
    viewport_height: usize,
    content_height: f64,
    line_intervals: &[(f64, f64)],
) -> Result<Vec<PdfClipRect>, String> {
    if viewport_width == 0
        || viewport_height == 0
        || viewport_width > 4096
        || viewport_height > 4096
        || viewport_width * viewport_height > 4_194_304
    {
        return Err("PDF requires an integer viewport within raster limits".to_owned());
    }
    let mut sorted: Vec<(f64, f64)> = line_intervals.to_vec();
    sorted.sort_by(|a, b| {
        a.0.partial_cmp(&b.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
    });
    let mut joined: Vec<(f64, f64)> = Vec::new();
    for (top, bottom) in sorted {
        if let Some(last) = joined.last_mut() {
            if top < last.1 {
                last.1 = last.1.max(bottom);
                continue;
            }
        }
        joined.push((top, bottom));
    }
    let total_height = content_height.max(viewport_height as f64).ceil() as usize;
    let mut clips = Vec::new();
    let mut start = 0usize;
    let mut total_pixels = 0usize;
    while start < total_height {
        let mut end = total_height.min(start + viewport_height);
        let end_f = end as f64;
        if let Some(&(cross_top, _)) = joined.iter().find(|&&(t, b)| t < end_f && b > end_f) {
            end = cross_top.floor() as usize;
        }
        if end <= start {
            return Err("PDF page height cannot contain an unbroken text line".to_owned());
        }
        let clip_height = end - start;
        total_pixels += viewport_width * clip_height;
        if clips.len() >= 64 || total_pixels > 16_777_216 {
            return Err("PDF pagination limit exceeded".to_owned());
        }
        clips.push(PdfClipRect {
            x: 0,
            y: start,
            width: viewport_width,
            height: clip_height,
        });
        start = end;
    }
    Ok(clips)
}

/// Resolves a CSS `::before`/`::after` `content` property value against inherited value (`src/generated-content-style.ts`).
pub fn generated_content_value(value: Option<&str>, inherited: &str) -> String {
    match value {
        Some("inherit") => inherited.to_owned(),
        None | Some("initial" | "unset" | "revert") => "normal".to_owned(),
        Some(other) => other.to_owned(),
    }
}

/// Resolves the effective and unpositioned `display` for `::before`/`::after` generated content (`src/generated-content-style.ts`).
pub fn resolve_generated_content_display(
    specified_display: Option<&str>,
    parent_display: &str,
    container_display: &str,
    position: &str,
) -> Option<(String, Option<String>)> {
    let display = match specified_display {
        Some("inherit") => parent_display,
        None | Some("initial" | "unset" | "revert") => "inline",
        Some(other) => other,
    };
    if display == "none" {
        return None;
    }
    let blockify = |d: &str| -> String {
        match d {
            "inline" | "inline-block" | "table-row" | "table-cell" | "table-caption" => {
                "block".to_owned()
            }
            "inline-flex" => "flex".to_owned(),
            "inline-grid" => "grid".to_owned(),
            "inline-table" => "table".to_owned(),
            other => other.to_owned(),
        }
    };
    let is_flex_or_grid = matches!(
        container_display,
        "flex" | "inline-flex" | "grid" | "inline-grid"
    );
    let unpositioned = if is_flex_or_grid {
        blockify(display)
    } else {
        display.to_owned()
    };
    let out_of_flow = display != "contents" && matches!(position, "absolute" | "fixed");
    if out_of_flow {
        Some((blockify(display), Some(unpositioned)))
    } else {
        Some((unpositioned, None))
    }
}

/// Computes the IEEE 802.3 CRC-32 checksum over `bytes` (`src/image-checksums.ts`).
pub fn crc32_checksum(bytes: &[u8]) -> u32 {
    let mut checksum = 0xffff_ffffu32;
    for &byte in bytes {
        let mut val = (checksum ^ u32::from(byte)) & 0xff;
        for _ in 0..8 {
            val = if (val & 1) != 0 {
                0xedb8_8320 ^ (val >> 1)
            } else {
                val >> 1
            };
        }
        checksum = (checksum >> 8) ^ val;
    }
    !checksum
}

/// Computes the zlib Adler-32 checksum over `bytes` (`src/image-checksums.ts`).
pub fn adler32_checksum(bytes: &[u8]) -> u32 {
    let mut low = 1u32;
    let mut high = 0u32;
    for chunk in bytes.chunks(5552) {
        for &byte in chunk {
            low += u32::from(byte);
            high += low;
        }
        low %= 65521;
        high %= 65521;
    }
    (high << 16) | low
}

/// Discovered Markdown link from [`extract_markdown_source_links`] (`src/markdown-source-links.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownSourceLinkEntry {
    pub label: String,
    pub destination: String,
    pub line: usize,
    pub column: usize,
}

/// Extracts inline `[label](destination)` and `<https://...>` links from Markdown source while skipping code fences and image links (`src/markdown-source-links.ts`).
pub fn extract_markdown_source_links(source: &str) -> Vec<MarkdownSourceLinkEntry> {
    let mut links = Vec::new();
    let mut in_fence = false;
    for (line_idx, line) in source.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let bytes = line.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'`' {
                i += 1;
                while i < bytes.len() && bytes[i] != b'`' {
                    i += 1;
                }
                i += 1;
                continue;
            }
            if bytes[i] == b'[' && (i == 0 || bytes[i - 1] != b'!') {
                let col = i + 1;
                if let Some(close_bracket) = line[i + 1..].find(']') {
                    let label_end = i + 1 + close_bracket;
                    if bytes.get(label_end + 1) == Some(&b'(') {
                        if let Some(close_paren) = line[label_end + 2..].find(')') {
                            let dest_end = label_end + 2 + close_paren;
                            let label = line[i + 1..label_end].to_owned();
                            let destination = line[label_end + 2..dest_end]
                                .trim()
                                .trim_start_matches('<')
                                .trim_end_matches('>')
                                .to_owned();
                            if !destination.is_empty() {
                                links.push(MarkdownSourceLinkEntry {
                                    label,
                                    destination,
                                    line: line_idx + 1,
                                    column: col,
                                });
                            }
                            i = dest_end + 1;
                            continue;
                        }
                    }
                }
            } else if bytes[i] == b'<'
                && (line[i + 1..].starts_with("https://") || line[i + 1..].starts_with("http://"))
            {
                let col = i + 1;
                if let Some(close_angle) = line[i + 1..].find('>') {
                    let dest = line[i + 1..i + 1 + close_angle].to_owned();
                    links.push(MarkdownSourceLinkEntry {
                        label: dest.clone(),
                        destination: dest,
                        line: line_idx + 1,
                        column: col,
                    });
                    i += close_angle + 2;
                    continue;
                }
            }
            i += 1;
        }
    }
    links
}

/// Native raster color depth constants (`src/native-raster-color.ts`).
pub const NATIVE_RASTER_COMPONENT_BITS: u8 = 8;
pub const NATIVE_EXPOSED_COLOR_DEPTH: u8 = 3 * NATIVE_RASTER_COMPONENT_BITS;

/// Native user-agent motion preference profile (`src/native-motion-preference.ts`).
#[must_use]
pub const fn native_motion_preference() -> (&'static str, &'static str) {
    ("native-ua-motion-preference", "no-preference")
}

/// Solved out-of-flow positioning axis offsets and margins (`src/out-of-flow-positioning.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionedAxisSolution {
    pub offset: f64,
    pub margin_start: f64,
    pub margin_end: f64,
}

/// Resolve an out-of-flow (`absolute` / `fixed`) axis given optional `start` and `end` insets,
/// box `size`, containing block `basis`, and optional auto/resolved margins (`src/out-of-flow-positioning.ts`).
pub fn resolve_out_of_flow_axis(
    start: Option<f64>,
    end: Option<f64>,
    size: f64,
    basis: f64,
    leading_margin: Option<f64>,
    trailing_margin: Option<f64>,
    vertical: bool,
) -> Result<PositionedAxisSolution, String> {
    if start.is_none() && end.is_none() {
        return Err("Missing resolved positioning anchor".to_owned());
    }
    let mut margin_start = leading_margin.unwrap_or(0.0);
    let mut margin_end = trailing_margin.unwrap_or(0.0);
    if let (Some(s), Some(e)) = (start, end) {
        let free = basis - s - e - size - margin_start - margin_end;
        match (leading_margin, trailing_margin) {
            (None, None) => {
                margin_start = if vertical || free >= 0.0 {
                    free / 2.0
                } else {
                    0.0
                };
                margin_end = free - margin_start;
            }
            (None, Some(_)) => margin_start = free,
            (Some(_), None) => margin_end = free,
            (Some(_), Some(_)) => {}
        }
    }
    let offset = if let Some(s) = start {
        s + margin_start
    } else {
        basis - end.unwrap_or(0.0) - margin_end - size
    };
    Ok(PositionedAxisSolution {
        offset,
        margin_start,
        margin_end,
    })
}

/// Axis-aligned rectangle for overflow clipping (`src/overflow-clips.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverflowRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Single overflow clip node in a parent chain (`src/overflow-clips.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverflowClipNode {
    pub rect: OverflowRect,
    pub clip_x: bool,
    pub clip_y: bool,
}

/// Intersect an `OverflowRect` against a chain of `OverflowClipNode`s (`src/overflow-clips.ts`).
pub fn intersect_overflow_clip_chain(
    clips: &[OverflowClipNode],
    rect: OverflowRect,
) -> Result<Option<OverflowRect>, String> {
    if clips.len() > 1024 {
        return Err("Overflow clip depth limit exceeded".to_owned());
    }
    let mut left = rect.x;
    let mut top = rect.y;
    let mut right = left + rect.width;
    let mut bottom = top + rect.height;
    for clip in clips {
        if clip.clip_x {
            left = left.max(clip.rect.x);
            right = right.min(clip.rect.x + clip.rect.width);
        }
        if clip.clip_y {
            top = top.max(clip.rect.y);
            bottom = bottom.min(clip.rect.y + clip.rect.height);
        }
    }
    if right > left && bottom > top {
        Ok(Some(OverflowRect {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        }))
    } else {
        Ok(None)
    }
}

/// Resolve the static `(left, top)` position of an out-of-flow child inside a flex container
/// (`src/static-positioning.ts`).
#[allow(clippy::too_many_arguments)]
pub fn resolve_flex_static_position(
    content_x: f64,
    content_y: f64,
    content_width: f64,
    content_height: f64,
    child_width: f64,
    child_height: f64,
    flex_direction: &str,
    flex_wrap: &str,
    justify_content: &str,
    align_items: &str,
    align_self: &str,
    horizontal_axis: bool,
    vertical_axis: bool,
) -> Result<(f64, f64), String> {
    let column = flex_direction.starts_with("column");
    let reverse = flex_direction.ends_with("reverse");
    let cross_reverse = flex_wrap == "wrap-reverse";

    let align = |value: &str, free: f64, reversed: bool, main: bool| -> Result<f64, String> {
        let keyword = value
            .strip_prefix("safe ")
            .or_else(|| value.strip_prefix("unsafe "))
            .unwrap_or(value);
        if value.starts_with("safe ") && free < 0.0 {
            return Ok(0.0);
        }
        if main && free < 0.0 && keyword.starts_with("space-") {
            return Ok(0.0);
        }
        if main && column && matches!(keyword, "left" | "right") {
            return Ok(0.0);
        }
        match keyword {
            "center" => Ok(free / 2.0),
            "start" | "self-start" | "left" => Ok(0.0),
            "end" | "self-end" | "right" => Ok(free),
            "flex-end" => Ok(if reversed { 0.0 } else { free }),
            "space-around" | "space-evenly" if main => Ok(free / 2.0),
            "normal" | "stretch" | "flex-start" | "space-between" => {
                Ok(if reversed { free } else { 0.0 })
            }
            _ => Err("Unsupported static flex alignment".to_owned()),
        }
    };

    let main_offset = if (column && vertical_axis) || (!column && horizontal_axis) {
        let free = if column {
            content_height - child_height
        } else {
            content_width - child_width
        };
        align(justify_content, free, reverse, true)?
    } else {
        0.0
    };

    let effective_cross = if align_self == "auto" {
        align_items
    } else {
        align_self
    };
    let cross_offset = if (column && horizontal_axis) || (!column && vertical_axis) {
        let free = if column {
            content_width - child_width
        } else {
            content_height - child_height
        };
        align(effective_cross, free, cross_reverse, false)?
    } else {
        0.0
    };

    let left = content_x + if column { cross_offset } else { main_offset };
    let top = content_y + if column { main_offset } else { cross_offset };
    Ok((left, top))
}

/// Segment input for pairwise CSS `letter-spacing` planning (`src/text-spacing.ts`).
#[derive(Debug, Clone, PartialEq)]
pub struct TextSpacingSegment {
    pub id: usize,
    pub text: String,
    pub white_space: String,
    pub letter_spacing: f64,
}

/// Compute pairwise letter-spacing `(s_i + s_{i+1}) / 2.0` across rendered characters (`src/text-spacing.ts`).
#[must_use]
pub fn plan_pairwise_letter_spacing(segments: &[TextSpacingSegment]) -> Vec<(usize, usize, f64)> {
    let mut units: Vec<(usize, usize, char, f64)> = Vec::new();
    let mut collapsing = false;
    for seg in segments {
        let preserved = matches!(seg.white_space.as_str(), "pre" | "pre-wrap");
        for (byte_offset, ch) in seg.text.char_indices() {
            if matches!(ch, '\u{00ad}' | '\u{200b}' | '\u{2060}' | '\u{feff}') {
                continue;
            }
            if !preserved && ch.is_ascii_whitespace() {
                if !collapsing {
                    units.push((seg.id, byte_offset, ' ', seg.letter_spacing));
                    collapsing = true;
                }
            } else {
                collapsing = false;
                units.push((seg.id, byte_offset, ch, seg.letter_spacing));
            }
        }
    }
    let mut spacing_plan = Vec::new();
    if units.iter().any(|(_, _, _, ls)| *ls > 0.0) && units.len() > 1 {
        for idx in 0..units.len() - 1 {
            let avg = (units[idx].3 + units[idx + 1].3) / 2.0;
            if avg != 0.0 {
                spacing_plan.push((units[idx].0, units[idx].1, avg));
            }
        }
    }
    spacing_plan
}

/// Compute the outer intrinsic contribution of a flex item (`src/flex-intrinsic.ts`).
#[allow(clippy::too_many_arguments)]
pub fn resolve_flex_intrinsic_contribution(
    min_content: f64,
    max_content: f64,
    maximum_content: bool,
    specified_width: Option<f64>,
    min_width: Option<f64>,
    max_width: Option<f64>,
    flex_basis: Option<f64>,
    flex_grow: f64,
    flex_shrink: f64,
    border_padding: f64,
    margin_start: f64,
    margin_end: f64,
    border_box: bool,
    scrollable_overflow: bool,
) -> Result<f64, String> {
    if flex_grow > 1_000_000_000.0 || flex_shrink > 1_000_000_000.0 {
        return Err("Flex intrinsic factor limit exceeded".to_owned());
    }
    let adjust = if border_box { border_padding } else { 0.0 };
    let spec = specified_width.map(|w| (w - adjust).max(0.0));
    let max_val = max_width.map_or(f64::INFINITY, |w| (w - adjust).max(0.0));
    let min_val = match min_width {
        Some(w) => (w - adjust).max(0.0),
        None => {
            if scrollable_overflow {
                0.0
            } else {
                min_content.min(spec.unwrap_or(f64::INFINITY)).min(max_val)
            }
        }
    };
    let content = if maximum_content {
        max_content
    } else {
        min_content
    };
    let base = flex_basis
        .map(|b| (b - adjust).max(0.0))
        .or(spec)
        .unwrap_or(content);
    let mut contribution = content.max(spec.unwrap_or(0.0));
    if flex_grow == 0.0 {
        contribution = contribution.min(base);
    }
    if flex_shrink == 0.0 {
        contribution = contribution.max(base);
    }
    Ok(contribution.clamp(min_val, max_val) + border_padding + margin_start + margin_end)
}

/// Native headless display geometry constants (`src/native-headless-display.ts`).
pub const NATIVE_HEADLESS_DEVICE_PIXEL_RATIO: u8 = 1;
pub const NATIVE_HEADLESS_OUTER_WIDTH: u32 = 0;
pub const NATIVE_HEADLESS_OUTER_HEIGHT: u32 = 0;

/// Scale an 8x8 JPEG quantization table for AAN 2D Inverse DCT (`src/jpeg-idct.ts`).
#[must_use]
pub fn scale_jpeg_quantization(quantization: &[u16; 64]) -> [f64; 64] {
    let mut scales = [1.0f64; 8];
    for (freq, slot) in scales.iter_mut().enumerate() {
        if freq != 0 && freq != 4 {
            *slot = std::f64::consts::SQRT_2 * ((freq as f64) * std::f64::consts::PI / 16.0).cos();
        }
    }
    let mut out = [0.0f64; 64];
    for (idx, &q) in quantization.iter().enumerate() {
        out[idx] = (f64::from(q) * scales[idx / 8] * scales[idx % 8]) / 8.0;
    }
    out
}

fn inverse_jpeg_dct_line(values: &mut [f64; 64], offset: usize, step: usize) {
    let rotation = 2.0 * (std::f64::consts::PI / 8.0).cos();
    let outer_rotation =
        2.0 * ((std::f64::consts::PI / 8.0).cos() - (std::f64::consts::PI / 8.0).sin());
    let inner_rotation =
        -2.0 * ((std::f64::consts::PI / 8.0).cos() + (std::f64::consts::PI / 8.0).sin());
    let f0 = values[offset];
    let f1 = values[offset + step];
    let f2 = values[offset + step * 2];
    let f3 = values[offset + step * 3];
    let f4 = values[offset + step * 4];
    let f5 = values[offset + step * 5];
    let f6 = values[offset + step * 6];
    let f7 = values[offset + step * 7];
    let even_base = f0 + f4;
    let even_diff = f0 - f4;
    let even_pair = f2 + f6;
    let even_rot = (f2 - f6) * std::f64::consts::SQRT_2 - even_pair;
    let even0 = even_base + even_pair;
    let even1 = even_diff + even_rot;
    let even2 = even_diff - even_rot;
    let even3 = even_base - even_pair;
    let odd_mid = f5 + f3;
    let odd_mid_diff = f5 - f3;
    let odd_edges = f1 + f7;
    let odd_edge_diff = f1 - f7;
    let odd_total = odd_edges + odd_mid;
    let odd_diff = (odd_edges - odd_mid) * std::f64::consts::SQRT_2;
    let odd_turn = (odd_mid_diff + odd_edge_diff) * rotation;
    let odd_outer = odd_edge_diff * outer_rotation - odd_turn;
    let odd_inner = odd_mid_diff * inner_rotation + odd_turn;
    let odd2 = odd_inner - odd_total;
    let odd1 = odd_diff - odd2;
    let odd0 = odd_outer + odd1;
    values[offset] = even0 + odd_total;
    values[offset + step * 7] = even0 - odd_total;
    values[offset + step] = even1 + odd2;
    values[offset + step * 6] = even1 - odd2;
    values[offset + step * 2] = even2 + odd1;
    values[offset + step * 5] = even2 - odd1;
    values[offset + step * 3] = even3 - odd0;
    values[offset + step * 4] = even3 + odd0;
}

/// Reconstruct an 8x8 spatial pixel block from 64 DCT coefficients (`src/jpeg-idct.ts`).
#[must_use]
pub fn inverse_jpeg_block(coefficients: &[i32; 64], scaled_quantization: &[f64; 64]) -> [u8; 64] {
    let mut working = [0.0f64; 64];
    for idx in 0..64 {
        working[idx] = f64::from(coefficients[idx]) * scaled_quantization[idx];
    }
    for row in 0..8 {
        inverse_jpeg_dct_line(&mut working, row * 8, 1);
    }
    for col in 0..8 {
        inverse_jpeg_dct_line(&mut working, col, 8);
    }
    let mut out = [0u8; 64];
    for idx in 0..64 {
        out[idx] = (working[idx] + 128.0).round().clamp(0.0, 255.0) as u8;
    }
    out
}

/// Working byte footprint for JPEG chroma upsampling (`src/jpeg-sampling.ts`).
#[must_use]
pub const fn jpeg_sampling_working_bytes(
    width: usize,
    horizontal: usize,
    vertical: usize,
    max_horizontal: usize,
    max_vertical: usize,
) -> usize {
    if horizontal == max_horizontal && vertical == max_vertical {
        0
    } else {
        width * (17 + if horizontal == max_horizontal { 0 } else { 16 })
    }
}

/// Bilinearly upsample a 1D JPEG component sample row to `target_width` (`src/jpeg-sampling.ts`).
#[must_use]
pub fn upsample_jpeg_sample_row(
    samples: &[u8],
    target_width: usize,
    horizontal: usize,
    max_horizontal: usize,
) -> Vec<u8> {
    if samples.is_empty() || target_width == 0 {
        return Vec::new();
    }
    if horizontal == max_horizontal && samples.len() >= target_width {
        return samples[..target_width].to_vec();
    }
    let src_w = samples.len();
    let mut out = Vec::with_capacity(target_width);
    for col in 0..target_width {
        let pos = (((col as f64 + 0.5) * (horizontal as f64)) / (max_horizontal as f64) - 0.5)
            .clamp(0.0, (src_w - 1) as f64);
        let left = pos.floor() as usize;
        let right = (left + 1).min(src_w - 1);
        let weight = pos - (left as f64);
        let val = f64::from(samples[left]) * (1.0 - weight) + f64::from(samples[right]) * weight;
        out.push(val.round().clamp(0.0, 255.0) as u8);
    }
    out
}

/// Outside list/disclosure marker geometry (`src/outside-markers.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutsideMarkerRect {
    pub id: usize,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub offset_y: f64,
}

/// Resolve the bounding rectangle of an outside list/disclosure marker relative to its owner box
/// (`src/outside-markers.ts`).
#[must_use]
pub fn resolve_outside_marker_rect(
    id: usize,
    box_border_x: f64,
    box_border_y: f64,
    baseline: f64,
    font_ascent: f64,
    marker_width: f64,
    marker_height: f64,
) -> OutsideMarkerRect {
    let offset_y = baseline - box_border_y - font_ascent;
    let x = box_border_x - marker_width;
    let y = box_border_y + offset_y;
    OutsideMarkerRect {
        id,
        x,
        y,
        width: marker_width,
        height: marker_height,
        offset_y,
    }
}

/// Scale an RGBA pixel buffer in-place by CSS `opacity` (`0.0..=1.0`), zeroing RGB channels when
/// resulting alpha reaches `0` (`src/opacity-layout.ts`).
pub fn apply_opacity_layer_alpha(pixels: &mut [u8], opacity: f64) -> Result<(), String> {
    if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) || !pixels.len().is_multiple_of(4) {
        return Err("Invalid opacity layer input".to_owned());
    }
    if (opacity - 1.0).abs() < 1e-12 {
        return Ok(());
    }
    for rgba in pixels.chunks_exact_mut(4) {
        let next_alpha = (f64::from(rgba[3]) * opacity).round() as u8;
        rgba[3] = next_alpha;
        if next_alpha == 0 {
            rgba[0] = 0;
            rgba[1] = 0;
            rgba[2] = 0;
        }
    }
    Ok(())
}

/// Input segment for collapsed table border geometry projection (`src/table-collapsed-geometry.ts`).
#[derive(Debug, Clone, PartialEq)]
pub struct CollapsedBorderSegmentInput {
    pub horizontal: bool,
    pub row: usize,
    pub column: usize,
    pub width: f64,
    pub owner_kind: String,
    pub owner_id: usize,
    pub color: [u8; 4],
}

/// Projected paint rectangle for a collapsed table border segment (`src/table-collapsed-geometry.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CollapsedTableBorderPaint {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub color: [u8; 4],
    pub owner_id: usize,
}

fn collapsed_owner_priority(kind: &str) -> u8 {
    match kind {
        "table" => 0,
        "column-group" => 1,
        "column" => 2,
        "row-group" => 3,
        "row" => 4,
        _ => 5,
    }
}

/// Project collapsed table border segments onto grid track offsets (`src/table-collapsed-geometry.ts`).
pub fn project_collapsed_table_borders(
    row_count: usize,
    column_count: usize,
    column_offsets: &[f64],
    used_width: f64,
    row_offsets: &[f64],
    used_height: f64,
    segments: &[CollapsedBorderSegmentInput],
) -> Result<Vec<CollapsedTableBorderPaint>, String> {
    if column_offsets.len() != column_count || row_offsets.len() != row_count {
        return Err("Collapsed border tracks do not match table slots".to_owned());
    }
    let stride = column_count + 1;
    let mut vertices: std::collections::BTreeMap<usize, (f64, f64)> =
        std::collections::BTreeMap::new();
    for seg in segments {
        let first = seg.row * stride + seg.column;
        let second = if seg.horizontal {
            first + 1
        } else {
            first + stride
        };
        for key in [first, second] {
            let entry = vertices.entry(key).or_insert((0.0, 0.0));
            if seg.horizontal {
                entry.0 = entry.0.max(seg.width);
            } else {
                entry.1 = entry.1.max(seg.width);
            }
        }
    }
    let mut ordered = segments.to_vec();
    ordered.sort_by(|a, b| {
        a.width
            .partial_cmp(&b.width)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                collapsed_owner_priority(&a.owner_kind)
                    .cmp(&collapsed_owner_priority(&b.owner_kind))
            })
            .then_with(|| b.row.cmp(&a.row))
            .then_with(|| b.column.cmp(&a.column))
            .then_with(|| b.owner_id.cmp(&a.owner_id))
            .then_with(|| usize::from(a.horizontal).cmp(&usize::from(b.horizontal)))
    });

    let coord = |idx: usize, offsets: &[f64], count: usize, extent: f64| -> Result<f64, String> {
        if idx == count {
            Ok(extent)
        } else {
            offsets
                .get(idx)
                .copied()
                .ok_or_else(|| "Missing collapsed border grid coordinate".to_owned())
        }
    };

    let mut paints = Vec::with_capacity(ordered.len());
    for seg in ordered {
        let first_key = seg.row * stride + seg.column;
        let second_key = if seg.horizontal {
            first_key + 1
        } else {
            first_key + stride
        };
        let before = vertices
            .get(&first_key)
            .map(|&(h, v)| if seg.horizontal { v } else { h })
            .unwrap_or(0.0)
            / 2.0;
        let after = vertices
            .get(&second_key)
            .map(|&(h, v)| if seg.horizontal { v } else { h })
            .unwrap_or(0.0)
            / 2.0;
        let left = coord(seg.column, column_offsets, column_count, used_width)?;
        let top = coord(seg.row, row_offsets, row_count, used_height)?;
        let end = if seg.horizontal {
            coord(seg.column + 1, column_offsets, column_count, used_width)?
        } else {
            coord(seg.row + 1, row_offsets, row_count, used_height)?
        };
        paints.push(CollapsedTableBorderPaint {
            x: left
                - if seg.horizontal {
                    before
                } else {
                    seg.width / 2.0
                },
            y: top
                - if seg.horizontal {
                    seg.width / 2.0
                } else {
                    before
                },
            width: if seg.horizontal {
                end - left + before + after
            } else {
                seg.width
            },
            height: if seg.horizontal {
                seg.width
            } else {
                end - top + before + after
            },
            color: seg.color,
            owner_id: seg.owner_id,
        });
    }
    Ok(paints)
}

/// Compare two source glyph coordinates within relative machine-epsilon tolerance
/// (`src/text-source-glyphs.ts`).
#[must_use]
pub fn source_glyph_coordinates_equal(first: f64, second: f64) -> bool {
    first.is_finite()
        && second.is_finite()
        && (first - second).abs() <= 4.0 * f64::EPSILON * 1.0f64.max(first.abs()).max(second.abs())
}

/// Computed CSS `text-decoration` line offsets and thickness (`src/text-decoration-raster.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextDecorationGeometry {
    pub thickness: f64,
    pub underline_offset: f64,
    pub overline_offset: f64,
    pub strike_offset: f64,
}

/// Resolve `text-decoration` thickness and vertical line offsets (`src/text-decoration-raster.ts`).
#[must_use]
pub fn resolve_text_decoration_geometry(
    thickness_spec: &str,
    underline_offset_spec: &str,
    font_size: f64,
    ascent: f64,
    units_per_em: f64,
    x_height: f64,
) -> TextDecorationGeometry {
    let thickness = match thickness_spec.trim() {
        "auto" | "from-font" => font_size / 16.0,
        "thin" => 1.0,
        "medium" => 3.0,
        "thick" => 5.0,
        other => other
            .strip_suffix("px")
            .and_then(|s| s.trim().parse::<f64>().ok())
            .map(|v| v.round().max(1.0))
            .unwrap_or(font_size / 16.0),
    };
    let underline_offset = match underline_offset_spec.trim() {
        "auto" => font_size / 16.0,
        other => other
            .strip_suffix("px")
            .and_then(|s| s.trim().parse::<f64>().ok())
            .unwrap_or(font_size / 16.0),
    };
    let overline_offset = if units_per_em > 0.0 {
        (-font_size * ascent) / units_per_em
    } else {
        -font_size * 0.8
    };
    let strike_offset = -x_height / 2.0;
    TextDecorationGeometry {
        thickness,
        underline_offset,
        overline_offset,
        strike_offset,
    }
}

/// Expanded outer geometry of a CSS `outline` ring (`src/outline-raster.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutlineBoxGeometry {
    pub x: f64,
    pub y: f64,
    pub outer_width: f64,
    pub outer_height: f64,
    pub thickness: f64,
}

/// Resolve the outer bounding box and stroke thickness of a CSS `outline` (`src/outline-raster.ts`).
#[must_use]
pub fn resolve_outline_box_geometry(
    origin_x: f64,
    origin_y: f64,
    width: f64,
    height: f64,
    outline_style: &str,
    outline_width: f64,
    outline_offset: f64,
) -> Option<OutlineBoxGeometry> {
    let thickness = if outline_style == "auto" {
        2.0
    } else {
        outline_width
    };
    if outline_style == "none" || thickness <= 0.0 {
        return None;
    }
    let outer_width = (thickness * 2.0).max(width + (outline_offset + thickness) * 2.0);
    let outer_height = (thickness * 2.0).max(height + (outline_offset + thickness) * 2.0);
    let x = origin_x + (width - outer_width) / 2.0;
    let y = origin_y + (height - outer_height) / 2.0;
    Some(OutlineBoxGeometry {
        x,
        y,
        outer_width,
        outer_height,
        thickness,
    })
}

/// Check whether a pixel at `(nearest_edge_distance, along_edge_distance)` is painted for
/// `outline-style` (`solid`, `dashed`, `dotted`, `double`, `auto`) (`src/outline-raster.ts`).
#[must_use]
pub fn is_outline_stroke_pixel_covered(
    outline_style: &str,
    thickness: f64,
    nearest: f64,
    along: f64,
) -> bool {
    if nearest < 0.0 || nearest >= thickness {
        return false;
    }
    match outline_style {
        "dashed" => (along % (thickness * 6.0)) < thickness * 3.0,
        "dotted" => {
            let across = (along % (thickness * 2.0)) - thickness / 2.0;
            let radial = nearest - thickness / 2.0;
            across * across + radial * radial <= (thickness / 2.0) * (thickness / 2.0)
        }
        "double" if thickness >= 3.0 => {
            let stripe = (thickness / 3.0).round().max(1.0);
            !(nearest >= stripe && nearest < thickness - stripe)
        }
        _ => true,
    }
}

/// Classify which border side (`0 = top, 1 = right, 2 = bottom, 3 = left`) owns point `(px, py)`
/// inside a rounded box (`src/rounded-border-raster.ts`).
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn classify_rounded_border_side(
    box_x: f64,
    box_y: f64,
    box_width: f64,
    box_height: f64,
    radii: [(f64, f64); 4],
    widths: [f64; 4],
    px: f64,
    py: f64,
) -> Option<usize> {
    for (corner, &(rx, ry)) in radii.iter().enumerate() {
        if rx <= 0.0 || ry <= 0.0 {
            continue;
        }
        let is_left = corner == 0 || corner == 3;
        let is_top = corner < 2;
        let cx = if is_left {
            box_x + rx
        } else {
            box_x + box_width - rx
        };
        let cy = if is_top {
            box_y + ry
        } else {
            box_y + box_height - ry
        };
        if (is_left && px >= cx) || (!is_left && px <= cx) {
            continue;
        }
        if (is_top && py >= cy) || (!is_top && py <= cy) {
            continue;
        }
        let first_side = (corner + 3) % 4;
        let next_side = corner;
        let total = widths[first_side] + widths[next_side];
        if total == 0.0 {
            break;
        }
        if widths[first_side] == 0.0 {
            return Some(next_side);
        }
        if widths[next_side] == 0.0 {
            return Some(first_side);
        }
        let angle = ((py - cy).abs() / ry).atan2((px - cx).abs() / rx);
        let progress = if corner % 2 == 0 {
            angle / (std::f64::consts::PI / 2.0)
        } else {
            1.0 - angle / (std::f64::consts::PI / 2.0)
        };
        return Some(if progress < widths[first_side] / total {
            first_side
        } else {
            next_side
        });
    }
    let distances = [
        py - box_y,
        box_x + box_width - px,
        box_y + box_height - py,
        px - box_x,
    ];
    let mut nearest = f64::INFINITY;
    let mut chosen = None;
    for side in 0..4 {
        if widths[side] <= 0.0 {
            continue;
        }
        let ratio = distances[side] / widths[side];
        if chosen.is_none() || ratio < nearest {
            nearest = ratio;
            chosen = Some(side);
        }
    }
    chosen
}

/// Pinned Unicode casing data version (`src/unicode-casing-data.ts`).
pub const UNICODE_CASING_VERSION: &str = "16.0.0";

/// Applies CSS `text-transform` (`none`, `uppercase`, `lowercase`, `capitalize`) with Unicode 16.0 titlecase mappings (`src/text-transform.ts`).
pub fn apply_text_transform_mode(text: &str, transform: &str) -> Result<String, &'static str> {
    if text.len() > 500_000 {
        return Err("Text transformation source limit exceeded");
    }
    match transform {
        "none" => Ok(text.to_owned()),
        "uppercase" => Ok(text.to_uppercase()),
        "lowercase" => Ok(text.to_lowercase()),
        "capitalize" => {
            let mut out = String::with_capacity(text.len());
            let mut in_word = false;
            for ch in text.chars() {
                if ch.is_alphanumeric() {
                    if !in_word {
                        in_word = true;
                        if ch.is_lowercase() {
                            if let Some(mapped) = unicode_titlecase_mapping(ch) {
                                out.push_str(mapped);
                            } else {
                                for upper in ch.to_uppercase() {
                                    out.push(upper);
                                }
                            }
                        } else {
                            out.push(ch);
                        }
                    } else {
                        out.push(ch);
                    }
                } else {
                    in_word = false;
                    out.push(ch);
                }
            }
            if out.len() > 1_500_000 {
                return Err("Text transformation output limit exceeded");
            }
            Ok(out)
        }
        _ => Err("Text transformation mode is not supported"),
    }
}

/// Computes UTF-8 byte length for a string (`src/utf8-byte-length.ts`).
#[must_use]
pub fn utf8_byte_length(value: &str) -> usize {
    let mut bytes = 0usize;
    for ch in value.chars() {
        let cp = ch as u32;
        if cp < 0x80 {
            bytes += 1;
        } else if cp < 0x800 {
            bytes += 2;
        } else if cp >= 0x10000 {
            bytes += 4;
        } else {
            bytes += 3;
        }
    }
    bytes
}

/// Result of zlib DEFLATE wrapping (`src/deflate.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeflateResult {
    pub bytes: Vec<u8>,
    pub mode: &'static str,
    pub literals: usize,
}

/// Compresses bytes into a RFC 1950 zlib stream using non-compressed DEFLATE stored blocks and Adler-32 checksum (`src/deflate.ts`).
pub fn compress_zlib_stored(input: &[u8]) -> Result<DeflateResult, &'static str> {
    if input.len() > 16_781_312 {
        return Err("Invalid DEFLATE input");
    }
    let checksum = adler32_checksum(input);
    let blocks = input.len().div_ceil(65535).max(1);
    let mut out = Vec::with_capacity(6 + blocks * 5 + input.len());
    out.extend_from_slice(&[0x78, 0x01]);
    for block in 0..blocks {
        let offset = block * 65535;
        let size = (input.len().saturating_sub(offset)).min(65535) as u16;
        let is_final = u8::from(block + 1 == blocks);
        out.push(is_final);
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(!size).to_le_bytes());
        if size > 0 {
            out.extend_from_slice(&input[offset..offset + usize::from(size)]);
        }
    }
    out.extend_from_slice(&checksum.to_be_bytes());
    Ok(DeflateResult {
        bytes: out,
        mode: "stored",
        literals: input.len(),
    })
}

/// Blits an RGBA source bitmap sub-rectangle onto an RGBA destination buffer with opacity blending (`src/canvas-image.ts`).
#[allow(clippy::too_many_arguments)]
pub fn paint_canvas_rgba_subrect(
    dst_pixels: &mut [u8],
    dst_width: usize,
    dst_height: usize,
    src_pixels: &[u8],
    src_width: usize,
    src_height: usize,
    rect: [f64; 8],
    opacity: f64,
) {
    if src_width == 0 || src_height == 0 || dst_width == 0 || dst_height == 0 {
        return;
    }
    let [sx, sy, sw, sh, dx, dy, dw, dh] = rect;
    if sw <= 0.0 || sh <= 0.0 || dw <= 0.0 || dh <= 0.0 || opacity <= 0.0 {
        return;
    }
    let left = ((dx - 0.5).ceil() as isize).clamp(0, dst_width as isize) as usize;
    let right = ((dx + dw - 0.5).ceil() as isize).clamp(0, dst_width as isize) as usize;
    let top = ((dy - 0.5).ceil() as isize).clamp(0, dst_height as isize) as usize;
    let bottom = ((dy + dh - 0.5).ceil() as isize).clamp(0, dst_height as isize) as usize;
    if left >= right || top >= bottom {
        return;
    }
    for y in top..bottom {
        let source_y = sy + ((y as f64 + 0.5 - dy) / dh) * sh;
        if source_y < 0.0 || source_y >= src_height as f64 {
            continue;
        }
        let row = ((source_y / src_height as f64) * src_height as f64).floor() as usize;
        let row = row.min(src_height - 1);
        for x in left..right {
            let source_x = sx + ((x as f64 + 0.5 - dx) / dw) * sw;
            if source_x < 0.0 || source_x >= src_width as f64 {
                continue;
            }
            let col = ((source_x / src_width as f64) * src_width as f64).floor() as usize;
            let col = col.min(src_width - 1);
            let input = (row * src_width + col) * 4;
            let output = (y * dst_width + x) * 4;
            let alpha = (f64::from(src_pixels[input + 3]) / 255.0) * opacity.clamp(0.0, 1.0);
            if alpha == 0.0 {
                continue;
            }
            let weight = (f64::from(dst_pixels[output + 3]) / 255.0) * (1.0 - alpha);
            let combined = alpha + weight;
            for c in 0..3 {
                let blended = (f64::from(src_pixels[input + c]) * alpha
                    + f64::from(dst_pixels[output + c]) * weight)
                    / combined;
                dst_pixels[output + c] = blended.round() as u8;
            }
            dst_pixels[output + 3] = (combined * 255.0).round() as u8;
        }
    }
}

/// Computed `offsetParent`, `offsetTop`, and `offsetLeft` metrics (`src/element-offsets.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ElementOffsets {
    pub offset_parent: Option<usize>,
    pub offset_top: i32,
    pub offset_left: i32,
}

/// Computes rounded `offsetTop` and `offsetLeft` relative to an optional `offsetParent` padding edge (`src/element-offsets.ts`).
#[must_use]
pub fn compute_element_offsets(
    is_body: bool,
    box_x: f64,
    box_y: f64,
    offset_parent: Option<(usize, f64, f64, f64, f64)>,
) -> ElementOffsets {
    if is_body {
        return ElementOffsets {
            offset_parent: None,
            offset_top: 0,
            offset_left: 0,
        };
    }
    let (parent_id, parent_x, parent_y, border_left, border_top) =
        offset_parent.unwrap_or((0, 0.0, 0.0, 0.0, 0.0));
    let top = (box_y
        - parent_y
        - if offset_parent.is_some() {
            border_top
        } else {
            0.0
        })
    .round() as i32;
    let left = (box_x
        - parent_x
        - if offset_parent.is_some() {
            border_left
        } else {
            0.0
        })
    .round() as i32;
    ElementOffsets {
        offset_parent: offset_parent.map(|_| parent_id),
        offset_top: top,
        offset_left: left,
    }
}

/// Computed `clientWidth`, `clientHeight`, `clientTop`, `clientLeft`, `offsetWidth`, and `offsetHeight` (`src/element-sizes.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ElementSizes {
    pub client_width: i32,
    pub client_height: i32,
    pub client_top: i32,
    pub client_left: i32,
    pub offset_width: i32,
    pub offset_height: i32,
}

/// Computes rounded CSSOM View element size properties (`client*` and `offset*`) (`src/element-sizes.ts`).
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn compute_element_sizes(
    border_box: bool,
    used_width: f64,
    used_height: f64,
    padding_x: f64,
    padding_y: f64,
    border_left: f64,
    border_right: f64,
    border_top: f64,
    border_bottom: f64,
    rect_width: f64,
    rect_height: f64,
) -> ElementSizes {
    let cw = if border_box {
        used_width - border_left - border_right
    } else {
        used_width + padding_x
    };
    let ch = if border_box {
        used_height - border_top - border_bottom
    } else {
        used_height + padding_y
    };
    ElementSizes {
        client_width: cw.round() as i32,
        client_height: ch.round() as i32,
        client_top: border_top.round() as i32,
        client_left: border_left.round() as i32,
        offset_width: rect_width.round() as i32,
        offset_height: rect_height.round() as i32,
    }
}

/// Result of inflating a zlib stream (`src/inflate.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InflateResult {
    pub bytes: Vec<u8>,
    pub blocks: usize,
}

/// Inflates an RFC 1950 zlib stream containing stored DEFLATE blocks and verifies its Adler-32 checksum (`src/inflate.ts`).
pub fn decompress_zlib_stored(input: &[u8]) -> Result<InflateResult, &'static str> {
    if input.len() < 6 || input.len() > 33_554_432 {
        return Err("Invalid zlib stream: length");
    }
    let cmf = input[0];
    let flg = input[1];
    if (cmf & 0x0f) != 8
        || (cmf >> 4) > 7
        || (flg & 0x20) != 0
        || ((u16::from(cmf) << 8) | u16::from(flg)) % 31 != 0
    {
        return Err("Invalid zlib stream: header");
    }
    let mut cursor = 2usize;
    let mut out = Vec::new();
    let mut blocks = 0usize;
    loop {
        if cursor + 5 > input.len() - 4 {
            return Err("Invalid zlib stream: truncated block");
        }
        let hdr = input[cursor];
        let is_final = (hdr & 1) != 0;
        let btype = (hdr >> 1) & 3;
        if btype != 0 {
            return Err("Unsupported DEFLATE block type");
        }
        let len = u16::from_le_bytes([input[cursor + 1], input[cursor + 2]]);
        let nlen = u16::from_le_bytes([input[cursor + 3], input[cursor + 4]]);
        if len != !nlen {
            return Err("Invalid zlib stream: stored block length complement mismatch");
        }
        cursor += 5;
        let block_len = usize::from(len);
        if cursor + block_len > input.len() - 4 {
            return Err("Invalid zlib stream: truncated stored block payload");
        }
        out.extend_from_slice(&input[cursor..cursor + block_len]);
        cursor += block_len;
        blocks += 1;
        if is_final {
            break;
        }
    }
    if cursor + 4 != input.len() {
        return Err("Invalid zlib stream: trailing bytes");
    }
    let expected_adler = u32::from_be_bytes([
        input[cursor],
        input[cursor + 1],
        input[cursor + 2],
        input[cursor + 3],
    ]);
    if adler32_checksum(&out) != expected_adler {
        return Err("Invalid zlib stream: Adler-32 checksum mismatch");
    }
    Ok(InflateResult { bytes: out, blocks })
}

/// Resolves the fallback alternative text for a broken or empty `<img>` element (`src/image-fallback.ts`).
#[must_use]
pub fn broken_image_alternative_text(
    tag_name: &str,
    alt: Option<&str>,
    has_srcset: bool,
    has_crossorigin: bool,
    has_referrerpolicy: bool,
    parent_is_picture: bool,
    is_broken_or_empty: bool,
) -> Option<String> {
    if !tag_name.eq_ignore_ascii_case("img")
        || has_srcset
        || has_crossorigin
        || has_referrerpolicy
        || parent_is_picture
        || !is_broken_or_empty
    {
        return None;
    }
    let alt_text = alt?;
    if alt_text.is_empty() {
        None
    } else {
        Some(alt_text.to_owned())
    }
}

/// Source glyph run used for transformed text geometry consolidation (`src/text-source-glyphs.ts`).
#[derive(Debug, Clone, PartialEq)]
pub struct SourceGlyphRun {
    pub reference: String,
    pub formatting_id: u32,
    pub offset: usize,
    pub code_units: usize,
    pub line: usize,
    pub x: f64,
    pub y: f64,
    pub advance: f64,
    pub font_size: f64,
    pub visible: bool,
    pub supported: bool,
    pub transformed: bool,
}

/// Consolidates contiguous transformed glyph runs that originate from the same source range (`src/text-source-glyphs.ts`).
pub fn consolidate_source_glyphs(
    glyphs: &[SourceGlyphRun],
) -> Result<Vec<SourceGlyphRun>, &'static str> {
    let mut out = Vec::new();
    let mut pending: Option<SourceGlyphRun> = None;
    let mut last: Option<SourceGlyphRun> = None;
    let mut seen = std::collections::HashSet::new();
    for glyph in glyphs {
        if glyph.reference.is_empty() {
            if let Some(p) = pending.take() {
                out.push(p);
            }
            last = None;
            continue;
        }
        if glyph.transformed
            && (glyph.code_units == 0
                || !glyph.x.is_finite()
                || !glyph.y.is_finite()
                || !glyph.advance.is_finite()
                || glyph.advance < 0.0
                || !glyph.font_size.is_finite()
                || glyph.font_size < 0.0)
        {
            return Err("Transformed glyph source geometry is ambiguous");
        }
        let merge = if let Some(ref p) = pending {
            p.transformed
                && glyph.transformed
                && p.reference == glyph.reference
                && p.offset == glyph.offset
                && p.code_units == glyph.code_units
        } else {
            false
        };
        if merge {
            let p = pending.take().unwrap();
            let prev = last
                .as_ref()
                .ok_or("Transformed glyph source geometry is ambiguous")?;
            if p.formatting_id != glyph.formatting_id
                || p.line != glyph.line
                || (p.font_size - glyph.font_size).abs() > f64::EPSILON
                || p.visible != glyph.visible
                || (p.y - glyph.y).abs() > f64::EPSILON
                || !source_glyph_coordinates_equal(prev.x + prev.advance, glyph.x)
            {
                return Err("Transformed glyph source geometry is ambiguous");
            }
            let advance = glyph.x + glyph.advance - p.x;
            if !advance.is_finite() || advance < p.advance {
                return Err("Transformed glyph source geometry is ambiguous");
            }
            pending = Some(SourceGlyphRun {
                advance,
                supported: p.supported && glyph.supported,
                ..p
            });
        } else {
            if let Some(p) = pending.take() {
                out.push(p);
            }
            if glyph.transformed {
                let key = format!("{}:{}:{}", glyph.reference, glyph.offset, glyph.code_units);
                if !seen.insert(key) {
                    return Err("Transformed glyph source geometry is ambiguous");
                }
            }
            pending = Some(glyph.clone());
        }
        last = Some(glyph.clone());
    }
    if let Some(p) = pending.take() {
        out.push(p);
    }
    Ok(out)
}

/// Intrinsic and percentage column sizing contribution for a table cell (`src/table-structure.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableCellPercentageContribution {
    pub column: usize,
    pub span: usize,
    pub min_content: f64,
    pub max_content: f64,
    pub percentage: Option<f64>,
    pub percentage_offset: f64,
}

/// Computes a table cell's intrinsic and optional percentage width contribution (`src/table-structure.ts`).
#[must_use]
pub fn table_cell_percentage_contribution(
    column: usize,
    span: usize,
    measured_min_content: f64,
    measured_max_content: f64,
    horizontal_edges: f64,
    width_percentage: Option<f64>,
    box_sizing_border_box: bool,
) -> TableCellPercentageContribution {
    let min_content = (measured_min_content + horizontal_edges).max(0.0);
    let max_content = (measured_max_content + horizontal_edges).max(min_content);
    let percentage = width_percentage.map(|pct| pct / 100.0);
    let percentage_offset = if box_sizing_border_box {
        0.0
    } else {
        horizontal_edges
    };
    TableCellPercentageContribution {
        column,
        span: span.max(1),
        min_content,
        max_content,
        percentage,
        percentage_offset,
    }
}

/// Single click phase outcome inside a double-click sequence (`src/double-click.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoubleClickAttempt {
    pub detail: u8,
    pub interaction: bool,
    pub canceled: bool,
    pub default_action: Option<String>,
}

/// Aggregated double-click execution outcome (`src/double-click.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoubleClickSummary {
    pub completed_double_click: bool,
    pub pending_default_action: Option<String>,
    pub canceled: bool,
}

/// Evaluates a two-click + `dblclick` interaction sequence (`src/double-click.ts`).
pub fn evaluate_double_click_sequence(
    first: DoubleClickAttempt,
    second: DoubleClickAttempt,
    has_after_click_handler: bool,
    finish_canceled: bool,
) -> Result<DoubleClickSummary, &'static str> {
    if !first.interaction {
        return Err("Double-click target did not receive a click");
    }
    if !has_after_click_handler && first.default_action.is_some() {
        return Ok(DoubleClickSummary {
            completed_double_click: false,
            pending_default_action: first.default_action,
            canceled: first.canceled,
        });
    }
    if !second.interaction {
        return Err("Double-click target did not receive a click");
    }
    if !has_after_click_handler && second.default_action.is_some() {
        return Ok(DoubleClickSummary {
            completed_double_click: false,
            pending_default_action: second.default_action,
            canceled: first.canceled || second.canceled,
        });
    }
    Ok(DoubleClickSummary {
        completed_double_click: true,
        pending_default_action: None,
        canceled: first.canceled || second.canceled || finish_canceled,
    })
}

/// Maximum work units budgeted for editable caret resolution (`src/editable-caret.ts`).
pub const EDITABLE_CARET_MAX_WORK: usize = 250_000;
/// Maximum pixels painted for an editable caret (`src/editable-caret.ts`).
pub const EDITABLE_CARET_MAX_PIXELS: usize = 512;

/// Status of an editable text caret (`src/editable-caret.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditableCaretStatus {
    Unfocused,
    Noncollapsed,
    OutsideEditable,
    Transparent,
    Ready,
}

/// Geometry and color anchor for a resolved editable caret (`src/editable-caret.ts`).
#[derive(Debug, Clone, PartialEq)]
pub struct EditableCaretAnchor {
    pub reference: String,
    pub offset: usize,
    pub x: f64,
    pub y: f64,
    pub height: f64,
    pub color: [u8; 4],
}

/// Resolves an editable caret anchor given focus, selection collapse, and glyph geometry (`src/editable-caret.ts`).
#[allow(clippy::too_many_arguments)]
pub fn resolve_editable_caret_anchor(
    is_focused: bool,
    is_collapsed: bool,
    inside_editable: bool,
    reference: &str,
    offset: usize,
    x: f64,
    y: f64,
    height: f64,
    color: [u8; 4],
) -> (EditableCaretStatus, Option<EditableCaretAnchor>) {
    if !is_focused {
        return (EditableCaretStatus::Unfocused, None);
    }
    if !is_collapsed {
        return (EditableCaretStatus::Noncollapsed, None);
    }
    if !inside_editable {
        return (EditableCaretStatus::OutsideEditable, None);
    }
    if color[3] == 0 {
        return (EditableCaretStatus::Transparent, None);
    }
    (
        EditableCaretStatus::Ready,
        Some(EditableCaretAnchor {
            reference: reference.to_owned(),
            offset,
            x,
            y,
            height: height.clamp(1.0, EDITABLE_CARET_MAX_PIXELS as f64),
            color,
        }),
    )
}

/// Maximum work budget for `DocumentElementScroll` (`src/element-scroll.ts`).
pub const ELEMENT_SCROLL_MAX_WORK: usize = 2_000_000;
/// Maximum element budget for `DocumentElementScroll` (`src/element-scroll.ts`).
pub const ELEMENT_SCROLL_MAX_ELEMENTS: usize = 50_000;

/// Scrollport geometry and scroll offset metrics for an element (`src/element-scroll.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ElementScrollMetrics {
    pub scroll_top: i32,
    pub scroll_left: i32,
    pub scroll_width: i32,
    pub scroll_height: i32,
}

/// Computes `scrollTop`, `scrollLeft`, `scrollWidth`, and `scrollHeight` for an element (`src/element-scroll.ts`).
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn compute_element_scroll_metrics(
    client_width: f64,
    client_height: f64,
    content_extent_width: f64,
    content_extent_height: f64,
    requested_scroll_left: f64,
    requested_scroll_top: f64,
    scrolls_x: bool,
    scrolls_y: bool,
) -> ElementScrollMetrics {
    let cw = client_width.max(0.0).round() as i32;
    let ch = client_height.max(0.0).round() as i32;
    let sw = content_extent_width.max(client_width).max(0.0).round() as i32;
    let sh = content_extent_height.max(client_height).max(0.0).round() as i32;
    let scroll_left = if scrolls_x {
        (requested_scroll_left.round() as i32).clamp(0, (sw - cw).max(0))
    } else {
        0
    };
    let scroll_top = if scrolls_y {
        (requested_scroll_top.round() as i32).clamp(0, (sh - ch).max(0))
    } else {
        0
    };
    ElementScrollMetrics {
        scroll_top,
        scroll_left,
        scroll_width: sw,
        scroll_height: sh,
    }
}

/// Maximum flex items resolved per line (`src/flex-line.ts`).
pub const FLEX_LINE_MAX_ITEMS: usize = 4096;
/// Maximum work units budgeted for flex line resolution (`src/flex-line.ts`).
pub const FLEX_LINE_MAX_WORK: usize = 2_000_000;

/// Main-axis flex justification mode (`src/flex-line.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexJustification {
    FlexStart,
    FlexEnd,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// Input parameters for a single flex item on a flex line (`src/flex-line.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlexLineItemInput {
    pub base_size: f64,
    pub min_size: f64,
    pub max_size: Option<f64>,
    pub grow: f64,
    pub shrink: f64,
    pub border_padding: f64,
    pub margin_start: Option<f64>,
    pub margin_end: Option<f64>,
}

/// Resolved geometry for a single flex item on a flex line (`src/flex-line.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlexLineResolvedItem {
    pub index: usize,
    pub content_size: f64,
    pub border_box_size: f64,
    pub outer_size: f64,
    pub margin_start: f64,
    pub margin_end: f64,
    pub main_offset: f64,
}

/// Resolved flex line with main-axis offsets and remaining free space (`src/flex-line.ts`).
#[derive(Debug, Clone, PartialEq)]
pub struct FlexLineResolved {
    pub mode: &'static str,
    pub items: Vec<FlexLineResolvedItem>,
    pub initial_free_space: f64,
    pub remaining_free_space: f64,
    pub used_main_size: f64,
}

/// Resolves flexible lengths, auto margins, and `justify-content` offsets for a flex line (`src/flex-line.ts`).
pub fn resolve_flex_line_items(
    inputs: &[FlexLineItemInput],
    main_size: f64,
    gap: f64,
    justify: FlexJustification,
) -> Result<FlexLineResolved, &'static str> {
    if inputs.len() > FLEX_LINE_MAX_ITEMS {
        return Err("Flex item count limit exceeded");
    }
    let gap_total = if inputs.len() > 1 {
        gap * (inputs.len() - 1) as f64
    } else {
        0.0
    };
    struct ItemState {
        content: f64,
        frozen: bool,
        violation: f64,
    }
    let clamp = |item: &FlexLineItemInput, size: f64| {
        size.min(item.max_size.unwrap_or(f64::INFINITY))
            .max(item.min_size)
            .max(0.0)
    };
    let outer = |item: &FlexLineItemInput, content| {
        content
            + item.border_padding
            + item.margin_start.unwrap_or(0.0)
            + item.margin_end.unwrap_or(0.0)
    };
    let mut hypothetical_total = gap_total;
    let mut states = Vec::with_capacity(inputs.len());
    for item in inputs {
        let content = clamp(item, item.base_size);
        hypothetical_total += outer(item, content);
        states.push(ItemState {
            content,
            frozen: false,
            violation: 0.0,
        });
    }
    // Freeze constrained items and redistribute the remaining space, as in
    // the TypeScript flex-line reference.
    let growing = hypothetical_total < main_size;
    let mode = if growing { "grow" } else { "shrink" };
    let factor = |item: &FlexLineItemInput| {
        if growing {
            item.grow.max(0.0)
        } else {
            item.shrink.max(0.0)
        }
    };
    let weight = |item: &FlexLineItemInput| {
        factor(item)
            * if growing {
                1.0
            } else {
                item.base_size.max(0.0)
            }
    };
    let mut used = 0.0;
    let mut unfrozen = 0;
    for (item, state) in inputs.iter().zip(&mut states) {
        state.frozen = factor(item) == 0.0
            || if growing {
                item.base_size > state.content
            } else {
                item.base_size < state.content
            };
        if !state.frozen {
            state.content = item.base_size;
            unfrozen += 1;
        }
        used += outer(item, state.content);
    }
    let initial_free_space = main_size - gap_total - used;
    let mut work = 0usize;
    while unfrozen > 0 {
        work += inputs.len() * 4;
        if work > FLEX_LINE_MAX_WORK {
            return Err("Flex line work limit exceeded");
        }
        let mut used = 0.0;
        let mut factor_sum = 0.0;
        let mut weight_sum = 0.0;
        for (item, state) in inputs.iter().zip(&states) {
            used += outer(
                item,
                if state.frozen {
                    state.content
                } else {
                    item.base_size
                },
            );
            if !state.frozen {
                factor_sum += factor(item);
                weight_sum += weight(item);
            }
        }
        let mut remaining = main_size - gap_total - used;
        if factor_sum < 1.0 && (initial_free_space * factor_sum).abs() < remaining.abs() {
            remaining = initial_free_space * factor_sum;
        }
        let mut total_violation = 0.0;
        for (item, state) in inputs.iter().zip(&mut states) {
            if state.frozen {
                continue;
            }
            let ratio = if weight_sum > 0.0 {
                weight(item) / weight_sum
            } else {
                0.0
            };
            let raw = item.base_size + (if growing { remaining } else { -remaining.abs() }) * ratio;
            state.content = clamp(item, raw);
            state.violation = state.content - raw;
            total_violation += state.violation;
        }
        for state in &mut states {
            if !state.frozen
                && (total_violation.abs() < 1e-9
                    || (total_violation > 0.0 && state.violation > 0.0)
                    || (total_violation < 0.0 && state.violation < 0.0))
            {
                state.frozen = true;
                unfrozen -= 1;
            }
        }
    }
    let used_before_auto = gap_total
        + inputs
            .iter()
            .zip(&states)
            .map(|(item, state)| outer(item, state.content))
            .sum::<f64>();
    let free_before_auto = main_size - used_before_auto;
    let auto_count: usize = inputs
        .iter()
        .map(|i| usize::from(i.margin_start.is_none()) + usize::from(i.margin_end.is_none()))
        .sum();
    let auto_share = if free_before_auto > 0.0 && auto_count > 0 {
        free_before_auto / auto_count as f64
    } else {
        0.0
    };
    let remaining_free_space = if auto_count > 0 && free_before_auto > 0.0 {
        0.0
    } else {
        free_before_auto
    };
    let n = inputs.len();
    let (mut cursor, step_extra) = if remaining_free_space > 0.0 && n > 0 {
        match justify {
            FlexJustification::FlexStart => (0.0, 0.0),
            FlexJustification::FlexEnd => (remaining_free_space, 0.0),
            FlexJustification::Center => (remaining_free_space / 2.0, 0.0),
            FlexJustification::SpaceBetween => {
                if n > 1 {
                    (0.0, remaining_free_space / (n - 1) as f64)
                } else {
                    (0.0, 0.0)
                }
            }
            FlexJustification::SpaceAround => {
                let s = remaining_free_space / n as f64;
                (s / 2.0, s)
            }
            FlexJustification::SpaceEvenly => {
                let s = remaining_free_space / (n + 1) as f64;
                (s, s)
            }
        }
    } else {
        match justify {
            FlexJustification::FlexEnd => (remaining_free_space, 0.0),
            FlexJustification::Center => (remaining_free_space / 2.0, 0.0),
            _ => (0.0, 0.0),
        }
    };
    let mut resolved_items = Vec::with_capacity(n);
    for (idx, item) in inputs.iter().enumerate() {
        let ms = item.margin_start.unwrap_or(auto_share);
        let me = item.margin_end.unwrap_or(auto_share);
        let cs = states[idx].content;
        let bb = cs + item.border_padding;
        let outer = bb + ms + me;
        let main_offset = cursor + ms;
        resolved_items.push(FlexLineResolvedItem {
            index: idx,
            content_size: cs,
            border_box_size: bb,
            outer_size: outer,
            margin_start: ms,
            margin_end: me,
            main_offset,
        });
        cursor += outer + gap + step_extra;
    }
    Ok(FlexLineResolved {
        mode,
        items: resolved_items,
        initial_free_space,
        remaining_free_space,
        used_main_size: main_size - remaining_free_space,
    })
}

/// Maximum work budget for `reflowFlexItems` (`src/flex-reflow.ts`).
pub const FLEX_REFLOW_MAX_WORK: usize = 12_000_000;

/// Validates a flex reflow work budget (`src/flex-reflow.ts`).
pub fn validate_flex_reflow_work_limit(max_work: Option<usize>) -> Result<usize, &'static str> {
    let limit = max_work.unwrap_or(FLEX_REFLOW_MAX_WORK);
    if limit == 0 || limit > FLEX_REFLOW_MAX_WORK {
        return Err("Invalid flex reflow work limit");
    }
    Ok(limit)
}

/// Maximum number of floats in a `FloatLayoutContext` (`src/float-layout.ts`).
pub const FLOAT_LAYOUT_MAX_FLOATS: usize = 4096;
/// Maximum work units in a `FloatLayoutContext` (`src/float-layout.ts`).
pub const FLOAT_LAYOUT_MAX_WORK: usize = 2_000_000;

/// CSS `float` side (`src/float-layout.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatSide {
    Left,
    Right,
}

/// CSS `clear` mode (`src/float-layout.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatClear {
    None,
    Left,
    Right,
    Both,
}

/// Horizontal and top bounds of a float's containing block (`src/float-layout.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloatContainingBlock {
    pub left: f64,
    pub right: f64,
    pub top: f64,
}

/// Input parameters for placing a float (`src/float-layout.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloatPlacementRequest {
    pub id: u32,
    pub side: FloatSide,
    pub clear: FloatClear,
    pub containing_block: FloatContainingBlock,
    pub minimum_top: f64,
    pub width: f64,
    pub height: f64,
}

/// Resolved placement of a float box (`src/float-layout.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloatPlacement {
    pub id: u32,
    pub side: FloatSide,
    pub clear: FloatClear,
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
    pub width: f64,
    pub height: f64,
}

/// Stateful CSS 2.2 float placement context (`src/float-layout.ts`).
#[derive(Debug, Clone, Default)]
pub struct FloatLayoutContext {
    // The running bottom lets line queries stop once all earlier floats have ended.
    entries: Vec<(FloatPlacement, f64)>,
    previous_top: Option<f64>,
    left_bottom: Option<f64>,
    right_bottom: Option<f64>,
}

impl FloatLayoutContext {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn place(
        &mut self,
        request: FloatPlacementRequest,
    ) -> Result<FloatPlacement, &'static str> {
        if request.containing_block.left > request.containing_block.right
            || request.width < 0.0
            || request.height < 0.0
        {
            return Err("Invalid float placement request");
        }
        if self.entries.iter().any(|(e, _)| e.id == request.id) {
            return Err("Duplicate float identifier");
        }
        if self.entries.len() >= FLOAT_LAYOUT_MAX_FLOATS {
            return Err("Float placement limit exceeded");
        }
        let band = self.float_band(&request);
        Ok(self.record(request, band))
    }

    fn cleared_top(&self, clear: FloatClear, top: f64) -> f64 {
        let mut y = top;
        if matches!(clear, FloatClear::Left | FloatClear::Both) {
            y = y.max(self.left_bottom.unwrap_or(y));
        }
        if matches!(clear, FloatClear::Right | FloatClear::Both) {
            y = y.max(self.right_bottom.unwrap_or(y));
        }
        y
    }

    fn available(&self, cb: FloatContainingBlock, mut top: f64, width: f64) -> (f64, f64, f64) {
        loop {
            let (mut left, mut right) = (cb.left, cb.right);
            let mut next = f64::INFINITY;
            let mut need_left = self.left_bottom.is_some_and(|v| v > top);
            let mut need_right = self.right_bottom.is_some_and(|v| v > top);
            let mut entries = self.entries.as_slice();
            if entries.last().is_some_and(|(f, _)| f.top > top) {
                entries = &entries[..entries.partition_point(|(f, _)| f.top <= top)];
            }
            // Among floats covering this height, the last one on each side
            // protrudes furthest. Only its bottom can open up additional room.
            for (f, bottom) in entries.iter().rev() {
                if *bottom <= top || !(need_left || need_right) {
                    break;
                }
                if f.bottom <= top {
                    continue;
                }
                match f.side {
                    FloatSide::Left if need_left => {
                        need_left = false;
                        if f.right > left {
                            left = f.right;
                            next = next.min(f.bottom);
                        }
                    }
                    FloatSide::Right if need_right => {
                        need_right = false;
                        if f.left < right {
                            right = f.left;
                            next = next.min(f.bottom);
                        }
                    }
                    _ => {}
                }
            }
            if right - left >= width || !next.is_finite() {
                return (left, right, top);
            }
            top = next;
        }
    }

    fn float_band(&self, request: &FloatPlacementRequest) -> (f64, f64, f64) {
        let cb = request.containing_block;
        let top = self.cleared_top(
            request.clear,
            cb.top
                .max(request.minimum_top)
                .max(self.previous_top.unwrap_or(cb.top)),
        );
        self.available(cb, top, request.width)
    }

    fn record(
        &mut self,
        request: FloatPlacementRequest,
        (avail_left, avail_right, top): (f64, f64, f64),
    ) -> FloatPlacement {
        let (left, right) = match request.side {
            FloatSide::Left => (avail_left, avail_left + request.width),
            FloatSide::Right => (avail_right - request.width, avail_right),
        };
        let bottom = top + request.height;
        self.previous_top = Some(top);
        match request.side {
            FloatSide::Left => {
                self.left_bottom = Some(self.left_bottom.map_or(bottom, |b| b.max(bottom)));
            }
            FloatSide::Right => {
                self.right_bottom = Some(self.right_bottom.map_or(bottom, |b| b.max(bottom)));
            }
        }
        let placement = FloatPlacement {
            id: request.id,
            side: request.side,
            clear: request.clear,
            left,
            right,
            top,
            bottom,
            width: request.width,
            height: request.height,
        };
        self.entries.push((
            placement,
            self.entries.last().map_or(bottom, |(_, b)| b.max(bottom)),
        ));
        placement
    }
}

pub const GRID_TRACK_MAX_TRACKS: usize = 4096;

#[derive(Debug, Clone, PartialEq)]
pub enum GridTrackDefinition {
    Fixed(f64),
    Auto(f64),
    Flex(f64),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridResolvedTrack {
    pub offset: f64,
    pub size: f64,
}

pub fn resolve_grid_tracks(
    tracks: &[GridTrackDefinition],
    available_space: f64,
    gap: f64,
) -> Result<Vec<GridResolvedTrack>, &'static str> {
    if tracks.len() > GRID_TRACK_MAX_TRACKS
        || !available_space.is_finite()
        || available_space < 0.0
        || !gap.is_finite()
        || gap < 0.0
    {
        return Err("Invalid grid track sizing input");
    }
    if tracks.is_empty() {
        return Ok(Vec::new());
    }
    let total_gaps = gap * (tracks.len().saturating_sub(1) as f64);
    let mut base_sum = 0.0_f64;
    let mut flex_sum = 0.0_f64;
    for track in tracks {
        match *track {
            GridTrackDefinition::Fixed(px) | GridTrackDefinition::Auto(px) => {
                if !px.is_finite() || px < 0.0 {
                    return Err("Invalid grid track fixed/auto size");
                }
                base_sum += px;
            }
            GridTrackDefinition::Flex(fr) => {
                if !fr.is_finite() || fr < 0.0 {
                    return Err("Invalid grid track flex factor");
                }
                flex_sum += fr;
            }
        }
    }
    let remaining = (available_space - total_gaps - base_sum).max(0.0);
    let unit_fr = if flex_sum > 0.0 {
        remaining / flex_sum.max(1.)
    } else {
        0.0
    };
    let mut offset = 0.0_f64;
    let mut out = Vec::with_capacity(tracks.len());
    for (idx, track) in tracks.iter().enumerate() {
        if idx > 0 {
            offset += gap;
        }
        let size = match *track {
            GridTrackDefinition::Fixed(px) | GridTrackDefinition::Auto(px) => px,
            GridTrackDefinition::Flex(fr) => unit_fr * fr,
        };
        out.push(GridResolvedTrack { offset, size });
        offset += size;
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AtomicInlineMetrics {
    pub id: usize,
    pub border_box_width: f64,
    pub border_box_height: f64,
    pub margin_left: f64,
    pub margin_right: f64,
    pub margin_top: f64,
    pub margin_bottom: f64,
    pub baseline: Option<f64>,
}

pub fn resolve_atomic_inline_baseline(metrics: &AtomicInlineMetrics) -> Result<f64, &'static str> {
    if !metrics.border_box_width.is_finite()
        || metrics.border_box_width < 0.0
        || !metrics.border_box_height.is_finite()
        || metrics.border_box_height < 0.0
        || !metrics.margin_bottom.is_finite()
    {
        return Err("Invalid atomic inline metrics");
    }
    let resolved = metrics
        .baseline
        .unwrap_or(metrics.border_box_height + metrics.margin_bottom);
    if !resolved.is_finite() {
        return Err("Invalid atomic inline baseline");
    }
    Ok(resolved)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GifFrameHeader {
    pub version: &'static str,
    pub width: u16,
    pub height: u16,
    pub has_global_color_table: bool,
    pub global_color_table_entries: usize,
}

pub fn inspect_gif_header(bytes: &[u8]) -> Result<GifFrameHeader, &'static str> {
    if bytes.len() < 13 {
        return Err("Invalid GIF: truncated stream");
    }
    let version = match &bytes[0..6] {
        b"GIF87a" => "87a",
        b"GIF89a" => "89a",
        _ => return Err("Invalid GIF: header signature"),
    };
    let width = u16::from_le_bytes([bytes[6], bytes[7]]);
    let height = u16::from_le_bytes([bytes[8], bytes[9]]);
    if width == 0 || height == 0 {
        return Err("Invalid GIF: zero logical screen dimension");
    }
    let packed = bytes[10];
    let has_global_color_table = (packed & 0x80) != 0;
    let global_color_table_entries = if has_global_color_table {
        1usize << ((packed & 0x07) + 1)
    } else {
        0
    };
    Ok(GifFrameHeader {
        version,
        width,
        height,
        has_global_color_table,
        global_color_table_entries,
    })
}

pub fn grid_automatic_minimum(
    tracks: &[GridTrackDefinition],
    start: usize,
    end: usize,
    content: f64,
    edges: f64,
    gap: f64,
    scrollable_overflow: bool,
) -> Result<f64, &'static str> {
    if start >= end
        || end > tracks.len()
        || !content.is_finite()
        || !edges.is_finite()
        || !gap.is_finite()
        || gap < 0.0
    {
        return Err("Invalid grid automatic minimum input");
    }
    if scrollable_overflow {
        return Ok(edges.max(0.0));
    }
    let mut automatic = false;
    let mut flexible = false;
    let mut definite_maximum = gap * ((end - start).saturating_sub(1) as f64);
    for track in &tracks[start..end] {
        match *track {
            GridTrackDefinition::Auto(_) => {
                automatic = true;
                definite_maximum = f64::INFINITY;
            }
            GridTrackDefinition::Flex(_) => {
                flexible = true;
                definite_maximum = f64::INFINITY;
            }
            GridTrackDefinition::Fixed(px) => {
                definite_maximum += px;
            }
        }
    }
    if !automatic || (end - start > 1 && flexible) {
        return Ok(edges.max(0.0));
    }
    Ok(edges.max(0.0).max(content.min(definite_maximum)))
}

pub fn resample_jpeg_row(
    samples: &[u8],
    source_width: usize,
    target_width: usize,
    horizontal: usize,
    max_horizontal: usize,
) -> Result<Vec<u8>, &'static str> {
    if source_width == 0
        || target_width == 0
        || horizontal == 0
        || max_horizontal == 0
        || samples.len() < source_width
    {
        return Err("Invalid JPEG sample row parameters");
    }
    if horizontal == max_horizontal && source_width == target_width {
        return Ok(samples[..target_width].to_vec());
    }
    let mut out = Vec::with_capacity(target_width);
    for col in 0..target_width {
        let pos = (((col as f64 + 0.5) * horizontal as f64) / (max_horizontal as f64) - 0.5)
            .clamp(0.0, (source_width - 1) as f64);
        let left = pos.floor() as usize;
        let right = (left + 1).min(source_width - 1);
        let weight = pos - left as f64;
        let v = (samples[left] as f64) * (1.0 - weight) + (samples[right] as f64) * weight;
        out.push(v.round().clamp(0.0, 255.0) as u8);
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackingContextItem {
    pub id: usize,
    pub z_index: i32,
    pub tree_order: usize,
    pub is_positioned_or_context: bool,
}

pub fn sort_stacking_context_items(items: &[StackingContextItem]) -> Vec<StackingContextItem> {
    let mut out = items.to_vec();
    out.sort_by(|a, b| {
        let rank = |item: &StackingContextItem| -> (i8, i32, usize) {
            if item.is_positioned_or_context && item.z_index < 0 {
                (-1, item.z_index, item.tree_order)
            } else if !item.is_positioned_or_context {
                (0, 0, item.tree_order)
            } else {
                (1, item.z_index, item.tree_order)
            }
        };
        rank(a).cmp(&rank(b))
    });
    out
}

/// Editable selection highlight constants and tag protection (`src/editable-selection.ts`).
pub const EDITABLE_SELECTION_MAX_WORK: usize = 250_000;
pub const EDITABLE_SELECTION_BACKGROUND_RGBA: [u8; 4] = [179, 215, 255, 255];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditableSelectionStatus {
    Absent,
    Collapsed,
    Unfocused,
    OutsideEditable,
    Hidden,
    Unsupported,
    Limited,
    Closed,
    Ready,
    Painted,
    Clipped,
    ZeroAdvance,
}

pub fn is_protected_selection_tag(tag_name: &str) -> bool {
    matches!(
        tag_name.to_ascii_lowercase().as_str(),
        "input" | "textarea" | "select" | "button" | "option" | "optgroup" | "img" | "hr"
    )
}

/// Flex main-axis work limits (`src/flex-main.ts`).
pub const FLEX_MAIN_MAX_WORK: usize = 8_000_000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlexMainConstraints {
    pub content_width: f64,
    pub content_height: Option<f64>,
}

pub fn validate_flex_main_work_limit(
    constraints: FlexMainConstraints,
    max_work: Option<usize>,
) -> Result<usize, &'static str> {
    if !constraints.content_width.is_finite() || constraints.content_width < 0.0 {
        return Err("Invalid flex main constraints");
    }
    if let Some(h) = constraints.content_height
        && (!h.is_finite() || h < 0.0)
    {
        return Err("Invalid flex main constraints");
    }
    let limit = max_work.unwrap_or(FLEX_MAIN_MAX_WORK);
    if limit == 0 || limit > FLEX_MAIN_MAX_WORK {
        return Err("Invalid flex main work limit");
    }
    Ok(limit)
}

/// Scroll-into-view alignment and axis projection (`src/scroll-into-view.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollAlignment {
    Start,
    Center,
    End,
    Nearest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollIntoViewOptions {
    pub block: ScrollAlignment,
    pub inline: ScrollAlignment,
}

pub fn normalize_scroll_into_view_options(align_to_top: Option<bool>) -> ScrollIntoViewOptions {
    match align_to_top {
        Some(false) => ScrollIntoViewOptions {
            block: ScrollAlignment::End,
            inline: ScrollAlignment::Nearest,
        },
        _ => ScrollIntoViewOptions {
            block: ScrollAlignment::Start,
            inline: ScrollAlignment::Nearest,
        },
    }
}

pub fn resolve_scroll_into_view_axis(
    alignment: ScrollAlignment,
    current_scroll: f64,
    viewport_size: f64,
    target_start: f64,
    target_size: f64,
    max_scroll: f64,
) -> f64 {
    let target_end = target_start + target_size;
    let view_start = current_scroll;
    let view_end = current_scroll + viewport_size;
    let desired = match alignment {
        ScrollAlignment::Start => target_start,
        ScrollAlignment::End => target_end - viewport_size,
        ScrollAlignment::Center => target_start + (target_size - viewport_size) / 2.0,
        ScrollAlignment::Nearest => {
            if target_start < view_start && target_end > view_end {
                current_scroll
            } else if target_start < view_start {
                target_start
            } else if target_end > view_end {
                target_end - viewport_size
            } else {
                current_scroll
            }
        }
    };
    desired.clamp(0.0, max_scroll.max(0.0))
}

/// Bounded CSS selector specificity match cache (`src/style-selector-cache.ts`).
pub const STYLE_SELECTOR_CACHE_MAX_ENTRIES: usize = 1024;
pub const STYLE_SELECTOR_CACHE_MAX_RETAINED_UNITS: usize = 32_768;
pub const STYLE_SELECTOR_CACHE_MAX_SELECTOR_CODE_UNITS: usize = 65_536;

/// Table column and row sizing (`src/table-column-sizing.ts`, `src/table-row-sizing.ts`).
pub const TABLE_COLUMN_SIZING_MAX_COLUMNS: usize = 4096;
pub const TABLE_ROW_SIZING_MAX_ROWS: usize = 4096;

/// Snapshot search limits and validation (`src/snapshot-search.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotSearchLimits {
    pub max_results: usize,
    pub context: usize,
    pub max_bytes: usize,
}

pub fn validate_snapshot_search_limits(
    query: &str,
    max_results: Option<usize>,
    context: Option<usize>,
    max_bytes: Option<usize>,
) -> Result<SnapshotSearchLimits, &'static str> {
    if query.is_empty() || query.encode_utf16().count() > 1024 {
        return Err("Invalid snapshot search options or query");
    }
    let limits = SnapshotSearchLimits {
        max_results: max_results.unwrap_or(100),
        context: context.unwrap_or(3),
        max_bytes: max_bytes.unwrap_or(32_768),
    };
    if !(1..=500).contains(&limits.max_results)
        || limits.context > 10
        || !(1024..=262_144).contains(&limits.max_bytes)
    {
        return Err("Invalid snapshot search limits");
    }
    Ok(limits)
}

/// CSS diagnostics, @import limits, and property aliases (`src/css-diagnostics.ts`, `src/css-imports.ts`, `src/css-property-aliases.ts`).
pub const CSS_DIAGNOSTIC_MAX_SAMPLES: usize = 128;
pub const CSS_DIAGNOSTIC_INSTRUMENTED_CODES: &[&str] = &[
    "invalid-css-declaration",
    "unimplemented-css-property",
    "unimplemented-or-invalid-css-value",
    "unimplemented-or-invalid-css-selector",
];

pub fn is_instrumented_css_diagnostic_code(code: &str) -> bool {
    CSS_DIAGNOSTIC_INSTRUMENTED_CODES.contains(&code)
}

pub const CSS_IMPORT_MAX_CODE_UNITS: usize = 524_288;
pub const CSS_IMPORT_MAX_IMPORTS: usize = 64;
pub const CSS_IMPORT_MAX_WORK: usize = 4_000_000;
pub const CSS_IMPORT_MAX_URL_CODE_UNITS: usize = 16_384;
pub const CSS_IMPORT_MAX_MEDIA_CODE_UNITS: usize = 16_384;

pub fn validate_css_import_limits(
    max_code_units: Option<usize>,
    max_imports: Option<usize>,
    max_work: Option<usize>,
) -> Result<(usize, usize, usize), &'static str> {
    let units = max_code_units.unwrap_or(CSS_IMPORT_MAX_CODE_UNITS);
    let imports = max_imports.unwrap_or(CSS_IMPORT_MAX_IMPORTS);
    let work = max_work.unwrap_or(CSS_IMPORT_MAX_WORK);
    if units == 0 || units > CSS_IMPORT_MAX_CODE_UNITS {
        return Err("CSS import limits must be positive integers no larger than defaults");
    }
    if imports == 0 || imports > CSS_IMPORT_MAX_IMPORTS {
        return Err("CSS import limits must be positive integers no larger than defaults");
    }
    if work == 0 || work > CSS_IMPORT_MAX_WORK {
        return Err("CSS import limits must be positive integers no larger than defaults");
    }
    Ok((units, imports, work))
}

pub fn css_property_accessors(name: &str) -> Vec<String> {
    let mut camel = String::with_capacity(name.len());
    let mut capitalize_next = false;
    for ch in name.chars() {
        if ch == '-' {
            capitalize_next = true;
        } else if capitalize_next {
            camel.push(ch.to_ascii_uppercase());
            capitalize_next = false;
        } else {
            camel.push(ch);
        }
    }
    if name.starts_with("-webkit-") || name.starts_with("-ms-") {
        let mut lower_first = camel.clone();
        if let Some(first) = lower_first.get_mut(0..1) {
            first.make_ascii_lowercase();
        }
        vec![name.to_owned(), camel, lower_first]
    } else if name == camel {
        vec![name.to_owned()]
    } else {
        vec![name.to_owned(), camel]
    }
}

/// Table cell percentage width resolution (`src/table-structure.ts`).
pub fn resolve_table_cell_percentage(width_value: &str) -> Option<f32> {
    let trimmed = width_value.trim();
    let number_part = trimmed.strip_suffix('%')?;
    if number_part.is_empty() || number_part.starts_with('-') || number_part.starts_with('+') {
        return None;
    }
    let parsed = number_part.parse::<f32>().ok()?;
    if parsed.is_finite() && parsed >= 0.0 {
        Some(parsed / 100.0)
    } else {
        None
    }
}

/// Text decoration thickness resolution and layout overflow limits (`src/text-decoration-raster.ts`, `src/layout-overflow.ts`).
pub const LAYOUT_OVERFLOW_MAX_WORK: usize = 2_000_000;
pub const LAYOUT_OVERFLOW_MAX_NODES: usize = 50_000;

pub fn validate_layout_overflow_work_limit(max_work: Option<usize>) -> Result<usize, &'static str> {
    let work = max_work.unwrap_or(LAYOUT_OVERFLOW_MAX_WORK);
    if work == 0 || work > LAYOUT_OVERFLOW_MAX_WORK {
        return Err("Invalid overflow work limit");
    }
    Ok(work)
}

pub fn resolve_text_decoration_thickness(value: &str, font_size_px: f32) -> f32 {
    let trimmed = value.trim();
    match trimmed {
        "auto" | "from-font" => font_size_px / 16.0,
        "thin" => 1.0,
        "medium" => 3.0,
        "thick" => 5.0,
        _ => {
            if let Some(px) = trimmed.strip_suffix("px")
                && let Ok(parsed) = px.trim().parse::<f32>()
            {
                return parsed.round().max(1.0);
            }
            if let Some(pct) = trimmed.strip_suffix('%')
                && let Ok(parsed) = pct.trim().parse::<f32>()
            {
                return ((parsed / 100.0) * font_size_px).round().max(1.0);
            }
            (font_size_px / 16.0).max(1.0)
        }
    }
}

/// Group opacity validation (`src/opacity-layout.ts`).
pub fn validate_group_opacity(opacity: f32) -> Result<f32, &'static str> {
    if !opacity.is_finite() || !(0.0..1.0).contains(&opacity) {
        return Err("Invalid group opacity");
    }
    Ok(opacity)
}

/// Range geometry limits (`src/range-geometry.ts`).
pub const RANGE_GEOMETRY_MAX_WORK: usize = 2_000_000;
pub const RANGE_GEOMETRY_MAX_NODES: usize = 50_000;
pub const RANGE_GEOMETRY_MAX_RECTANGLES: usize = 4_096;
pub const RANGE_GEOMETRY_MAX_DEPTH: usize = 256;

pub fn validate_range_geometry_limits(
    max_work: Option<usize>,
    max_nodes: Option<usize>,
    max_rectangles: Option<usize>,
    max_depth: Option<usize>,
) -> Result<(usize, usize, usize, usize), &'static str> {
    let w = max_work.unwrap_or(RANGE_GEOMETRY_MAX_WORK);
    let n = max_nodes.unwrap_or(RANGE_GEOMETRY_MAX_NODES);
    let r = max_rectangles.unwrap_or(RANGE_GEOMETRY_MAX_RECTANGLES);
    let d = max_depth.unwrap_or(RANGE_GEOMETRY_MAX_DEPTH);
    if w == 0
        || w > RANGE_GEOMETRY_MAX_WORK
        || n == 0
        || n > RANGE_GEOMETRY_MAX_NODES
        || r == 0
        || r > RANGE_GEOMETRY_MAX_RECTANGLES
        || d == 0
        || d > RANGE_GEOMETRY_MAX_DEPTH
    {
        return Err("Invalid Range geometry limit");
    }
    Ok((w, n, r, d))
}

/// Rounded decoration owner key (`src/rounded-layout.ts`) and fieldset intrinsic minimum (`src/fieldset-layout.ts`).
#[must_use]
pub fn rounded_owner_key(
    generated_owner_and_name: Option<(usize, &str)>,
    element_ref: Option<&str>,
) -> Option<String> {
    if let Some((owner, name)) = generated_owner_and_name {
        return Some(format!("generated:{owner}:{name}"));
    }
    if let Some(r) = element_ref
        && r.starts_with('e')
    {
        return Some(r.to_owned());
    }
    None
}

pub fn resolve_fieldset_min_width_px(
    min_content_px: f32,
    is_border_box: bool,
    horizontal_borders_and_padding_px: f32,
) -> Result<f32, &'static str> {
    if !min_content_px.is_finite()
        || min_content_px < 0.0
        || !horizontal_borders_and_padding_px.is_finite()
        || horizontal_borders_and_padding_px < 0.0
    {
        return Err("Invalid fieldset min-width dimensions");
    }
    let edges = if is_border_box {
        horizontal_borders_and_padding_px
    } else {
        0.0
    };
    Ok(min_content_px + edges)
}

/// Column flex layout work budget and block-level check (`src/flex-column.ts`).
pub const FLEX_COLUMN_DEFAULT_MAX_WORK: usize = 24_000_000;

pub fn validate_flex_column_container_level(
    level: &str,
    atomic_root: bool,
    max_work: Option<usize>,
) -> Result<usize, &'static str> {
    if level != "block" && !atomic_root {
        return Err("Column layout requires a block-level flex container");
    }
    let budget = max_work.unwrap_or(FLEX_COLUMN_DEFAULT_MAX_WORK);
    if budget == 0 {
        return Err("Column flex layout work limit exceeded");
    }
    Ok(budget)
}

/// Client geometry limits (`src/document-geometry.ts`) and overflow scroll offset clamping (`src/document-overflow.ts`).
pub const GEOMETRY_MAX_RECTANGLES: usize = 250_000;
pub const GEOMETRY_MAX_WORK: usize = 2_000_000;

pub fn validate_geometry_limits(
    rectangles: usize,
    work: usize,
) -> Result<(usize, usize), &'static str> {
    if work > GEOMETRY_MAX_WORK {
        return Err("Client geometry work limit exceeded");
    }
    if rectangles > GEOMETRY_MAX_RECTANGLES {
        return Err("Client geometry rectangle limit exceeded");
    }
    Ok((rectangles, work))
}

#[must_use]
pub fn clamp_overflow_scroll_offset(
    scrolls_axis: bool,
    requested_offset: f32,
    scroll_extent: f32,
    client_extent: f32,
) -> f32 {
    if !scrolls_axis || !requested_offset.is_finite() {
        return 0.0;
    }
    let max_scroll = (scroll_extent - client_extent).max(0.0);
    requested_offset.clamp(0.0, max_scroll)
}

/// Flex item placement record and baseline offset helper (`src/flex-placement.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlexPlacement {
    pub id: usize,
    pub index: usize,
    pub line: usize,
    pub x: f32,
    pub y: f32,
    pub margin_top: f32,
    pub margin_bottom: f32,
    pub first_baseline: Option<f32>,
    pub last_baseline: Option<f32>,
}

#[must_use]
pub fn offset_flex_baseline(border_y: f32, baseline: Option<f32>) -> Option<f32> {
    baseline.map(|b| border_y + b)
}

/// HTML `<button>` UA defaults (`src/html-button.ts`) and inline box auto-margin resolution (`src/inline-box.ts`).
#[must_use]
pub fn button_box_sizing_default(tag_name: &str) -> Option<&'static str> {
    (tag_name.eq_ignore_ascii_case("button")).then_some("border-box")
}

#[must_use]
pub fn button_text_align_default(tag_name: &str) -> Option<&'static str> {
    (tag_name.eq_ignore_ascii_case("button")).then_some("center")
}

#[must_use]
pub fn resolve_inline_horizontal_margins(
    margin_left_px: Option<f32>,
    margin_right_px: Option<f32>,
) -> (f32, f32) {
    (
        margin_left_px.unwrap_or(0.0),
        margin_right_px.unwrap_or(0.0),
    )
}

/// Grid placement limits and placed item record (`src/grid-placement.ts` & `src/grid-types.ts`).
pub const GRID_PLACEMENT_MAX_TRACKS: usize = 4_096;
pub const GRID_PLACEMENT_MAX_ITEMS: usize = 4_096;
pub const GRID_PLACEMENT_MAX_OCCUPIED_CELLS: usize = 1_000_000;
pub const GRID_PLACEMENT_MAX_WORK: usize = 8_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridPlacedItem {
    pub id: usize,
    pub row_start: i32,
    pub row_end: i32,
    pub column_start: i32,
    pub column_end: i32,
}

pub fn validate_grid_placement_limits(
    tracks: usize,
    items: usize,
    work: usize,
) -> Result<(usize, usize, usize), &'static str> {
    if tracks > GRID_PLACEMENT_MAX_TRACKS {
        return Err("Grid track limit exceeded");
    }
    if items > GRID_PLACEMENT_MAX_ITEMS {
        return Err("Grid item limit exceeded");
    }
    if work == 0 || work > GRID_PLACEMENT_MAX_WORK {
        return Err("Invalid grid placement work limit");
    }
    Ok((tracks, items, work))
}

/// Generated disclosure control `list-style-type` (`src/generated-style.ts`).
#[must_use]
pub fn generated_control_list_style_type(has_open_attribute: bool) -> &'static str {
    if has_open_attribute {
        "disclosure-open"
    } else {
        "disclosure-closed"
    }
}

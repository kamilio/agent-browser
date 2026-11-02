//! HTML tokenizer, document & fragment parser, and serializer.

use std::borrow::Cow;

use crate::{
    entities::decode_html_entities,
    tree::{
        DocumentLimits, DocumentMode, DocumentTree, DomError, HTML_NAMESPACE, MATHML_NAMESPACE,
        NodeId, NodeKind, SVG_NAMESPACE, utf16_code_units,
    },
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HtmlToken {
    Doctype {
        name: String,
        public_id: String,
        system_id: String,
        force_quirks: bool,
    },
    StartTag {
        name: String,
        attributes: Vec<(String, String)>,
        self_closing: bool,
    },
    EndTag {
        name: String,
    },
    ProcessingInstruction {
        target: String,
        data: String,
    },
    Comment(String),
    Text(String),
}

pub fn is_void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "basefont"
            | "bgsound"
            | "br"
            | "col"
            | "embed"
            | "frame"
            | "hr"
            | "img"
            | "input"
            | "keygen"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

pub fn is_raw_text_tag(tag: &str) -> bool {
    matches!(
        tag,
        "script" | "style" | "xmp" | "iframe" | "noembed" | "noframes" | "noscript"
    )
}

pub fn is_rcdata_tag(tag: &str) -> bool {
    matches!(tag, "title" | "textarea")
}

fn is_html_text_tag(tag: &str) -> bool {
    is_raw_text_tag(tag) || is_rcdata_tag(tag) || tag == "plaintext"
}

pub(super) fn is_head_tag(tag: &str) -> bool {
    matches!(
        tag,
        "base"
            | "basefont"
            | "bgsound"
            | "link"
            | "meta"
            | "title"
            | "style"
            | "noframes"
            | "script"
            | "template"
    )
}

const HEADINGS: &[&str; 6] = &["h1", "h2", "h3", "h4", "h5", "h6"];

fn closes_paragraph(tag: &str) -> bool {
    matches!(
        tag,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "center"
            | "details"
            | "dialog"
            | "dir"
            | "div"
            | "dl"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hgroup"
            | "hr"
            | "main"
            | "menu"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "search"
            | "section"
            | "li"
            | "dt"
            | "dd"
            | "listing"
            | "plaintext"
            | "summary"
            | "xmp"
            | "table"
            | "ul"
    )
}

fn adjust_svg_tag_name(tag: &mut String) {
    let adjusted = match tag.as_str() {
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
        _ => return,
    };
    tag.clear();
    tag.push_str(adjusted);
}

fn adjust_svg_attr_name(name: &str) -> &str {
    match name {
        "attributename" => "attributeName",
        "attributetype" => "attributeType",
        "basefrequency" => "baseFrequency",
        "baseprofile" => "baseProfile",
        "calcmode" => "calcMode",
        "clippathunits" => "clipPathUnits",
        "diffuseconstant" => "diffuseConstant",
        "edgeMode" | "edgemode" => "edgeMode",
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
}

pub(super) fn normalize_html_input(input: &str) -> std::borrow::Cow<'_, str> {
    if !input.as_bytes().contains(&b'\r') {
        return std::borrow::Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    std::borrow::Cow::Owned(out)
}

pub(super) fn replace_nulls(input: &str) -> std::borrow::Cow<'_, str> {
    if input.as_bytes().contains(&0) {
        input.replace('\0', "\u{fffd}").into()
    } else {
        input.into()
    }
}

pub fn tokenize_html(input: &str) -> Vec<HtmlToken> {
    let normalized = normalize_html_input(input);
    let mut scanner = HtmlTokenizer::new(&normalized);
    let mut tokens = Vec::new();
    while let Some(token) = scanner.next(|| false) {
        if let HtmlToken::StartTag { name, .. } = &token
            && is_html_text_tag(name)
        {
            scanner.text_tag = Some(name.clone());
        }
        tokens.push(token);
    }
    tokens
}

struct HtmlTokenizer<'a> {
    input: &'a str,
    pos: usize,
    text_tag: Option<String>,
    has_nulls: bool,
}

impl<'a> HtmlTokenizer<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            input,
            pos: 0,
            text_tag: None,
            has_nulls: input.as_bytes().contains(&0),
        }
    }

    fn name(&self, source: &str) -> String {
        if self.has_nulls && source.as_bytes().contains(&0) {
            let mut name = source.replace('\0', "\u{fffd}");
            name.make_ascii_lowercase();
            return name;
        }
        source.to_ascii_lowercase()
    }

    fn next(&mut self, allow_cdata: impl Fn() -> bool) -> Option<HtmlToken> {
        let input = self.input;
        let bytes = input.as_bytes();
        let len = bytes.len();
        if let Some(tag) = self.text_tag.take() {
            let source = &input[self.pos..];
            let end = if tag == "plaintext" {
                source.len()
            } else {
                text_end(source.as_bytes(), tag.as_bytes())
            };
            if end > 0 {
                self.pos += end;
                let text = replace_nulls(&source[..end]);
                return Some(HtmlToken::Text(if is_rcdata_tag(&tag) {
                    decode_html_entities(&text, false)
                } else {
                    text.into_owned()
                }));
            }
        }
        let mut pos = self.pos;
        while pos < len {
            if bytes[pos] != b'<' {
                let next_lt = input[pos..].find('<').map_or(len, |off| pos + off);
                let slice = &input[pos..next_lt];
                self.pos = next_lt;
                return Some(HtmlToken::Text(decode_html_entities(slice, false)));
            }

            let end_tag = input[pos..].starts_with("</");
            if end_tag {
                let start = pos + 2;
                if start >= len {
                    self.pos = len;
                    return Some(HtmlToken::Text("</".into()));
                }
                if bytes[start] == b'>' {
                    pos = start + 1;
                    continue;
                }
                if !bytes[start].is_ascii_alphabetic() {
                    let close = input[start..].find('>').map_or(len, |off| start + off);
                    self.pos = (close + 1).min(len);
                    return Some(HtmlToken::Comment(
                        replace_nulls(&input[start..close]).into_owned(),
                    ));
                }
            }

            let start = pos + if end_tag { 2 } else { 1 };
            if start < len && (bytes[start] == b'?' || bytes[start] == b'!') {
                if input[pos..].starts_with("<!--") {
                    let start = pos + 4;
                    let (length, consumed) = comment_end(&bytes[start..]);
                    self.pos = start + consumed;
                    return Some(HtmlToken::Comment(
                        replace_nulls(&input[start..start + length]).into_owned(),
                    ));
                }

                if bytes[pos..].len() >= 9 && bytes[pos..pos + 9].eq_ignore_ascii_case(b"<!doctype")
                {
                    let after = pos + 9;
                    let close = input[after..].find('>').map_or(len, |off| after + off);
                    let token = crate::doctype::parse_body(&input[after..close], close < len);
                    self.pos = (close + 1).min(len);
                    return Some(HtmlToken::Doctype {
                        name: token.name.unwrap_or_default(),
                        public_id: token.public_id.unwrap_or_default(),
                        system_id: token.system_id.unwrap_or_default(),
                        force_quirks: token.force_quirks,
                    });
                }

                if bytes[start..].starts_with(b"![CDATA[") && allow_cdata() {
                    let data = start + 8;
                    let close = memchr::memmem::find(&bytes[data..], b"]]>").map(|i| data + i);
                    self.pos = close.map_or(len, |i| i + 3);
                    return Some(HtmlToken::Text(
                        input[data..close.unwrap_or(len)].to_owned(),
                    ));
                }
                let close = input[start..].find('>').map_or(len, |off| start + off);
                self.pos = (close + 1).min(len);
                let markup = replace_nulls(&input[start..close]);
                if let Some(rest) = markup.strip_prefix('?') {
                    let end = rest
                        .find(|c: char| c.is_ascii_whitespace() || c == '?')
                        .unwrap_or(rest.len());
                    let target = &rest[..end];
                    let valid = target
                        .as_bytes()
                        .first()
                        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
                        && target
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                        && !target.eq_ignore_ascii_case("xml")
                        && !target.eq_ignore_ascii_case("xml-stylesheet");
                    if valid {
                        if close < len {
                            let data =
                                rest[end..].trim_start_matches(|c: char| c.is_ascii_whitespace());
                            return Some(HtmlToken::ProcessingInstruction {
                                target: target.to_owned(),
                                data: data.strip_suffix('?').unwrap_or(data).to_owned(),
                            });
                        }
                    } else if !rest.is_empty() || close < len {
                        return Some(HtmlToken::Comment(markup.into_owned()));
                    }
                } else {
                    return Some(HtmlToken::Comment(markup[1..].to_owned()));
                }
                pos = self.pos;
                continue;
            }
            if start >= len || !bytes[start].is_ascii_alphabetic() {
                self.pos = pos + 1;
                return Some(HtmlToken::Text("<".to_owned()));
            }
            let mut idx = start;
            while idx < len
                && !bytes[idx].is_ascii_whitespace()
                && bytes[idx] != b'>'
                && bytes[idx] != b'/'
            {
                idx += 1;
            }
            let tag_name = self.name(&input[start..idx]);
            let mut attributes: Vec<(String, String)> = Vec::new();
            let mut self_closing = false;
            let mut complete = false;

            while idx < len {
                while idx < len && bytes[idx].is_ascii_whitespace() {
                    idx += 1;
                }
                if idx >= len {
                    break;
                }
                if bytes[idx] == b'>' {
                    complete = true;
                    idx += 1;
                    break;
                }
                if bytes[idx] == b'/' {
                    idx += 1;
                    if idx < len && bytes[idx] == b'>' {
                        complete = true;
                        self_closing = true;
                        idx += 1;
                        break;
                    }
                    continue;
                }
                // Parse attribute name
                let attr_start = idx;
                if bytes[idx] == b'=' {
                    idx += 1;
                }
                while idx < len
                    && !bytes[idx].is_ascii_whitespace()
                    && !matches!(bytes[idx], b'=' | b'>' | b'/')
                {
                    idx += 1;
                }
                let attr_name = &input[attr_start..idx];
                while idx < len && bytes[idx].is_ascii_whitespace() {
                    idx += 1;
                }
                let attr_value = if idx < len && bytes[idx] == b'=' {
                    idx += 1;
                    while idx < len && bytes[idx].is_ascii_whitespace() {
                        idx += 1;
                    }
                    if idx < len && (bytes[idx] == b'"' || bytes[idx] == b'\'') {
                        let quote = bytes[idx];
                        idx += 1;
                        let val_start = idx;
                        while idx < len && bytes[idx] != quote {
                            idx += 1;
                        }
                        let raw_val = &input[val_start..idx];
                        if idx < len && bytes[idx] == quote {
                            idx += 1;
                        }
                        raw_val
                    } else {
                        let val_start = idx;
                        while idx < len && !bytes[idx].is_ascii_whitespace() && bytes[idx] != b'>' {
                            idx += 1;
                        }
                        &input[val_start..idx]
                    }
                } else {
                    ""
                };
                if !end_tag {
                    let name = self.name(attr_name);
                    if !attributes.iter().any(|(k, _)| k == &name) {
                        let mut value = decode_html_entities(attr_value, true);
                        if self.has_nulls && value.as_bytes().contains(&0) {
                            value = value.replace('\0', "\u{fffd}");
                        }
                        attributes.push((name, value));
                    }
                }
            }
            self.pos = idx;
            if !complete {
                return None;
            }
            return Some(if end_tag {
                HtmlToken::EndTag { name: tag_name }
            } else {
                HtmlToken::StartTag {
                    name: tag_name,
                    attributes,
                    self_closing,
                }
            });
        }
        self.pos = len;
        None
    }
}

// Given the bytes after "<!--", return the data length and the number of bytes consumed.
pub(super) fn comment_end(bytes: &[u8]) -> (usize, usize) {
    if bytes.starts_with(b">") {
        return (0, 1);
    }
    if bytes.starts_with(b"->") {
        return (0, 2);
    }
    let mut pos = 0;
    while let Some(offset) = memchr::memmem::find(&bytes[pos..], b"--") {
        let at = pos + offset;
        pos = at + 2;
        // In a run of dashes, only the last two can close the comment.
        while bytes.get(pos) == Some(&b'-') {
            pos += 1;
        }
        if bytes[pos..].starts_with(b">") {
            return (pos - 2, pos + 1);
        }
        if bytes[pos..].starts_with(b"!>") {
            return (pos - 2, pos + 2);
        }
    }
    // At EOF the tokenizer has not emitted the pending delimiter characters.
    let data = bytes
        .strip_suffix(b"--!")
        .or_else(|| bytes.strip_suffix(b"--"))
        .or_else(|| bytes.strip_suffix(b"-"))
        .unwrap_or(bytes);
    (data.len(), bytes.len())
}

// In script data, <!-- enters escaped text and <script inside it enters
// double-escaped text. There the first </script only leaves double escaping.
pub(super) fn text_end(bytes: &[u8], tag: &[u8]) -> usize {
    let mut pos = 0;
    let mut escaped = false;
    let mut double = false;
    while let Some(off) = if escaped {
        memchr::memchr2(b'<', b'>', &bytes[pos..])
    } else {
        memchr::memchr(b'<', &bytes[pos..])
    } {
        let at = pos + off;
        pos = at + 1;
        if bytes[at] == b'>' {
            if bytes[..at].ends_with(b"--") {
                escaped = false;
                double = false;
            }
            continue;
        }
        let closing = bytes.get(pos) == Some(&b'/');
        let start = pos + usize::from(closing);
        if (closing || (escaped && !double))
            && bytes
                .get(start..start + tag.len())
                .is_some_and(|word| word.eq_ignore_ascii_case(tag))
            && matches!(
                bytes.get(start + tag.len()),
                Some(b' ' | b'\t' | b'\n' | b'\x0c' | b'\r' | b'/' | b'>')
            )
        {
            if closing && !double {
                return at;
            }
            double = !closing;
            pos = start + tag.len() + 1;
        } else if !escaped && tag == b"script" && bytes[pos..].starts_with(b"!--") {
            escaped = true;
            pos += 3;
        }
    }
    bytes.len()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParserNamespace {
    Html,
    Svg,
    Math,
}

#[derive(Clone, Copy)]
struct StackEntry {
    id: NodeId,
    tag_index: usize,
    namespace: ParserNamespace,
}

pub fn parse_html_document(
    source: &str,
    url: &str,
    limits: Option<DocumentLimits>,
) -> Result<DocumentTree, DomError> {
    parse_document(
        source,
        url,
        limits,
        None,
        true,
        false,
        ShadowParsing::Attach,
    )
}

impl DocumentTree {
    pub fn parse_secondary_html_document(
        &mut self,
        markup: &str,
        url: &str,
        scripting: bool,
    ) -> Result<NodeId, DomError> {
        let parsed = parse_document(
            markup,
            url,
            Some(self.limits()),
            None,
            scripting,
            false,
            ShadowParsing::Disabled,
        )?;
        self.import_parsed_document(parsed, true)
    }

    /// Import a script-enabled frame document, preserving the parser's script order.
    pub fn parse_frame_html_document(
        &mut self,
        markup: &str,
        url: &str,
    ) -> Result<(NodeId, Vec<NodeId>), DomError> {
        let (parsed, scripts) = parse_html_document_with_scripts(markup, url, Some(self.limits()))?;
        Ok((self.import_parsed_document(parsed, true)?, scripts))
    }

    /// Return completed scripts and CSP meta elements in parser order.
    pub fn parse_frame_html_with_policy_steps(
        &mut self,
        markup: &str,
        url: &str,
    ) -> Result<(NodeId, Vec<NodeId>), DomError> {
        self.parse_frame_html(markup, url, true)
    }

    /// Preserve policy steps in sandboxed frames while parsing noscript as markup.
    pub fn parse_frame_html(
        &mut self,
        markup: &str,
        url: &str,
        scripting: bool,
    ) -> Result<(NodeId, Vec<NodeId>), DomError> {
        let mut steps = Vec::new();
        let parsed = parse_document(
            markup,
            url,
            Some(self.limits()),
            Some(&mut steps),
            scripting,
            true,
            ShadowParsing::Attach,
        )?;
        Ok((self.import_parsed_document(parsed, true)?, steps))
    }
}

/// Return connected scripts in the order the parser finished their elements.
pub fn parse_html_document_with_scripts(
    source: &str,
    url: &str,
    limits: Option<DocumentLimits>,
) -> Result<(DocumentTree, Vec<NodeId>), DomError> {
    let mut scripts = Vec::new();
    let tree = parse_document(
        source,
        url,
        limits,
        Some(&mut scripts),
        true,
        false,
        ShadowParsing::Attach,
    )?;
    Ok((tree, scripts))
}

/// Collect scripts, stylesheet links, initial blank iframes and head CSP directives at their parser positions.
pub fn parse_html_document_with_policy_steps(
    source: &str,
    url: &str,
    limits: Option<DocumentLimits>,
    steps: &mut Vec<NodeId>,
) -> Result<DocumentTree, DomError> {
    parse_document(
        source,
        url,
        limits,
        Some(steps),
        true,
        true,
        ShadowParsing::DeferToLoader,
    )
}

#[derive(Clone, Copy, PartialEq)]
enum ShadowParsing {
    Disabled,
    Attach,
    DeferToLoader,
}

fn parse_document(
    source: &str,
    url: &str,
    limits: Option<DocumentLimits>,
    scripts: Option<&mut Vec<NodeId>>,
    scripting: bool,
    collect_csp: bool,
    shadows: ShadowParsing,
) -> Result<DocumentTree, DomError> {
    let mut tree = DocumentTree::new(url, limits)?;
    if utf16_code_units(source) > tree.limits().max_text_code_units {
        return Err(DomError::ResourceLimit(
            "HTML source text limit exceeded".to_owned(),
        ));
    }
    let normalized = normalize_html_input(source);
    build_tree(
        &mut tree,
        HtmlTokenizer::new(&normalized),
        None,
        scripts,
        scripting,
        collect_csp,
        shadows,
        None,
    )?;
    Ok(tree)
}

pub fn parse_html_fragment(
    tree: &mut DocumentTree,
    source: &str,
    context_element: NodeId,
) -> Result<NodeId, DomError> {
    parse_fragment(tree, source, context_element, None, false)
}

/// Parse in Range fragment scripting mode, collecting the scripts that may run on insertion.
pub fn parse_range_fragment(
    tree: &mut DocumentTree,
    source: &str,
    context_element: NodeId,
) -> Result<(NodeId, Vec<NodeId>), DomError> {
    let mut scripts = Vec::new();
    let fragment = parse_fragment(tree, source, context_element, Some(&mut scripts), false)?;
    Ok((fragment, scripts))
}

fn parse_fragment(
    tree: &mut DocumentTree,
    source: &str,
    context_element: NodeId,
    scripts: Option<&mut Vec<NodeId>>,
    allow_shadow: bool,
) -> Result<NodeId, DomError> {
    if utf16_code_units(source) > tree.limits().max_text_code_units {
        return Err(DomError::ResourceLimit(
            "HTML source text limit exceeded".to_owned(),
        ));
    }
    let ctx_node = tree.get(context_element)?;
    let normalized = normalize_html_input(source);
    let tag = ctx_node.tag_name.as_str();
    let scripting = tree.node_document(context_element) == tree.root();
    if is_html_text_tag(tag)
        && (tag != "noscript" || scripting)
        && ctx_node.namespace_uri.as_deref() == Some(HTML_NAMESPACE)
    {
        // A fragment has no preceding start-tag token, so even its context
        // element's end tag is literal text.
        let normalized = replace_nulls(&normalized);
        let text = if is_rcdata_tag(tag) && normalized.contains('&') {
            std::borrow::Cow::Owned(decode_html_entities(&normalized, false))
        } else {
            normalized
        };
        let fragment = tree.create_fragment()?;
        if !text.is_empty() {
            let child = tree.create_text(&text)?;
            tree.append(fragment, child)?;
        }
        return Ok(fragment);
    }
    let fragment = tree.create_fragment()?;
    build_tree(
        tree,
        HtmlTokenizer::new(&normalized),
        Some((fragment, context_element)),
        scripts,
        scripting,
        false,
        if allow_shadow {
            ShadowParsing::Attach
        } else {
            ShadowParsing::Disabled
        },
        None,
    )?;
    Ok(fragment)
}

/// Parser state at a completed script or head CSP meta. No tree borrow survives
/// a pause: script can move any open element before parsing continues.
#[derive(Default)]
struct Checkpoint {
    tag_names: Vec<Cow<'static, str>>,
    stack: Vec<StackEntry>,
    templates: Vec<usize>,
    html_id: Option<NodeId>,
    head_id: Option<NodeId>,
    body_id: Option<NodeId>,
    form: Option<NodeId>,
    // Ordinary forms stay on the stack; a table form may already have been popped.
    form_stack_slot: Option<usize>,
    seen_doctype: bool,
    trailing_comment_parent: Option<NodeId>,
    frameset_ok: bool,
    last: usize,
    line: usize,
    column: usize,
    pos: usize,
    text_tag: Option<String>,
}

/// Continues parsing into the same document after each blocking script.
pub struct FrameParser {
    scripting: bool,
    source: String,
    doc: NodeId,
    checkpoint: Option<Checkpoint>,
    has_nulls: bool,
    first: Option<NodeId>,
}

impl DocumentTree {
    pub fn start_frame_parser(
        &mut self,
        source: String,
        url: &str,
    ) -> Result<(NodeId, Option<FrameParser>), DomError> {
        self.start_frame_parser_with_scripting(source, url, true)
    }

    pub fn start_frame_parser_with_scripting(
        &mut self,
        source: String,
        url: &str,
        scripting: bool,
    ) -> Result<(NodeId, Option<FrameParser>), DomError> {
        let mut frame = DocumentTree::new(url, Some(self.limits()))?;
        if utf16_code_units(&source) > self.limits().max_text_code_units {
            return Err(DomError::ResourceLimit(
                "HTML source text limit exceeded".into(),
            ));
        }
        let source = match normalize_html_input(&source) {
            std::borrow::Cow::Borrowed(_) => source,
            std::borrow::Cow::Owned(s) => s,
        };
        let doc = frame.root();
        let mut checkpoint = None;
        let tokens = HtmlTokenizer::new(&source);
        let has_nulls = tokens.has_nulls;
        let step = build_tree(
            &mut frame,
            tokens,
            None,
            None,
            scripting,
            true,
            ShadowParsing::Attach,
            Some((doc, &mut checkpoint)),
        )?;
        self.import_parsed_document(frame, true)?;
        Ok((
            doc,
            step.map(|first| FrameParser {
                scripting,
                source,
                doc,
                checkpoint,
                has_nulls,
                first: Some(first),
            }),
        ))
    }
}

impl FrameParser {
    /// Return the next script, stylesheet, initial blank iframe or CSP checkpoint.
    pub fn advance(&mut self, tree: &mut DocumentTree) -> Result<Option<NodeId>, DomError> {
        if let Some(id) = self.first.take() {
            return Ok(Some(id));
        }
        if self.checkpoint.is_none() {
            return Ok(None);
        }
        let tokens = HtmlTokenizer {
            input: &self.source,
            pos: 0,
            text_tag: None,
            has_nulls: self.has_nulls,
        };
        build_tree(
            tree,
            tokens,
            None,
            None,
            self.scripting,
            true,
            ShadowParsing::Attach,
            Some((self.doc, &mut self.checkpoint)),
        )
    }
}

fn build_tree(
    tree: &mut DocumentTree,
    mut tokens: HtmlTokenizer<'_>,
    fragment_ctx: Option<(NodeId, NodeId)>,
    mut scripts: Option<&mut Vec<NodeId>>,
    scripting: bool,
    collect_csp: bool,
    shadows: ShadowParsing,
    mut pause: Option<(NodeId, &mut Option<Checkpoint>)>,
) -> Result<Option<NodeId>, DomError> {
    let source = tokens.input;
    let doc = pause.as_ref().map_or(tree.root(), |(doc, _)| *doc);
    let is_fragment = fragment_ctx.is_some();
    let fragment_mode = fragment_ctx.map(|(_, context)| {
        let doc = tree.node_document(context);
        if doc == tree.root() {
            tree.mode()
        } else {
            tree.parsed_document_mode(doc)
        }
    });
    let saved = pause.as_mut().and_then(|(_, slot)| slot.take());
    let resumed = saved.is_some();
    let Checkpoint {
        mut tag_names,
        mut stack,
        mut templates,
        mut html_id,
        mut head_id,
        mut body_id,
        mut form,
        mut form_stack_slot,
        mut seen_doctype,
        mut trailing_comment_parent,
        mut frameset_ok,
        mut last,
        mut line,
        mut column,
        pos,
        text_tag,
    } = saved.unwrap_or_else(|| Checkpoint {
        tag_names: {
            let mut names = Vec::with_capacity(8);
            names.extend(["html", "head", "body", "p", "tbody"].map(Cow::Borrowed));
            names
        },
        seen_doctype: is_fragment,
        frameset_ok: !is_fragment,
        line: 1,
        column: 1,
        ..Default::default()
    });
    fn intern_tag(tag_names: &mut Vec<Cow<'static, str>>, name: &str) -> usize {
        if let Some(pos) = tag_names.iter().position(|t| t == name) {
            pos
        } else {
            tag_names.push(Cow::Owned(name.to_owned()));
            tag_names.len() - 1
        }
    }

    let mut html_root_context = false;
    let mut foreign_context = false;
    if let Some((frag_root, context)) = fragment_ctx {
        form = tree.nearest_form(context)?;
        let node = tree.get(context)?;
        foreign_context =
            node.kind == NodeKind::Element && node.namespace_uri.as_deref() != Some(HTML_NAMESPACE);
        let (ctx_tag, ctx_ns) = match node.namespace_uri.as_deref() {
            Some(ns @ (SVG_NAMESPACE | MATHML_NAMESPACE)) => (
                node.tag_name.as_str(),
                if ns == SVG_NAMESPACE {
                    ParserNamespace::Svg
                } else {
                    ParserNamespace::Math
                },
            ),
            Some(HTML_NAMESPACE) => {
                html_root_context = node.tag_name == "html";
                if html_root_context {
                    html_id = Some(frag_root);
                    frameset_ok = true;
                }
                (node.tag_name.as_str(), ParserNamespace::Html)
            }
            // No context element (Range on a document) uses the body insertion mode.
            _ => ("body", ParserNamespace::Html),
        };
        if ctx_ns == ParserNamespace::Html && ctx_tag == "frameset" {
            return parse_frameset(tree, &mut tokens, vec![frag_root], true).map(|()| None);
        }
        if ctx_ns == ParserNamespace::Html && ctx_tag == "template" {
            templates.push(0);
        }
        let t_idx = intern_tag(&mut tag_names, ctx_tag);
        stack.push(StackEntry {
            id: frag_root,
            tag_index: t_idx,
            namespace: ctx_ns,
        });
    }

    let document_structure = !is_fragment || html_root_context;

    let ensure_html = |tree: &mut DocumentTree,
                       html_id: &mut Option<NodeId>,
                       stack: &mut Vec<StackEntry>,
                       html_tag_idx: usize|
     -> Result<NodeId, DomError> {
        if let Some(id) = *html_id {
            return Ok(id);
        }
        let root = doc;
        let id = tree.create_element("html")?;
        tree.append(root, id)?;
        *html_id = Some(id);
        if stack.is_empty() {
            stack.push(StackEntry {
                id,
                tag_index: html_tag_idx,
                namespace: ParserNamespace::Html,
            });
        }
        Ok(id)
    };

    let ensure_head = |tree: &mut DocumentTree,
                       html_id: &mut Option<NodeId>,
                       head_id: &mut Option<NodeId>,
                       stack: &mut Vec<StackEntry>,
                       html_tag_idx: usize|
     -> Result<NodeId, DomError> {
        if let Some(id) = *head_id {
            return Ok(id);
        }
        let html = ensure_html(tree, html_id, stack, html_tag_idx)?;
        let id = tree.create_element("head")?;
        tree.append(html, id)?;
        *head_id = Some(id);
        Ok(id)
    };

    let ensure_body = |tree: &mut DocumentTree,
                       html_id: &mut Option<NodeId>,
                       head_id: &mut Option<NodeId>,
                       body_id: &mut Option<NodeId>,
                       stack: &mut Vec<StackEntry>,
                       html_tag_idx: usize,
                       body_tag_idx: usize|
     -> Result<NodeId, DomError> {
        if let Some(id) = *body_id {
            return Ok(id);
        }
        let html = ensure_html(tree, html_id, stack, html_tag_idx)?;
        let _ = ensure_head(tree, html_id, head_id, stack, html_tag_idx)?;
        let id = tree.create_element("body")?;
        tree.append(html, id)?;
        *body_id = Some(id);
        stack.retain(|e| Some(e.id) == *html_id);
        stack.push(StackEntry {
            id,
            tag_index: body_tag_idx,
            namespace: ParserNamespace::Html,
        });
        Ok(id)
    };

    let [
        html_tag_idx,
        head_tag_idx,
        body_tag_idx,
        p_tag_idx,
        tbody_tag_idx,
    ] = [0, 1, 2, 3, 4];

    tokens.pos = pos;
    tokens.text_tag = text_tag;
    let mut deferred_contents = std::collections::HashSet::new();
    let mut ignore_next_lf = false;
    loop {
        // Plain matching end tags only pop the open element. Read the name in
        // place; scripts and templates still need their end-tag callbacks.
        let rest = &source.as_bytes()[tokens.pos..];
        if rest.starts_with(b"</") && stack.len() > 1 && tokens.text_tag.is_none() {
            let open = tag_names[stack.last().unwrap().tag_index].as_ref();
            if !matches!(open, "script" | "template" | "br" | "body" | "html" | "form")
                && rest.get(2 + open.len()) == Some(&b'>')
                && rest[2..2 + open.len()] == *open.as_bytes()
            {
                tokens.pos += 3 + open.len();
                stack.pop();
                trailing_comment_parent = None;
                ignore_next_lf = false;
                continue;
            }
        }
        let Some(token) = tokens.next(|| {
            if is_fragment && stack.len() == 1 {
                foreign_context
            } else {
                stack
                    .last()
                    .is_some_and(|entry| entry.namespace != ParserNamespace::Html)
            }
        }) else {
            break;
        };
        let scope = templates.last().copied().unwrap_or(0);
        let shadow_target = stack
            .last()
            .filter(|e| {
                !templates.is_empty()
                    && tag_names[e.tag_index] == "template"
                    && tree.shadow_options(e.id).is_some()
            })
            .map(|e| e.id);
        let ignore_lf = std::mem::take(&mut ignore_next_lf);
        let mut step = None;
        match token {
            HtmlToken::Doctype {
                name,
                public_id,
                system_id,
                force_quirks,
            } => {
                if !seen_doctype && html_id.is_none() {
                    seen_doctype = true;
                    let mode = crate::resolve_doctype_mode(
                        &name,
                        Some(&public_id),
                        Some(&system_id),
                        force_quirks,
                    );
                    let dt = tree.create_doctype_node(crate::Doctype {
                        name,
                        public_id,
                        system_id,
                    })?;
                    tree.append(doc, dt)?;
                    tree.set_document_mode(doc, mode);
                }
            }
            HtmlToken::Comment(ref data) | HtmlToken::ProcessingInstruction { ref data, .. } => {
                let node = if let HtmlToken::ProcessingInstruction { target, .. } = &token {
                    tree.create_processing_instruction(target, data)?
                } else {
                    tree.create_comment(data)?
                };
                let target = if let Some(parent) = trailing_comment_parent {
                    parent
                } else if let Some(top) = stack.last() {
                    insertion_target(tree, top, &tag_names[top.tag_index])?
                } else if is_fragment {
                    fragment_ctx.unwrap().0
                } else {
                    doc
                };
                if shadow_target == Some(target) {
                    tree.insert_shadow_child(target, node, None)?;
                } else {
                    tree.append(target, node)?;
                }
            }
            HtmlToken::Text(mut data) => {
                if ignore_lf && data.starts_with('\n') {
                    data.remove(0);
                }
                if data.is_empty() {
                    continue;
                }
                if trailing_comment_parent.is_some()
                    && !data.bytes().all(|b| b.is_ascii_whitespace())
                {
                    trailing_comment_parent = None;
                }
                if document_structure && body_id.is_none() && templates.is_empty() {
                    let top_tag = stack.last().map(|s| tag_names[s.tag_index].as_ref());
                    if matches!(top_tag, None | Some("html" | "head")) {
                        let rest = data.trim_start_matches(|c: char| c.is_ascii_whitespace());
                        // Before the head, leading space is ignored. In and after
                        // the head it belongs to the current node, not the body.
                        if rest.len() < data.len()
                            && head_id.is_some()
                            && let Some(top) = stack.last()
                        {
                            tree.insert_parser_text(
                                top.id,
                                None,
                                &data[..data.len() - rest.len()],
                            )?;
                        }
                        if rest.len() < data.len() {
                            data.drain(..data.len() - rest.len());
                        }
                        if data.is_empty() {
                            continue;
                        }
                    }
                    if !matches!(
                        top_tag,
                        Some("title" | "style" | "script" | "noframes" | "template")
                    ) {
                        if !seen_doctype {
                            seen_doctype = true;
                            tree.set_document_mode(doc, DocumentMode::Quirks);
                        }
                        ensure_body(
                            tree,
                            &mut html_id,
                            &mut head_id,
                            &mut body_id,
                            &mut stack,
                            html_tag_idx,
                            body_tag_idx,
                        )?;
                    }
                }
                if frameset_ok
                    && body_id.is_some()
                    && !stack.last().is_some_and(|e| {
                        e.namespace == ParserNamespace::Html
                            && matches!(
                                tag_names[e.tag_index].as_ref(),
                                "script" | "style" | "title" | "noembed" | "noframes" | "noscript"
                            )
                    })
                    && !data.bytes().all(|b| b == 0 || b.is_ascii_whitespace())
                {
                    frameset_ok = false;
                }
                if tokens.has_nulls && data.as_bytes().contains(&0) {
                    let foreign = stack.last().is_some_and(|e| {
                        (e.namespace != ParserNamespace::Html
                            || (stack.len() == 1 && foreign_context))
                            && !math_text_point(e, &tag_names)
                            && !html_integration_point(e, &tag_names, tree, fragment_ctx)
                    });
                    if foreign {
                        data = data.replace('\0', "\u{fffd}");
                    } else {
                        data.retain(|c| c != '\0');
                    }
                    if data.is_empty() {
                        continue;
                    }
                }
                let (parent_id, before_id) =
                    resolve_insertion_location(tree, doc, &stack[scope..], &tag_names, || {
                        !data.bytes().all(|b| b.is_ascii_whitespace())
                    })?;
                tree.insert_parser_text_in(
                    parent_id,
                    before_id,
                    data,
                    shadow_target == Some(parent_id),
                )?;
            }
            HtmlToken::StartTag {
                name,
                attributes,
                self_closing,
            } => {
                if name != "html" {
                    trailing_comment_parent = None;
                }
                if !seen_doctype {
                    seen_doctype = true;
                    tree.set_document_mode(doc, DocumentMode::Quirks);
                }
                if document_structure && templates.is_empty() {
                    if name == "html" {
                        if is_fragment {
                            continue;
                        }
                        let new_element = html_id.is_none();
                        let html = ensure_html(tree, &mut html_id, &mut stack, html_tag_idx)?;
                        for (k, v) in attributes {
                            if new_element && k == "is" {
                                tree.initialize_is_value(html, v.encode_utf16().collect())?;
                            }
                            if !tree.has_attribute(html, &k)? {
                                tree.set_parser_attribute(html, None, &k, &v)?;
                            }
                        }
                        continue;
                    }
                    if name == "head" && body_id.is_none() {
                        let new_element = head_id.is_none();
                        let head = ensure_head(
                            tree,
                            &mut html_id,
                            &mut head_id,
                            &mut stack,
                            html_tag_idx,
                        )?;
                        for (k, v) in attributes {
                            if new_element && k == "is" {
                                tree.initialize_is_value(head, v.encode_utf16().collect())?;
                            }
                            if !tree.has_attribute(head, &k)? {
                                tree.set_parser_attribute(head, None, &k, &v)?;
                            }
                        }
                        if !stack.iter().any(|e| e.id == head) {
                            stack.push(StackEntry {
                                id: head,
                                tag_index: head_tag_idx,
                                namespace: ParserNamespace::Html,
                            });
                        }
                        continue;
                    }
                    if name == "body" {
                        frameset_ok = false;
                        let new_element = body_id.is_none();
                        let body = ensure_body(
                            tree,
                            &mut html_id,
                            &mut head_id,
                            &mut body_id,
                            &mut stack,
                            html_tag_idx,
                            body_tag_idx,
                        )?;
                        for (k, v) in attributes {
                            if new_element && k == "is" {
                                tree.initialize_is_value(body, v.encode_utf16().collect())?;
                            }
                            if !tree.has_attribute(body, &k)? {
                                tree.set_parser_attribute(body, None, &k, &v)?;
                            }
                        }
                        continue;
                    }
                    if body_id.is_none() && is_head_tag(&name) {
                        let head = ensure_head(
                            tree,
                            &mut html_id,
                            &mut head_id,
                            &mut stack,
                            html_tag_idx,
                        )?;
                        if !stack.iter().any(|e| e.id == head) {
                            stack.push(StackEntry {
                                id: head,
                                tag_index: head_tag_idx,
                                namespace: ParserNamespace::Html,
                            });
                        }
                    } else if body_id.is_none() && name != "frameset" {
                        frameset_ok = true;
                        ensure_body(
                            tree,
                            &mut html_id,
                            &mut head_id,
                            &mut body_id,
                            &mut stack,
                            html_tag_idx,
                            body_tag_idx,
                        )?;
                    }
                }

                // Implicit end-tag rules in HTML namespace
                let mut current_ns = stack.last().map_or(ParserNamespace::Html, |e| e.namespace);
                if current_ns != ParserNamespace::Html {
                    let top = stack.last().unwrap();
                    if html_integration_point(top, &tag_names, tree, fragment_ctx)
                        || (math_text_point(top, &tag_names)
                            && !matches!(name.as_str(), "mglyph" | "malignmark"))
                        || (current_ns == ParserNamespace::Math
                            && tag_names[top.tag_index] == "annotation-xml"
                            && name == "svg")
                    {
                        current_ns = ParserNamespace::Html;
                    } else if matches!(
                        name.as_str(),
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
                    ) || (name == "font"
                        && attributes
                            .iter()
                            .any(|(k, _)| matches!(k.as_str(), "color" | "face" | "size")))
                    {
                        leave_foreign_content(&mut stack, &tag_names, tree, fragment_ctx);
                        current_ns = ParserNamespace::Html;
                    }
                }
                let html_form = current_ns == ParserNamespace::Html && name == "form";
                if html_form
                    && stack.last().is_some_and(|e| {
                        e.namespace == ParserNamespace::Html && tag_names[e.tag_index] == "colgroup"
                    })
                {
                    if stack.len() == 1 {
                        continue;
                    }
                    stack.pop();
                }
                let table_form = html_form
                    && stack
                        .iter()
                        .rev()
                        .find_map(|entry| {
                            if entry.namespace != ParserNamespace::Html {
                                return None;
                            }
                            match tag_names[entry.tag_index].as_ref() {
                                "table" | "tr" | "tbody" | "thead" | "tfoot" => Some(true),
                                "td" | "th" | "caption" | "template" | "html" => Some(false),
                                _ => None,
                            }
                        })
                        .unwrap_or(false);
                if html_form
                    && ((templates.is_empty() && form.is_some())
                        || (table_form && !templates.is_empty()))
                {
                    continue;
                }
                if current_ns == ParserNamespace::Html {
                    if !templates.is_empty()
                        && matches!(name.as_str(), "html" | "head" | "body" | "frameset")
                    {
                        continue;
                    }
                    // In a fragment there is no body on the stack to merge attributes into.
                    if is_fragment
                        && matches!(name.as_str(), "html" | "head" | "body")
                        && !html_root_context
                    {
                        continue;
                    }
                    if name == "frame" {
                        continue;
                    }
                    if name == "frameset" {
                        if !document_structure || (!frameset_ok && body_id.is_some()) {
                            continue;
                        }
                        let parent = ensure_html(tree, &mut html_id, &mut stack, html_tag_idx)?;
                        ensure_head(tree, &mut html_id, &mut head_id, &mut stack, html_tag_idx)?;
                        if let Some(body) = body_id {
                            tree.remove(body)?;
                        }
                        let outer = append_frameset_element(tree, parent, name, attributes)?;
                        parse_frameset(tree, &mut tokens, vec![parent, outer], is_fragment)?;
                        if let Some(ids) = scripts {
                            ids.retain(|&id| tree.contains(parent, id));
                        }
                        return Ok(None);
                    }
                    if matches!(name.as_str(), "li" | "dt" | "dd") {
                        let targets: &[&str] = if name == "li" { &["li"] } else { &["dt", "dd"] };
                        close_open_element_before_list(&mut stack, &tag_names, targets);
                    }
                    if !table_form
                        && closes_paragraph(&name)
                        && (name != "table"
                            || fragment_mode.unwrap_or_else(|| tree.mode()) != DocumentMode::Quirks)
                        && let Some(pos) = stack.iter().rposition(|e| {
                            e.tag_index == p_tag_idx && e.namespace == ParserNamespace::Html
                        })
                        && pos != 0
                        && !stack[pos + 1..]
                            .iter()
                            .any(|e| scope_boundary(e, &tag_names, &["button"]))
                    {
                        stack.truncate(pos);
                    }
                    match name.as_str() {
                        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                            close_top_if(&mut stack, &tag_names, HEADINGS);
                        }
                        "button" => {
                            frameset_ok = false;
                            if let Some(pos) = in_scope(&stack, &tag_names, &["button"], &[]) {
                                stack.truncate(pos);
                            }
                        }
                        "rb" | "rp" | "rt" | "rtc" => {
                            if in_scope(&stack, &tag_names, &["ruby"], &[]).is_some() {
                                let keep_rtc = matches!(name.as_str(), "rp" | "rt");
                                while stack.len() > 1
                                    && stack.last().is_some_and(|e| {
                                        let tag = tag_names[e.tag_index].as_ref();
                                        e.namespace == ParserNamespace::Html
                                            && matches!(
                                                tag,
                                                "dd" | "dt"
                                                    | "li"
                                                    | "option"
                                                    | "optgroup"
                                                    | "p"
                                                    | "rb"
                                                    | "rp"
                                                    | "rt"
                                                    | "rtc"
                                            )
                                            && !(keep_rtc && tag == "rtc")
                                    })
                                {
                                    stack.pop();
                                }
                            }
                        }
                        "li" | "dt" | "dd" | "pre" | "listing" | "applet" | "marquee"
                        | "object" | "table" | "area" | "br" | "embed" | "img" | "image"
                        | "keygen" | "wbr" | "hr" | "textarea" | "xmp" | "iframe" | "select"
                        | "template" => {
                            frameset_ok = false;
                        }
                        "input" if frameset_ok => {
                            frameset_ok = attributes
                                .iter()
                                .any(|(k, v)| k == "type" && v.eq_ignore_ascii_case("hidden"));
                        }
                        "option" => close_top_if(&mut stack, &tag_names, &["option"]),
                        "optgroup" => {
                            close_top_if(&mut stack, &tag_names, &["option"]);
                            close_top_if(&mut stack, &tag_names, &["optgroup"]);
                        }
                        "tr" => {
                            close_table_to_context(
                                &mut stack,
                                &tag_names,
                                &["tbody", "thead", "tfoot", "table", "template", "html"],
                            );
                            if stack
                                .last()
                                .is_some_and(|e| tag_names[e.tag_index] == "table")
                            {
                                let table_id = stack.last().unwrap().id;
                                let tbody = tree.create_element("tbody")?;
                                tree.append(table_id, tbody)?;
                                stack.push(StackEntry {
                                    id: tbody,
                                    tag_index: tbody_tag_idx,
                                    namespace: ParserNamespace::Html,
                                });
                            }
                        }
                        "td" | "th" => {
                            close_table_to_context(
                                &mut stack,
                                &tag_names,
                                &["tr", "table", "template", "html"],
                            );
                            if stack.last().is_some_and(|e| {
                                matches!(
                                    tag_names[e.tag_index].as_ref(),
                                    "table" | "tbody" | "thead" | "tfoot"
                                )
                            }) {
                                if tag_names[stack.last().unwrap().tag_index] == "table" {
                                    let table_id = stack.last().unwrap().id;
                                    let tbody = tree.create_element("tbody")?;
                                    tree.append(table_id, tbody)?;
                                    stack.push(StackEntry {
                                        id: tbody,
                                        tag_index: tbody_tag_idx,
                                        namespace: ParserNamespace::Html,
                                    });
                                }
                                let parent_id = stack.last().unwrap().id;
                                let tr = tree.create_element("tr")?;
                                tree.append(parent_id, tr)?;
                                let tr_idx = intern_tag(&mut tag_names, "tr");
                                stack.push(StackEntry {
                                    id: tr,
                                    tag_index: tr_idx,
                                    namespace: ParserNamespace::Html,
                                });
                            }
                        }
                        "tbody" | "thead" | "tfoot" => {
                            close_table_to_context(
                                &mut stack,
                                &tag_names,
                                &["table", "template", "html"],
                            );
                        }
                        _ => {}
                    }
                }

                let element_ns = if current_ns == ParserNamespace::Html {
                    match name.as_str() {
                        "svg" => ParserNamespace::Svg,
                        "math" => ParserNamespace::Math,
                        _ => ParserNamespace::Html,
                    }
                } else {
                    current_ns
                };

                let is_foster_candidate = || {
                    !table_form && !matches!(
                        name.as_str(),
                        "thead"
                            | "tbody"
                            | "tfoot"
                            | "tr"
                            | "td"
                            | "th"
                            | "caption"
                            | "colgroup"
                            | "col"
                            | "script"
                            | "style"
                            | "template"
                    )
                };
                let (parent_id, before_id) = resolve_insertion_location(
                    tree,
                    doc,
                    &stack[scope..],
                    &tag_names,
                    is_foster_candidate,
                )?;

                let mut local = name;
                if element_ns == ParserNamespace::Svg {
                    adjust_svg_tag_name(&mut local);
                }
                let adjusted_tag = local.as_str();
                ignore_next_lf = element_ns == ParserNamespace::Html
                    && matches!(adjusted_tag, "pre" | "listing" | "textarea");

                let effective_void = (element_ns == ParserNamespace::Html
                    && is_void_tag(adjusted_tag))
                    || (element_ns != ParserNamespace::Html && self_closing);
                let tag_index = if !effective_void && !table_form {
                    if element_ns == ParserNamespace::Html && adjusted_tag == "template" {
                        templates.push(stack.len());
                    }
                    Some(intern_tag(&mut tag_names, adjusted_tag))
                } else {
                    None
                };
                let mut deferred_shadow = false;
                if shadows != ShadowParsing::Disabled
                    && element_ns == ParserNamespace::Html
                    && adjusted_tag == "template"
                    && let Some((_, mode)) = attributes.iter().find(|(k, _)| k == "shadowrootmode")
                    && (mode.eq_ignore_ascii_case("open") || mode.eq_ignore_ascii_case("closed"))
                {
                    let parent = tree.get(parent_id)?;
                    if parent.is_html_element()
                        && tree.shadow_options(parent_id).is_none()
                        && (matches!(
                            parent.tag_name.as_str(),
                            "article"
                                | "aside"
                                | "blockquote"
                                | "body"
                                | "div"
                                | "footer"
                                | "h1"
                                | "h2"
                                | "h3"
                                | "h4"
                                | "h5"
                                | "h6"
                                | "header"
                                | "main"
                                | "nav"
                                | "p"
                                | "section"
                                | "span"
                        ) || crate::tree::valid_custom_element_name(&parent.tag_name))
                    {
                        if shadows == ShadowParsing::DeferToLoader
                            && tree.node_document(parent_id) == doc
                        {
                            // The main loader interleaves these template tokens with scripts.
                            // A preceding script may have defined the host or attached a root.
                            deferred_shadow = true;
                        } else {
                            let has = |name| attributes.iter().any(|(k, _)| k == name);
                            tree.attach_shadow_root(
                                parent_id,
                                crate::tree::ShadowRootOptions {
                                    closed: mode.eq_ignore_ascii_case("closed"),
                                    delegates_focus: has("shadowrootdelegatesfocus"),
                                    serializable: has("shadowrootserializable"),
                                    clonable: has("shadowrootclonable"),
                                    scoped_registry: has("shadowrootcustomelementregistry"),
                                    manual_slots: attributes.iter().any(|(k, v)| {
                                        k == "shadowrootslotassignment"
                                            && v.eq_ignore_ascii_case("manual")
                                    }),
                                },
                            )?;
                            tree.pending_shadow_roots.push(parent_id);
                            stack.push(StackEntry {
                                id: parent_id,
                                tag_index: tag_index.unwrap(),
                                namespace: ParserNamespace::Html,
                            });
                            continue;
                        }
                    }
                }
                let is_input = element_ns == ParserNamespace::Html && adjusted_tag == "input";
                let parser_owner = form.filter(|&owner| {
                    !is_fragment
                        && templates.is_empty()
                        && element_ns == ParserNamespace::Html
                        && (resumed
                            || form_stack_slot
                                .and_then(|i| stack.get(i))
                                .is_none_or(|e| e.id != owner))
                        && (is_input
                            || adjusted_tag == "img"
                            || crate::is_form_associated_tag(adjusted_tag))
                        && (adjusted_tag == "img"
                            || !attributes.iter().any(|(name, _)| name == "form"))
                });
                let is_script = adjusted_tag == "script";
                let iframe = collect_csp && element_ns == ParserNamespace::Html && adjusted_tag == "iframe" && templates.is_empty();
                let style_link = collect_csp && adjusted_tag == "link" && templates.is_empty();
                let policy_meta =
                    collect_csp && element_ns == ParserNamespace::Html && adjusted_tag == "meta";
                if element_ns == ParserNamespace::Html
                    && is_html_text_tag(adjusted_tag)
                    && (scripting || adjusted_tag != "noscript")
                {
                    tokens.text_tag = Some(local.clone());
                }
                let el_id = tree.create_element_in(
                    tree.node_document(parent_id),
                    Some(match element_ns {
                        ParserNamespace::Html => HTML_NAMESPACE,
                        ParserNamespace::Svg => SVG_NAMESPACE,
                        ParserNamespace::Math => MATHML_NAMESPACE,
                    }),
                    None,
                    local,
                )?;
                if deferred_shadow {
                    deferred_contents.insert(tree.template_content(el_id)?.unwrap());
                    step = Some(el_id);
                }
                if is_script {
                    if matches!(element_ns, ParserNamespace::Html | ParserNamespace::Svg)
                        && is_fragment
                        && scripts.is_none()
                    {
                        tree.set_force_async(el_id, false)?;
                    } else if element_ns == ParserNamespace::Svg && self_closing {
                        step = Some(el_id);
                    }
                }
                if !is_fragment && is_script {
                    let span = &source[last..tokens.pos];
                    let mut breaks = span.match_indices('\n');
                    if let Some((at, _)) = breaks.next_back() {
                        line += 1 + breaks.count();
                        column = 1 + utf16_code_units(&span[at + 1..]);
                    } else {
                        column += utf16_code_units(span);
                    }
                    last = tokens.pos;
                    tree.script_starts.push((el_id, (line, column)));
                }
                if is_input {
                    if let Some((_, value)) = attributes.iter().find(|(k, _)| k == "is") {
                        tree.initialize_is_value(el_id, value.encode_utf16().collect())?;
                    }
                    tree.initialize_parsed_input(el_id, attributes)?;
                } else {
                    for (attr_k, attr_v) in attributes {
                        let final_k = if element_ns == ParserNamespace::Svg {
                            adjust_svg_attr_name(&attr_k)
                        } else if element_ns == ParserNamespace::Math && attr_k == "definitionurl" {
                            "definitionURL"
                        } else {
                            attr_k.as_str()
                        };
                        let namespace = if element_ns == ParserNamespace::Html {
                            None
                        } else {
                            crate::foreign_attribute_namespace(final_k)
                                .map(|attr| attr.namespace_uri)
                        };
                        if element_ns == ParserNamespace::Html && final_k == "is" {
                            tree.initialize_is_value(el_id, attr_v.encode_utf16().collect())?;
                        }
                        tree.set_parser_attribute(el_id, namespace, final_k, &attr_v)?;
                    }
                }
                if html_form && templates.is_empty() {
                    form = Some(el_id);
                    form_stack_slot = (!table_form).then_some(stack.len());
                } else if let Some(owner) = parser_owner {
                    if resumed {
                        tree.associate_with_parser_form(el_id, owner, parent_id)?;
                    } else {
                        tree.parser_form_owners.insert(el_id, owner);
                    }
                }
                if shadow_target == Some(parent_id) {
                    tree.insert_shadow_child(parent_id, el_id, before_id)?;
                } else {
                    insert_parser_element(tree, parent_id, el_id, before_id)?;
                }
                if iframe && tree.get(el_id)?.is_initial_blank_iframe() {
                    step = Some(el_id);
                }
                if style_link && tree.get(el_id)?.stylesheet_href().is_some() {
                    step = Some(el_id);
                }
                if policy_meta
                    && head_id.is_some_and(|head| tree.contains(head, el_id))
                    && tree
                        .get(el_id)?
                        .get_attribute("http-equiv")
                        .is_some_and(|v| v.eq_ignore_ascii_case("content-security-policy"))
                {
                    step = Some(el_id);
                }
                if let Some(tag_index) = tag_index {
                    stack.push(StackEntry {
                        id: el_id,
                        tag_index,
                        namespace: element_ns,
                    });
                }
            }
            HtmlToken::EndTag { name } => {
                if name == "form"
                    && stack
                        .iter()
                        .rev()
                        .find_map(|e| {
                            if e.namespace == ParserNamespace::Html {
                                Some(true)
                            } else if tag_names[e.tag_index] == "form" {
                                Some(false)
                            } else {
                                None
                            }
                        })
                        .unwrap_or(false)
                {
                    let template = !templates.is_empty();
                    let pointer = if template { None } else { form.take() };
                    if let Some(pos) = in_scope(&stack, &tag_names, &["form"], &[])
                        && (template || Some(stack[pos].id) == pointer)
                    {
                        if template {
                            stack.truncate(pos);
                        } else {
                            while stack.last().is_some_and(|e| {
                                e.namespace == ParserNamespace::Html
                                    && matches!(
                                        tag_names[e.tag_index].as_ref(),
                                        "dd" | "dt"
                                            | "li"
                                            | "optgroup"
                                            | "option"
                                            | "p"
                                            | "rb"
                                            | "rp"
                                            | "rt"
                                            | "rtc"
                                    )
                            }) {
                                stack.pop();
                            }
                            stack.remove(pos);
                        }
                    }
                    continue;
                }
                // A matching current element needs no scope search. Scripts and
                // templates still have work to do when their end tag is seen.
                if stack.len() > 1
                    && !matches!(
                        name.as_str(),
                        "script" | "template" | "br" | "body" | "html" | "form"
                    )
                    && stack.last().is_some_and(|e| tag_names[e.tag_index] == name)
                {
                    stack.pop();
                    trailing_comment_parent = None;
                    continue;
                }
                if document_structure
                    && body_id.is_none()
                    && templates.is_empty()
                    && stack
                        .last()
                        .is_none_or(|e| matches!(tag_names[e.tag_index].as_ref(), "html" | "head"))
                {
                    if !seen_doctype {
                        seen_doctype = true;
                        tree.set_document_mode(doc, DocumentMode::Quirks);
                    }
                    match name.as_str() {
                        "head" => {
                            ensure_head(
                                tree,
                                &mut html_id,
                                &mut head_id,
                                &mut stack,
                                html_tag_idx,
                            )?;
                            if stack.last().is_some_and(|e| Some(e.id) == head_id) {
                                stack.pop();
                            }
                            continue;
                        }
                        "body" | "html" | "br" => {
                            ensure_body(
                                tree,
                                &mut html_id,
                                &mut head_id,
                                &mut body_id,
                                &mut stack,
                                html_tag_idx,
                                body_tag_idx,
                            )?;
                        }
                        _ => continue,
                    }
                }
                // The after-body modes change the insertion point for comments,
                // but leave the open elements in place for subsequent text.
                if !is_fragment
                    && templates.is_empty()
                    && matches!(name.as_str(), "body" | "html")
                    && stack
                        .last()
                        .is_some_and(|e| e.namespace == ParserNamespace::Html)
                {
                    if in_scope(&stack, &tag_names, &["body"], &[]).is_some() {
                        trailing_comment_parent = if name == "html" { Some(doc) } else { html_id };
                    }
                    continue;
                }
                trailing_comment_parent = None;
                if matches!(name.as_str(), "p" | "br")
                    && stack
                        .last()
                        .is_some_and(|e| e.namespace != ParserNamespace::Html)
                {
                    leave_foreign_content(&mut stack, &tag_names, tree, fragment_ctx);
                }
                if name == "br" {
                    frameset_ok = false;
                    let (parent_id, before_id) =
                        resolve_insertion_location(tree, doc, &stack[scope..], &tag_names, || {
                            true
                        })?;
                    let br = tree.create_element("br")?;
                    insert_parser_element(tree, parent_id, br, before_id)?;
                    continue;
                }
                let position =
                    end_tag_position(&stack[scope..], &tag_names, &name).map(|i| scope + i);
                if let Some(pos) = position {
                    if pos > 0 || !is_fragment {
                        if name == "script"
                            && pos + 1 == stack.len()
                            && matches!(
                                stack[pos].namespace,
                                ParserNamespace::Html | ParserNamespace::Svg
                            )
                        {
                            step = Some(stack[pos].id);
                        }
                        if templates.last() == Some(&pos) {
                            templates.pop();
                        }
                        let min_keep = usize::from(!is_fragment && pos == 0);
                        stack.truncate(pos.max(min_keep));
                    }
                } else if name == "p" {
                    let (parent_id, before_id) =
                        resolve_insertion_location(tree, doc, &stack[scope..], &tag_names, || {
                            true
                        })?;
                    let p = tree.create_element("p")?;
                    insert_parser_element(tree, parent_id, p, before_id)?;
                }
            }
        }
        if let Some(id) = step {
            if let Some((_, slot)) = pause.as_mut() {
                if tree.contains(doc, id) {
                    **slot = Some(Checkpoint {
                        tag_names,
                        stack,
                        templates,
                        html_id,
                        head_id,
                        body_id,
                        form,
                        form_stack_slot,
                        seen_doctype,
                        trailing_comment_parent,
                        frameset_ok,
                        last,
                        line,
                        column,
                        pos: tokens.pos,
                        text_tag: tokens.text_tag,
                    });
                    return Ok(Some(id));
                }
            } else if let Some(ids) = scripts.as_deref_mut() {
                ids.push(id);
            }
        }
    }

    if document_structure {
        if !seen_doctype {
            tree.set_document_mode(doc, DocumentMode::Quirks);
        }
        let _ = ensure_html(tree, &mut html_id, &mut stack, html_tag_idx)?;
        let _ = ensure_head(tree, &mut html_id, &mut head_id, &mut stack, html_tag_idx)?;
        let _ = ensure_body(
            tree,
            &mut html_id,
            &mut head_id,
            &mut body_id,
            &mut stack,
            html_tag_idx,
            body_tag_idx,
        )?;
    }
    // Only template contents are parsed into a separate, disconnected fragment.
    if let Some(ids) = scripts
        && !ids.is_empty()
        && tag_names.iter().any(|tag| tag == "template")
    {
        let root = fragment_ctx.map_or(doc, |(fragment, _)| fragment);
        ids.retain(|&id| {
            if tree.contains(root, id) {
                return true;
            }
            if deferred_contents.is_empty() {
                return false;
            }
            let mut top = id;
            while let Ok(Some(parent)) = tree.parent_of(top) {
                top = parent;
            }
            deferred_contents.contains(&top)
        });
    }
    Ok(None)
}

fn append_frameset_element(
    tree: &mut DocumentTree,
    parent: NodeId,
    name: String,
    attributes: Vec<(String, String)>,
) -> Result<NodeId, DomError> {
    let id = tree.create_element_from_parts(Some(HTML_NAMESPACE), None, name)?;
    for (name, value) in attributes {
        if name == "is" {
            tree.initialize_is_value(id, value.encode_utf16().collect())?;
        }
        tree.set_parser_attribute(id, None, &name, &value)?;
    }
    tree.append(parent, id)?;
    Ok(id)
}

// Once the outer frameset is accepted, the parser never returns to the body modes.
fn parse_frameset(
    tree: &mut DocumentTree,
    tokens: &mut HtmlTokenizer<'_>,
    mut stack: Vec<NodeId>,
    fragment: bool,
) -> Result<(), DomError> {
    let root = stack[0];
    let mut after_html = false;
    let mut noframes = false;
    while let Some(token) = tokens.next(|| false) {
        let parent = *stack.last().unwrap();
        let inside = fragment || stack.len() > 1;
        match token {
            HtmlToken::Text(mut data) => {
                if !noframes {
                    data.retain(|c| c.is_ascii_whitespace());
                }
                if !data.is_empty() {
                    tree.insert_parser_text(parent, None, data)?;
                }
            }
            HtmlToken::Comment(data) => {
                let id = tree.create_comment(&data)?;
                tree.append(
                    if after_html {
                        tree.node_document(root)
                    } else {
                        parent
                    },
                    id,
                )?;
            }
            HtmlToken::ProcessingInstruction { target, data } => {
                let id = tree.create_processing_instruction(&target, &data)?;
                tree.append(
                    if after_html {
                        tree.node_document(root)
                    } else {
                        parent
                    },
                    id,
                )?;
            }
            HtmlToken::StartTag {
                name, attributes, ..
            } => match name.as_str() {
                "html" if !fragment => {
                    for (k, v) in attributes {
                        if !tree.has_attribute(root, &k)? {
                            tree.set_parser_attribute(root, None, &k, &v)?;
                        }
                    }
                }
                "frameset" | "frame" | "noframes" if inside || name == "noframes" => {
                    let push = name != "frame";
                    noframes = name == "noframes";
                    if noframes {
                        tokens.text_tag = Some(name.clone());
                    }
                    let id = append_frameset_element(tree, parent, name, attributes)?;
                    if push {
                        stack.push(id);
                    }
                }
                _ => {}
            },
            HtmlToken::EndTag { name } if name == "noframes" && noframes => {
                stack.pop();
                noframes = false;
            }
            HtmlToken::EndTag { name } if name == "frameset" && inside && stack.len() > 1 => {
                stack.pop();
            }
            HtmlToken::EndTag { name } if name == "html" && !inside && !fragment => {
                after_html = true;
            }
            _ => {}
        }
    }
    Ok(())
}

fn insertion_target(tree: &DocumentTree, top: &StackEntry, tag: &str) -> Result<NodeId, DomError> {
    if tag == "template" && top.namespace == ParserNamespace::Html {
        return Ok(tree.template_content(top.id)?.unwrap_or(top.id));
    }
    Ok(top.id)
}

fn insert_parser_element(
    tree: &mut DocumentTree,
    parent: NodeId,
    element: NodeId,
    before: Option<NodeId>,
) -> Result<(), DomError> {
    match tree.insert(parent, element, before) {
        Ok(_) => Ok(()),
        // Script can turn an open table into a document element. A fostered
        // sibling cannot be inserted there, but stays on the parser stack.
        Err(DomError::HierarchyRequest(_)) if tree.get(parent)?.kind == NodeKind::Document => {
            tree.set_node_document(element, parent)
        }
        Err(error) => Err(error),
    }
}

fn resolve_insertion_location(
    tree: &DocumentTree,
    doc: NodeId,
    stack: &[StackEntry],
    tag_names: &[Cow<'_, str>],
    allow_foster: impl FnOnce() -> bool,
) -> Result<(NodeId, Option<NodeId>), DomError> {
    let Some(top) = stack.last() else {
        return Ok((doc, None));
    };
    let top_tag = tag_names[top.tag_index].as_ref();
    if matches!(top_tag, "table" | "tbody" | "thead" | "tfoot" | "tr")
        && top.namespace == ParserNamespace::Html
        && allow_foster()
        && let Some(table_idx) = stack.iter().rposition(|e| {
            e.namespace == ParserNamespace::Html && tag_names[e.tag_index] == "table"
        })
    {
        let table_id = stack[table_idx].id;
        if let Some(parent_id) = tree.parent_of(table_id)? {
            if let Some(content) = tree.get(parent_id)?.template_content {
                return Ok((content, None));
            }
            return Ok((parent_id, Some(table_id)));
        }
        if table_idx != 0 {
            let previous = &stack[table_idx - 1];
            return Ok((
                insertion_target(tree, previous, &tag_names[previous.tag_index])?,
                None,
            ));
        }
    }
    Ok((insertion_target(tree, top, top_tag)?, None))
}

fn math_text_point(entry: &StackEntry, names: &[Cow<'_, str>]) -> bool {
    entry.namespace == ParserNamespace::Math
        && matches!(
            names[entry.tag_index].as_ref(),
            "mi" | "mo" | "mn" | "ms" | "mtext"
        )
}

fn html_integration_point(
    entry: &StackEntry,
    names: &[Cow<'_, str>],
    tree: &DocumentTree,
    fragment_ctx: Option<(NodeId, NodeId)>,
) -> bool {
    let tag = names[entry.tag_index].as_ref();
    if entry.namespace == ParserNamespace::Svg {
        return matches!(tag, "foreignObject" | "desc" | "title");
    }
    if entry.namespace == ParserNamespace::Math && tag == "annotation-xml" {
        let id = fragment_ctx
            .filter(|c| c.0 == entry.id)
            .map_or(entry.id, |c| c.1);
        return tree
            .get(id)
            .ok()
            .and_then(|n| n.get_attribute("encoding"))
            .is_some_and(|v| {
                v.eq_ignore_ascii_case("text/html")
                    || v.eq_ignore_ascii_case("application/xhtml+xml")
            });
    }
    false
}

fn leave_foreign_content(
    stack: &mut Vec<StackEntry>,
    names: &[Cow<'_, str>],
    tree: &DocumentTree,
    fragment_ctx: Option<(NodeId, NodeId)>,
) {
    while stack.len() > 1
        && stack.last().is_some_and(|e| {
            e.namespace != ParserNamespace::Html
                && !math_text_point(e, names)
                && !html_integration_point(e, names, tree, fragment_ctx)
        })
    {
        stack.pop();
    }
}

fn end_tag_position(stack: &[StackEntry], names: &[Cow<'_, str>], name: &str) -> Option<usize> {
    for (idx, entry) in stack.iter().enumerate().rev() {
        if entry.namespace == ParserNamespace::Html {
            break;
        }
        if names[entry.tag_index].eq_ignore_ascii_case(name) {
            return Some(idx);
        }
    }
    match name {
        "p" => in_scope(stack, names, &["p"], &["button"]),
        "li" => in_scope(stack, names, &["li"], &["ul", "ol"]),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => in_scope(stack, names, HEADINGS, &[]),
        "address" | "article" | "aside" | "blockquote" | "button" | "center" | "dd" | "details"
        | "dialog" | "dir" | "div" | "dl" | "dt" | "fieldset" | "figcaption" | "figure"
        | "footer" | "header" | "hgroup" | "listing" | "main" | "menu" | "nav" | "ol" | "pre"
        | "search" | "section" | "select" | "summary" | "ul" | "applet" | "marquee" | "object" => {
            in_scope(stack, names, &[name], &[])
        }
        // These elements have their own end-tag rules, not the generic special-element barrier.
        "a" | "b" | "big" | "code" | "em" | "font" | "i" | "nobr" | "s" | "small" | "strike"
        | "strong" | "tt" | "u" | "html" | "body" | "head" | "form" | "template" | "table"
        | "tr" | "td" | "th" | "tbody" | "tfoot" | "thead" | "caption" | "colgroup" | "option"
        | "optgroup" => stack
            .iter()
            .rposition(|e| e.namespace == ParserNamespace::Html && names[e.tag_index] == name),
        _ => {
            for (idx, entry) in stack.iter().enumerate().rev() {
                let tag = names[entry.tag_index].as_ref();
                if entry.namespace == ParserNamespace::Html {
                    if tag == name {
                        return Some(idx);
                    }
                    if special_html_tag(tag) {
                        break;
                    }
                } else if foreign_scope_boundary(entry, names) {
                    break;
                }
            }
            None
        }
    }
}

fn foreign_scope_boundary(entry: &StackEntry, names: &[Cow<'_, str>]) -> bool {
    let tag = names[entry.tag_index].as_ref();
    math_text_point(entry, names)
        || (entry.namespace == ParserNamespace::Math && tag == "annotation-xml")
        || (entry.namespace == ParserNamespace::Svg
            && matches!(tag, "foreignObject" | "desc" | "title"))
}

fn in_scope<const N: usize, const M: usize>(
    stack: &[StackEntry],
    names: &[Cow<'_, str>],
    targets: &[&str; N],
    extra: &[&str; M],
) -> Option<usize> {
    for idx in (1..stack.len()).rev() {
        let entry = &stack[idx];
        let tag = names[entry.tag_index].as_ref();
        if entry.namespace == ParserNamespace::Html && targets.contains(&tag) {
            return Some(idx);
        }
        if scope_boundary(entry, names, extra) {
            break;
        }
    }
    None
}

fn scope_boundary<const M: usize>(
    entry: &StackEntry,
    names: &[Cow<'_, str>],
    extra: &[&str; M],
) -> bool {
    if entry.namespace != ParserNamespace::Html {
        return foreign_scope_boundary(entry, names);
    }
    let tag = names[entry.tag_index].as_ref();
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
    ) || extra.contains(&tag)
}

fn special_html_tag(tag: &str) -> bool {
    (tag != "dialog" && closes_paragraph(tag))
        || matches!(
            tag,
            "applet"
                | "area"
                | "base"
                | "basefont"
                | "bgsound"
                | "body"
                | "br"
                | "button"
                | "caption"
                | "col"
                | "colgroup"
                | "embed"
                | "frame"
                | "frameset"
                | "head"
                | "html"
                | "iframe"
                | "img"
                | "input"
                | "link"
                | "marquee"
                | "meta"
                | "noembed"
                | "noframes"
                | "noscript"
                | "object"
                | "param"
                | "script"
                | "select"
                | "source"
                | "style"
                | "tbody"
                | "td"
                | "template"
                | "textarea"
                | "tfoot"
                | "th"
                | "thead"
                | "title"
                | "tr"
                | "track"
                | "wbr"
        )
}

fn close_open_element_before_list(
    stack: &mut Vec<StackEntry>,
    names: &[Cow<'_, str>],
    targets: &[&str],
) {
    for idx in (1..stack.len()).rev() {
        let entry = &stack[idx];
        let tag = names[entry.tag_index].as_ref();
        if entry.namespace == ParserNamespace::Html {
            if targets.contains(&tag) {
                stack.truncate(idx);
                return;
            }
            if !matches!(tag, "address" | "div" | "p") && special_html_tag(tag) {
                return;
            }
        } else if foreign_scope_boundary(entry, names) {
            return;
        }
    }
}

fn close_top_if(stack: &mut Vec<StackEntry>, tag_names: &[Cow<'_, str>], targets: &[&str]) {
    if stack.len() > 1
        && let Some(top) = stack.last()
        && top.namespace == ParserNamespace::Html
        && targets.contains(&tag_names[top.tag_index].as_ref())
    {
        stack.pop();
    }
}

fn close_table_to_context(
    stack: &mut Vec<StackEntry>,
    tag_names: &[Cow<'_, str>],
    contexts: &[&str],
) {
    while stack.len() > 1 {
        let top_tag = tag_names[stack.last().unwrap().tag_index].as_ref();
        if contexts.contains(&top_tag) {
            break;
        }
        stack.pop();
    }
}

/// HTML can contain unpaired UTF-16 surrogates from DOM CharacterData.
pub enum SerializedHtml {
    Utf8(String),
    Utf16(Vec<u16>),
}

#[derive(Default)]
pub(crate) struct MarkupOutput {
    chunk: String,
    wide: Option<Vec<u16>>,
    remaining: usize,
}

fn output_limit() -> DomError {
    DomError::ResourceLimit("Markup serialization output limit exceeded".to_owned())
}

fn html_entity(code: u32, attribute: bool) -> Option<&'static str> {
    match char::from_u32(code)? {
        '&' => Some("&amp;"),
        '<' => Some("&lt;"),
        '>' => Some("&gt;"),
        '"' if attribute => Some("&quot;"),
        '\u{00a0}' => Some("&nbsp;"),
        _ => None,
    }
}

impl MarkupOutput {
    pub(crate) fn new(remaining: usize) -> Self {
        Self {
            remaining,
            ..Default::default()
        }
    }

    pub(crate) fn finish(self) -> SerializedHtml {
        if let Some(mut units) = self.wide {
            units.extend(self.chunk.encode_utf16());
            SerializedHtml::Utf16(units)
        } else {
            SerializedHtml::Utf8(self.chunk)
        }
    }

    // Delimiters are ASCII; charge all three pieces before writing the tag.
    #[inline]
    pub(crate) fn wrapped(
        &mut self,
        before: &'static str,
        name: &str,
        after: &'static str,
    ) -> Result<(), DomError> {
        self.remaining = self
            .remaining
            .checked_sub(before.len() + utf16_code_units(name) + after.len())
            .ok_or_else(output_limit)?;
        let size = before.len() + name.len() + after.len();
        // A start tag is usually followed by attributes, children or an end tag.
        if self.chunk.capacity() == 0 {
            self.chunk.reserve(size + self.remaining.min(64));
        } else {
            self.chunk.reserve(size);
        }
        self.chunk.push_str(before);
        self.chunk.push_str(name);
        self.chunk.push_str(after);
        Ok(())
    }

    pub(crate) fn raw_units(&mut self, units: &[u16]) -> Result<(), DomError> {
        self.wide_data(units, true, false)
    }

    #[inline]
    pub(crate) fn append(&mut self, text: &str) -> Result<(), DomError> {
        self.remaining = self
            .remaining
            .checked_sub(utf16_code_units(text))
            .ok_or_else(output_limit)?;
        self.chunk.push_str(text);
        Ok(())
    }

    fn escaped(&mut self, data: &str, attribute: bool) -> Result<(), DomError> {
        // Most text has no markup. Copy its initial literal run in one go.
        let first = data
            .bytes()
            .position(|b| matches!(b, b'&' | b'<' | b'>' | 0xc2) || (attribute && b == b'"'));
        let Some(first) = first else {
            return self.append(data);
        };
        let tail = &data[first..];
        // Six ASCII units is the longest escape. Only preflight the exact
        // length when the worst case would exceed the remaining budget.
        if data.len() > self.remaining / 6 {
            let mut budget = self.remaining;
            for ch in data.chars() {
                let size = html_entity(ch as u32, attribute).map_or(ch.len_utf16(), str::len);
                budget = budget.checked_sub(size).ok_or_else(output_limit)?;
            }
        }
        let mut bytes = Vec::with_capacity(data.len());
        bytes.extend_from_slice(&data.as_bytes()[..first]);
        let mut iter = tail.bytes().peekable();
        while let Some(byte) = iter.next() {
            match byte {
                b'&' => bytes.extend_from_slice(b"&amp;"),
                b'<' => bytes.extend_from_slice(b"&lt;"),
                b'>' => bytes.extend_from_slice(b"&gt;"),
                b'"' if attribute => bytes.extend_from_slice(b"&quot;"),
                0xc2 if iter.next_if_eq(&0xa0).is_some() => bytes.extend_from_slice(b"&nbsp;"),
                _ => bytes.push(byte),
            }
        }
        let escaped = String::from_utf8(bytes).expect("escaping preserves UTF-8");
        self.remaining -= utf16_code_units(&escaped);
        if self.chunk.is_empty() {
            self.chunk = escaped;
        } else {
            self.chunk.push_str(&escaped);
        }
        Ok(())
    }

    fn data(
        &mut self,
        tree: &DocumentTree,
        id: NodeId,
        data: &str,
        raw: bool,
    ) -> Result<(), DomError> {
        let Some(units) = tree.unpaired_data(id) else {
            return if raw {
                self.append(data)
            } else {
                self.escaped(data, false)
            };
        };
        self.wide_data(units, raw, false)
    }

    fn wide_data(&mut self, units: &[u16], raw: bool, attribute: bool) -> Result<(), DomError> {
        self.remaining = self
            .remaining
            .checked_sub(units.len())
            .ok_or_else(output_limit)?;
        let wide = self.wide.get_or_insert_with(Vec::new);
        wide.extend(self.chunk.encode_utf16());
        self.chunk.clear();
        if raw {
            wide.extend_from_slice(units);
        } else {
            for &unit in units {
                let Some(entity) = html_entity(unit.into(), attribute) else {
                    wide.push(unit);
                    continue;
                };
                self.remaining = self
                    .remaining
                    .checked_sub(entity.len() - 1)
                    .ok_or_else(output_limit)?;
                wide.extend(entity.bytes().map(u16::from));
            }
        }
        Ok(())
    }
}

pub fn serialize_html(
    tree: &DocumentTree,
    root_id: NodeId,
    include_self: bool,
    max_code_units: Option<usize>,
) -> Result<String, DomError> {
    Ok(
        match serialize_html_dom_string(tree, root_id, include_self, max_code_units)? {
            SerializedHtml::Utf8(text) => text,
            SerializedHtml::Utf16(units) => String::from_utf16_lossy(&units),
        },
    )
}

pub fn serialize_html_dom_string(
    tree: &DocumentTree,
    root_id: NodeId,
    include_self: bool,
    max_code_units: Option<usize>,
) -> Result<SerializedHtml, DomError> {
    serialize_html_with_shadow(
        tree,
        root_id,
        include_self,
        max_code_units,
        false,
        false,
        &[],
    )
}

pub fn serialize_html_with_shadow(
    tree: &DocumentTree,
    root_id: NodeId,
    include_self: bool,
    max_code_units: Option<usize>,
    shadow_contents: bool,
    serializable: bool,
    selected: &[NodeId],
) -> Result<SerializedHtml, DomError> {
    let raw_parent = |node: &crate::DocumentNode| {
        (is_raw_text_tag(&node.tag_name) || node.tag_name == "plaintext")
            && (node.tag_name != "noscript" || tree.node_document(node.id) == tree.root())
            && node.namespace_uri.as_deref() == Some(HTML_NAMESPACE)
    };
    let root = tree.get(root_id)?;
    let mut out =
        MarkupOutput::new(max_code_units.unwrap_or_else(|| tree.limits().max_text_code_units));
    enum Task<'a> {
        Open {
            id: NodeId,
            include: bool,
            raw: bool,
        },
        Close(&'a str),
    }

    let mut pending = vec![Task::Open {
        id: root_id,
        include: include_self,
        raw: include_self
            && root.kind.is_text()
            && root
                .parent
                .and_then(|id| tree.get(id).ok())
                .is_some_and(raw_parent),
    }];

    if shadow_contents {
        pending.clear();
        pending.extend(
            root.children
                .iter()
                .rev()
                .filter(|child| tree.is_shadow_child(**child))
                .map(|&id| Task::Open {
                    id,
                    include: true,
                    raw: false,
                }),
        );
    }

    while let Some(task) = pending.pop() {
        match task {
            Task::Close(tag) => {
                out.wrapped("</", tag, ">")?;
            }
            Task::Open { id, include, raw } => {
                let node = tree.get(id)?;
                match node.kind {
                    NodeKind::Doctype => {
                        if include {
                            let name = node.doctype.as_ref().map_or("", |d| d.name.as_str());
                            out.append("<!DOCTYPE ")?;
                            out.append(name)?;
                            out.append(">")?;
                        }
                    }
                    NodeKind::Text | NodeKind::CData => {
                        if include {
                            out.data(tree, id, &node.data, raw)?;
                        }
                    }
                    NodeKind::ProcessingInstruction => {
                        if include {
                            out.append("<?")?;
                            out.append(&node.tag_name)?;
                            out.append(" ")?;
                            out.data(tree, id, &node.data, true)?;
                            out.append("?>")?;
                        }
                    }
                    NodeKind::Comment => {
                        if include {
                            out.append("<!--")?;
                            out.data(tree, id, &node.data, true)?;
                            out.append("-->")?;
                        }
                    }
                    NodeKind::Element => {
                        let is_void = node.is_html_element() && is_void_tag(&node.tag_name);
                        if include {
                            let tag = match node.namespace_uri.as_deref() {
                                Some(HTML_NAMESPACE | SVG_NAMESPACE | MATHML_NAMESPACE) => {
                                    node.tag_name.as_str()
                                }
                                _ => node.qualified_name(),
                            };
                            out.wrapped("<", tag, "")?;
                            if let Some(value) = tree.is_value(id)
                                && node.attribute_index_ns(None, "is").is_none()
                            {
                                out.append(" is=\"")?;
                                out.wide_data(value, false, true)?;
                                out.append("\"")?;
                            }
                            for (index, (name, val)) in node.attributes.iter().enumerate() {
                                out.append(" ")?;
                                let prefix = match node.attribute_namespace(index) {
                                    Some(crate::XML_NAMESPACE) => Some("xml:"),
                                    Some(crate::XMLNS_NAMESPACE) if name != "xmlns" => {
                                        Some("xmlns:")
                                    }
                                    Some(crate::XLINK_NAMESPACE) => Some("xlink:"),
                                    _ => None,
                                };
                                if let Some(prefix) = prefix {
                                    out.append(prefix)?;
                                    out.append(node.attribute_local_name(index))?;
                                } else {
                                    out.append(name)?;
                                }
                                out.append("=\"")?;
                                if let Some(units) = tree.attribute_unpaired_units(id, index) {
                                    out.wide_data(units, false, true)?;
                                } else {
                                    out.escaped(val, true)?;
                                }
                                out.append("\"")?;
                            }
                            out.append(">")?;
                            if !is_void {
                                pending.push(Task::Close(tag));
                            }
                        }
                        if is_void {
                            continue;
                        }
                        if node.is_html_element()
                            && node.tag_name == "template"
                            && let Some(tpl) = node.template_content
                        {
                            pending.push(Task::Open {
                                id: tpl,
                                include: false,
                                raw: false,
                            });
                            continue;
                        }
                        let raw = raw_parent(node);
                        let shadow = tree.shadow_options(id);
                        for &child in node.children.iter().rev() {
                            if shadow.is_none() || !tree.is_shadow_child(child) {
                                pending.push(Task::Open {
                                    id: child,
                                    include: true,
                                    raw,
                                });
                            }
                        }
                        if let Some(shadow) = shadow
                            && ((serializable && shadow.serializable) || selected.contains(&id))
                        {
                            out.append(if shadow.closed {
                                "<template shadowrootmode=\"closed\""
                            } else {
                                "<template shadowrootmode=\"open\""
                            })?;
                            for (include, attr) in [
                                (shadow.delegates_focus, " shadowrootdelegatesfocus=\"\""),
                                (shadow.serializable, " shadowrootserializable=\"\""),
                                (shadow.manual_slots, " shadowrootslotassignment=\"manual\""),
                                (shadow.clonable, " shadowrootclonable=\"\""),
                                (
                                    shadow.scoped_registry,
                                    " shadowrootcustomelementregistry=\"\"",
                                ),
                            ] {
                                if include {
                                    out.append(attr)?;
                                }
                            }
                            out.append(">")?;
                            pending.push(Task::Close("template"));
                            pending.extend(
                                node.children
                                    .iter()
                                    .rev()
                                    .filter(|child| tree.is_shadow_child(**child))
                                    .map(|&id| Task::Open {
                                        id,
                                        include: true,
                                        raw: false,
                                    }),
                            );
                        }
                    }
                    NodeKind::Document | NodeKind::Fragment => {
                        for &child in node.children.iter().rev() {
                            pending.push(Task::Open {
                                id: child,
                                include: true,
                                raw: false,
                            });
                        }
                    }
                }
            }
        }
    }
    Ok(out.finish())
}

pub fn set_inner_html(tree: &mut DocumentTree, target: NodeId, html: &str) -> Result<(), DomError> {
    set_html_contents(tree, target, html, false, false)
}

pub fn set_html_contents(
    tree: &mut DocumentTree,
    target: NodeId,
    html: &str,
    allow_shadow: bool,
    shadow: bool,
) -> Result<(), DomError> {
    let node = tree.get(target)?;
    let replace_root = if node.is_html_element()
        && node.tag_name == "template"
        && let Some(tpl) = node.template_content
    {
        tpl
    } else {
        target
    };
    let fragment = parse_fragment(tree, html, target, None, allow_shadow)?;
    let existing = tree.get(replace_root)?.children.clone();
    for child in existing {
        if tree.is_shadow_child(child) == shadow {
            tree.remove(child)?;
        }
    }
    if shadow {
        tree.insert_shadow_child(target, fragment, None)?;
    } else {
        tree.append(replace_root, fragment)?;
    }
    Ok(())
}

pub fn set_outer_html(tree: &mut DocumentTree, target: NodeId, html: &str) -> Result<(), DomError> {
    let Some(parent_id) = tree.parent_of(target)? else {
        return Err(DomError::HierarchyRequest(
            "outerHTML cannot be set on an element without a parent".to_owned(),
        ));
    };
    let parent_kind = tree.get(parent_id)?.kind;
    if parent_kind == NodeKind::Document {
        return Err(DomError::HierarchyRequest(
            "outerHTML cannot be set on the document root element".to_owned(),
        ));
    }
    let context_el = if parent_kind == NodeKind::Element {
        parent_id
    } else {
        target
    };
    let fragment = parse_html_fragment(tree, html, context_el)?;
    tree.insert(parent_id, fragment, Some(target))?;
    tree.remove(target)?;
    Ok(())
}

pub fn insert_adjacent_html(
    tree: &mut DocumentTree,
    target: NodeId,
    position: &str,
    html: &str,
) -> Result<(), DomError> {
    match position.to_ascii_lowercase().as_str() {
        "beforebegin" => {
            let Some(parent_id) = tree.parent_of(target)? else {
                return Err(DomError::HierarchyRequest(
                    "beforebegin requires a parent node".to_owned(),
                ));
            };
            if tree.get(parent_id)?.kind == NodeKind::Document {
                return Err(DomError::HierarchyRequest(
                    "beforebegin cannot insert into Document".to_owned(),
                ));
            }
            let context_el = if tree.get(parent_id)?.kind == NodeKind::Element {
                parent_id
            } else {
                target
            };
            let fragment = parse_html_fragment(tree, html, context_el)?;
            tree.insert(parent_id, fragment, Some(target))?;
            Ok(())
        }
        "afterbegin" => {
            let fragment = parse_html_fragment(tree, html, target)?;
            let first = tree.first_child(target)?;
            tree.insert(target, fragment, first)?;
            Ok(())
        }
        "beforeend" => {
            let fragment = parse_html_fragment(tree, html, target)?;
            tree.append(target, fragment)?;
            Ok(())
        }
        "afterend" => {
            let Some(parent_id) = tree.parent_of(target)? else {
                return Err(DomError::HierarchyRequest(
                    "afterend requires a parent node".to_owned(),
                ));
            };
            if tree.get(parent_id)?.kind == NodeKind::Document {
                return Err(DomError::HierarchyRequest(
                    "afterend cannot insert into Document".to_owned(),
                ));
            };
            let context_el = if tree.get(parent_id)?.kind == NodeKind::Element {
                parent_id
            } else {
                target
            };
            let fragment = parse_html_fragment(tree, html, context_el)?;
            let next = tree.next_sibling(target)?;
            tree.insert(parent_id, fragment, next)?;
            Ok(())
        }
        other => Err(DomError::SyntaxError(format!(
            "Invalid insertAdjacentHTML position: {other:?}"
        ))),
    }
}

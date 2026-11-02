//! Rust-owned DOM tree, handles, resource bounds, and lifecycle management.

mod form_controls;

use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fmt,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

pub const HTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";
pub const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";
pub const MATHML_NAMESPACE: &str = "http://www.w3.org/1998/Math/MathML";

static NEXT_TREE_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_NODE_ID: AtomicU64 = AtomicU64::new(1);

/// Opaque, monotonically allocated handle to a node in a `DocumentTree`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub u64);

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "node-{}", self.0)
    }
}

/// Cross-checked reference binding a `NodeId` to its owning `DocumentTree`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeReference {
    pub tree_id: u64,
    pub node_id: NodeId,
}

impl fmt::Display for NodeReference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ref-{}-{}", self.tree_id, self.node_id.0)
    }
}

impl NodeReference {
    pub fn parse(raw: &str) -> Option<Self> {
        let rest = raw.strip_prefix("ref-")?;
        let (tree_part, node_part) = rest.split_once('-')?;
        Some(Self {
            tree_id: tree_part.parse().ok()?,
            node_id: NodeId(node_part.parse().ok()?),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Document,
    Fragment,
    Element,
    Text,
    CData,
    ProcessingInstruction,
    Comment,
    Doctype,
}

impl NodeKind {
    pub fn is_text(self) -> bool {
        matches!(self, Self::Text | Self::CData)
    }

    pub fn node_type(self) -> u16 {
        match self {
            Self::Element => 1,
            Self::Text => 3,
            Self::CData => 4,
            Self::ProcessingInstruction => 7,
            Self::Comment => 8,
            Self::Document => 9,
            Self::Doctype => 10,
            Self::Fragment => 11,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum DocumentMode {
    #[default]
    NoQuirks,
    Quirks,
    LimitedQuirks,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ControlState {
    pub value: Option<String>,
    pub checked: Option<bool>,
    pub indeterminate: bool,
    pub selected: Option<bool>,
    pub dirty_value: bool,
    pub user_edited_value: bool,
    pub dirty_checked: bool,
    pub dirty_selected: bool,
    pub custom_validity: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Doctype {
    pub name: String,
    pub public_id: String,
    pub system_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentNode {
    pub in_html_document: bool,
    pub id: NodeId,
    pub kind: NodeKind,
    pub tag_name: String,
    /// Full qualified name for prefixed elements; tag_name holds the local name.
    pub prefixed_name: Option<Box<str>>,
    pub namespace_uri: Option<String>,
    pub attributes: Vec<(String, String)>,
    /// Namespace URI for each entry in `attributes`; ordinary attributes use None.
    pub attribute_namespaces: Vec<Option<String>>,
    pub data: String,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub control: ControlState,
    pub doctype: Option<Box<Doctype>>,
    pub template_content: Option<NodeId>,
    pub force_async: bool,
}

// In the default and default/on modes the value IDL attribute reflects markup.
fn reflected_input_default(ty: &str) -> Option<&'static str> {
    if ty.eq_ignore_ascii_case("checkbox") || ty.eq_ignore_ascii_case("radio") {
        Some("on")
    } else if ["hidden", "submit", "image", "reset", "button"]
        .iter()
        .any(|s| ty.eq_ignore_ascii_case(s))
    {
        Some("")
    } else {
        None
    }
}

/// An HTML custom element name is a local name starting with an ASCII lowercase
/// letter, containing a hyphen and no uppercase ASCII, excluding reserved names.
pub fn valid_custom_element_name(name: &str) -> bool {
    name.as_bytes().contains(&b'-')
        && name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && !name.bytes().any(|b| {
            b.is_ascii_uppercase()
                || matches!(b, 0 | b'\t' | b'\n' | b'\x0c' | b'\r' | b' ' | b'/' | b'>')
        })
        && !matches!(
            name,
            "annotation-xml"
                | "color-profile"
                | "font-face"
                | "font-face-src"
                | "font-face-uri"
                | "font-face-format"
                | "font-face-name"
                | "missing-glyph"
        )
}

#[derive(Clone, Debug, Default)]
struct CustomElement {
    is_value: Option<Vec<u16>>,
    defined: bool,
}

impl DocumentNode {
    pub fn checkedness(&self) -> bool {
        self.control
            .checked
            .unwrap_or_else(|| self.input_attribute("checked").is_some())
    }

    fn is_named_radio(&self) -> bool {
        self.tag_name == "input"
            && self.is_html_element()
            && self
                .input_attribute("type")
                .is_some_and(|s| s.eq_ignore_ascii_case("radio"))
            && self.input_attribute("name").is_some_and(|s| !s.is_empty())
    }

    fn affects_radio_group(&self) -> bool {
        (self.checkedness() || self.input_attribute("required").is_some()) && self.is_named_radio()
    }

    pub(crate) fn input_attribute(&self, name: &str) -> Option<&str> {
        self.attribute_index_ns(None, name)
            .map(|i| self.attributes[i].1.as_str())
    }

    fn sanitize_input_value(&self, ty: Option<&str>, raw: &str) -> String {
        if let Some(ty) = ty {
            if ty.eq_ignore_ascii_case("color") {
                return crate::input_color::serialize(self, raw);
            }
            if ty.eq_ignore_ascii_case("email") || ty.eq_ignore_ascii_case("url") {
                return crate::sanitize_email_value(
                    raw,
                    ty.eq_ignore_ascii_case("email") && self.input_attribute("multiple").is_some(),
                );
            }
            if ty.eq_ignore_ascii_case("range") {
                return crate::sanitize_range(
                    raw,
                    crate::range_settings_from(|name| self.input_attribute(name)),
                );
            }
            if ty.eq_ignore_ascii_case("number") && !crate::valid_number_value(raw) {
                return String::new();
            }
            if let Some(value) = crate::sanitize_calendar_input(ty, raw) {
                return value;
            }
        }
        if raw.bytes().any(|b| matches!(b, b'\r' | b'\n')) {
            // Missing and unknown types use the text state.
            if !matches!(
                ty.unwrap_or("").to_ascii_lowercase().as_str(),
                "hidden"
                    | "button"
                    | "submit"
                    | "image"
                    | "reset"
                    | "checkbox"
                    | "radio"
                    | "file"
                    | "number"
                    | "range"
            ) {
                return raw.replace(['\r', '\n'], "");
            }
        }
        raw.to_owned()
    }

    fn reset_input_value(&mut self) {
        self.control.dirty_value = false;
        self.control.user_edited_value = false;
        if self.tag_name == "textarea" {
            self.control.value = None;
        } else if self
            .input_attribute("type")
            .is_some_and(|t| t.eq_ignore_ascii_case("file"))
        {
            self.control.value = Some(String::new());
        } else {
            self.resanitize_input_value(false);
        }
    }

    fn resanitize_input_value(&mut self, use_current: bool) {
        let ty = self.input_attribute("type");
        if let Some(default) = ty.and_then(reflected_input_default) {
            self.control.value = Some(self.input_attribute("value").unwrap_or(default).to_owned());
            self.control.dirty_value = false;
            self.control.user_edited_value = false;
            return;
        }
        let raw = if use_current {
            self.control.value.as_deref()
        } else {
            self.input_attribute("value")
        };
        self.control.value = Some(self.sanitize_input_value(ty, raw.unwrap_or("")));
    }

    pub fn attribute_namespace(&self, index: usize) -> Option<&str> {
        self.attribute_namespaces
            .get(index)
            .and_then(|value| value.as_deref())
    }

    pub fn attribute_local_name(&self, index: usize) -> &str {
        let name = self.attributes[index].0.as_str();
        if self.attribute_namespace(index).is_some() {
            name.split_once(':').map_or(name, |(_, local)| local)
        } else {
            name
        }
    }

    pub fn attribute_index_ns(&self, namespace: Option<&str>, local_name: &str) -> Option<usize> {
        match namespace.filter(|s| !s.is_empty()) {
            None => self
                .attributes
                .iter()
                .enumerate()
                .position(|(i, (name, _))| {
                    name == local_name && self.attribute_namespace(i).is_none()
                }),
            Some(ns) => (0..self.attributes.len()).find(|&i| {
                self.attribute_namespace(i) == Some(ns)
                    && self.attribute_local_name(i) == local_name
            }),
        }
    }

    #[inline]
    pub fn attribute_index(&self, name: &str) -> Option<usize> {
        if self.attributes.is_empty() { return None; }
        let lower;
        let name = if name.bytes().any(|b| b.is_ascii_uppercase())
            && self.in_html_document
            && self.is_html_element()
        {
            lower = name.to_ascii_lowercase();
            &lower
        } else {
            name
        };
        self.attributes.iter().position(|(key, _)| key == name)
    }

    #[inline]
    pub fn get_attribute(&self, name: &str) -> Option<&str> {
        self.attribute_index(name)
            .map(|i| self.attributes[i].1.as_str())
    }

    pub fn is_initial_blank_iframe(&self) -> bool {
        if self.tag_name != "iframe"
            || !self.is_html_element()
            || self.input_attribute("srcdoc").is_some()
        {
            return false;
        }
        let src = self
            .input_attribute("src")
            .unwrap_or("")
            .trim_matches(|c: char| c <= ' ');
        src.is_empty()
            || src.split(['?', '#']).next().is_some_and(|url| {
                url.get(..6)
                    .is_some_and(|scheme| scheme.eq_ignore_ascii_case("about:"))
                    && url.get(6..) == Some("blank")
            })
    }

    /// An HTML link that requests a persistent or preferred stylesheet.
    pub fn stylesheet_href(&self) -> Option<&str> {
        if self.tag_name != "link" || !self.is_html_element() {
            return None;
        }
        let rel = self.input_attribute("rel")?;
        if !rel
            .split_ascii_whitespace()
            .any(|t| t.eq_ignore_ascii_case("stylesheet"))
            || rel
                .split_ascii_whitespace()
                .any(|t| t.eq_ignore_ascii_case("alternate"))
            || self.input_attribute("disabled").is_some()
            || self
                .input_attribute("type")
                .is_some_and(|t| !t.is_empty() && !t.eq_ignore_ascii_case("text/css"))
        {
            return None;
        }
        self.input_attribute("href")
            .map(str::trim)
            .filter(|href| !href.is_empty())
    }

    /// HTML script src, or SVG href with the legacy XLink fallback.
    pub fn script_src(&self) -> Option<&str> {
        let index = match self.namespace_uri.as_deref() {
            Some(HTML_NAMESPACE) => self.attribute_index_ns(None, "src"),
            Some(SVG_NAMESPACE) => self.attribute_index_ns(None, "href")
                .or_else(|| self.attribute_index_ns(Some(crate::XLINK_NAMESPACE), "href")),
            _ => None,
        }?;
        Some(self.attributes[index].1.as_str())
    }

    pub fn has_attribute(&self, name: &str) -> bool {
        self.get_attribute(name).is_some()
    }

    fn has_window_name(&self) -> bool {
        self.is_html_element()
            && matches!(
                self.tag_name.as_str(),
                "embed" | "form" | "img" | "object" | "iframe"
            )
    }

    pub fn is_html_element(&self) -> bool {
        self.kind == NodeKind::Element && self.namespace_uri.as_deref() == Some(HTML_NAMESPACE)
    }

    pub fn qualified_name(&self) -> &str {
        self.prefixed_name.as_deref().unwrap_or(&self.tag_name)
    }

    pub fn prefix(&self) -> Option<&str> {
        self.prefixed_name
            .as_deref()?
            .split_once(':')
            .map(|(prefix, _)| prefix)
    }

    pub fn reflected_tag_name(&self) -> String {
        let mut name = self.qualified_name().to_owned();
        if self.in_html_document && self.is_html_element() {
            name.make_ascii_uppercase();
        }
        name
    }

    pub fn node_name(&self) -> String {
        match self.kind {
            NodeKind::Document => "#document".to_owned(),
            NodeKind::Fragment => "#document-fragment".to_owned(),
            NodeKind::Text => "#text".to_owned(),
            NodeKind::CData => "#cdata-section".to_owned(),
            NodeKind::ProcessingInstruction => self.tag_name.clone(),
            NodeKind::Comment => "#comment".to_owned(),
            NodeKind::Doctype => self
                .doctype
                .as_ref()
                .map_or_else(String::new, |d| d.name.clone()),
            NodeKind::Element => self.reflected_tag_name(),
        }
    }

    fn normalize_attr_name(&self, name: &str) -> String {
        if self.in_html_document && self.is_html_element() {
            name.to_ascii_lowercase()
        } else {
            name.to_owned()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DocumentLimits {
    pub max_nodes: usize,
    pub max_depth: usize,
    pub max_text_code_units: usize,
    pub max_changes: usize,
}

impl Default for DocumentLimits {
    fn default() -> Self {
        Self {
            max_nodes: 100_000,
            max_depth: 256,
            max_text_code_units: 16_000_000,
            max_changes: 100_000,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DomError {
    Closed,
    InvalidState(String),
    IndexSize(String),
    InvalidLimits(String),
    InvalidInput(String),
    NotFound(String),
    Namespace(String),
    HierarchyRequest(String),
    NoModificationAllowed(String),
    ResourceLimit(String),
    SyntaxError(String),
}

impl fmt::Display for DomError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => f.write_str("Document is closed"),
            Self::InvalidState(msg)
            | Self::IndexSize(msg)
            | Self::InvalidLimits(msg)
            | Self::InvalidInput(msg)
            | Self::NotFound(msg)
            | Self::Namespace(msg)
            | Self::NoModificationAllowed(msg)
            | Self::HierarchyRequest(msg)
            | Self::ResourceLimit(msg)
            | Self::SyntaxError(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for DomError {}

pub fn utf16_code_units(text: &str) -> usize {
    if text.is_ascii() {
        text.len()
    } else {
        text.encode_utf16().count()
    }
}

struct RadioOwnerChange {
    radio: NodeId,
    old_form: Option<NodeId>,
    moved: bool,
}

struct LinkedSheet {
    document: NodeId,
    href: Option<String>,
    origin_clean: bool,
    state: SheetState,
}

struct SheetState {
    media: Option<String>,
    generation: u64,
    source: Option<String>,
    disabled: bool,
}

#[derive(Clone, Copy)]
pub struct ShadowRootOptions {
    pub closed: bool,
    pub delegates_focus: bool,
    pub serializable: bool,
    pub manual_slots: bool,
    pub clonable: bool,
    pub scoped_registry: bool,
}

impl ShadowRootOptions {
    pub fn from_template(attrs: &[(String, String)]) -> Option<Self> {
        let attr = |name| attrs.iter().find(|(k, _)| k == name).map(|(_, value)| value.as_str());
        let mode = attr("shadowrootmode")?;
        let closed = mode.eq_ignore_ascii_case("closed");
        if !closed && !mode.eq_ignore_ascii_case("open") {
            return None;
        }
        Some(Self {
            closed,
            delegates_focus: attr("shadowrootdelegatesfocus").is_some(),
            serializable: attr("shadowrootserializable").is_some(),
            manual_slots: attr("shadowrootslotassignment").is_some_and(|v| v.eq_ignore_ascii_case("manual")),
            clonable: attr("shadowrootclonable").is_some(),
            scoped_registry: attr("shadowrootcustomelementregistry").is_some(),
        })
    }
}

pub struct DocumentTree {
    pub(crate) script_starts: Vec<(NodeId, (usize, usize))>,
    pub(crate) iterators: Vec<std::rc::Weak<crate::node_iterator::NodeIterator>>,
    pub(crate) order: std::cell::RefCell<crate::DocumentOrder>,
    sibling_hint: Cell<usize>,
    tree_id: u64,
    url: String,
    mode: DocumentMode,
    pub encoding: &'static str,
    limits: DocumentLimits,
    root: NodeId,
    // Only checked or required radios can change another control or its validity.
    active_radios: BTreeSet<NodeId>,
    custom_controls: HashSet<NodeId>,
    custom_elements: HashMap<NodeId, CustomElement>,
    custom_element_tags: HashSet<String>,
    explicit_form_controls: HashSet<NodeId>,
    pub(crate) parser_form_owners: HashMap<NodeId, NodeId>,
    // Shadow children have a native parent edge to their host but their own form tree.
    shadow_edges: HashMap<NodeId, NodeId>,
    shadow_hosts: HashMap<NodeId, (ShadowRootOptions, Option<NodeId>)>,
    pub pending_shadow_roots: Vec<NodeId>,
    secondary_owners: BTreeMap<NodeId, NodeId>,
    parsed_documents: BTreeMap<NodeId, (String, DocumentMode)>,
    template_hosts: BTreeMap<NodeId, NodeId>,
    template_documents: BTreeMap<NodeId, NodeId>,
    nodes: BTreeMap<NodeId, DocumentNode>,
    // Membership does not depend on attachment or tree order. Check scope at lookup.
    id_lookup_work: Cell<usize>,
    ids: std::cell::OnceCell<HashMap<String, BTreeSet<NodeId>>>,
    window_names: std::cell::OnceCell<HashMap<String, BTreeSet<NodeId>>>,
    window_name_revision: Rc<Cell<u64>>,
    frame_names: HashMap<NodeId, (String, Option<Vec<u16>>)>,
    // Native rendering uses scalar text; the DOM also preserves unpaired UTF-16 units.
    unpaired_data: BTreeMap<NodeId, Vec<u16>>,
    // Retain original DOMStrings only where the scalar attribute value lost a surrogate.
    unpaired_attributes: BTreeMap<NodeId, Vec<(usize, Vec<u16>)>>,
    observed_attribute_lists: BTreeMap<NodeId, ObservedAttributes>,
    html_bases: Vec<NodeId>,
    style_nodes: Vec<NodeId>,
    linked_styles: BTreeMap<NodeId, LinkedSheet>,
    may_remember_sizes: Cell<Option<bool>>,
    /// Last rendered content size in logical axes, for CSS intrinsic size containment.
    pub remembered_sizes: BTreeMap<NodeId, [Option<f32>; 2]>,
    canvas_bitmaps: HashMap<NodeId, (u32, u32, Vec<[u8; 4]>)>,
    // Only inline sheets observed by CSSOM need an identity and optional edited source.
    inline_sheets: BTreeMap<NodeId, SheetState>,
    text_code_units: usize,
    revision: u64,
    active_element: Option<NodeId>,
    hovered_element: Option<NodeId>,
    target_element: Option<NodeId>,
    closed: bool,
    close_callbacks: Vec<Box<dyn FnOnce()>>,
}

impl fmt::Debug for DocumentTree {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DocumentTree")
            .field("tree_id", &self.tree_id)
            .field("url", &self.url)
            .field("root", &self.root)
            .field("node_count", &self.nodes.len())
            .field("closed", &self.closed)
            .finish()
    }
}

// Only exposed NamedNodeMaps need removal history. Each slot in the last
// observed list can be detached once, even if native code removes and re-adds
// its qualified name many times before the next JavaScript read.
#[derive(Default)]
struct ObservedAttributes {
    len: usize,
    removed: Vec<(usize, Vec<u16>, NodeId)>,
}

#[derive(Clone, Copy, PartialEq)]
enum AttributeMatch {
    Name,
    Namespace,
    ReplaceNode,
}

fn mentions_intrinsic_size(css: &str) -> bool {
    let bytes = css.as_bytes();
    memchr::memchr2_iter(b'c', b'C', bytes).any(|i| {
        bytes.get(i..i + 18).is_some_and(|name| {
            name.eq_ignore_ascii_case(b"contain-intrinsic-")
                || name.eq_ignore_ascii_case(b"content-visibility")
        })
    })
}

fn remove_indexed_id(index: &mut HashMap<String, BTreeSet<NodeId>>, key: &str, node: NodeId) {
    if let Some(nodes) = index.get_mut(key) {
        nodes.remove(&node);
        if nodes.is_empty() {
            index.remove(key);
        }
    }
}

impl DocumentTree {
    pub fn set_canvas_bitmap(&mut self, id: NodeId, width: u32, height: u32, pixels: &[[u8; 4]]) {
        if width == 0 || height == 0 {
            self.canvas_bitmaps.remove(&id);
        } else if (width as usize).checked_mul(height as usize) == Some(pixels.len()) {
            let bitmap = self.canvas_bitmaps.entry(id).or_default();
            bitmap.0 = width;
            bitmap.1 = height;
            bitmap.2.clear();
            bitmap.2.extend_from_slice(pixels);
        }
    }

    /// Publish changed rows when a paint bitmap already exists; the first
    /// update must also capture earlier draws outside the dirty rectangle.
    pub fn update_canvas_bitmap(
        &mut self,
        id: NodeId,
        width: u32,
        height: u32,
        pixels: &[[u8; 4]],
        [left, top, right, bottom]: [u32; 4],
    ) {
        if let Some((w, h, dst)) = self.canvas_bitmaps.get_mut(&id) {
            if (*w, *h) == (width, height) && dst.len() == pixels.len() {
                if left < right && right <= width && top < bottom && bottom <= height {
                    for y in top..bottom {
                        let row = y as usize * width as usize;
                        let span = row + left as usize..row + right as usize;
                        dst[span.clone()].copy_from_slice(&pixels[span]);
                    }
                }
                return;
            }
        }
        self.set_canvas_bitmap(id, width, height, pixels);
    }

    pub fn canvas_bitmap(&self, id: NodeId) -> Option<(u32, u32, &[[u8; 4]])> {
        self.canvas_bitmaps
            .get(&id)
            .map(|(w, h, p)| (*w, *h, p.as_slice()))
    }

    pub fn new(url: &str, limits: Option<DocumentLimits>) -> Result<Self, DomError> {
        let limits = limits.unwrap_or_default();
        if limits.max_nodes == 0
            || limits.max_depth == 0
            || limits.max_text_code_units == 0
            || limits.max_changes == 0
        {
            return Err(DomError::InvalidLimits(
                "Invalid document limit: all limits must be >= 1".to_owned(),
            ));
        }
        let normalized_url = normalize_document_url(url)?;
        let tree_id = NEXT_TREE_ID.fetch_add(1, Ordering::Relaxed);
        let root_id = NodeId(NEXT_NODE_ID.fetch_add(1, Ordering::Relaxed));
        let mut nodes = BTreeMap::new();
        nodes.insert(
            root_id,
            DocumentNode {
                in_html_document: true,
                id: root_id,
                kind: NodeKind::Document,
                prefixed_name: None,
                tag_name: String::new(),
                namespace_uri: None,
                attributes: Vec::new(),
                attribute_namespaces: Vec::new(),
                data: String::new(),
                parent: None,
                children: Vec::new(),
                control: ControlState::default(),
                doctype: None,
                template_content: None,
                force_async: false,
            },
        );
        Ok(Self {
            script_starts: Vec::new(),
            tree_id,
            order: Default::default(),
            sibling_hint: Cell::new(0),
            url: normalized_url,
            mode: DocumentMode::NoQuirks,
            encoding: "UTF-8",
            limits,
            root: root_id,
            active_radios: Default::default(),
            custom_controls: Default::default(),
            custom_elements: Default::default(),
            custom_element_tags: Default::default(),
            parser_form_owners: Default::default(),
            explicit_form_controls: Default::default(),
            shadow_edges: Default::default(),
            shadow_hosts: Default::default(),
            pending_shadow_roots: Vec::new(),
            secondary_owners: BTreeMap::new(),
            parsed_documents: BTreeMap::new(),
            template_hosts: BTreeMap::new(),
            template_documents: BTreeMap::new(),
            nodes,
            id_lookup_work: Cell::new(0),
            ids: Default::default(),
            window_names: Default::default(),
            frame_names: Default::default(),
            window_name_revision: Default::default(),
            unpaired_data: BTreeMap::new(),
            unpaired_attributes: BTreeMap::new(),
            iterators: Vec::new(),
            observed_attribute_lists: BTreeMap::new(),
            html_bases: Vec::new(),
            style_nodes: Vec::new(),
            linked_styles: BTreeMap::new(),
            remembered_sizes: BTreeMap::new(),
            may_remember_sizes: Cell::new(None),
            canvas_bitmaps: HashMap::new(),
            inline_sheets: BTreeMap::new(),
            text_code_units: 0,
            revision: 0,
            active_element: None,
            hovered_element: None,
            target_element: None,
            closed: false,
            close_callbacks: Vec::new(),
        })
    }

    /// One-based position immediately after a parser-inserted script's opening tag.
    pub fn script_position(&self, id: NodeId) -> Option<(usize, usize)> {
        self.script_starts
            .binary_search_by_key(&id, |s| s.0)
            .ok()
            .map(|i| self.script_starts[i].1)
    }

    pub fn tree_id(&self) -> u64 {
        self.tree_id
    }

    pub fn root(&self) -> NodeId {
        self.root
    }

    pub fn limits(&self) -> DocumentLimits {
        self.limits
    }

    pub fn url(&self) -> Result<&str, DomError> {
        self.ensure_open()?;
        Ok(&self.url)
    }

    /// The first connected HTML base with an href, in tree order.
    pub fn first_base_href(&self) -> Option<&str> {
        self.first_base_href_in(self.root)
    }

    pub fn document_style_elements(&self) -> Vec<NodeId> {
        self.style_elements_in(self.root)
    }

    pub fn style_elements_in(&self, document: NodeId) -> Vec<NodeId> {
        self.stylesheet_nodes(document, false)
    }

    #[inline]
    pub fn has_stylesheet_nodes(&self) -> bool {
        !self.style_nodes.is_empty()
    }

    /// Avoid constructing font interfaces on documents without a font-face rule.
    pub fn may_have_font_faces(&self, document: NodeId) -> bool {
        fn mentions(css: &str) -> bool {
            memchr::memchr_iter(b'@', css.as_bytes()).any(|i| {
                css.as_bytes()
                    .get(i..i + 10)
                    .is_some_and(|head| head.eq_ignore_ascii_case(b"@font-face"))
            })
        }
        self.any_sheet_source(Some(document), mentions)
    }

    /// Ordinary pages need no layout at the post-animation-frame intrinsic-size step.
    /// Cache a negative scan until a stylesheet changes; inline declarations are
    /// checked on assignment because they do not have a stylesheet node.
    pub fn may_remember_intrinsic_sizes(&self) -> bool {
        if let Some(value) = self.may_remember_sizes.get() {
            return value;
        }
        let found = self.any_sheet_source(None, mentions_intrinsic_size);
        self.may_remember_sizes.set(Some(found));
        found
    }

    fn any_sheet_source(&self, document: Option<NodeId>, mentions: impl Fn(&str) -> bool) -> bool {
        self.style_nodes.iter().any(|&id| {
            let Ok(node) = self.get(id) else { return false };
            let found = if let Some(source) = self
                .linked_stylesheet(id)
                .or_else(|| self.inline_sheet_source(id))
            {
                mentions(source)
            } else if node.tag_name == "style" {
                if let [id] = node.children.as_slice() {
                    self.get(*id).is_ok_and(|n| mentions(&n.data))
                } else {
                    self.child_text_content(id)
                        .is_ok_and(|text| mentions(&text))
                }
            } else {
                false
            };
            found && document.is_none_or(|doc| self.contains(doc, id))
        })
    }

    pub fn stylesheet_owners_in(&self, document: NodeId) -> Vec<NodeId> {
        self.stylesheet_nodes(document, true)
    }

    pub fn script_stylesheet_owners_in(&self, document: NodeId) -> Vec<NodeId> {
        let mut owners = self.stylesheet_owners_in(document);
        owners.retain(|id| {
            self.get(*id).is_ok_and(|node| {
                node.is_html_element()
                    && if node.tag_name == "link" {
                        self.linked_styles
                            .get(id)
                            .is_some_and(|link| link.href.is_some())
                    } else {
                        node.get_attribute("type")
                            .is_none_or(|ty| ty.is_empty() || ty.eq_ignore_ascii_case("text/css"))
                    }
            })
        });
        owners
    }

    pub fn observe_stylesheet(&mut self, id: NodeId) -> Option<u64> {
        if let Some(linked) = self.linked_styles.get(&id) {
            return (linked.href.is_some()
                && linked.document == self.node_document(id)
                && self.contains(linked.document, id))
            .then_some(linked.state.generation);
        }
        let node = self.get(id).ok()?;
        if node.tag_name != "style"
            || !self.contains(self.node_document(id), id)
            || node
                .get_attribute("type")
                .is_some_and(|v| !v.is_empty() && !v.eq_ignore_ascii_case("text/css"))
        {
            return None;
        }
        Some(
            self.inline_sheets
                .entry(id)
                .or_insert(SheetState {
                    generation: self.revision,
                    media: None,
                    source: None,
                    disabled: false,
                })
                .generation,
        )
    }

    pub fn inline_sheet_source(&self, id: NodeId) -> Option<&str> {
        let sheet = self.inline_sheets.get(&id)?;
        if sheet.disabled {
            Some("")
        } else {
            sheet.source.as_deref()
        }
    }

    pub fn edit_stylesheet(
        &mut self,
        id: NodeId,
        generation: u64,
        text: String,
    ) -> Result<(), DomError> {
        let state = if let Some(linked) = self.linked_styles.get_mut(&id) {
            if linked.state.generation != generation {
                return Ok(());
            }
            if !linked.origin_clean {
                return Err(DomError::InvalidState("Opaque stylesheet".into()));
            }
            Some(&mut linked.state)
        } else {
            self.inline_sheets.get_mut(&id)
        };
        let Some(sheet) = state else {
            return Ok(());
        };
        if sheet.generation != generation {
            return Ok(());
        }
        let old = sheet.source.as_deref().map_or(0, utf16_code_units);
        let new = utf16_code_units(&text);
        if new > self.limits.max_text_code_units - self.text_code_units + old {
            return Err(DomError::ResourceLimit(
                "Stylesheet text limit exceeded".into(),
            ));
        }
        self.text_code_units = self.text_code_units - old + new;
        if self.may_remember_sizes.get() != Some(true) && mentions_intrinsic_size(&text) { self.may_remember_sizes.set(Some(true)); }
        sheet.source = Some(text);
        self.revision += 1;
        Ok(())
    }

    pub fn sheet_media<'a>(&'a self, node: &'a DocumentNode) -> Option<&'a str> {
        let id = node.id;
        self.inline_sheets
            .get(&id)
            .or_else(|| self.linked_styles.get(&id).map(|sheet| &sheet.state))
            .and_then(|state| state.media.as_deref())
            .or_else(|| node.input_attribute("media"))
    }

    pub fn set_sheet_media(
        &mut self,
        id: NodeId,
        generation: Option<u64>,
        media: Option<String>,
    ) -> Result<(), DomError> {
        let Some(state) = self.inline_sheets.get_mut(&id).or_else(|| {
            self.linked_styles
                .get_mut(&id)
                .map(|sheet| &mut sheet.state)
        }) else {
            return Ok(());
        };
        if generation.is_some_and(|g| g != state.generation) || state.media == media {
            return Ok(());
        }
        let old = state.media.as_deref().map_or(0, utf16_code_units);
        let new = media.as_deref().map_or(0, utf16_code_units);
        if new > self.limits.max_text_code_units - self.text_code_units + old {
            return Err(DomError::ResourceLimit(
                "Stylesheet media limit exceeded".into(),
            ));
        }
        self.text_code_units = self.text_code_units - old + new;
        state.media = media;
        self.revision += 1;
        Ok(())
    }

    pub fn disable_stylesheet(&mut self, id: NodeId, generation: u64, disabled: bool) {
        let state = self
            .linked_styles
            .get_mut(&id)
            .map(|link| &mut link.state)
            .or_else(|| self.inline_sheets.get_mut(&id));
        if let Some(sheet) = state
            && sheet.generation == generation
            && sheet.disabled != disabled
        {
            sheet.disabled = disabled;
            self.revision += 1;
        }
    }

    fn forget_inline_sheet(&mut self, id: NodeId) {
        if self.may_remember_sizes.get() == Some(false) && !self.style_nodes.is_empty()
            && self.nodes.get(&id).is_some_and(|n| n.tag_name == "style") {
            self.may_remember_sizes.set(None);
        }
        if let Some(state) = self.inline_sheets.remove(&id) {
            self.text_code_units -= state.source.as_deref().map_or(0, utf16_code_units)
                + state.media.as_deref().map_or(0, utf16_code_units);
        }
    }

    fn forget_moved_sheets(&mut self, subtree: NodeId) {
        if self.inline_sheets.is_empty() {
            return;
        }
        if self.get(subtree).is_ok_and(|node| node.children.is_empty()) {
            self.forget_inline_sheet(subtree);
        } else {
            let moved: Vec<_> = self
                .inline_sheets
                .keys()
                .copied()
                .filter(|id| self.contains(subtree, *id))
                .collect();
            for id in moved {
                self.forget_inline_sheet(id);
            }
        }
    }

    pub fn linked_stylesheet(&self, id: NodeId) -> Option<&str> {
        let state = &self.linked_styles.get(&id)?.state;
        if state.disabled {
            Some("")
        } else {
            state.source.as_deref()
        }
    }

    /// Only this view of a fetched sheet may cross into page script. The href
    /// identifies the request; a no-CORS redirect must not reveal its target.
    pub fn linked_sheet_for_script(
        &self,
        id: NodeId,
        generation: u64,
    ) -> Option<(&str, Option<&str>)> {
        let sheet = self.linked_styles.get(&id)?;
        if sheet.state.generation != generation
            || sheet.document != self.node_document(id)
            || !self.contains(sheet.document, id)
        {
            return None;
        }
        Some((
            sheet.href.as_deref()?,
            if sheet.origin_clean {
                sheet.state.source.as_deref()
            } else {
                None
            },
        ))
    }

    pub fn set_linked_stylesheet(&mut self, id: NodeId, text: Option<String>) {
        self.store_linked_style(id, text, None, false);
    }

    pub fn set_fetched_stylesheet(
        &mut self,
        id: NodeId,
        text: String,
        href: String,
        origin_clean: bool,
    ) {
        self.store_linked_style(id, Some(text), Some(href), origin_clean);
    }

    fn store_linked_style(
        &mut self,
        id: NodeId,
        text: Option<String>,
        href: Option<String>,
        origin_clean: bool,
    ) {
        if let Some(old) = self.linked_styles.remove(&id) {
            self.text_code_units -= old.state.source.as_deref().map_or(0, utf16_code_units)
                + old.state.media.as_deref().map_or(0, utf16_code_units)
                + old.href.as_deref().map_or(0, utf16_code_units);
            self.revision += 1;
        }
        if let Some(text) = text {
            let units = utf16_code_units(&text) + href.as_deref().map_or(0, utf16_code_units);
            if units <= self.limits.max_text_code_units - self.text_code_units {
                self.revision += 1;
                if self.may_remember_sizes.get() != Some(true) && mentions_intrinsic_size(&text) { self.may_remember_sizes.set(Some(true)); }
                self.linked_styles.insert(
                    id,
                    LinkedSheet {
                        document: self.node_document(id),
                        href,
                        origin_clean,
                        state: SheetState {
                            generation: self.revision,
                            media: None,
                            source: Some(text),
                            disabled: false,
                        },
                    },
                );
                self.text_code_units += units;
            }
        }
    }

    fn stylesheet_nodes(&self, document: NodeId, include_links: bool) -> Vec<NodeId> {
        let mut ids: Vec<_> = self
            .style_nodes
            .iter()
            .copied()
            .filter(|&id| {
                let inline = self.get(id).is_ok_and(|n| n.qualified_name() == "style");
                (inline
                    || include_links
                        && self
                            .linked_styles
                            .get(&id)
                            .is_some_and(|link| link.document == document))
                    && self.contains(document, id)
            })
            .collect();
        ids.sort_unstable_by(|&a, &b| {
            if a == b {
                std::cmp::Ordering::Equal
            } else if crate::compare_document_position(self, a, b)
                & crate::DOCUMENT_POSITION_FOLLOWING
                != 0
            {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            }
        });
        ids
    }

    pub fn first_base_href_in(&self, document: NodeId) -> Option<&str> {
        self.first_base_attribute_in(document, "href")
    }

    pub fn first_base_attribute_in(&self, document: NodeId, name: &str) -> Option<&str> {
        let attribute = |node: &DocumentNode| node.attribute_index_ns(None, name);
        let mut bases = self.html_bases.iter().filter_map(|&id| {
            let node = self.nodes.get(&id)?;
            let index = attribute(node)?;
            self.contains(document, id)
                .then_some(node.attributes[index].1.as_str())
        });
        let first = bases.next()?;
        if bases.next().is_none() {
            return Some(first);
        }
        let mut stack = vec![document];
        while let Some(node_id) = stack.pop() {
            let node = self.nodes.get(&node_id)?;
            if node.tag_name == "base" && node.namespace_uri.as_deref() == Some(HTML_NAMESPACE)
                && let Some(index) = attribute(node)
            {
                return Some(&node.attributes[index].1);
            }
            stack.extend(node.children.iter().rev());
        }
        None
    }

    pub fn set_url(&mut self, url: &str) -> Result<(), DomError> {
        self.ensure_open()?;
        self.url = normalize_document_url(url)?;
        self.revision += 1;
        Ok(())
    }

    pub fn mode(&self) -> DocumentMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: DocumentMode) {
        self.mode = mode;
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn node_count(&self) -> usize {
        if self.closed { 0 } else { self.nodes.len() }
    }

    pub fn text_code_units(&self) -> usize {
        if self.closed { 0 } else { self.text_code_units }
    }

    pub fn on_close(&mut self, callback: impl FnOnce() + 'static) {
        if self.closed {
            callback();
        } else {
            self.close_callbacks.push(Box::new(callback));
        }
    }

    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.nodes.clear();
        self.remembered_sizes.clear();
        self.window_name_revision
            .set(self.window_name_revision.get() + 1);
        self.frame_names.clear();
        self.canvas_bitmaps.clear();
        self.ids.take();
        self.window_names.take();
        *self.order.get_mut() = Default::default();
        self.unpaired_data.clear();
        self.unpaired_attributes.clear();
        self.observed_attribute_lists.clear();
        self.iterators.clear();
        self.active_radios.clear();
        self.custom_controls.clear();
        self.custom_elements.clear();
        self.custom_element_tags.clear();
        self.parser_form_owners.clear();
        self.explicit_form_controls.clear();
        self.shadow_edges.clear();
        self.shadow_hosts.clear();
        self.pending_shadow_roots.clear();
        self.secondary_owners.clear();
        self.parsed_documents.clear();
        self.template_hosts.clear();
        self.template_documents.clear();
        self.script_starts.clear();
        self.html_bases.clear();
        self.style_nodes.clear();
        self.linked_styles.clear();
        self.inline_sheets.clear();
        self.text_code_units = 0;
        self.active_element = None;
        self.hovered_element = None;
        self.target_element = None;
        for cb in std::mem::take(&mut self.close_callbacks) {
            cb();
        }
    }

    fn ensure_open(&self) -> Result<(), DomError> {
        if self.closed {
            Err(DomError::Closed)
        } else {
            Ok(())
        }
    }

    pub fn get(&self, id: NodeId) -> Result<&DocumentNode, DomError> {
        self.ensure_open()?;
        self.nodes
            .get(&id)
            .ok_or_else(|| DomError::NotFound(format!("Unknown DOM node {id}")))
    }

    fn id_index(&self) -> &HashMap<String, BTreeSet<NodeId>> {
        self.ids.get_or_init(|| {
            let mut map = HashMap::<String, BTreeSet<NodeId>>::new();
            for n in self.nodes.values() {
                if let Some(key) = n.input_attribute("id").filter(|s| !s.is_empty()) {
                    map.entry(key.to_owned()).or_default().insert(n.id);
                }
            }
            map
        })
    }

    pub fn window_name_revision(&self) -> Rc<Cell<u64>> {
        self.window_name_revision.clone()
    }

    pub fn frame_name(&self, frame: NodeId) -> (&str, Option<&[u16]>) {
        if let Some((name, units)) = self.frame_names.get(&frame) {
            return (name, units.as_deref());
        }
        if let Some(n) = self.nodes.get(&frame)
            && let Some(i) = n.attribute_index_ns(None, "name")
        {
            return (&n.attributes[i].1, self.attribute_unpaired_units(frame, i));
        }
        ("", None)
    }

    /// A browsing context has its own target name until the iframe attribute is
    /// set again or the context is discarded.
    pub fn set_frame_name(
        &mut self,
        frame: NodeId,
        name: Option<(String, Option<Vec<u16>>)>,
    ) -> Result<(), DomError> {
        if name.is_none() && !self.frame_names.contains_key(&frame) {
            return Ok(());
        }
        let attr = self
            .nodes
            .get(&frame)
            .ok_or_else(|| DomError::NotFound(format!("Unknown DOM node {frame}")))?
            .input_attribute("name")
            .unwrap_or("");
        let units = self.text_code_units
            - self
                .frame_names
                .get(&frame)
                .map_or(0, |n| utf16_code_units(&n.0))
            + name.as_ref().map_or(0, |n| utf16_code_units(&n.0));
        if units > self.limits.max_text_code_units {
            return Err(DomError::ResourceLimit(
                "DOM text code unit limit exceeded".to_owned(),
            ));
        }
        self.text_code_units = units;
        let old = self.frame_names.remove(&frame);
        let previous = old.as_ref().map_or(attr, |n| n.0.as_str());
        let next = name.as_ref().map_or(attr, |n| n.0.as_str());
        self.window_name_revision
            .set(self.window_name_revision.get() + 1);
        if previous != next
            && let Some(index) = self.window_names.get_mut()
        {
            remove_indexed_id(index, previous, frame);
            if !next.is_empty() {
                index.entry(next.to_owned()).or_default().insert(frame);
            }
        }
        if let Some(name) = name {
            self.frame_names.insert(frame, name);
        }
        Ok(())
    }

    /// Negative handles denote named child browsing contexts; positive handles
    /// denote element matches. None means neither index contains the key in any tree scope.
    pub fn window_named_items(
        &self,
        doc: NodeId,
        key: &str,
        units: Option<&[u16]>,
    ) -> Result<Option<Vec<i64>>, DomError> {
        self.get(doc)?;
        let mut found = Vec::new();
        if key.is_empty() {
            return Ok(None);
        }
        let names = self.window_names.get_or_init(|| {
            let mut map = HashMap::<String, BTreeSet<NodeId>>::new();
            for n in self.nodes.values() {
                if !n.has_window_name() {
                    continue;
                }
                let (key, _) = self.frame_name(n.id);
                if !key.is_empty() {
                    map.entry(key.to_owned()).or_default().insert(n.id);
                }
            }
            map
        });
        let ids = self.id_index().get(key);
        let names = names.get(key);
        if ids.is_none() && names.is_none() {
            return Ok(None);
        }
        for (attr, candidates) in [("id", ids), ("name", names)] {
            let Some(candidates) = candidates else {
                continue;
            };
            for &id in candidates {
                let n = &self.nodes[&id];
                let frame = attr == "name" && n.tag_name == "iframe";
                let exact = if frame {
                    self.frame_name(id).1 == units
                } else {
                    n.attribute_index_ns(None, attr)
                        .is_some_and(|i| self.attribute_unpaired_units(id, i) == units)
                };
                if !exact || self.tree_scope(id)? != (doc, false) {
                    continue;
                }
                if !frame
                    && attr == "name"
                    && ids.is_some_and(|ids| ids.contains(&id))
                    && n.attribute_index_ns(None, "id")
                        .is_some_and(|i| self.attribute_unpaired_units(id, i) == units)
                {
                    continue;
                }
                found.push(if frame { -(id.0 as i64) } else { id.0 as i64 });
            }
        }
        found.sort_unstable_by(|a, b| {
            let (a, b) = (NodeId(a.unsigned_abs()), NodeId(b.unsigned_abs()));
            if a == b {
                std::cmp::Ordering::Equal
            } else if crate::compare_document_position(self, a, b)
                & crate::DOCUMENT_POSITION_FOLLOWING
                != 0
            {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            }
        });
        Ok(Some(found))
    }

    pub fn element_by_id_in(
        &self,
        root: NodeId,
        shadow: bool,
        value: &str,
        unpaired: Option<&[u16]>,
    ) -> Result<Option<NodeId>, DomError> {
        let parent = self.get(root)?;
        if value.is_empty() || parent.children.is_empty() {
            return Ok(None);
        }
        let matches = |n: &DocumentNode| {
            n.attribute_index_ns(None, "id").is_some_and(|i| {
                n.attributes[i].1 == value && self.attribute_unpaired_units(n.id, i) == unpaired
            })
        };
        // A single early hit in a small subtree should not index the whole arena.
        let cold = self.ids.get().is_none() && self.id_lookup_work.get() < self.nodes.len();
        if !cold {
            let ids = self.id_index();
            let Some(candidates) = ids.get(value) else {
                return Ok(None);
            };
            if candidates.len() == 1 {
                let id = *candidates.first().unwrap();
                if (unpaired.is_some() || !self.unpaired_attributes.is_empty()) && !matches(&self.nodes[&id]) {
                    return Ok(None);
                }
                let mut child = id;
                while let Some(parent) = self.nodes[&child].parent {
                    let edge = self.is_shadow_child(child);
                    if parent == root {
                        return Ok((edge == shadow).then_some(id));
                    }
                    if edge {
                        break;
                    }
                    child = parent;
                }
                return Ok(None);
            }
        }
        // Duplicate IDs resolve in current tree order, regardless of creation order.
        let mut stack: Vec<_> = parent
            .children
            .iter()
            .rev()
            .copied()
            .filter(|id| self.is_shadow_child(*id) == shadow)
            .collect();
        let mut visited = 0;
        let mut found = None;
        while let Some(id) = stack.pop() {
            let n = &self.nodes[&id];
            visited += 1;
            if matches(n) {
                found = Some(id);
                break;
            }
            stack.extend(
                n.children
                    .iter()
                    .rev()
                    .copied()
                    .filter(|c| !self.is_shadow_child(*c)),
            );
        }
        if cold {
            self.id_lookup_work.set(self.id_lookup_work.get() + visited);
        }
        Ok(found)
    }

    fn get_mut(&mut self, id: NodeId) -> Result<&mut DocumentNode, DomError> {
        self.ensure_open()?;
        self.nodes
            .get_mut(&id)
            .ok_or_else(|| DomError::NotFound(format!("Unknown DOM node {id}")))
    }

    pub fn contains_node(&self, id: NodeId) -> bool {
        !self.closed && self.nodes.contains_key(&id)
    }

    pub fn reference(&self, id: NodeId) -> Result<NodeReference, DomError> {
        self.get(id)?;
        Ok(NodeReference {
            tree_id: self.tree_id,
            node_id: id,
        })
    }

    pub fn resolve(&self, reference: NodeReference) -> Result<&DocumentNode, DomError> {
        self.ensure_open()?;
        if reference.tree_id != self.tree_id {
            return Err(DomError::NotFound(
                "Node reference is no longer in this document".to_owned(),
            ));
        }
        let node = self.get(reference.node_id)?;
        if !self.is_connected(reference.node_id) {
            return Err(DomError::NotFound(
                "Node reference is no longer connected to the document".to_owned(),
            ));
        }
        Ok(node)
    }

    pub fn is_connected(&self, mut id: NodeId) -> bool {
        if self.closed {
            return false;
        }
        while let Some(node) = self.nodes.get(&id) {
            if node.id == self.root {
                return true;
            }
            match node.parent {
                Some(parent) => id = parent,
                None => return false,
            }
        }
        false
    }

    pub fn contains(&self, ancestor: NodeId, mut descendant: NodeId) -> bool {
        if self.closed || !self.nodes.contains_key(&ancestor) {
            return false;
        }
        while let Some(node) = self.nodes.get(&descendant) {
            if node.id == ancestor {
                return true;
            }
            match node.parent {
                Some(parent) => descendant = parent,
                None => return false,
            }
        }
        false
    }

    fn allocate_node(
        &mut self,
        doc: NodeId,
        kind: NodeKind,
        tag_name: String,
        namespace_uri: Option<String>,
        data: String,
        doctype: Option<Doctype>,
    ) -> Result<NodeId, DomError> {
        self.ensure_open()?;
        let data_units = utf16_code_units(&data)
            + doctype.as_ref().map_or(0, |d| {
                utf16_code_units(&d.name)
                    + utf16_code_units(&d.public_id)
                    + utf16_code_units(&d.system_id)
            });
        if self.nodes.len() + 1 > self.limits.max_nodes {
            return Err(DomError::ResourceLimit(
                "DOM node count limit exceeded".to_owned(),
            ));
        }
        if self.text_code_units + data_units > self.limits.max_text_code_units {
            return Err(DomError::ResourceLimit(
                "DOM text code unit limit exceeded".to_owned(),
            ));
        }
        let is_html_template = kind == NodeKind::Element
            && tag_name == "template"
            && namespace_uri.as_deref() == Some(HTML_NAMESPACE);
        if is_html_template
            && self.nodes.len() + 2 + usize::from(!self.template_documents.contains_key(&doc))
                > self.limits.max_nodes
        {
            return Err(DomError::ResourceLimit(
                "DOM node count limit exceeded".to_owned(),
            ));
        }
        let id = NodeId(NEXT_NODE_ID.fetch_add(1, Ordering::Relaxed));
        let template_content = if is_html_template {
            let owner = self.template_document(doc)?;
            let frag_id = NodeId(NEXT_NODE_ID.fetch_add(1, Ordering::Relaxed));
            self.nodes.insert(
                frag_id,
                DocumentNode {
                    in_html_document: true,
                    id: frag_id,
                    kind: NodeKind::Fragment,
                    prefixed_name: None,
                    tag_name: String::new(),
                    namespace_uri: None,
                    attributes: Vec::new(),
                    attribute_namespaces: Vec::new(),
                    data: String::new(),
                    parent: None,
                    children: Vec::new(),
                    control: ControlState::default(),
                    doctype: None,
                    template_content: None,
                    force_async: false,
                },
            );
            self.template_hosts.insert(frag_id, id);
            self.secondary_owners.insert(frag_id, owner);
            Some(frag_id)
        } else {
            None
        };
        if tag_name == "base" && namespace_uri.as_deref() == Some(HTML_NAMESPACE) {
            self.html_bases.push(id);
        } else if kind == NodeKind::Element
            && (tag_name == "style"
                || tag_name == "link" && namespace_uri.as_deref() == Some(HTML_NAMESPACE))
        {
            self.style_nodes.push(id);
        }
        let html = if doc == self.root {
            true
        } else {
            let html = self.get(doc)?.in_html_document;
            self.secondary_owners.insert(id, doc);
            html
        };
        self.nodes.insert(
            id,
            DocumentNode {
                in_html_document: html,
                id,
                kind,
                force_async: tag_name == "script"
                    && matches!(
                        namespace_uri.as_deref(),
                        Some(HTML_NAMESPACE | SVG_NAMESPACE)
                    ),
                tag_name,
                prefixed_name: None,
                namespace_uri,
                attributes: Vec::new(),
                attribute_namespaces: Vec::new(),
                data,
                parent: None,
                children: Vec::new(),
                control: ControlState::default(),
                doctype: doctype.map(Box::new),
                template_content,
            },
        );
        self.text_code_units += data_units;
        self.revision += 1;
        Ok(id)
    }

    pub fn set_force_async(&mut self, script: NodeId, force: bool) -> Result<(), DomError> {
        self.get_mut(script)?.force_async = force;
        Ok(())
    }

    fn validate_element_name(name: &str) -> Result<(), DomError> {
        let bytes = name.as_bytes();
        let valid = match bytes.split_first() {
            Some((first, rest)) if first.is_ascii_alphabetic() => !rest
                .iter()
                .any(|b| matches!(b, 0 | b'\t' | b'\n' | b'\x0c' | b'\r' | b' ' | b'/' | b'>')),
            Some((b':' | b'_' | 0x80..=0xff, rest)) => rest.iter().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b':' | b'_' | 0x80..=0xff)
            }),
            _ => false,
        };
        if valid {
            Ok(())
        } else {
            Err(DomError::InvalidInput(format!(
                "Invalid element name: {name:?}"
            )))
        }
    }

    pub fn create_document(&mut self, html: bool) -> Result<NodeId, DomError> {
        let id = self.allocate_node(
            self.root,
            NodeKind::Document,
            String::new(),
            None,
            String::new(),
            None,
        )?;
        let node = self.get_mut(id)?;
        node.in_html_document = html;
        self.secondary_owners.insert(id, id);
        Ok(id)
    }

    fn template_document(&mut self, doc: NodeId) -> Result<NodeId, DomError> {
        if let Some(&owner) = self.template_documents.get(&doc) {
            return Ok(owner);
        }
        let owner = self.create_document(self.get(doc)?.in_html_document)?;
        self.template_documents.insert(doc, owner);
        self.template_documents.insert(owner, owner);
        Ok(owner)
    }

    pub fn document_url(&self, doc: NodeId) -> Result<&str, DomError> {
        if doc == self.root {
            self.url()
        } else {
            self.ensure_open()?;
            Ok(self
                .parsed_documents
                .get(&doc)
                .map_or("about:blank", |(url, _)| url.as_str()))
        }
    }

    pub fn parsed_document_mode(&self, doc: NodeId) -> DocumentMode {
        self.parsed_documents
            .get(&doc)
            .map_or(DocumentMode::NoQuirks, |(_, mode)| *mode)
    }

    pub fn set_document_mode(&mut self, doc: NodeId, mode: DocumentMode) {
        if doc == self.root {
            self.set_mode(mode);
        } else {
            self.parsed_documents
                .entry(doc)
                .or_insert_with(|| ("about:blank".into(), mode))
                .1 = mode;
        }
    }

    pub fn charge_parser_name(
        &mut self,
        local: &str,
        namespace: Option<&str>,
        qualified: Option<&str>,
    ) -> Result<(), DomError> {
        let units = utf16_code_units(local)
            + namespace.map_or(0, utf16_code_units)
            + qualified.map_or(0, utf16_code_units);
        if units > self.limits.max_text_code_units - self.text_code_units {
            return Err(DomError::ResourceLimit(
                "Parser name text limit exceeded".into(),
            ));
        }
        self.text_code_units += units;
        Ok(())
    }

    pub(crate) fn import_parsed_document(
        &mut self,
        mut parsed: Self,
        html: bool,
    ) -> Result<NodeId, DomError> {
        self.ensure_open()?;
        if self.nodes.len() + parsed.nodes.len() > self.limits.max_nodes
            || self.text_code_units + parsed.text_code_units > self.limits.max_text_code_units
        {
            return Err(DomError::ResourceLimit(
                "Parsed document exceeds available DOM limits".into(),
            ));
        }
        self.window_name_revision
            .set(self.window_name_revision.get() + 1);
        let doc = parsed.root;
        for (id, mut node) in parsed.nodes {
            node.in_html_document = html;
            if let Some(ids) = self.ids.get_mut()
                && let Some(key) = node.input_attribute("id").filter(|s| !s.is_empty())
            {
                ids.entry(key.to_owned()).or_default().insert(id);
            }
            if node.has_window_name()
                && let Some(names) = self.window_names.get_mut()
                && let Some(key) = node.input_attribute("name").filter(|s| !s.is_empty())
            {
                names.entry(key.to_owned()).or_default().insert(id);
            }
            self.nodes.insert(id, node);
            self.secondary_owners
                .insert(id, parsed.secondary_owners.get(&id).copied().unwrap_or(doc));
        }
        self.active_radios.append(&mut parsed.active_radios);
        self.explicit_form_controls.extend(parsed.explicit_form_controls);
        self.custom_controls.extend(parsed.custom_controls);
        self.custom_elements.extend(parsed.custom_elements);
        self.custom_element_tags.extend(parsed.custom_element_tags);
        if self.parser_form_owners.is_empty() {
            self.parser_form_owners = parsed.parser_form_owners;
        } else {
            self.parser_form_owners.extend(parsed.parser_form_owners);
        }
        self.shadow_edges.extend(parsed.shadow_edges);
        self.shadow_hosts.extend(parsed.shadow_hosts);
        self.pending_shadow_roots
            .append(&mut parsed.pending_shadow_roots);
        self.template_hosts.extend(parsed.template_hosts);
        self.template_documents.extend(parsed.template_documents);
        self.parsed_documents.insert(doc, (parsed.url, parsed.mode));
        self.html_bases.append(&mut parsed.html_bases);
        self.style_nodes.append(&mut parsed.style_nodes);
        if parsed.may_remember_sizes.get() == Some(true) { self.may_remember_sizes.set(Some(true)); }
        else if self.may_remember_sizes.get() != Some(true) { self.may_remember_sizes.set(None); }
        self.script_starts.append(&mut parsed.script_starts);
        self.text_code_units += parsed.text_code_units;
        self.revision += 1;
        Ok(doc)
    }

    pub fn node_document(&self, id: NodeId) -> NodeId {
        self.secondary_owners.get(&id).copied().unwrap_or(self.root)
    }

    fn check_template_adoption(&self, id: NodeId, doc: NodeId) -> Result<(), DomError> {
        // Adoption may need one additional inert document. Check before moving any nodes.
        if self.nodes.len() == self.limits.max_nodes
            && !self.template_documents.contains_key(&doc)
            && self
                .template_hosts
                .values()
                .any(|&host| self.contains(id, host))
        {
            return Err(DomError::ResourceLimit(
                "DOM node count limit exceeded".into(),
            ));
        }
        Ok(())
    }

    pub fn set_node_document(&mut self, id: NodeId, doc: NodeId) -> Result<(), DomError> {
        let target = self.get(doc)?;
        if target.kind != NodeKind::Document {
            return Err(DomError::InvalidInput("Expected a document".into()));
        }
        let html = target.in_html_document;
        let node = self.get(id)?;
        if node.kind == NodeKind::Document {
            return Err(DomError::InvalidInput("Cannot adopt a document".into()));
        }
        if self.node_document(id) == doc {
            return Ok(());
        }
        if node.children.is_empty()
            && node.template_content.is_none()
            && !self.shadow_hosts.contains_key(&id)
        {
            self.nodes.get_mut(&id).unwrap().in_html_document = html;
            if doc == self.root {
                self.secondary_owners.remove(&id);
            } else {
                self.secondary_owners.insert(id, doc);
            }
            self.revision += 1;
            return Ok(());
        }
        self.check_template_adoption(id, doc)?;
        let mut stack = vec![(id, doc)];
        while let Some((id, doc)) = stack.pop() {
            if let Some((_, Some(root))) = self.shadow_hosts.get(&id) {
                stack.push((*root, doc));
            }
            let node = self.get_mut(id)?;
            node.in_html_document = html;
            stack.extend(node.children.iter().map(|&c| (c, doc)));
            if let Some(content) = node.template_content {
                stack.push((content, self.template_document(doc)?));
            }
            if doc == self.root {
                self.secondary_owners.remove(&id);
            } else {
                self.secondary_owners.insert(id, doc);
            }
        }
        self.revision += 1;
        Ok(())
    }

    pub fn create_xml_element(
        &mut self,
        namespace: Option<&str>,
        local: &str,
    ) -> Result<NodeId, DomError> {
        Self::validate_element_name(local)?;
        self.create_element_from_parts(namespace, None, local.to_owned())
    }

    /// Creation-time custom element name, independent of the mutable is attribute.
    pub fn is_value(&self, id: NodeId) -> Option<&[u16]> {
        self.custom_elements.get(&id)?.is_value.as_deref()
    }

    pub fn custom_element_count(&self) -> usize {
        self.custom_elements.len()
    }

    pub fn has_custom_element_tag(&self, tag: &str) -> bool {
        self.custom_element_tags.contains(tag)
    }

    pub fn is_defined(&self, id: NodeId) -> bool {
        self.custom_elements.get(&id).is_none_or(|el| el.defined)
    }

    pub fn finish_custom_element(&mut self, id: NodeId, form_associated: bool) {
        if let Some(el) = self.custom_elements.get_mut(&id) {
            el.defined = true;
            self.revision += 1;
            if form_associated {
                self.register_form_control(id);
            }
        }
    }

    pub fn initialize_is_value(&mut self, id: NodeId, value: Vec<u16>) -> Result<(), DomError> {
        if self.get(id)?.is_html_element() && self.is_value(id).is_none() {
            if value.len() > self.limits.max_text_code_units - self.text_code_units {
                return Err(DomError::ResourceLimit(
                    "DOM text code unit limit exceeded".to_owned(),
                ));
            }
            self.text_code_units += value.len();
            let tag = &self.nodes[&id].tag_name;
            if !self.custom_element_tags.contains(tag) {
                self.custom_element_tags.insert(tag.clone());
            }
            self.custom_elements.entry(id).or_default().is_value = Some(value);
        }
        Ok(())
    }

    pub fn create_element(&mut self, tag_name: impl Into<String>) -> Result<NodeId, DomError> {
        let mut name = tag_name.into();
        Self::validate_element_name(&name)?;
        name.make_ascii_lowercase();
        self.create_element_from_parts(Some(HTML_NAMESPACE), None, name)
    }

    pub fn create_element_with_attributes<'a, I>(
        &mut self,
        tag_name: &str,
        attributes: I,
    ) -> Result<NodeId, DomError>
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        let id = self.create_element(tag_name)?;
        for (name, value) in attributes {
            if let Err(err) = self.set_initial_attribute(id, name, value) {
                self.active_radios.remove(&id);
                self.explicit_form_controls.remove(&id);
                self.window_name_revision
                    .set(self.window_name_revision.get() + 1);
                self.ids.take();
                self.window_names.take();
                self.nodes.remove(&id);
                return Err(err);
            }
        }
        if tag_name.eq_ignore_ascii_case("input") {
            self.reset_input_value(id)?;
        }
        Ok(id)
    }

    pub fn create_element_ns(
        &mut self,
        namespace_uri: Option<&str>,
        qualified_name: &str,
    ) -> Result<NodeId, DomError> {
        let ns = namespace_uri.filter(|s| !s.is_empty());
        let (prefix, local) = Self::validate_qualified_name(ns, qualified_name)?;
        self.create_element_from_parts(ns, prefix.map(|_| qualified_name), local.to_owned())
    }

    pub fn validate_qualified_name<'a>(
        ns: Option<&str>,
        qualified_name: &'a str,
    ) -> Result<(Option<&'a str>, &'a str), DomError> {
        let (prefix, local) = match qualified_name.split_once(':') {
            Some((prefix, local)) => {
                if prefix.is_empty()
                    || prefix.bytes().any(|b| {
                        matches!(b, 0 | b'\t' | b'\n' | b'\x0c' | b'\r' | b' ' | b'/' | b'>')
                    })
                {
                    return Err(DomError::InvalidInput(format!(
                        "Invalid element prefix: {prefix:?}"
                    )));
                }
                (Some(prefix), local)
            }
            None => (None, qualified_name),
        };
        Self::validate_element_name(local)?;
        if (prefix.is_some() && ns.is_none())
            || (prefix == Some("xml") && ns != Some(crate::XML_NAMESPACE))
            || ((prefix == Some("xmlns") || qualified_name == "xmlns")
                != (ns == Some(crate::XMLNS_NAMESPACE)))
        {
            return Err(DomError::Namespace(format!(
                "Invalid namespace for {qualified_name:?}"
            )));
        }
        Ok((prefix, local))
    }

    /// The requested prefix becomes observable only after the constructor has returned.
    pub fn set_constructed_prefix(&mut self, id: NodeId, prefix: Option<&str>) -> Result<(), DomError> {
        let node = self.get_mut(id)?;
        node.prefixed_name = prefix.map(|p| format!("{p}:{}", node.tag_name).into_boxed_str());
        self.revision += 1;
        Ok(())
    }

    /// Parser tokens and clones already have a local name and an optional prefix.
    pub fn create_element_from_parts(
        &mut self,
        namespace: Option<&str>,
        prefixed_name: Option<&str>,
        local: String,
    ) -> Result<NodeId, DomError> {
        self.create_element_in(self.root, namespace, prefixed_name, local)
    }

    /// Allocate a parser element in its document before it has a parent.
    pub fn create_element_in(
        &mut self,
        doc: NodeId,
        namespace: Option<&str>,
        prefixed_name: Option<&str>,
        local: String,
    ) -> Result<NodeId, DomError> {
        let custom = namespace == Some(HTML_NAMESPACE) && valid_custom_element_name(&local);
        let new_tag = (custom && !self.custom_element_tags.contains(&local)).then(|| local.clone());
        let id = self.allocate_node(
            doc,
            NodeKind::Element,
            local,
            namespace.map(str::to_owned),
            String::new(),
            None,
        )?;
        if custom {
            if let Some(tag) = new_tag {
                self.custom_element_tags.insert(tag);
            }
            self.custom_elements.insert(id, CustomElement::default());
        }
        if let Some(name) = prefixed_name {
            self.nodes.get_mut(&id).unwrap().prefixed_name = Some(name.into());
        }
        Ok(id)
    }

    pub fn create_cdata(&mut self, data: &str) -> Result<NodeId, DomError> {
        self.allocate_node(
            self.root,
            NodeKind::CData,
            String::new(),
            None,
            data.to_owned(),
            None,
        )
    }

    pub fn create_text(&mut self, data: &str) -> Result<NodeId, DomError> {
        self.allocate_node(
            self.root,
            NodeKind::Text,
            String::new(),
            None,
            data.to_owned(),
            None,
        )
    }

    pub fn split_text(&mut self, id: NodeId, offset: usize) -> Result<NodeId, DomError> {
        let node = self.get(id)?;
        if !node.kind.is_text() {
            return Err(DomError::InvalidInput("Expected a Text node".into()));
        }
        let parent = node.parent;
        let invalid_offset = || DomError::IndexSize("Offset exceeds text length".into());
        let byte = if let Some(units) = self.unpaired_data(id) {
            if offset > units.len() {
                return Err(invalid_offset());
            }
            None
        } else if node.data.is_ascii() {
            if offset > node.data.len() {
                return Err(invalid_offset());
            }
            Some(offset)
        } else {
            let mut chars = node.data.chars();
            let mut remaining = offset;
            loop {
                if remaining == 0 {
                    break Some(node.data.len() - chars.as_str().len());
                }
                let width = chars.next().ok_or_else(invalid_offset)?.len_utf16();
                if remaining < width {
                    break None;
                }
                remaining -= width;
            }
        };
        // Reserve the new node before shortening the original. Both halves
        // together use exactly the original number of UTF-16 code units.
        let tail = self.create_text("")?;
        self.set_node_document(tail, self.node_document(id))?;
        if let Some(parent) = parent {
            let next = self.next_sibling(id)?;
            if self.is_shadow_child(id) {
                self.insert_shadow_child(parent, tail, next)?;
            } else {
                self.insert(parent, tail, next)?;
            }
        }
        if let Some(byte) = byte {
            let data = self.get_mut(id)?.data.split_off(byte);
            self.get_mut(tail)?.data = data;
        } else {
            let mut units = self
                .unpaired_data
                .remove(&id)
                .unwrap_or_else(|| self.nodes[&id].data.encode_utf16().collect());
            let suffix = units.split_off(offset);
            for (part, units) in [(id, units), (tail, suffix)] {
                let data = String::from_utf16(&units).unwrap_or_else(|_| {
                    let lossy = String::from_utf16_lossy(&units);
                    self.unpaired_data.insert(part, units);
                    lossy
                });
                self.get_mut(part)?.data = data;
            }
        }
        Ok(tail)
    }

    pub fn create_processing_instruction(
        &mut self,
        target: &str,
        data: &str,
    ) -> Result<NodeId, DomError> {
        self.allocate_node(
            self.root,
            NodeKind::ProcessingInstruction,
            target.to_owned(),
            None,
            data.to_owned(),
            None,
        )
    }

    pub fn create_comment(&mut self, data: &str) -> Result<NodeId, DomError> {
        self.allocate_node(
            self.root,
            NodeKind::Comment,
            String::new(),
            None,
            data.to_owned(),
            None,
        )
    }

    pub fn create_fragment(&mut self) -> Result<NodeId, DomError> {
        self.create_fragment_in(self.root)
    }

    pub(crate) fn create_fragment_in(&mut self, doc: NodeId) -> Result<NodeId, DomError> {
        self.allocate_node(
            doc,
            NodeKind::Fragment,
            String::new(),
            None,
            String::new(),
            None,
        )
    }

    pub fn create_doctype(
        &mut self,
        name: &str,
        public_id: &str,
        system_id: &str,
    ) -> Result<NodeId, DomError> {
        self.create_doctype_node(Doctype {
            name: name.to_owned(),
            public_id: public_id.to_owned(),
            system_id: system_id.to_owned(),
        })
    }

    pub(super) fn create_doctype_node(&mut self, doctype: Doctype) -> Result<NodeId, DomError> {
        self.allocate_node(
            self.root,
            NodeKind::Doctype,
            String::new(),
            None,
            String::new(),
            Some(doctype),
        )
    }

    pub fn template_content(&self, template_id: NodeId) -> Result<Option<NodeId>, DomError> {
        Ok(self.get(template_id)?.template_content)
    }

    pub fn set_attribute(
        &mut self,
        element: NodeId,
        name: &str,
        value: &str,
    ) -> Result<(), DomError> {
        self.set_attribute_impl(
            element,
            None,
            name,
            (value, None),
            AttributeMatch::Name,
            false,
        )
    }

    pub fn set_attribute_ns(
        &mut self,
        element: NodeId,
        namespace: Option<&str>,
        name: &str,
        value: &str,
    ) -> Result<(), DomError> {
        self.set_attribute_ns_value(element, namespace, name, value, None)
    }

    fn set_attribute_ns_value(
        &mut self,
        element: NodeId,
        namespace: Option<&str>,
        name: &str,
        value: &str,
        units: Option<&[u16]>,
    ) -> Result<(), DomError> {
        let namespace = namespace.filter(|value| !value.is_empty());
        if let Some((prefix, local)) = name.split_once(':') {
            if prefix.is_empty()
                || local.is_empty()
                || namespace.is_none()
                || (prefix == "xml" && namespace != Some(crate::XML_NAMESPACE))
                || (prefix == "xmlns" && namespace != Some(crate::XMLNS_NAMESPACE))
            {
                return Err(DomError::InvalidInput(
                    "Invalid attribute namespace".to_owned(),
                ));
            }
        }
        if (name == "xmlns" && namespace != Some(crate::XMLNS_NAMESPACE))
            || (namespace == Some(crate::XMLNS_NAMESPACE)
                && name != "xmlns"
                && !name.starts_with("xmlns:"))
        {
            return Err(DomError::InvalidInput("Invalid xmlns attribute".to_owned()));
        }
        self.set_attribute_impl(
            element,
            namespace,
            name,
            (value, units),
            AttributeMatch::Namespace,
            false,
        )
    }

    /// An Attr replacement can change the prefix but keeps its position in the list.
    pub fn set_attribute_node(
        &mut self,
        element: NodeId,
        namespace: Option<&str>,
        name: &str,
        units: &[u16],
    ) -> Result<(), DomError> {
        let text = String::from_utf16_lossy(units);
        let original = units
            .iter()
            .copied()
            .ne(text.encode_utf16())
            .then_some(units);
        self.set_attribute_impl(
            element,
            namespace,
            name,
            (&text, original),
            AttributeMatch::ReplaceNode,
            false,
        )
    }

    pub fn attribute_unpaired_units(&self, id: NodeId, index: usize) -> Option<&[u16]> {
        self.unpaired_attributes
            .get(&id)?
            .iter()
            .find(|(i, _)| *i == index)
            .map(|(_, units)| units.as_slice())
    }

    pub fn set_attribute_utf16(
        &mut self,
        id: NodeId,
        name: &str,
        units: &[u16],
    ) -> Result<(), DomError> {
        if let Ok(text) = String::from_utf16(units) {
            return self.set_attribute(id, name, &text);
        }
        self.set_attribute_impl(
            id,
            None,
            name,
            (&String::from_utf16_lossy(units), Some(units)),
            AttributeMatch::Name,
            false,
        )
    }

    pub fn set_attribute_ns_utf16(
        &mut self,
        id: NodeId,
        namespace: Option<&str>,
        name: &str,
        units: &[u16],
    ) -> Result<(), DomError> {
        if let Ok(text) = String::from_utf16(units) {
            return self.set_attribute_ns(id, namespace, name, &text);
        }
        self.set_attribute_ns_value(
            id,
            namespace,
            name,
            &String::from_utf16_lossy(units),
            Some(units),
        )
    }

    pub(crate) fn set_initial_attribute(
        &mut self,
        element: NodeId,
        name: &str,
        value: &str,
    ) -> Result<(), DomError> {
        self.set_attribute_impl(
            element,
            None,
            name,
            (value, None),
            AttributeMatch::Name,
            true,
        )
    }

    /// The HTML tokenizer has already normalized and deduplicated these attributes.
    /// Install them together so input state is initialized once, in its final type.
    pub(crate) fn initialize_parsed_input(
        &mut self,
        id: NodeId,
        attributes: Vec<(String, String)>,
    ) -> Result<(), DomError> {
        let units: usize = attributes
            .iter()
            .map(|(k, v)| utf16_code_units(k) + utf16_code_units(v))
            .sum();
        if units > self.limits.max_text_code_units - self.text_code_units {
            return Err(DomError::ResourceLimit(
                "DOM text code unit limit exceeded".to_owned(),
            ));
        }
        if self.may_remember_sizes.get() != Some(true) && attributes.iter().any(|(k,v)| k == "style" && mentions_intrinsic_size(v)) {
            self.may_remember_sizes.set(Some(true));
        }
        let node = self.get_mut(id)?;
        debug_assert!(node.tag_name == "input" && node.attributes.is_empty());
        node.attribute_namespaces.resize(attributes.len(), None);
        node.attributes = attributes;
        if node.input_attribute("checked").is_some() {
            node.control.checked = Some(true);
        }
        node.reset_input_value();
        let explicit = node.input_attribute("form").is_some_and(|s| !s.is_empty());
        if node.affects_radio_group() {
            self.active_radios.insert(id);
        }
        if explicit {
            self.explicit_form_controls.insert(id);
        }
        if let Some(ids) = self.ids.get_mut()
            && let Some(key) = self.nodes[&id].input_attribute("id").filter(|s| !s.is_empty())
        {
            ids.entry(key.to_owned()).or_default().insert(id);
        }
        self.text_code_units += units;
        self.revision += 1;
        Ok(())
    }

    pub fn set_parser_attribute(
        &mut self,
        element: NodeId,
        namespace: Option<&str>,
        name: &str,
        value: &str,
    ) -> Result<(), DomError> {
        self.set_attribute_impl(
            element,
            namespace,
            name,
            (value, None),
            AttributeMatch::Namespace,
            true,
        )
    }

    fn set_attribute_impl(
        &mut self,
        element: NodeId,
        namespace: Option<&str>,
        name: &str,
        (value, units): (&str, Option<&[u16]>),
        lookup: AttributeMatch,
        initial: bool,
    ) -> Result<(), DomError> {
        let node = self.get(element)?;
        if node.kind != NodeKind::Element {
            return Err(DomError::InvalidInput(
                "Attributes are only supported on elements".to_owned(),
            ));
        }
        let local_name = if namespace.is_some() {
            name.split_once(':').map_or(name, |(_, local)| local)
        } else {
            name
        };
        if (local_name.is_empty()
            || local_name.contains('=')
            || name
                .bytes()
                .any(|b| matches!(b, 0 | b'\t' | b'\n' | b'\x0c' | b'\r' | b' ' | b'/' | b'>')))
            && !(initial && lookup == AttributeMatch::Namespace)
        {
            return Err(DomError::InvalidInput(format!(
                "Invalid attribute name: {name:?}"
            )));
        }
        // Normalize a name lookup once, whether the attribute already exists or not.
        let lower;
        let name = if lookup == AttributeMatch::Name && name.bytes().any(|b| b.is_ascii_uppercase())
            && node.in_html_document && node.is_html_element()
        {
            lower = name.to_ascii_lowercase();
            &lower
        } else {
            name
        };
        let index = if lookup == AttributeMatch::Name {
            node.attributes.iter().position(|(key, _)| key == name)
        } else {
            node.attribute_index_ns(namespace, local_name)
        };
        let normalized;
        let stored_name = match (lookup, index) {
            (AttributeMatch::Namespace, Some(i)) if node.attributes[i].0 != name => {
                normalized = node.attributes[i].0.clone();
                &normalized
            }
            _ => name,
        };
        let stored_namespace = index.map_or(namespace, |i| node.attribute_namespace(i));
        let is_html = node.is_html_element() && stored_namespace.is_none();
        let input = node.tag_name == "input";
        let option = node.tag_name == "option";
        let script = node.tag_name == "script";
        let sync_default_value = is_html
            && input
            && stored_name == "value"
            && !node.control.dirty_value
            && !node
                .input_attribute("type")
                .is_some_and(|ty| ty.eq_ignore_ascii_case("file"));
        let prior_owner = (!initial
            && is_html
            && input
            && stored_name == "form"
            && node.is_named_radio()
            && node.checkedness())
        .then(|| self.form_owner(element))
        .transpose()?;
        let type_was_radio = !initial
            && is_html
            && input
            && stored_name == "type"
            && node
                .input_attribute("type")
                .is_some_and(|ty| ty.eq_ignore_ascii_case("radio"));
        let affected = if stored_namespace.is_none() && stored_name == "id" && !initial {
            self.radio_owner_states_for_id(node.input_attribute("id"), Some(value))?
        } else {
            Vec::new()
        };
        // An update retains its namespace. Charge the name only when it is added or replaced.
        let mut new_units = utf16_code_units(value);
        let old_units = if let Some(i) = index {
            let (key, previous) = &node.attributes[i];
            let mut old = utf16_code_units(previous);
            if key != stored_name {
                old += utf16_code_units(key);
                new_units += utf16_code_units(stored_name);
            }
            old
        } else {
            new_units += utf16_code_units(stored_name) + stored_namespace.map_or(0, utf16_code_units);
            0
        };
        let old_units = if is_html && stored_name == "name" && node.tag_name == "iframe" {
            old_units
                + self
                    .frame_names
                    .get(&element)
                    .map_or(0, |n| utf16_code_units(&n.0))
        } else {
            old_units
        };
        if self.text_code_units + new_units > self.limits.max_text_code_units + old_units {
            return Err(DomError::ResourceLimit(
                "DOM text code unit limit exceeded".to_owned(),
            ));
        }
        let reflected_value = if !initial
            && is_html
            && input
            && stored_name == "type"
            && reflected_input_default(value).is_some()
            && !node.input_attribute("type").is_some_and(|old| {
                old.eq_ignore_ascii_case("file") || reflected_input_default(old).is_some()
            }) {
            node.control
                .value
                .as_ref()
                .filter(|v| !v.is_empty() && Some(v.as_str()) != node.input_attribute("value"))
                .cloned()
        } else {
            None
        };
        if let Some(raw) = &reflected_value {
            // Both the type change and the reflected attribute must fit before either is written.
            let old_value_units = node
                .input_attribute("value")
                .map_or(0, |v| 5 + utf16_code_units(v));
            if self.text_code_units + new_units + 5 + utf16_code_units(raw)
                > self.limits.max_text_code_units + old_units + old_value_units
            {
                return Err(DomError::ResourceLimit(
                    "DOM text code unit limit exceeded".to_owned(),
                ));
            }
        }
        let file_mode_changed = is_html
            && input
            && stored_name == "type"
            && index.is_some_and(|i| node.attributes[i].1.eq_ignore_ascii_case("file"))
                != value.eq_ignore_ascii_case("file");
        let ordinary_namespace = stored_namespace.is_none();
        self.text_code_units = self.text_code_units + new_units - old_units;
        let node_mut = self.nodes.get_mut(&element).unwrap();
        let frame_name =
            if stored_name == "name" && ordinary_namespace && node_mut.tag_name == "iframe" {
                self.frame_names.remove(&element)
            } else {
                None
            };
        let index_to_update = match stored_name {
            "id" if ordinary_namespace => self.ids.get_mut(),
            "name" if ordinary_namespace && node_mut.has_window_name() => {
                self.window_names.get_mut()
            }
            _ => None,
        };
        if let Some(ids) = index_to_update {
            self.window_name_revision
                .set(self.window_name_revision.get() + 1);
            let old = frame_name
                .as_ref()
                .map(|n| n.0.as_str())
                .or_else(|| index.map(|i| node_mut.attributes[i].1.as_str()))
                .unwrap_or("");
            if old != value {
                remove_indexed_id(ids, old, element);
                if !value.is_empty() {
                    ids.entry(value.to_owned()).or_default().insert(element);
                }
            }
        }
        if is_html && stored_name == "form" {
            if value.is_empty() {
                self.explicit_form_controls.remove(&element);
            } else {
                self.explicit_form_controls.insert(element);
            }
        }
        if script
            && stored_name == "async"
            && ordinary_namespace
            && matches!(
                node_mut.namespace_uri.as_deref(),
                Some(HTML_NAMESPACE | SVG_NAMESPACE)
            )
        {
            node_mut.force_async = false;
        }
        if file_mode_changed {
            node_mut.control.value = value.eq_ignore_ascii_case("file").then(String::new);
            node_mut.control.dirty_value = false;
            node_mut.control.user_edited_value = false;
        }
        if let Some(index) = index {
            if lookup == AttributeMatch::ReplaceNode {
                name.clone_into(&mut node_mut.attributes[index].0);
            }
            value.clone_into(&mut node_mut.attributes[index].1);
        } else {
            if is_html && stored_name == "form" && node_mut.tag_name != "img" {
                self.parser_form_owners.remove(&element);
            }
            node_mut
                .attributes
                .push((stored_name.to_owned(), value.to_owned()));
            node_mut
                .attribute_namespaces
                .push(namespace.map(str::to_owned));
        }
        if units.is_some() || !self.unpaired_attributes.is_empty() {
            let i = index.unwrap_or(node_mut.attributes.len() - 1);
            if let Some(saved) = self.unpaired_attributes.get_mut(&element) {
                saved.retain(|(key, _)| *key != i);
                if saved.is_empty() {
                    self.unpaired_attributes.remove(&element);
                }
            }
            if let Some(units) = units {
                self.unpaired_attributes
                    .entry(element)
                    .or_default()
                    .push((i, units.to_vec()));
            }
        }
        let normalized_name = stored_name;
        if is_html {
            if input {
                let ty = node_mut.input_attribute("type").unwrap_or("text");
                if sync_default_value
                    || (normalized_name == "type" && !ty.eq_ignore_ascii_case("file"))
                    || (matches!(normalized_name, "min" | "max" | "step" | "value")
                        && ty.eq_ignore_ascii_case("range"))
                    || (normalized_name == "multiple" && ty.eq_ignore_ascii_case("email"))
                    || (matches!(normalized_name, "alpha" | "colorspace")
                        && ty.eq_ignore_ascii_case("color"))
                {
                    node_mut.resanitize_input_value(
                        node_mut.control.dirty_value || normalized_name == "multiple",
                    );
                }
            }
            if input
                && normalized_name == "checked"
                && index.is_none()
                && !node_mut.control.dirty_checked
            {
                node_mut.control.checked = Some(true);
            } else if option
                && normalized_name == "selected"
                && !node_mut.control.dirty_selected
            {
                node_mut.control.selected = Some(true);
            }
        }
        if is_html && input && matches!(normalized_name, "name" | "type" | "checked" | "required") {
            if node_mut.affects_radio_group() {
                self.active_radios.insert(element);
            } else if !self.active_radios.is_empty() {
                self.active_radios.remove(&element);
            }
        }
        if !initial
            && is_html
            && input
            && node_mut.control.checked == Some(true)
            && match normalized_name {
                "name" => true,
                "type" => !type_was_radio,
                "checked" => index.is_none() && !node_mut.control.dirty_checked,
                "form" => prior_owner.is_some() && prior_owner != Some(self.form_owner(element)?),
                _ => false,
            }
        {
            self.select_radio(element);
        }
        if !affected.is_empty() {
            self.finish_radio_move(affected)?;
        }
        if normalized_name == "style" && self.may_remember_sizes.get() != Some(true) && mentions_intrinsic_size(value) {
            self.may_remember_sizes.set(Some(true));
        }
        if is_html && normalized_name == "media" {
            self.set_sheet_media(element, None, None)?;
        }
        if normalized_name == "type" && !self.inline_sheets.is_empty() {
            self.forget_inline_sheet(element);
        }
        if let Some(raw) = reflected_value {
            self.set_attribute_ns(element, None, "value", &raw)?;
        }
        self.revision += 1;
        Ok(())
    }

    /// Copy the scalar values and namespaces of a standalone native node.
    pub fn copy_attributes(
        &mut self,
        element: NodeId,
        source: &DocumentNode,
    ) -> Result<(), DomError> {
        self.copy_attribute_values(element, &source.attributes, &source.attribute_namespaces, &[])
    }

    /// Copy DOMString values, including unpaired UTF-16 units, from another tree.
    pub fn copy_attributes_from(
        &mut self,
        element: NodeId,
        tree: &Self,
        source: NodeId,
    ) -> Result<(), DomError> {
        let source = tree.get(source)?;
        self.copy_attribute_values(
            element,
            &source.attributes,
            &source.attribute_namespaces,
            tree.unpaired_attributes
                .get(&source.id)
                .map_or(&[], Vec::as_slice),
        )
    }

    fn copy_attribute_values(
        &mut self,
        element: NodeId,
        attributes: &[(String, String)],
        namespaces: &[Option<String>],
        saved: &[(usize, Vec<u16>)],
    ) -> Result<(), DomError> {
        for (index, (name, value)) in attributes.iter().enumerate() {
            let units = saved
                .iter()
                .find(|(i, _)| *i == index)
                .map(|(_, u)| u.as_slice());
            self.set_attribute_impl(
                element,
                namespaces.get(index).and_then(Option::as_deref),
                name,
                (value, units),
                AttributeMatch::Namespace,
                true,
            )?;
        }
        Ok(())
    }

    pub fn remove_attribute(&mut self, element: NodeId, name: &str) -> Result<bool, DomError> {
        let node = self.get(element)?;
        let normalized = node.normalize_attr_name(name);
        let index = node
            .attributes
            .iter()
            .position(|(key, _)| key == &normalized);
        self.remove_attribute_at(element, index)
    }

    pub fn get_attribute_ns(
        &self,
        element: NodeId,
        namespace: Option<&str>,
        local_name: &str,
    ) -> Result<Option<String>, DomError> {
        let node = self.get(element)?;
        Ok(node
            .attribute_index_ns(namespace, local_name)
            .map(|index| node.attributes[index].1.clone()))
    }

    pub fn remove_attribute_ns(
        &mut self,
        element: NodeId,
        namespace: Option<&str>,
        local_name: &str,
    ) -> Result<bool, DomError> {
        let index = self.get(element)?.attribute_index_ns(namespace, local_name);
        self.remove_attribute_at(element, index)
    }

    pub fn observe_attribute_list(
        &mut self,
        element: NodeId,
    ) -> Result<Vec<(usize, Vec<u16>, NodeId)>, DomError> {
        let len = self.get(element)?.attributes.len();
        let watch = self.observed_attribute_lists.entry(element).or_default();
        watch.len = len;
        Ok(std::mem::take(&mut watch.removed))
    }

    fn remove_attribute_at(
        &mut self,
        element: NodeId,
        index: Option<usize>,
    ) -> Result<bool, DomError> {
        let node = self.get(element)?;
        if node.kind != NodeKind::Element {
            return Err(DomError::InvalidInput(
                "Attributes are only supported on elements".to_owned(),
            ));
        }
        let Some(index) = index else {
            return Ok(false);
        };
        let is_html = node.is_html_element() && node.attribute_namespace(index).is_none();
        let name = &node.attributes[index].0;
        let affected = if node.attribute_namespace(index).is_none() && name == "id" {
            self.radio_owner_states_for_id(node.input_attribute("id"), None)?
        } else {
            Vec::new()
        };
        let prior_owner =
            (is_html && name == "form" && node.is_named_radio() && node.checkedness())
                .then(|| self.form_owner(element))
                .transpose()?;
        if let Some(watch) = self.observed_attribute_lists.get_mut(&element) {
            let mut original = index;
            let mut pos = 0;
            while pos < watch.removed.len() && watch.removed[pos].0 <= original {
                original += 1;
                pos += 1;
            }
            if original < watch.len {
                let units = self
                    .unpaired_attributes
                    .get(&element)
                    .and_then(|saved| saved.iter().find(|(i, _)| *i == index))
                    .map_or_else(
                        || {
                            self.nodes[&element].attributes[index]
                                .1
                                .encode_utf16()
                                .collect()
                        },
                        |(_, units)| units.clone(),
                    );
                watch.removed.insert(
                    pos,
                    (
                        original,
                        units,
                        self.secondary_owners
                            .get(&element)
                            .copied()
                            .unwrap_or(self.root),
                    ),
                );
            }
        }
        let node = self.nodes.get_mut(&element).unwrap();
        if let Some(saved) = self.unpaired_attributes.get_mut(&element) {
            saved.retain_mut(|(i, _)| {
                if *i == index {
                    return false;
                }
                if *i > index {
                    *i -= 1
                }
                true
            });
            if saved.is_empty() {
                self.unpaired_attributes.remove(&element);
            }
        }
        let (name, value) = node.attributes.remove(index);
        let namespace = node.attribute_namespaces.remove(index);
        if namespace.is_none() && name == "id" && let Some(ids) = self.ids.get_mut()
        {
            remove_indexed_id(ids, &value, element);
        }
        if name == "name" && namespace.is_none() && node.has_window_name() {
            let old = self.frame_names.remove(&element);
            if let Some((name, _)) = &old {
                self.text_code_units -= utf16_code_units(name);
            }
            if let Some(names) = self.window_names.get_mut() {
                remove_indexed_id(names, old.as_ref().map_or(&value, |n| &n.0), element);
            }
        }
        if is_html && name == "form" {
            self.explicit_form_controls.remove(&element);
        }
        let units = utf16_code_units(&name)
            + utf16_code_units(&value)
            + namespace.as_deref().map_or(0, utf16_code_units);
        self.text_code_units = self.text_code_units.saturating_sub(units);
        if is_html {
            if node.tag_name == "input" {
                if name == "type" && value.eq_ignore_ascii_case("file") {
                    node.control.dirty_value = false;
                    node.control.user_edited_value = false;
                }
                let ty = node.input_attribute("type").unwrap_or("text");
                if name == "type"
                    || (name == "value"
                        && !node.control.dirty_value
                        && !ty.eq_ignore_ascii_case("file"))
                    || (matches!(name.as_str(), "min" | "max" | "step" | "value")
                        && ty.eq_ignore_ascii_case("range"))
                    || (name == "multiple" && ty.eq_ignore_ascii_case("email"))
                    || (matches!(name.as_str(), "alpha" | "colorspace")
                        && ty.eq_ignore_ascii_case("color"))
                {
                    node.resanitize_input_value(node.control.dirty_value || name == "multiple");
                }
            }
            if node.tag_name == "input" && name == "checked" && !node.control.dirty_checked {
                node.control.checked = Some(false);
            } else if node.tag_name == "option"
                && name == "selected"
                && !node.control.dirty_selected
            {
                node.control.selected = Some(false);
            }
        }
        if is_html
            && node.tag_name == "input"
            && matches!(name.as_str(), "type" | "name" | "checked" | "required")
        {
            self.index_radio(element);
        }
        if prior_owner.is_some() && prior_owner != Some(self.form_owner(element)?) {
            self.select_radio(element);
        }
        self.finish_radio_move(affected)?;
        if is_html && name == "media" {
            self.set_sheet_media(element, None, None)?;
        }
        if name == "type" && !self.inline_sheets.is_empty() {
            self.forget_inline_sheet(element);
        }
        self.revision += 1;
        Ok(true)
    }

    pub fn get_attribute(&self, element: NodeId, name: &str) -> Result<Option<String>, DomError> {
        Ok(self.get(element)?.get_attribute(name).map(str::to_owned))
    }

    pub fn has_attribute(&self, element: NodeId, name: &str) -> Result<bool, DomError> {
        Ok(self.get(element)?.has_attribute(name))
    }

    pub fn unpaired_data(&self, id: NodeId) -> Option<&[u16]> {
        self.unpaired_data.get(&id).map(Vec::as_slice)
    }

    pub fn set_data_utf16(&mut self, id: NodeId, units: Vec<u16>) -> Result<(), DomError> {
        if let Ok(text) = String::from_utf16(&units) {
            return self.set_data(id, &text);
        }
        if self.unpaired_data(id) == Some(&units) {
            return Ok(());
        }
        let revision = self.revision;
        self.set_data(id, &String::from_utf16_lossy(&units))?;
        self.unpaired_data.insert(id, units);
        self.revision = revision + 1;
        Ok(())
    }

    // HTML character tokens can arrive in many pieces, especially adjacent CDATA sections.
    pub fn insert_parser_text<'a>(
        &mut self,
        parent: NodeId,
        before: Option<NodeId>,
        data: impl Into<std::borrow::Cow<'a, str>>,
    ) -> Result<(), DomError> {
        self.insert_parser_text_in(parent, before, data, false)
    }

    pub fn insert_parser_text_in<'a>(
        &mut self,
        parent: NodeId,
        before: Option<NodeId>,
        data: impl Into<std::borrow::Cow<'a, str>>,
        shadow: bool,
    ) -> Result<(), DomError> {
        let target = self.get(parent)?;
        if target.kind == NodeKind::Document {
            return Ok(());
        }
        let data = data.into();
        let previous = match before {
            Some(id) if self.shadow_options(parent).is_some() => {
                let mut prev = self.previous_sibling(id)?;
                while let Some(sibling) = prev {
                    if self.is_shadow_child(sibling) == shadow {
                        break;
                    }
                    prev = self.previous_sibling(sibling)?;
                }
                prev
            }
            Some(id) => self.previous_sibling(id)?,
            None if self.shadow_options(parent).is_some() => target
                .children
                .iter()
                .rev()
                .copied()
                .find(|id| self.is_shadow_child(*id) == shadow),
            None => target.children.last().copied(),
        };
        if let Some(id) = previous
            && self.get(id)?.kind == NodeKind::Text
        {
            let added = utf16_code_units(&data);
            if added > self.limits.max_text_code_units - self.text_code_units {
                return Err(DomError::ResourceLimit(
                    "DOM text code unit limit exceeded".into(),
                ));
            }
            if let Some(units) = self.unpaired_data.get_mut(&id) {
                units.extend(data.encode_utf16());
            }
            self.forget_inline_sheet(parent);
            self.get_mut(id)?.data.push_str(&data);
            self.text_code_units += added;
            self.revision += 1;
            return Ok(());
        }
        let text = self.allocate_node(
            self.node_document(parent),
            NodeKind::Text,
            String::new(),
            None,
            data.into_owned(),
            None,
        )?;
        if shadow {
            self.insert_shadow_child(parent, text, before)?;
        } else {
            self.insert(parent, text, before)?;
        }
        Ok(())
    }

    pub fn set_data(&mut self, node_id: NodeId, data: &str) -> Result<(), DomError> {
        self.ensure_open()?;
        let node = self
            .nodes
            .get_mut(&node_id)
            .ok_or_else(|| DomError::NotFound(format!("Unknown DOM node {node_id}")))?;
        if !matches!(
            node.kind,
            NodeKind::Text | NodeKind::CData | NodeKind::Comment | NodeKind::ProcessingInstruction
        ) {
            return Err(DomError::InvalidInput(
                "Node does not contain character data".to_owned(),
            ));
        }
        let old_units = utf16_code_units(&node.data);
        let new_units = utf16_code_units(data);
        if self.text_code_units + new_units > self.limits.max_text_code_units + old_units {
            return Err(DomError::ResourceLimit(
                "DOM text code unit limit exceeded".to_owned(),
            ));
        }
        self.text_code_units = self.text_code_units + new_units - old_units;
        self.unpaired_data.remove(&node_id);
        data.clone_into(&mut node.data);
        if let Some(parent) = node.parent {
            self.forget_inline_sheet(parent);
        }
        self.revision += 1;
        Ok(())
    }

    pub fn depth_of(&self, mut id: NodeId) -> usize {
        let mut depth = 0usize;
        while let Some(parent) = self.nodes.get(&id).and_then(|n| n.parent) {
            depth += 1;
            id = parent;
        }
        depth
    }

    fn max_subtree_height(&self, node: &DocumentNode) -> usize {
        let height = node
            .children
            .iter()
            .map(|&child| 1 + self.max_subtree_height(&self.nodes[&child]))
            .max()
            .unwrap_or(0);
        node.template_content.map_or(height, |fragment| {
            height.max(1 + self.max_subtree_height(&self.nodes[&fragment]))
        })
    }

    fn validate_insertion(
        &self,
        parent_id: NodeId,
        child_id: NodeId,
        before_id: Option<NodeId>,
        replacing: bool,
    ) -> Result<Option<Vec<NodeId>>, DomError> {
        let parent = self.get(parent_id)?;
        if !matches!(
            parent.kind,
            NodeKind::Document | NodeKind::Fragment | NodeKind::Element
        ) {
            return Err(DomError::HierarchyRequest(
                "Target parent cannot have child nodes".to_owned(),
            ));
        }
        let child = self.get(child_id)?;
        // A leaf next to an existing child cannot introduce a cycle or increase depth.
        let leaf_sibling = !parent.children.is_empty()
            && child.children.is_empty()
            && child.template_content.is_none()
            && child.kind != NodeKind::Fragment;
        let mut parent_depth = 0;
        if !leaf_sibling {
            // Template hosts count as ancestors for cycle and depth checks.
            let mut ancestor = parent;
            loop {
                if ancestor.id == child_id {
                    return Err(DomError::HierarchyRequest(
                        "Cannot create DOM tree cycles".to_owned(),
                    ));
                }
                let next = match ancestor.parent {
                    Some(id) => id,
                    None if ancestor.kind == NodeKind::Fragment => {
                        let Some(&host) = self.template_hosts.get(&ancestor.id) else {
                            break;
                        };
                        host
                    }
                    None => break,
                };
                parent_depth += 1;
                // A document cannot be inserted as a child and has no parent.
                if next == self.root && next != child_id {
                    break;
                }
                ancestor = &self.nodes[&next];
            }
        }
        if let Some(before) = before_id
            && parent.children.last() != Some(&before)
            && self.parent_of(before)? != Some(parent_id)
        {
            return Err(DomError::NotFound(
                "Reference is not a child of parent".into(),
            ));
        }
        if child.kind == NodeKind::Document {
            return Err(DomError::HierarchyRequest(
                "Cannot insert a Document node as a child".into(),
            ));
        }
        let incoming = if child.kind == NodeKind::Fragment {
            child.children.as_slice()
        } else {
            std::slice::from_ref(&child_id)
        };
        if parent.kind == NodeKind::Document {
            // replaceChildren validates against the document after all old children are removed.
            let children = if replacing && before_id.is_none() {
                &[][..]
            } else {
                &parent.children
            };
            let pos = before_id.map_or(children.len(), |id| {
                children.iter().position(|&c| c == id).unwrap()
            });
            let prospective = children[..pos]
                .iter()
                .chain(incoming)
                .chain(&children[pos + usize::from(replacing && before_id.is_some())..]);
            let mut elements = 0usize;
            let mut doctypes = 0usize;
            for &cid in prospective {
                let cnode = self.get(cid)?;
                if cnode.kind == NodeKind::Element {
                    elements += 1;
                }
                if cnode.kind == NodeKind::Doctype {
                    doctypes += 1;
                }
                if cnode.kind.is_text()
                    || elements > 1
                    || doctypes > 1
                    || (cnode.kind == NodeKind::Doctype && elements > 0)
                {
                    return Err(DomError::HierarchyRequest(
                        "Invalid document child hierarchy".to_owned(),
                    ));
                }
            }
        }
        for &inc_id in incoming {
            let inc = if inc_id == child_id {
                child
            } else {
                self.get(inc_id)?
            };
            if inc.kind == NodeKind::Doctype && parent.kind != NodeKind::Document {
                return Err(DomError::HierarchyRequest(
                    "Doctype nodes may only be inserted under a Document".to_owned(),
                ));
            }
            // An acyclic path cannot contain more nodes than the whole tree.
            if !leaf_sibling
                && self.nodes.len() > self.limits.max_depth
                && parent_depth + 1 + self.max_subtree_height(inc) > self.limits.max_depth
            {
                return Err(DomError::ResourceLimit(
                    "DOM depth limit exceeded".to_owned(),
                ));
            }
        }
        Ok((child.kind == NodeKind::Fragment).then(|| child.children.clone()))
    }

    pub fn append(&mut self, parent_id: NodeId, child_id: NodeId) -> Result<NodeId, DomError> {
        self.insert(parent_id, child_id, None)
    }

    pub fn insert(
        &mut self,
        parent_id: NodeId,
        child_id: NodeId,
        before_id: Option<NodeId>,
    ) -> Result<NodeId, DomError> {
        self.insert_or_replace(parent_id, child_id, before_id, false, false)
    }

    /// Reorder within one shadow-including tree without disconnecting the subtree.
    /// Shadow roots use their host as the native backing parent.
    pub fn move_before(
        &mut self,
        parent: NodeId,
        child: NodeId,
        before: Option<NodeId>,
        shadow: bool,
    ) -> Result<Vec<NodeId>, DomError> {
        let node = self.get(child)?;
        if node.parent.is_none()
            || matches!(
                node.kind,
                NodeKind::Doctype | NodeKind::Fragment | NodeKind::Document
            )
        {
            return Err(DomError::HierarchyRequest(
                "Expected a parented Element or CharacterData".into(),
            ));
        }
        let mut root = self.get(parent)?;
        while root.id != child
            && let Some(id) = root.parent
        {
            root = self.get(id)?;
        }
        if root.id == child || !self.contains(root.id, child) {
            return Err(DomError::HierarchyRequest(
                "Cannot move across trees or into a descendant".into(),
            ));
        }
        let connected = root.kind == NodeKind::Document;
        if let Some(reference) = before
            && (self.shadow_edges.get(&reference) == Some(&parent)) != shadow
        {
            return Err(DomError::NotFound(
                "Reference is not a child of this parent".into(),
            ));
        }
        // Only ordinary removal runs the unfocusing steps.
        let focused = self.active_element.take();
        let result = self.insert_or_replace(parent, child, before, false, shadow);
        self.active_element = focused;
        result?;
        let mut reactions = Vec::new();
        if connected && !self.custom_elements.is_empty() {
            let mut stack = vec![child];
            while let Some(id) = stack.pop() {
                if self.custom_elements.get(&id).is_some_and(|el| el.defined) {
                    reactions.push(id);
                }
                let children = &self.get(id)?.children;
                if self.shadow_edges.is_empty() {
                    stack.extend(children.iter().rev().copied());
                } else {
                    for shadow in [false, true] {
                        stack.extend(
                            children
                                .iter()
                                .rev()
                                .filter(|c| self.shadow_edges.contains_key(c) == shadow),
                        );
                    }
                }
            }
        }
        Ok(reactions)
    }

    /// Whether a descendant belongs to the requested side of the host boundary.
    pub fn contains_in_scope(&self, root: NodeId, mut child: NodeId, shadow: bool) -> bool {
        if !self.has_shadow_edges() {
            return !shadow && self.contains(root, child);
        }
        if root == child {
            return !shadow;
        }
        while let Ok(Some(parent)) = self.parent_of(child) {
            let edge = self.is_shadow_child(child);
            if parent == root {
                return edge == shadow;
            }
            if edge {
                break;
            }
            child = parent;
        }
        false
    }

    fn tree_scope(&self, mut id: NodeId) -> Result<(NodeId, bool), DomError> {
        while let Some(parent) = self.parent_of(id)? {
            if self.shadow_edges.get(&id) == Some(&parent) {
                return Ok((parent, true));
            }
            id = parent;
        }
        Ok((id, false))
    }

    /// Retarget a hit outside the shadow roots visible to the querying document or root.
    pub fn retarget_hit(&self, mut id: NodeId, scope_host: Option<NodeId>) -> NodeId {
        if self.shadow_edges.is_empty() {
            return id;
        }
        while let Ok((host, true)) = self.tree_scope(id) {
            let mut scope = scope_host;
            while let Some(current) = scope {
                if current == host {
                    return id;
                }
                scope = self
                    .tree_scope(current)
                    .ok()
                    .and_then(|(parent, shadow)| shadow.then_some(parent));
            }
            id = host;
        }
        id
    }

    pub fn push_shadow_including_children(&self, node: &DocumentNode, stack: &mut Vec<NodeId>) {
        let children = node.children.iter().rev().copied();
        if !self.shadow_hosts.is_empty()
            && !node.children.is_empty()
            && self.shadow_hosts.contains_key(&node.id)
        {
            stack.extend(children.clone().filter(|id| !self.is_shadow_child(*id)));
            stack.extend(children.filter(|id| self.is_shadow_child(*id)));
        } else {
            stack.extend(children);
        }
    }

    pub fn has_shadow_edges(&self) -> bool {
        !self.shadow_edges.is_empty()
    }

    pub fn set_shadow_scoped_registry(&mut self, host: NodeId, scoped: bool) {
        if let Some((options, _)) = self.shadow_hosts.get_mut(&host) {
            options.scoped_registry = scoped;
        }
    }

    pub fn is_shadow_child(&self, id: NodeId) -> bool {
        !self.shadow_edges.is_empty() && self.shadow_edges.contains_key(&id)
    }

    pub fn shadow_options(&self, host: NodeId) -> Option<ShadowRootOptions> {
        self.shadow_hosts.get(&host).map(|(options, _)| *options)
    }

    pub fn accepts_declarative_shadow(&self, id: NodeId) -> Result<bool, DomError> {
        let host = self.get(id)?;
        Ok(host.is_html_element() && self.shadow_options(id).is_none()
            && (matches!(host.tag_name.as_str(),
                "article" | "aside" | "blockquote" | "body" | "div" | "footer" | "h1" | "h2" |
                "h3" | "h4" | "h5" | "h6" | "header" | "main" | "nav" | "p" | "section" | "span")
                || valid_custom_element_name(&host.tag_name)))
    }

    pub fn attach_shadow_root(
        &mut self,
        host: NodeId,
        options: ShadowRootOptions,
    ) -> Result<(), DomError> {
        self.get(host)?;
        self.shadow_hosts.insert(host, (options, None));
        Ok(())
    }

    /// Bind the runtime's shadow root fragment so adoption moves its document too.
    pub fn attach_shadow_fragment(
        &mut self,
        host: NodeId,
        options: ShadowRootOptions,
        root: NodeId,
    ) -> Result<(), DomError> {
        if self.get(root)?.kind != NodeKind::Fragment || !self.get(host)?.is_html_element() {
            return Err(DomError::InvalidInput(
                "Expected a shadow host and fragment".into(),
            ));
        }
        self.shadow_hosts.insert(host, (options, Some(root)));
        Ok(())
    }

    fn first_named_slot(&self, host: NodeId, name: &str) -> Option<NodeId> {
        let mut pending: Vec<_> = self
            .get(host)
            .ok()?
            .children
            .iter()
            .rev()
            .copied()
            .filter(|id| self.is_shadow_child(*id))
            .collect();
        while let Some(id) = pending.pop() {
            let node = self.get(id).ok()?;
            if node.is_html_element()
                && node.tag_name == "slot"
                && node.get_attribute("name").unwrap_or("") == name
            {
                return Some(id);
            }
            pending.extend(
                node.children
                    .iter()
                    .rev()
                    .copied()
                    .filter(|id| !self.is_shadow_child(*id)),
            );
        }
        None
    }

    /// Follow the rendering tree: light children enter at their assigned slot,
    /// and a slot with assigned nodes omits its fallback subtree.
    pub fn flat_parent(&self, id: NodeId) -> Option<NodeId> {
        let node = self.get(id).ok()?;
        let parent = node.parent?;
        if self.shadow_hosts.is_empty() || self.is_shadow_child(id) {
            return Some(parent);
        }
        if self.shadow_hosts.contains_key(&parent) {
            return self.first_named_slot(parent, node.get_attribute("slot").unwrap_or(""));
        }
        let p = self.get(parent).ok()?;
        if p.tag_name == "slot"
            && p.is_html_element()
            && let Ok((host, true)) = self.tree_scope(parent)
        {
            let name = p.get_attribute("name").unwrap_or("");
            if self.first_named_slot(host, name) == Some(parent)
                && self.get(host).ok()?.children.iter().any(|id| {
                    !self.is_shadow_child(*id)
                        && self.get(*id).is_ok_and(|n| {
                            (n.kind == NodeKind::Element || n.kind.is_text())
                                && n.get_attribute("slot").unwrap_or("") == name
                        })
                })
            {
                return None;
            }
        }
        Some(parent)
    }

    pub fn insert_shadow_child(
        &mut self,
        host: NodeId,
        child: NodeId,
        before: Option<NodeId>,
    ) -> Result<NodeId, DomError> {
        self.insert_or_replace(host, child, before, false, true)
    }

    fn insert_or_replace(
        &mut self,
        parent_id: NodeId,
        child_id: NodeId,
        before_id: Option<NodeId>,
        replacing: bool,
        shadow: bool,
    ) -> Result<NodeId, DomError> {
        let fragment_children =
            self.validate_insertion(parent_id, child_id, before_id, replacing)?;
        let incoming = fragment_children
            .as_deref()
            .unwrap_or(std::slice::from_ref(&child_id));
        let adopt_into = (!self.secondary_owners.is_empty())
            .then(|| self.node_document(parent_id))
            .filter(|&doc| fragment_children.is_some() || self.node_document(child_id) != doc);
        if let Some(doc) = adopt_into {
            self.check_template_adoption(child_id, doc)?;
        }
        if before_id == Some(child_id) {
            // Ordinary insertBefore removes the focused subtree even at the same position.
            if self.clear_focus_in(child_id) {
                self.revision += 1;
            }
            // The position is unchanged, but a live iterator observes removal.
            if !self.iterators.is_empty() {
                self.adjust_iterators_before_removal(child_id);
            }
            if (self.shadow_edges.get(&child_id) == Some(&parent_id)) != shadow {
                let radios = self.radio_move_states(child_id, Some(parent_id))?;
                self.reset_separated_form_owners(child_id);
                if shadow {
                    self.shadow_edges.insert(child_id, parent_id);
                } else {
                    self.shadow_edges.remove(&child_id);
                }
                self.revision += 1;
                self.finish_radio_move(radios)?;
            }
            return Ok(child_id);
        }
        let mut reference = before_id;
        if replacing {
            if let Some(old) = before_id {
                reference = self.detach(old)?;
                if reference == Some(child_id) {
                    reference = self.next_sibling(child_id)?;
                }
            } else {
                self.remove_children(parent_id)?;
            }
        }
        for &inc_id in incoming {
            let radio_states = self.radio_move_states(inc_id, Some(parent_id))?;
            if let Some(doc) = adopt_into
                && (fragment_children.is_none() || self.node_document(inc_id) != doc)
            {
                self.set_node_document(inc_id, doc)?;
            }
            if !self.iterators.is_empty() && self.get(inc_id)?.parent.is_some() {
                self.adjust_iterators_before_removal(inc_id);
            }
            if let Some(old_parent) = self
                .nodes
                .get_mut(&inc_id)
                .unwrap()
                .parent
                .replace(parent_id)
            {
                self.forget_moved_sheets(inc_id);
                self.forget_inline_sheet(old_parent);
                self.clear_focus_in(inc_id);
                if !self.parser_form_owners.is_empty() {
                    self.reset_separated_form_owners(inc_id);
                }
                self.nodes
                    .get_mut(&old_parent)
                    .unwrap()
                    .children
                    .retain(|&c| c != inc_id);
            }
            self.forget_inline_sheet(parent_id);
            let parent_node = self.nodes.get_mut(&parent_id).unwrap();
            if let Some(before) = reference {
                // Foster-parented nodes usually precede the last child (the open table).
                let idx = if parent_node.children.last() == Some(&before) {
                    parent_node.children.len() - 1
                } else {
                    parent_node
                        .children
                        .iter()
                        .position(|&c| c == before)
                        .unwrap_or(parent_node.children.len())
                };
                parent_node.children.insert(idx, inc_id);
            } else {
                parent_node.children.push(inc_id);
            }
            if shadow {
                self.shadow_edges.insert(inc_id, parent_id);
            } else if !self.shadow_edges.is_empty() {
                self.shadow_edges.remove(&inc_id);
            }
            self.revision += 1;
            self.finish_radio_move(radio_states)?;
        }
        Ok(child_id)
    }

    pub fn remove(&mut self, child_id: NodeId) -> Result<NodeId, DomError> {
        self.detach(child_id)?;
        Ok(child_id)
    }

    // Return the following sibling while the removal index is known.
    fn detach(&mut self, child_id: NodeId) -> Result<Option<NodeId>, DomError> {
        let parent = self.get(child_id)?.parent;
        if let Some(parent) = parent {
            self.forget_inline_sheet(parent);
            self.forget_moved_sheets(child_id);
        }
        let radio_states = self.radio_move_states(child_id, None)?;
        self.clear_focus_in(child_id);
        let mut next = None;
        if parent.is_some() && !self.parser_form_owners.is_empty() {
            self.reset_separated_form_owners(child_id);
        }
        if parent.is_some() && !self.iterators.is_empty() {
            self.adjust_iterators_before_removal(child_id);
        }
        if let Some(parent_id) = parent
            && let Some(parent_node) = self.nodes.get_mut(&parent_id)
        {
            let siblings = &mut parent_node.children;
            if siblings.last() == Some(&child_id) {
                siblings.pop();
            } else if let Some(index) = siblings.iter().position(|&id| id == child_id) {
                siblings.remove(index);
                next = siblings.get(index).copied();
            }
        }
        if let Some(child_node) = self.nodes.get_mut(&child_id) {
            child_node.parent = None;
        }
        if !self.shadow_edges.is_empty() {
            self.shadow_edges.remove(&child_id);
        }
        self.finish_radio_move(radio_states)?;
        self.revision += 1;
        Ok(next)
    }

    fn remove_children(&mut self, parent: NodeId) -> Result<(), DomError> {
        while let Some(child) = self.first_child(parent)? {
            self.remove(child)?;
        }
        Ok(())
    }

    pub fn replace_children(
        &mut self,
        parent: NodeId,
        child: Option<NodeId>,
    ) -> Result<(), DomError> {
        if let Some(child) = child {
            self.insert_or_replace(parent, child, None, true, false)?;
        } else if matches!(
            self.get(parent)?.kind,
            NodeKind::Document | NodeKind::Fragment | NodeKind::Element
        ) {
            self.remove_children(parent)?;
        } else {
            return Err(DomError::HierarchyRequest(
                "Target parent cannot have child nodes".into(),
            ));
        }
        Ok(())
    }

    pub fn replace_child(
        &mut self,
        parent_id: NodeId,
        new_child: NodeId,
        old_child: NodeId,
    ) -> Result<NodeId, DomError> {
        self.insert_or_replace(parent_id, new_child, Some(old_child), true, false)?;
        Ok(old_child)
    }

    pub fn clone_node(&mut self, id: NodeId, deep: bool) -> Result<NodeId, DomError> {
        self.clone_node_into(id, deep, self.node_document(id), &mut |_, _, _| {})
    }

    pub fn clone_node_into(
        &mut self,
        id: NodeId,
        deep: bool,
        doc: NodeId,
        on_element: &mut impl FnMut(NodeId, NodeId, NodeId),
    ) -> Result<NodeId, DomError> {
        let node = self.get(id)?;
        let kind = node.kind;
        let template = node.template_content;
        let children = if deep {
            node.children.clone()
        } else {
            Vec::new()
        };
        let cloned_id = match kind {
            NodeKind::Document => {
                let copy = self.create_document(node.in_html_document)?;
                let mode = if id == self.root {
                    self.mode
                } else {
                    self.parsed_document_mode(id)
                };
                self.parsed_documents
                    .insert(copy, (self.document_url(id)?.to_owned(), mode));
                copy
            }
            NodeKind::Element => {
                let html = node.is_html_element();
                let namespace = if html {
                    None
                } else {
                    node.namespace_uri.clone()
                };
                let prefixed = node.prefixed_name.clone();
                let tag = node.tag_name.clone();
                let state =
                    if !node.attributes.is_empty() || node.control != ControlState::default() {
                        Some((
                            node.attributes.clone(),
                            node.attribute_namespaces.clone(),
                            node.control.clone(),
                            node.is_named_radio(),
                        ))
                    } else {
                        None
                    };
                let el = self.create_element_in(
                    doc,
                    if html {
                        Some(HTML_NAMESPACE)
                    } else {
                        namespace.as_deref()
                    },
                    prefixed.as_deref(),
                    tag,
                )?;
                if let Some(value) = self.is_value(id) {
                    self.initialize_is_value(el, value.to_vec())?;
                }
                if let Some((attrs, namespaces, control, radio)) = state {
                    let saved = self.unpaired_attributes.get(&id).cloned();
                    self.copy_attribute_values(
                        el,
                        &attrs,
                        &namespaces,
                        saved.as_deref().unwrap_or_default(),
                    )?;
                    self.nodes.get_mut(&el).unwrap().control = ControlState {
                        custom_validity: None,
                        indeterminate: false,
                        ..control
                    };
                    if radio {
                        self.index_radio(el);
                    }
                }
                on_element(id, el, doc);
                el
            }
            _ => self.allocate_node(
                doc,
                kind,
                node.tag_name.clone(),
                node.namespace_uri.clone(),
                node.data.clone(),
                node.doctype.as_deref().cloned(),
            )?,
        };
        if let Some(units) = self.unpaired_data.get(&id) {
            self.unpaired_data.insert(cloned_id, units.clone());
        }
        if deep {
            let doc = if kind == NodeKind::Document {
                cloned_id
            } else {
                doc
            };
            for child_id in children {
                if self.is_shadow_child(child_id) {
                    continue;
                }
                let cloned_child = self.clone_node_into(child_id, true, doc, on_element)?;
                self.append_cloned_child(cloned_id, cloned_child)?;
            }
            if let Some(src_tpl) = template
                && let Some(dst_tpl) = self.get(cloned_id)?.template_content
            {
                let tpl_children = self.get(src_tpl)?.children.clone();
                let owner = self.node_document(dst_tpl);
                for child_id in tpl_children {
                    let cloned_child = self.clone_node_into(child_id, true, owner, on_element)?;
                    self.append_cloned_child(dst_tpl, cloned_child)?;
                }
            }
        }
        Ok(cloned_id)
    }

    // The nodes are fresh, in the same document, and their source already had this
    // edge. No adoption, cycle, depth, or removal checks are needed here.
    fn append_cloned_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), DomError> {
        let radios = self.radio_move_states(child, Some(parent))?;
        self.nodes.get_mut(&child).unwrap().parent = Some(parent);
        self.nodes.get_mut(&parent).unwrap().children.push(child);
        self.revision += 1;
        self.finish_radio_move(radios)
    }

    pub fn text_content(&self, id: NodeId) -> Result<String, DomError> {
        let node = self.get(id)?;
        match node.kind {
            NodeKind::Document | NodeKind::Doctype => Ok(String::new()),
            NodeKind::Text
            | NodeKind::CData
            | NodeKind::Comment
            | NodeKind::ProcessingInstruction => Ok(node.data.clone()),
            NodeKind::Element | NodeKind::Fragment => {
                if let Some(units) = self.text_content_utf16(id)? {
                    return Ok(String::from_utf16_lossy(&units));
                }
                let mut out = String::new();
                self.collect_text(id, &mut out);
                Ok(out)
            }
        }
    }

    pub fn text_content_utf16(&self, id: NodeId) -> Result<Option<Vec<u16>>, DomError> {
        if self.unpaired_data.is_empty() {
            return Ok(None);
        }
        let node = self.get(id)?;
        if !matches!(node.kind, NodeKind::Element | NodeKind::Fragment) {
            return Ok(self.unpaired_data.get(&id).cloned());
        }
        let mut out = Vec::new();
        let mut pending: Vec<_> = node.children.iter().rev().copied().collect();
        while let Some(child) = pending.pop() {
            let node = self.get(child)?;
            if node.kind.is_text() {
                self.append_text_units(node, &mut out);
            } else {
                pending.extend(node.children.iter().rev().copied());
            }
        }
        Ok(Some(out))
    }

    fn append_text_units(&self, node: &DocumentNode, out: &mut Vec<u16>) {
        if let Some(units) = self.unpaired_data(node.id) {
            out.extend_from_slice(units);
        } else {
            out.extend(node.data.encode_utf16());
        }
    }

    fn collect_text(&self, id: NodeId, out: &mut String) {
        let Some(node) = self.nodes.get(&id) else {
            return;
        };
        if node.kind.is_text() {
            out.push_str(&node.data);
            return;
        }
        for &child in &node.children {
            self.collect_text(child, out);
        }
    }

    pub fn set_text_content(&mut self, id: NodeId, text: &str) -> Result<(), DomError> {
        let kind = self.get(id)?.kind;
        match kind {
            NodeKind::Document | NodeKind::Doctype => Ok(()),
            NodeKind::Text
            | NodeKind::CData
            | NodeKind::Comment
            | NodeKind::ProcessingInstruction => self.set_data(id, text),
            NodeKind::Element | NodeKind::Fragment => {
                let new_text_node = if text.is_empty() {
                    None
                } else {
                    Some(self.create_text(text)?)
                };
                let existing_children = self.get(id)?.children.clone();
                for child in existing_children {
                    self.remove(child)?;
                }
                if let Some(text_id) = new_text_node {
                    self.append(id, text_id)?;
                }
                self.revision += 1;
                Ok(())
            }
        }
    }

    pub fn parent_of(&self, id: NodeId) -> Result<Option<NodeId>, DomError> {
        Ok(self.get(id)?.parent)
    }

    pub fn parent_element_of(&self, id: NodeId) -> Result<Option<NodeId>, DomError> {
        let parent = self.get(id)?.parent;
        Ok(parent.filter(|&pid| {
            self.nodes
                .get(&pid)
                .is_some_and(|n| n.kind == NodeKind::Element)
        }))
    }

    pub fn children_of(&self, id: NodeId) -> Result<&[NodeId], DomError> {
        Ok(&self.get(id)?.children)
    }

    pub fn element_children_of(&self, id: NodeId) -> Result<Vec<NodeId>, DomError> {
        Ok(self
            .get(id)?
            .children
            .iter()
            .copied()
            .filter(|cid| {
                self.nodes
                    .get(cid)
                    .is_some_and(|n| n.kind == NodeKind::Element)
            })
            .collect())
    }

    pub fn first_child(&self, id: NodeId) -> Result<Option<NodeId>, DomError> {
        Ok(self.get(id)?.children.first().copied())
    }

    pub fn last_child(&self, id: NodeId) -> Result<Option<NodeId>, DomError> {
        Ok(self.get(id)?.children.last().copied())
    }

    fn adjacent_sibling(&self, id: NodeId, offset: isize) -> Result<Option<NodeId>, DomError> {
        let Some(parent) = self.get(id)?.parent else {
            return Ok(None);
        };
        let siblings = &self.get(parent)?.children;
        // Sequential walks usually resume at the last returned index. Check
        // the ID so a mutation or another walk can never make the hint stale.
        let hint = self.sibling_hint.get();
        let index = if siblings.get(hint) == Some(&id) {
            hint
        } else if let Some(index) = siblings.iter().position(|&c| c == id) {
            index
        } else {
            return Ok(None);
        };
        Ok(index.checked_add_signed(offset).and_then(|i| {
            let node = siblings.get(i)?;
            self.sibling_hint.set(i);
            Some(*node)
        }))
    }

    pub fn previous_sibling(&self, id: NodeId) -> Result<Option<NodeId>, DomError> {
        self.adjacent_sibling(id, -1)
    }

    pub fn next_sibling(&self, id: NodeId) -> Result<Option<NodeId>, DomError> {
        self.adjacent_sibling(id, 1)
    }

    pub fn previous_element_sibling(&self, mut id: NodeId) -> Result<Option<NodeId>, DomError> {
        while let Some(prev) = self.previous_sibling(id)? {
            if self.get(prev)?.kind == NodeKind::Element {
                return Ok(Some(prev));
            }
            id = prev;
        }
        Ok(None)
    }

    pub fn next_element_sibling(&self, mut id: NodeId) -> Result<Option<NodeId>, DomError> {
        while let Some(next) = self.next_sibling(id)? {
            if self.get(next)?.kind == NodeKind::Element {
                return Ok(Some(next));
            }
            id = next;
        }
        Ok(None)
    }

    pub fn document_element(&self) -> Result<Option<NodeId>, DomError> {
        self.document_element_in(self.root)
    }

    pub fn document_element_in(&self, document: NodeId) -> Result<Option<NodeId>, DomError> {
        Ok(self.get(document)?.children.iter().copied().find(|&id| {
            self.nodes
                .get(&id)
                .is_some_and(|n| n.kind == NodeKind::Element)
        }))
    }

    pub fn head(&self) -> Result<Option<NodeId>, DomError> {
        let Some(html) = self.document_element()? else {
            return Ok(None);
        };
        Ok(self.get(html)?.children.iter().copied().find(|&id| {
            self.nodes
                .get(&id)
                .is_some_and(|n| n.is_html_element() && n.tag_name == "head")
        }))
    }

    pub fn body(&self) -> Result<Option<NodeId>, DomError> {
        self.document_body(self.root)
    }

    pub fn document_body(&self, doc: NodeId) -> Result<Option<NodeId>, DomError> {
        let Some(root) = self
            .get(doc)?
            .children
            .iter()
            .filter_map(|id| self.nodes.get(id))
            .find(|node| node.kind == NodeKind::Element)
        else {
            return Ok(None);
        };
        if !root.is_html_element() || root.tag_name != "html" {
            return Ok(None);
        }
        Ok(root.children.iter().copied().find(|&id| {
            self.nodes.get(&id).is_some_and(|n| {
                n.is_html_element() && matches!(n.tag_name.as_str(), "body" | "frameset")
            })
        }))
    }

    pub fn title(&self) -> Result<String, DomError> {
        self.ensure_open()?;
        let mut stack = vec![self.root];
        while let Some(id) = stack.pop() {
            let Some(node) = self.nodes.get(&id) else {
                continue;
            };
            if node.is_html_element() && node.tag_name == "title" {
                let raw = self.text_content(id)?;
                return Ok(collapse_ascii_whitespace(&raw));
            }
            for &child in node.children.iter().rev() {
                stack.push(child);
            }
        }
        Ok(String::new())
    }

    pub fn set_title(&mut self, value: &str) -> Result<(), DomError> {
        self.ensure_open()?;
        let head = if let Some(h) = self.head()? {
            h
        } else {
            let html = if let Some(el) = self.document_element()? {
                el
            } else {
                let el = self.create_element("html")?;
                self.append(self.root, el)?;
                el
            };
            let h = self.create_element("head")?;
            let first = self.first_child(html)?;
            self.insert(html, h, first)?;
            h
        };
        let title_el = if let Some(existing) =
            self.get(head)?.children.iter().copied().find(|&id| {
                self.nodes
                    .get(&id)
                    .is_some_and(|n| n.is_html_element() && n.tag_name == "title")
            }) {
            existing
        } else {
            let t = self.create_element("title")?;
            self.append(head, t)?;
            t
        };
        self.set_text_content(title_el, value)
    }

    fn clear_focus_in(&mut self, subtree: NodeId) -> bool {
        if self
            .active_element
            .is_some_and(|id| self.contains(subtree, id))
        {
            self.active_element = None;
            return true;
        }
        false
    }

    pub fn focused_element(&self) -> Option<NodeId> {
        self.active_element
    }

    pub fn active_element(&self) -> Result<Option<NodeId>, DomError> {
        self.ensure_open()?;
        if let Some(active) = self.active_element
            && self.is_connected(active)
        {
            return Ok(Some(active));
        }
        self.body()
    }

    pub fn set_active_element(&mut self, element: Option<NodeId>) -> Result<(), DomError> {
        self.ensure_open()?;
        if let Some(id) = element {
            let node = self.get(id)?;
            if node.kind != NodeKind::Element {
                return Err(DomError::InvalidInput(
                    "Active element must be an Element".to_owned(),
                ));
            }
        }
        self.active_element = element;
        self.revision += 1;
        Ok(())
    }

    pub fn hovered_element(&self) -> Option<NodeId> {
        if self.closed {
            return None;
        }
        self.hovered_element.filter(|&id| self.is_connected(id))
    }

    pub fn set_hovered_element(&mut self, element: Option<NodeId>) {
        if !self.closed {
            self.hovered_element = element;
            self.revision += 1;
        }
    }

    pub fn target_element(&self) -> Result<Option<NodeId>, DomError> {
        self.ensure_open()?;
        if let Some(target) = self.target_element
            && self.is_connected(target)
        {
            return Ok(Some(target));
        }
        Ok(None)
    }

    pub fn set_target_element(&mut self, element: Option<NodeId>) -> Result<(), DomError> {
        self.ensure_open()?;
        if let Some(id) = element {
            let node = self.get(id)?;
            if node.kind != NodeKind::Element {
                return Err(DomError::InvalidInput(
                    "Target element must be an Element".to_owned(),
                ));
            }
        }
        self.target_element = element;
        self.revision += 1;
        Ok(())
    }

    /// Select the target element matching the current document URL's `#fragment` according to HTML rules:
    /// first element with matching `id`, or else first `<a>` element with matching `name`.
    pub fn select_fragment_target(&self) -> Result<Option<NodeId>, DomError> {
        self.ensure_open()?;
        let Some((_, raw_fragment)) = self.url.split_once('#') else {
            return Ok(None);
        };
        if raw_fragment.is_empty() {
            return Ok(None);
        }
        let decoded = percent_decode_lossy(raw_fragment);
        let mut by_name = None;
        let mut stack = vec![self.root];
        while let Some(id) = stack.pop() {
            let Some(node) = self.nodes.get(&id) else {
                continue;
            };
            if node.kind == NodeKind::Element {
                if node
                    .get_attribute("id")
                    .is_some_and(|v| v == decoded || v == raw_fragment)
                {
                    return Ok(Some(id));
                }
                if by_name.is_none()
                    && node.is_html_element()
                    && node.tag_name == "a"
                    && node
                        .get_attribute("name")
                        .is_some_and(|v| v == decoded || v == raw_fragment)
                {
                    by_name = Some(id);
                }
            }
            for &child in node.children.iter().rev() {
                stack.push(child);
            }
        }
        Ok(by_name)
    }

    pub fn child_text_content(&self, id: NodeId) -> Result<String, DomError> {
        let children = self
            .get(id)?
            .children
            .iter()
            .map(|id| &self.nodes[id])
            .filter(|node| node.kind.is_text());
        if !self.unpaired_data.is_empty()
            && children
                .clone()
                .any(|node| self.unpaired_data.contains_key(&node.id))
        {
            // A split can put the two halves of a surrogate pair in adjacent nodes.
            let mut units = Vec::new();
            for node in children {
                self.append_text_units(node, &mut units);
            }
            return Ok(String::from_utf16_lossy(&units));
        }
        Ok(children.map(|node| node.data.as_str()).collect())
    }

    pub fn control_value(&self, id: NodeId) -> Result<String, DomError> {
        let node = self.get(id)?;
        if let Some(ref val) = node.control.value {
            return Ok(val.clone());
        }
        if node.is_html_element() {
            match node.tag_name.as_str() {
                "input" | "button" | "data" | "meter" | "param" => {
                    return Ok(node.get_attribute("value").unwrap_or("").to_owned());
                }
                "textarea" => {
                    let text = self.child_text_content(id)?;
                    return Ok(if text.contains('\r') {
                        text.replace("\r\n", "\n").replace('\r', "\n")
                    } else {
                        text
                    });
                }
                "option" => {
                    if let Some(attr) = node.get_attribute("value") {
                        return Ok(attr.to_owned());
                    }
                    let text = self.text_content(id)?;
                    return Ok(collapse_ascii_whitespace(&text));
                }
                "select" => {
                    let mut all_options = Vec::new();
                    for &child in &node.children {
                        if let Ok(cnode) = self.get(child) && cnode.is_html_element() {
                            if cnode.tag_name == "option" {
                                all_options.push(child);
                            } else if cnode.tag_name == "optgroup" {
                                for &gchild in &cnode.children {
                                    if let Ok(gcnode) = self.get(gchild)
                                        && gcnode.is_html_element()
                                        && gcnode.tag_name == "option"
                                    {
                                        all_options.push(gchild);
                                    }
                                }
                            }
                        }
                    }
                    for &opt_id in &all_options {
                        if self.control_selected(opt_id)? {
                            return self.control_value(opt_id);
                        }
                    }
                    if let Some(&first_opt) = all_options.first() {
                        return self.control_value(first_opt);
                    }
                    return Ok(String::new());
                }
                _ => {}
            }
        }
        Ok(String::new())
    }

    pub fn reset_input_value(&mut self, id: NodeId) -> Result<(), DomError> {
        self.get_mut(id)?.reset_input_value();
        self.revision += 1;
        Ok(())
    }

    pub fn set_control_value(&mut self, id: NodeId, value: &str) -> Result<(), DomError> {
        self.change_control_value(id, value, false)
    }

    pub fn change_control_value(
        &mut self,
        id: NodeId,
        value: &str,
        user_edit: bool,
    ) -> Result<(), DomError> {
        let node_mut = self.get_mut(id)?;
        node_mut.control.value = Some(
            if node_mut.tag_name == "input" && node_mut.is_html_element() {
                let ty = node_mut
                    .input_attribute("type")
                    .filter(|s| !s.eq_ignore_ascii_case("text"));
                if ty.and_then(reflected_input_default).is_some() {
                    return self.set_attribute_ns(id, None, "value", value);
                }
                node_mut.sanitize_input_value(ty, value)
            } else if node_mut.tag_name == "textarea" && value.contains('\r') {
                value.replace("\r\n", "\n").replace('\r', "\n")
            } else {
                value.to_owned()
            },
        );
        node_mut.control.user_edited_value = user_edit;
        node_mut.control.dirty_value = true;
        self.revision += 1;
        Ok(())
    }

    pub fn control_checked(&self, id: NodeId) -> Result<bool, DomError> {
        let node = self.get(id)?;
        Ok(node.checkedness())
    }

    fn radio_group_member(&self, id: NodeId) -> impl Fn(&DocumentNode) -> bool {
        let radio = &self.nodes[&id];
        let name = radio.attribute_index_ns(None, "name");
        let scope = self.tree_scope(id);
        let owner = self.form_owner(id);
        move |other| {
            if other.id == id {
                return true;
            }
            let Some(i) = name else { return false };
            if radio.attributes[i].1.is_empty() {
                return false;
            }
            let Some(j) = other.attribute_index_ns(None, "name") else {
                return false;
            };
            self.same_attribute_value(radio, i, other, j)
                && self.tree_scope(other.id) == scope
                && self.form_owner(other.id) == owner
        }
    }

    fn radio_group(&self, id: NodeId, checked_only: bool) -> impl Iterator<Item = &DocumentNode> {
        let member = self.radio_group_member(id);
        self.active_radios
            .iter()
            .map(|id| &self.nodes[id])
            .filter(move |other| (!checked_only || other.checkedness()) && member(other))
    }

    // Inserting a checked radio into a disconnected, ownerless subtree does not
    // select it. Becoming connected or acquiring a different form owner does.
    fn radio_move_states(
        &self,
        root: NodeId,
        destination: Option<NodeId>,
    ) -> Result<Vec<RadioOwnerChange>, DomError> {
        if self.active_radios.len() < 2 {
            return Ok(Vec::new());
        }
        let moved = self.get(root)?;
        let leaf = moved.children.is_empty();
        let moved_id = moved.input_attribute("id");
        let mut states = Vec::new();
        let moves_parser_form = !self.parser_form_owners.is_empty()
            && moved.parent.is_some()
            && (!leaf || (moved.tag_name == "form" && moved.is_html_element()));
        if leaf && moved_id.is_none() && !moves_parser_form {
            // A removed leaf cannot have peers. Between two ownerless detached roots,
            // neither becoming connected nor changing owner can apply.
            let Some(parent) = destination else {
                return Ok(states);
            };
            if moved.checkedness() && self.active_radios.contains(&root) {
                let ownerless_root = |id| {
                    let p = &self.nodes[&id];
                    p.parent.is_none()
                        && p.kind != NodeKind::Document
                        && !(p.is_html_element() && p.tag_name == "form")
                };
                if !ownerless_root(parent) || moved.parent.is_some_and(|id| !ownerless_root(id)) {
                    states.push(RadioOwnerChange {
                        radio: root,
                        old_form: if moved.parent.is_none() {
                            None
                        } else {
                            self.form_owner(root)?
                        },
                        moved: true,
                    });
                }
            }
            return Ok(states);
        }
        for &id in &self.active_radios {
            let radio = &self.nodes[&id];
            if !radio.checkedness() {
                continue;
            }
            let inside = id == root || (!leaf && self.contains(root, id));
            // Nodes entering or leaving tree order can change the first ID match for an external radio.
            if inside
                || (moves_parser_form
                    && self
                        .parser_form_owners
                        .get(&id)
                        .is_some_and(|&owner| self.contains(root, owner)))
                || radio
                    .input_attribute("form")
                    .is_some_and(|target| !target.is_empty() && (!leaf || moved_id == Some(target)))
            {
                states.push(RadioOwnerChange {
                    radio: id,
                    old_form: self.form_owner(id)?,
                    moved: inside,
                });
            }
        }
        // Insertion steps visit descendants in tree order, which can differ from creation order.
        if states.len() > 1 {
            states.sort_by(|a, b| {
                if a.radio == b.radio {
                    std::cmp::Ordering::Equal
                } else if crate::compare_document_position(self, a.radio, b.radio)
                    & crate::DOCUMENT_POSITION_FOLLOWING
                    != 0
                {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                }
            });
        }
        Ok(states)
    }

    fn finish_radio_move(&mut self, states: Vec<RadioOwnerChange>) -> Result<(), DomError> {
        for RadioOwnerChange {
            radio: id,
            old_form: old,
            moved,
        } in states
        {
            if self.nodes[&id].checkedness()
                && ((moved && self.contains(self.node_document(id), id))
                    || self.form_owner(id)? != old)
            {
                self.select_radio(id);
            }
        }
        Ok(())
    }

    fn radio_owner_states_for_id(
        &self,
        before: Option<&str>,
        after: Option<&str>,
    ) -> Result<Vec<RadioOwnerChange>, DomError> {
        let mut states = Vec::new();
        if self.active_radios.len() >= 2
            && (before != after || !self.unpaired_attributes.is_empty())
        {
            for &id in &self.active_radios {
                let node = &self.nodes[&id];
                if node.checkedness()
                    && let Some(target) = node.input_attribute("form")
                    && !target.is_empty()
                    && (Some(target) == before || Some(target) == after)
                {
                    states.push(RadioOwnerChange {
                        radio: id,
                        old_form: self.form_owner(id)?,
                        moved: false,
                    });
                }
            }
        }
        Ok(states)
    }
    fn index_radio(&mut self, id: NodeId) {
        let n = &self.nodes[&id];
        if n.affects_radio_group() {
            self.active_radios.insert(id);
        } else if !self.active_radios.is_empty() {
            self.active_radios.remove(&id);
        }
    }
    fn select_radio(&mut self, id: NodeId) -> Option<NodeId> {
        let node = &self.nodes[&id];
        if self.active_radios.len() < 2
            || (node.parent.is_none() && node.children.is_empty())
            || !self.active_radios.contains(&id)
        {
            return None;
        }
        let others: Vec<_> = self
            .radio_group(id, true)
            .filter(|n| n.id != id)
            .map(|n| n.id)
            .collect();
        let previous = others.first().copied();
        for peer in others {
            self.nodes.get_mut(&peer).unwrap().control.checked = Some(false);
            self.index_radio(peer);
        }
        previous
    }

    pub(crate) fn radio_group_is_unchecked(&self, radio: &DocumentNode) -> bool {
        !radio.checkedness()
            && (!radio.is_named_radio()
                || self.active_radios.is_empty()
                || self.radio_group(radio.id, true).next().is_none())
    }

    pub fn radio_value_missing(&self, id: NodeId) -> Result<bool, DomError> {
        if self.get(id)?.input_attribute("name").is_none_or(str::is_empty) {
            return Ok(false);
        }
        let mut required = false;
        for radio in self.radio_group(id, false) {
            if self.control_checked(radio.id)? {
                return Ok(false);
            }
            required |= radio.input_attribute("required").is_some();
        }
        Ok(required)
    }

    pub fn set_control_checked(&mut self, id: NodeId, checked: bool) -> Result<(), DomError> {
        self.change_checked(id, checked, true).map(|_| ())
    }

    fn change_checked(
        &mut self,
        id: NodeId,
        checked: bool,
        dirty: bool,
    ) -> Result<Option<NodeId>, DomError> {
        let node = self.get_mut(id)?;
        node.control.checked = Some(checked);
        node.control.dirty_checked |= dirty;
        let named = node.is_named_radio();
        self.revision += 1;
        if named {
            self.index_radio(id);
            if checked {
                return Ok(self.select_radio(id));
            }
        }
        Ok(None)
    }

    pub fn activate_radio(&mut self, id: NodeId) -> Result<Option<NodeId>, DomError> {
        let was_checked = self.control_checked(id)?;
        let peer = self.change_checked(id, true, true)?;
        Ok(if was_checked { Some(id) } else { peer })
    }

    pub fn cancel_radio_activation(
        &mut self,
        id: NodeId,
        previous: Option<NodeId>,
    ) -> Result<(), DomError> {
        if let Some(peer) = previous {
            let radio = self.get(id)?;
            let other = self.get(peer)?;
            if id == peer
                || (radio.is_named_radio()
                    && other.is_named_radio()
                    && self.radio_group_member(id)(other))
            {
                self.change_checked(peer, true, false)?;
                return Ok(());
            }
        }
        self.set_control_checked(id, false)
    }

    pub fn set_indeterminate(&mut self, id: NodeId, value: bool) -> Result<(), DomError> {
        self.get_mut(id)?.control.indeterminate = value;
        self.revision += 1;
        Ok(())
    }

    pub fn control_selected(&self, id: NodeId) -> Result<bool, DomError> {
        let node = self.get(id)?;
        if let Some(sel) = node.control.selected {
            return Ok(sel);
        }
        Ok(node.has_attribute("selected"))
    }

    pub fn set_control_selected(&mut self, id: NodeId, selected: bool) -> Result<(), DomError> {
        let node_mut = self.get_mut(id)?;
        node_mut.control.selected = Some(selected);
        node_mut.control.dirty_selected = true;
        self.revision += 1;
        Ok(())
    }

    pub fn is_inert(&self, mut id: NodeId) -> bool {
        while let Some(node) = self.nodes.get(&id) {
            if node.is_html_element() && node.has_attribute("inert") {
                return true;
            }
            let Some(p) = node.parent else {
                break;
            };
            id = p;
        }
        false
    }

    pub fn is_content_editable(&self, mut id: NodeId) -> bool {
        if self.is_inert(id) {
            return false;
        }
        while let Some(node) = self.nodes.get(&id) {
            if node.is_html_element() {
                if let Some(attr) = node.get_attribute("contenteditable") {
                    let v = attr.trim().to_ascii_lowercase();
                    if v.is_empty() || v == "true" || v == "plaintext-only" {
                        return true;
                    }
                    if v == "false" {
                        return false;
                    }
                }
            }
            let Some(p) = node.parent else {
                break;
            };
            id = p;
        }
        false
    }

    pub fn set_document_url(&mut self, new_url: &str) -> Result<(), DomError> {
        self.url = normalize_document_url(new_url)?;
        self.revision += 1;
        Ok(())
    }

    pub fn will_validate(&self, id: NodeId) -> bool {
        let Ok(node) = self.get(id) else {
            return false;
        };
        if !node.is_html_element() || self.is_disabled(id) {
            return false;
        }
        match node.tag_name.as_str() {
            "input" => {
                let ty = node.input_attribute("type").unwrap_or("text");
                if ["hidden", "button", "reset"]
                    .iter()
                    .any(|t| ty.eq_ignore_ascii_case(t))
                    || node.input_attribute("readonly").is_some()
                {
                    return false;
                }
            }
            "button" if crate::effective_button_type(self, id) == "submit" => {}
            "textarea" if !node.has_attribute("readonly") => {}
            "select" => {}
            _ => return false,
        }
        let mut ancestor = node.parent;
        while let Some(n) = ancestor.and_then(|id| self.get(id).ok()) {
            if n.is_html_element() && n.tag_name == "datalist" {
                return false;
            }
            ancestor = n.parent;
        }
        true
    }

    pub fn set_custom_validity(&mut self, id: NodeId, message: String) -> Result<(), DomError> {
        self.get_mut(id)?.control.custom_validity = (!message.is_empty()).then_some(message);
        self.revision += 1;
        Ok(())
    }

    pub fn is_disabled(&self, mut id: NodeId) -> bool {
        if self.is_inert(id) {
            return true;
        }
        let Ok(node) = self.get(id) else {
            return false;
        };
        if !node.is_html_element()
            || !matches!(
                node.tag_name.as_str(),
                "button" | "input" | "select" | "textarea" | "optgroup" | "option" | "fieldset"
            )
        {
            return false;
        }
        if node.has_attribute("disabled") {
            return true;
        }
        let is_option = node.tag_name == "option";
        while let Some(parent_id) = self.nodes.get(&id).and_then(|n| n.parent) {
            if let Some(parent) = self.nodes.get(&parent_id) && parent.is_html_element() {
                if is_option
                    && matches!(parent.tag_name.as_str(), "optgroup" | "select")
                    && parent.has_attribute("disabled")
                {
                    return true;
                }
                if parent.tag_name == "fieldset" && parent.has_attribute("disabled") {
                    let first_legend = parent.children.iter().copied().find(|&cid| {
                        self.nodes
                            .get(&cid)
                            .is_some_and(|cn| cn.is_html_element() && cn.tag_name == "legend")
                    });
                    if first_legend.is_none_or(|legend_id| !self.contains(legend_id, id)) {
                        return true;
                    }
                }
            }
            id = parent_id;
        }
        false
    }

    pub fn document_origin(&self) -> String {
        extract_origin(&self.url)
    }

    pub fn document_domain(&self) -> String {
        extract_hostname(&self.url)
    }
}

fn collapse_ascii_whitespace(input: &str) -> String {
    let mut out = String::new();
    for word in input.split_ascii_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

fn normalize_document_url(raw: &str) -> Result<String, DomError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.contains(':') {
        return Err(DomError::InvalidInput(format!(
            "Invalid document URL: {raw:?}"
        )));
    }
    if let Some((scheme_and_auth, rest)) = trimmed.split_once("://") {
        let scheme = scheme_and_auth.to_ascii_lowercase();
        let (authority, path_and_more) = match rest.find(['/', '?', '#']) {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, "/"),
        };
        let normalized_authority = authority.to_ascii_lowercase();
        let final_path = if path_and_more.starts_with(['?', '#']) {
            format!("/{path_and_more}")
        } else {
            path_and_more.to_owned()
        };
        Ok(format!("{scheme}://{normalized_authority}{final_path}"))
    } else {
        Ok(trimmed.to_owned())
    }
}

pub fn extract_hostname(url: &str) -> String {
    let Some((_, rest)) = url.split_once("://") else {
        return String::new();
    };
    let authority = match rest.find(['/', '?', '#']) {
        Some(idx) => &rest[..idx],
        None => rest,
    };
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if host_port.starts_with('[') {
        if let Some(end) = host_port.find(']') {
            return host_port[..=end].to_ascii_lowercase();
        }
    }
    host_port
        .split_once(':')
        .map_or(host_port, |(h, _)| h)
        .to_ascii_lowercase()
}

pub fn extract_origin(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return "null".to_owned();
    };
    let scheme_lower = scheme.to_ascii_lowercase();
    if !matches!(scheme_lower.as_str(), "http" | "https" | "ws" | "wss") {
        return "null".to_owned();
    }
    let authority = match rest.find(['/', '?', '#']) {
        Some(idx) => &rest[..idx],
        None => rest,
    };
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, h)| h)
        .to_ascii_lowercase();
    let default_port = match scheme_lower.as_str() {
        "http" | "ws" => Some("80"),
        "https" | "wss" => Some("443"),
        _ => None,
    };
    let stripped = if let (Some((h, p)), Some(def)) = (host_port.rsplit_once(':'), default_port)
        && p == def
    {
        h
    } else {
        host_port.as_str()
    };
    format!("{scheme_lower}://{stripped}")
}

fn percent_decode_lossy(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            decoded.push((hi << 4) | lo);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

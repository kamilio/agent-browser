//! CSS selector parser, specificity engine, and DOM query evaluator.

use crate::tree::{DocumentNode, DocumentTree, DomError, NodeId, NodeKind, utf16_code_units};

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

pub const MAX_SELECTOR_CODE_UNITS: usize = 8192;
pub const MAX_SELECTOR_COMPONENTS: usize = 256;
pub const MAX_SELECTOR_NESTING: usize = 16;

const MAX_CACHED_SELECTORS: usize = 4096;
const MAX_CACHED_SELECTOR_BYTES: usize = 512 * 1024;

#[derive(Default)]
struct SelectorCache {
    entries: HashMap<String, Rc<Vec<ComplexSelector>>>,
    insertion_order: VecDeque<String>,
    source_bytes: usize,
}

thread_local! {
    static SELECTOR_CACHE: RefCell<SelectorCache> = RefCell::new(SelectorCache::default());
}

// Cache syntax only. Matches always inspect the current tree and scope, so
// DOM mutations and pseudo-class state never require invalidating this cache.
fn cached_selector_list(selector: &str) -> Result<Rc<Vec<ComplexSelector>>, DomError> {
    if let Some(parsed) = SELECTOR_CACHE.with(|cache| cache.borrow().entries.get(selector).cloned()) {
        return Ok(parsed);
    }
    let parsed = Rc::new(parse_selector_list(selector)?);
    SELECTOR_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        while cache.entries.len() >= MAX_CACHED_SELECTORS
            || cache.source_bytes + selector.len() > MAX_CACHED_SELECTOR_BYTES
        {
            let Some(oldest) = cache.insertion_order.pop_front() else {
                break;
            };
            cache.entries.remove(&oldest);
            cache.source_bytes -= oldest.len();
        }
        cache.source_bytes += selector.len();
        cache.insertion_order.push_back(selector.to_owned());
        cache.entries.insert(selector.to_owned(), parsed.clone());
    });
    Ok(parsed)
}

#[test]
fn parsed_selector_cache_bounds_entries_and_source_storage() {
    SELECTOR_CACHE.with(|cache| *cache.borrow_mut() = SelectorCache::default());
    for index in 0..MAX_CACHED_SELECTORS + 20 {
        cached_selector_list(&format!(".entry{index}")).unwrap();
    }
    SELECTOR_CACHE.with(|cache| {
        let cache = cache.borrow();
        assert_eq!(cache.entries.len(), MAX_CACHED_SELECTORS);
        assert!(!cache.entries.contains_key(".entry0"));
    });
    for index in 0..600 {
        cached_selector_list(&format!(".long{index}{}", "x".repeat(1024))).unwrap();
        SELECTOR_CACHE.with(|cache| {
            let cache = cache.borrow();
            assert!(cache.entries.len() <= MAX_CACHED_SELECTORS);
            assert!(cache.source_bytes <= MAX_CACHED_SELECTOR_BYTES);
        });
    }
    SELECTOR_CACHE.with(|cache| *cache.borrow_mut() = SelectorCache::default());
}

pub type Specificity = [u32; 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combinator {
    Descendant,
    Child,
    NextSibling,
    SubsequentSibling,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttrOp {
    Exists,
    Equals,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Substring,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimpleSelector {
    Universal,
    NoNamespace,
    Type(String),
    Id(String),
    Class(String),
    ClassPrefix(String),
    Attribute {
        any_namespace: bool,
        name: String,
        op: AttrOp,
        value: String,
        case_insensitive: Option<bool>,
    },
    Pseudo(String),
    PseudoElement(String),
    Lang(Vec<String>),
    Nth {
        step: i32,
        offset: i32,
        from_end: bool,
        of_type: bool,
        of_selectors: Option<Vec<ComplexSelector>>,
    },
    Is(Vec<ComplexSelector>),
    Where(Vec<ComplexSelector>),
    Not(Vec<ComplexSelector>),
    Has(Vec<RelativeSelector>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompoundSelector {
    pub simples: Vec<SimpleSelector>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComplexSelector {
    /// Ordered from leftmost ancestor/sibling to rightmost subject:
    /// `parts[0]` has `combinator: None`; `parts[i]` (`i > 0`) has the combinator between `parts[i-1]` and `parts[i]`.
    pub parts: Vec<(Option<Combinator>, CompoundSelector)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelativeSelector {
    pub leading: Combinator,
    pub selector: ComplexSelector,
}

impl ComplexSelector {
    pub fn specificity(&self) -> Specificity {
        let mut total = [0u32, 0u32, 0u32];
        for (_, compound) in &self.parts {
            let s = compound.specificity();
            total[0] = total[0].saturating_add(s[0]);
            total[1] = total[1].saturating_add(s[1]);
            total[2] = total[2].saturating_add(s[2]);
        }
        total
    }
}

impl CompoundSelector {
    pub fn specificity(&self) -> Specificity {
        let mut total = [0u32, 0u32, 0u32];
        for simple in &self.simples {
            let add = match simple {
                SimpleSelector::Universal | SimpleSelector::NoNamespace => [0, 0, 0],
                SimpleSelector::Type(_) | SimpleSelector::PseudoElement(_) => [0, 0, 1],
                SimpleSelector::Id(_) => [1, 0, 0],
                SimpleSelector::Class(_)
                | SimpleSelector::ClassPrefix(_)
                | SimpleSelector::Attribute { .. }
                | SimpleSelector::Pseudo(_)
                | SimpleSelector::Lang(_) => [0, 1, 0],
                SimpleSelector::Nth { of_selectors, .. } => {
                    let mut base: Specificity = [0, 1, 0];
                    if let Some(list) = of_selectors {
                        let max = max_specificity(list);
                        base[0] = base[0].saturating_add(max[0]);
                        base[1] = base[1].saturating_add(max[1]);
                        base[2] = base[2].saturating_add(max[2]);
                    }
                    base
                }
                SimpleSelector::Where(_) => [0, 0, 0],
                SimpleSelector::Is(list) | SimpleSelector::Not(list) => max_specificity(list),
                SimpleSelector::Has(rel_list) => rel_list
                    .iter()
                    .map(|r| r.selector.specificity())
                    .max()
                    .unwrap_or([0, 0, 0]),
            };
            total[0] = total[0].saturating_add(add[0]);
            total[1] = total[1].saturating_add(add[1]);
            total[2] = total[2].saturating_add(add[2]);
        }
        total
    }
}

fn max_specificity(list: &[ComplexSelector]) -> Specificity {
    list.iter()
        .map(ComplexSelector::specificity)
        .max()
        .unwrap_or([0, 0, 0])
}

pub fn parse_selector_list(input: &str) -> Result<Vec<ComplexSelector>, DomError> {
    if utf16_code_units(input) > MAX_SELECTOR_CODE_UNITS {
        return Err(DomError::ResourceLimit(
            "Selector length limit exceeded".to_owned(),
        ));
    }
    SelectorParser::new(input).parse_complex_list(false)
}

/// selector() feature queries require one fully supported complex selector,
/// even where ordinary matching would discard an invalid list member.
pub fn supports_selector(input: &str) -> bool {
    if utf16_code_units(input) > MAX_SELECTOR_CODE_UNITS {
        return false;
    }
    let mut parser = SelectorParser::new(input);
    parser.strict_support = true;
    parser
        .parse_complex_list(false)
        .is_ok_and(|list| list.len() == 1)
}

/// Parse the single pseudo-element accepted by getComputedStyle, without selector-list whitespace.
pub fn cssom_pseudo(input: &str) -> Option<String> {
    if utf16_code_units(input) > MAX_SELECTOR_CODE_UNITS {
        return None;
    }
    let mut parser = SelectorParser::new(input);
    parser.strict_support = true;
    match parser.parse_pseudo().ok()? {
        SimpleSelector::PseudoElement(name) if parser.peek().is_none() => Some(name),
        _ => None,
    }
}

/// Generate a selector for automation locators from a nonempty element ID.
pub fn id_selector(id: &str) -> String {
    use std::fmt::Write;
    let mut selector = String::with_capacity(id.len() + 1);
    selector.push('#');
    for (i, ch) in id.char_indices() {
        if ch.is_ascii_digit() && (i == 0 || (i == 1 && id.starts_with('-')))
            || ch.is_ascii_control()
        {
            write!(selector, "\\{:x} ", ch as u32).unwrap();
        } else {
            if ch.is_ascii() && !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' && id != "-")
            {
                selector.push('\\');
            }
            selector.push(ch);
        }
    }
    selector
}

pub fn selector_specificity(selector: &str) -> Result<Specificity, DomError> {
    let list = parse_selector_list(selector)?;
    Ok(max_specificity(&list))
}

struct SelectorParser<'a> {
    input: &'a str,
    pos: usize,
    nesting: usize,
    components: usize,
    inside_has: bool,
    strict_support: bool,
}

impl<'a> SelectorParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            input,
            pos: 0,
            nesting: 0,
            components: 0,
            inside_has: false,
            strict_support: false,
        }
    }

    fn nested(&self, input: &'a str) -> Self {
        Self {
            input,
            pos: 0,
            nesting: self.nesting + 1,
            ..*self
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.input.len()
    }

    fn peek(&self) -> Option<char> {
        self.input[self.pos..].chars().next()
    }

    fn next_char(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn skip_comment(&mut self) {
        let body = &self.input[self.pos + 2..];
        self.pos += 2 + body.find("*/").map_or(body.len(), |end| end + 2);
    }

    fn skip_whitespace(&mut self) -> bool {
        let mut spaced = false;
        while let Some(ch) = self.peek() {
            if matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0c') {
                self.pos += 1;
                spaced = true;
            } else if ch == '/' && self.input[self.pos..].starts_with("/*") {
                self.skip_comment();
            } else {
                break;
            }
        }
        spaced
    }

    fn bump_component(&mut self) -> Result<(), DomError> {
        self.components += 1;
        if self.components > MAX_SELECTOR_COMPONENTS {
            return Err(DomError::ResourceLimit(
                "Selector component limit exceeded".to_owned(),
            ));
        }
        Ok(())
    }

    fn parse_complex_list(&mut self, forgiving: bool) -> Result<Vec<ComplexSelector>, DomError> {
        let mut list = Vec::new();
        loop {
            let start = self.pos;
            match self.parse_complex() {
                Ok(complex) if self.is_eof() || self.peek() == Some(',') => list.push(complex),
                Err(e @ DomError::ResourceLimit(_)) => return Err(e),
                _ if forgiving && !self.strict_support => {
                    self.pos = start;
                    self.take_component_values(b',')?;
                }
                Err(e) => return Err(e),
                _ => {
                    return Err(DomError::SyntaxError(
                        "Unexpected token in selector list".to_owned(),
                    ));
                }
            }
            if self.is_eof() {
                break;
            }
            self.pos += 1; // comma
        }
        Ok(list)
    }

    fn parse_relative_list(&mut self) -> Result<Vec<RelativeSelector>, DomError> {
        self.skip_whitespace();
        if self.is_eof() {
            return Err(DomError::SyntaxError(
                "Relative selector list cannot be empty".to_owned(),
            ));
        }
        let mut list = Vec::new();
        loop {
            self.skip_whitespace();
            let leading = match self.peek() {
                Some('>') => {
                    self.next_char();
                    self.skip_whitespace();
                    Combinator::Child
                }
                Some('+') => {
                    self.next_char();
                    self.skip_whitespace();
                    Combinator::NextSibling
                }
                Some('~') => {
                    self.next_char();
                    self.skip_whitespace();
                    Combinator::SubsequentSibling
                }
                _ => Combinator::Descendant,
            };
            let selector = self.parse_complex()?;
            list.push(RelativeSelector { leading, selector });
            self.skip_whitespace();
            if self.peek() == Some(',') {
                self.next_char();
                self.skip_whitespace();
                if self.is_eof() {
                    return Err(DomError::SyntaxError(
                        "Trailing comma in relative selector list".to_owned(),
                    ));
                }
            } else if self.is_eof() {
                break;
            } else {
                return Err(DomError::SyntaxError(
                    "Unexpected token in relative selector list".to_owned(),
                ));
            }
        }
        Ok(list)
    }

    fn parse_complex(&mut self) -> Result<ComplexSelector, DomError> {
        self.skip_whitespace();
        let first = self.parse_compound()?;
        let mut parts = vec![(None, first)];
        loop {
            let had_ws = self.skip_whitespace();
            if self.is_eof() || matches!(self.peek(), Some(',' | ')')) {
                break;
            }
            let combinator = match self.peek() {
                Some('>') => {
                    self.next_char();
                    self.skip_whitespace();
                    Combinator::Child
                }
                Some('+') => {
                    self.next_char();
                    self.skip_whitespace();
                    Combinator::NextSibling
                }
                Some('~') => {
                    self.next_char();
                    self.skip_whitespace();
                    Combinator::SubsequentSibling
                }
                _ if had_ws => Combinator::Descendant,
                _ => break,
            };
            let next_compound = self.parse_compound()?;
            parts.push((Some(combinator), next_compound));
        }
        Ok(ComplexSelector { parts })
    }

    fn parse_compound(&mut self) -> Result<CompoundSelector, DomError> {
        let mut simples = Vec::new();
        loop {
            match self.peek() {
                None | Some(',' | ')' | '>' | '+' | '~') => break,
                Some(' ' | '\t' | '\n' | '\r' | '\x0c') => break,
                Some('/') if self.input[self.pos..].starts_with("/*") => self.skip_comment(),
                Some('#') => {
                    self.next_char();
                    let id = self.parse_identifier()?;
                    self.bump_component()?;
                    simples.push(SimpleSelector::Id(id));
                }
                Some('.') => {
                    self.next_char();
                    let class = self.parse_identifier()?;
                    self.bump_component()?;
                    if class.ends_with('-') && self.peek() == Some('*') {
                        self.pos += 1;
                        simples.push(SimpleSelector::ClassPrefix(class));
                    } else {
                        simples.push(SimpleSelector::Class(class));
                    }
                }
                Some('[') => {
                    let attr = self.parse_attribute()?;
                    self.bump_component()?;
                    simples.push(attr);
                }
                Some(':') => {
                    let pseudo = self.parse_pseudo()?;
                    self.bump_component()?;
                    if let SimpleSelector::PseudoElement(name) = &pseudo {
                        let mut marker_allowed = matches!(name.as_str(), "before" | "after");
                        simples.push(pseudo);
                        while self.peek() == Some(':') {
                            let next = self.parse_pseudo()?;
                            match &next {
                                SimpleSelector::PseudoElement(name)
                                    if marker_allowed && name == "marker" => {}
                                SimpleSelector::Pseudo(name)
                                    if matches!(
                                        name.as_str(),
                                        "hover"
                                            | "active"
                                            | "focus"
                                            | "focus-visible"
                                            | "focus-within"
                                    ) => {}
                                _ => {
                                    return Err(DomError::SyntaxError(
                                        "Invalid selector after pseudo-element".to_owned(),
                                    ));
                                }
                            }
                            marker_allowed = false;
                            self.bump_component()?;
                            simples.push(next);
                        }
                        self.skip_whitespace();
                        if !self.is_eof() && self.peek() != Some(',') {
                            return Err(DomError::SyntaxError(
                                "Expected end of pseudo-element selector".to_owned(),
                            ));
                        }
                        break;
                    }
                    simples.push(pseudo);
                }
                Some(_) => {
                    if !simples.is_empty() {
                        return Err(DomError::SyntaxError(
                            "Type selector must appear first in compound selector".to_owned(),
                        ));
                    }
                    if self.input[self.pos..].starts_with("*|") {
                        self.pos += 2;
                    } else if self.peek() == Some('|') {
                        self.pos += 1;
                        simples.push(SimpleSelector::NoNamespace);
                    }
                    if self.peek() == Some('*') {
                        self.pos += 1;
                        simples.push(SimpleSelector::Universal);
                    } else {
                        simples.push(SimpleSelector::Type(self.parse_identifier()?));
                    }
                    self.bump_component()?;
                }
            }
        }
        if simples.is_empty() {
            return Err(DomError::SyntaxError(
                "Expected selector component".to_owned(),
            ));
        }
        Ok(CompoundSelector { simples })
    }

    fn parse_identifier(&mut self) -> Result<String, DomError> {
        let input = &self.input.as_bytes()[self.pos..];
        if matches!(input.first(), Some(b'0'..=b'9'))
            || input.first() == Some(&b'-')
                && !input.get(1).is_some_and(|b| {
                    b.is_ascii_alphabetic() || matches!(b, b'_' | b'-' | b'\\' | 0 | 128..=255)
                })
        {
            return Err(DomError::SyntaxError(
                "Expected CSS identifier in selector".to_owned(),
            ));
        }
        let mut out = String::new();
        loop {
            let start = self.pos;
            let bytes = self.input.as_bytes();
            while let Some(&b) = bytes.get(self.pos) {
                if !(b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | 128..=255)) {
                    break;
                }
                self.pos += 1;
            }
            out.push_str(&self.input[start..self.pos]);
            match bytes.get(self.pos) {
                Some(b'\\') => {
                    self.pos += 1;
                    if matches!(self.peek(), Some('\n' | '\r' | '\x0c')) {
                        return Err(DomError::SyntaxError(
                            "Unexpected newline in identifier".to_owned(),
                        ));
                    }
                    out.push(self.parse_escape()?);
                }
                Some(0) => {
                    self.pos += 1;
                    out.push('\u{FFFD}');
                }
                _ => break,
            }
        }
        if out.is_empty() {
            return Err(DomError::SyntaxError(
                "Expected CSS identifier in selector".to_owned(),
            ));
        }
        Ok(out)
    }

    fn parse_escape(&mut self) -> Result<char, DomError> {
        let Some(first) = self.next_char() else {
            return Ok('\u{FFFD}');
        };
        if first.is_ascii_hexdigit() {
            let mut hex = first.to_digit(16).unwrap();
            for _ in 0..5 {
                if let Some(next) = self.peek()
                    && next.is_ascii_hexdigit()
                {
                    self.next_char();
                    hex = (hex << 4) | next.to_digit(16).unwrap();
                } else {
                    break;
                }
            }
            if let Some(ws) = self.peek()
                && matches!(ws, ' ' | '\r' | '\n' | '\t' | '\x0c')
            {
                self.next_char();
                if ws == '\r' && self.peek() == Some('\n') {
                    self.next_char();
                }
            }
            if hex == 0 || (0xD800..=0xDFFF).contains(&hex) || hex > 0x10FFFF {
                Ok('\u{FFFD}')
            } else {
                Ok(char::from_u32(hex).unwrap_or('\u{FFFD}'))
            }
        } else {
            Ok(if first == '\0' { '\u{FFFD}' } else { first })
        }
    }

    fn parse_attribute(&mut self) -> Result<SimpleSelector, DomError> {
        if self.next_char() != Some('[') {
            return Err(DomError::SyntaxError("Expected '['".to_owned()));
        }
        self.skip_whitespace();
        let any_namespace = self.input[self.pos..].starts_with("*|");
        if any_namespace {
            self.pos += 2;
        } else if self.peek() == Some('|') {
            self.pos += 1;
        }
        let name = self.parse_identifier()?;
        self.skip_whitespace();
        if self.peek() == Some(']') {
            self.next_char();
            return Ok(SimpleSelector::Attribute {
                any_namespace,
                name,
                op: AttrOp::Exists,
                value: String::new(),
                case_insensitive: None,
            });
        }
        let op = match self.peek() {
            Some('=') => {
                self.next_char();
                AttrOp::Equals
            }
            Some('~' | '|' | '^' | '$' | '*') => {
                let first = self.next_char().unwrap();
                if self.next_char() != Some('=') {
                    return Err(DomError::SyntaxError(
                        "Invalid attribute operator".to_owned(),
                    ));
                }
                match first {
                    '~' => AttrOp::Includes,
                    '|' => AttrOp::DashMatch,
                    '^' => AttrOp::Prefix,
                    '$' => AttrOp::Suffix,
                    '*' => AttrOp::Substring,
                    _ => unreachable!(),
                }
            }
            _ => {
                return Err(DomError::SyntaxError(
                    "Expected attribute operator or ']'".to_owned(),
                ));
            }
        };
        self.skip_whitespace();
        let value = match self.peek() {
            Some('"' | '\'') => self.parse_string()?,
            _ => self.parse_identifier()?,
        };
        self.skip_whitespace();
        let mut case_insensitive = None;
        if let Some(flag) = self.peek()
            && matches!(flag, 'i' | 'I' | 's' | 'S')
        {
            self.next_char();
            case_insensitive = Some(matches!(flag, 'i' | 'I'));
            self.skip_whitespace();
        }
        if self.next_char() != Some(']') {
            return Err(DomError::SyntaxError(
                "Unclosed attribute selector".to_owned(),
            ));
        }
        Ok(SimpleSelector::Attribute {
            any_namespace,
            name,
            op,
            value,
            case_insensitive,
        })
    }

    fn parse_string(&mut self) -> Result<String, DomError> {
        let quote = self.next_char().unwrap();
        let mut out = String::new();
        while let Some(ch) = self.next_char() {
            if ch == quote {
                return Ok(out);
            }
            if ch == '\\' {
                out.push(self.parse_escape()?);
            } else {
                out.push(ch);
            }
        }
        Err(DomError::SyntaxError(
            "Unterminated string in selector".to_owned(),
        ))
    }

    fn parse_pseudo(&mut self) -> Result<SimpleSelector, DomError> {
        if self.next_char() != Some(':') {
            return Err(DomError::SyntaxError("Expected ':'".to_owned()));
        }
        let double_colon = self.peek() == Some(':');
        if double_colon {
            self.pos += 1;
        }
        let name = self.parse_identifier()?.to_ascii_lowercase();
        let legacy_element = matches!(
            name.as_str(),
            "before" | "after" | "first-line" | "first-letter"
        );
        if double_colon && self.nesting == 0 && self.peek() == Some('(')
            && matches!(name.as_str(), "picker" | "highlight")
        {
            self.next_char();
            self.skip_whitespace();
            let arg = self.parse_identifier()?;
            self.skip_whitespace();
            if self.peek().is_some() && self.next_char() != Some(')') {
                return Err(DomError::SyntaxError("Expected closing parenthesis".into()));
            }
            if name == "picker" {
                if !arg.eq_ignore_ascii_case("select") {
                    return Err(DomError::SyntaxError("Unsupported picker".into()));
                }
                return Ok(SimpleSelector::PseudoElement("picker(select)".into()));
            }
            if ["default", "initial", "inherit", "unset", "revert", "revert-layer"].iter().any(|kw| arg.eq_ignore_ascii_case(kw)) {
                return Err(DomError::SyntaxError("Expected a custom highlight name".into()));
            }
            return Ok(SimpleSelector::PseudoElement(format!("highlight({arg})")));
        }
        if double_colon || legacy_element {
            if self.nesting == 0
                && self.peek() != Some('(')
                && (legacy_element
                    || matches!(
                        name.as_str(),
                        "marker"
                            | "selection"
                            | "backdrop"
                            | "placeholder"
                            | "file-selector-button" | "picker-icon" | "checkmark"
                            | "spelling-error" | "grammar-error"
                    )
                    || !self.strict_support && name.starts_with("-webkit-"))
            {
                return Ok(SimpleSelector::PseudoElement(name));
            }
            return Err(DomError::SyntaxError(format!(
                "Unsupported pseudo-element ::{name}"
            )));
        }
        if self.peek() != Some('(') {
            return match name.as_str() {
                "root" | "scope" | "empty" | "first-child" | "last-child" | "only-child"
                | "first-of-type" | "last-of-type" | "only-of-type" | "checked" | "disabled"
                | "enabled" | "required" | "optional" | "read-only" | "read-write"
                | "placeholder-shown" | "focus" | "focus-visible" | "focus-within" | "target"
                | "any-link" | "link" | "open" | "modal" | "popover-open" | "valid"
                | "invalid" | "in-range" | "out-of-range" | "indeterminate" | "default"
                | "defined" | "hover" | "active" | "visited" | "autofill" => {
                    Ok(SimpleSelector::Pseudo(name))
                }
                other => Err(DomError::SyntaxError(format!(
                    "Unsupported pseudo-class :{other}"
                ))),
            };
        }
        self.next_char(); // '('
        if self.nesting + 1 > MAX_SELECTOR_NESTING {
            return Err(DomError::ResourceLimit(
                "Selector nesting limit exceeded".to_owned(),
            ));
        }
        let inner_raw = self.take_component_values(b')')?;
        self.pos += 1;
        match name.as_str() {
            "is" | "where" | "matches" | "not" => {
                let mut sub = self.nested(inner_raw);
                let list = sub.parse_complex_list(matches!(name.as_str(), "is" | "where"))?;
                self.components = sub.components;
                Ok(match name.as_str() {
                    "where" => SimpleSelector::Where(list),
                    "not" => SimpleSelector::Not(list),
                    _ => SimpleSelector::Is(list),
                })
            }
            "has" if !self.inside_has => {
                let mut sub = self.nested(inner_raw);
                sub.inside_has = true;
                let list = sub.parse_relative_list()?;
                self.components = sub.components;
                Ok(SimpleSelector::Has(list))
            }
            "lang" => {
                let langs: Vec<String> = inner_raw
                    .split(',')
                    .map(|s| s.trim().trim_matches(['"', '\'']).to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect();
                if langs.is_empty() {
                    return Err(DomError::SyntaxError(":lang() requires a tag".to_owned()));
                }
                Ok(SimpleSelector::Lang(langs))
            }
            "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
                let from_end = name.contains("last");
                let of_type = name.contains("of-type");
                let (formula_str, of_selectors) =
                    if !of_type && let Some((lhs, rhs)) = split_nth_of(inner_raw) {
                        let mut sub = self.nested(rhs);
                        let list = sub.parse_complex_list(false)?;
                        self.components = sub.components;
                        (lhs, Some(list))
                    } else {
                        (inner_raw, None)
                    };
                let (step, offset) = parse_an_plus_b(formula_str)?;
                Ok(SimpleSelector::Nth {
                    step,
                    offset,
                    from_end,
                    of_type,
                    of_selectors,
                })
            }
            other => Err(DomError::SyntaxError(format!(
                "Unsupported functional pseudo-class :{other}()"
            ))),
        }
    }

    // Stop at a separator only between CSS component values, never inside a
    // string, escape, comment or nested block. Leave the separator for the caller.
    fn take_component_values(&mut self, delimiter: u8) -> Result<&'a str, DomError> {
        let start = self.pos;
        let bytes = self.input.as_bytes();
        let mut ends = Vec::new();
        let mut quote = None;
        while let Some(&b) = bytes.get(self.pos) {
            if quote.is_none() && b == delimiter && ends.is_empty() {
                return Ok(&self.input[start..self.pos]);
            }
            self.pos += 1;
            if b == b'\\' {
                if bytes.get(self.pos..self.pos + 2) == Some(b"\r\n") {
                    self.pos += 2;
                } else if self.pos < bytes.len() {
                    self.pos += 1;
                }
            } else if let Some(q) = quote {
                if b == q {
                    quote = None;
                } else if matches!(b, b'\n' | b'\r' | 0x0c) {
                    break;
                }
            } else {
                match b {
                    b'"' | b'\'' => quote = Some(b),
                    b'/' if bytes.get(self.pos) == Some(&b'*') => {
                        self.pos += 1;
                        let Some(n) = self.input[self.pos..].find("*/") else {
                            break;
                        };
                        self.pos += n + 2;
                    }
                    b'(' => ends.push(b')'),
                    b'[' => ends.push(b']'),
                    b'{' => ends.push(b'}'),
                    b')' | b']' | b'}' if ends.pop() != Some(b) => {
                        return Err(DomError::SyntaxError(
                            "Unmatched block in selector".to_owned(),
                        ));
                    }
                    _ => {}
                }
            }
        }
        if delimiter == b',' && self.is_eof() && ends.is_empty() && quote.is_none() {
            Ok(&self.input[start..])
        } else {
            Err(DomError::SyntaxError(
                "Unclosed block or string in selector".to_owned(),
            ))
        }
    }
}

fn split_nth_of(input: &str) -> Option<(&str, &str)> {
    let bytes = input.as_bytes();
    for idx in 0..bytes.len() {
        if idx > 0
            && bytes[idx - 1].is_ascii_whitespace()
            && bytes.len() - idx >= 3
            && bytes[idx..idx + 2].eq_ignore_ascii_case(b"of")
            && bytes[idx + 2].is_ascii_whitespace()
        {
            return Some((input[..idx - 1].trim(), input[idx + 3..].trim()));
        }
    }
    None
}

fn parse_an_plus_b(raw: &str) -> Result<(i32, i32), DomError> {
    let css_whitespace = |c: char| matches!(c, ' ' | '\t' | '\r' | '\n' | '\x0c');
    let lower = raw.trim_matches(css_whitespace).to_ascii_lowercase();
    let invalid = || DomError::SyntaxError(format!("Invalid An+B formula: {raw:?}"));
    if lower == "odd" {
        return Ok((2, 1));
    }
    if lower == "even" {
        return Ok((2, 0));
    }
    if let Some((a_part, b_part)) = lower.split_once('n') {
        let step = match a_part {
            "" | "+" => 1,
            "-" => -1,
            num => num.parse::<i32>().map_err(|_| invalid())?,
        };
        let b = b_part.trim_start_matches(css_whitespace);
        let offset = if b.is_empty() {
            0
        } else {
            let digits = b
                .strip_prefix(['+', '-'])
                .ok_or_else(invalid)?
                .trim_start_matches(css_whitespace);
            if !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            let magnitude = digits.parse::<i64>().map_err(|_| invalid())?;
            i32::try_from(if b.starts_with('-') {
                -magnitude
            } else {
                magnitude
            })
            .map_err(|_| invalid())?
        };
        Ok((step, offset))
    } else {
        Ok((0, lower.parse::<i32>().map_err(|_| invalid())?))
    }
}

pub struct DocumentQueries;

impl DocumentQueries {
    pub fn query_selector(
        tree: &DocumentTree,
        scope_root: NodeId,
        selector: &str,
    ) -> Result<Option<NodeId>, DomError> {
        let mut found = None;
        Self::visit_selector_matches(tree, scope_root, selector, None, |id| {
            found = Some(id);
            false
        })?;
        Ok(found)
    }

    pub fn query_selector_all(
        tree: &DocumentTree,
        scope_root: NodeId,
        selector: &str,
    ) -> Result<Vec<NodeId>, DomError> {
        let mut out = Vec::new();
        Self::visit_selector_matches(tree, scope_root, selector, None, |id| {
            out.push(id);
            true
        })?;
        Ok(out)
    }

    pub fn visit_selector_matches(
        tree: &DocumentTree,
        scope_root: NodeId,
        selector: &str,
        shadow_scope: Option<bool>,
        mut visit: impl FnMut(NodeId) -> bool,
    ) -> Result<(), DomError> {
        tree.get(scope_root)?;
        let list = parse_selector_list(selector)?;
        if shadow_scope == Some(true) && !tree.has_shadow_edges() {
            return Ok(());
        }
        let shadow_scope = shadow_scope.filter(|_| tree.has_shadow_edges());
        let mut stack: Vec<NodeId> = tree
            .children_of(scope_root)?
            .iter()
            .copied()
            .rev()
            .filter(|id| shadow_scope.is_none_or(|shadow| tree.is_shadow_child(*id) == shadow))
            .collect();
        while let Some(id) = stack.pop() {
            let node = tree.get(id)?;
            if node.kind == NodeKind::Element
                && list
                    .iter()
                    .any(|complex| matches_complex(tree, id, scope_root, complex))
            {
                if !visit(id) {
                    break;
                }
            }
            for &child in node.children.iter().rev() {
                if shadow_scope.is_none() || !tree.is_shadow_child(child) {
                    stack.push(child);
                }
            }
        }
        Ok(())
    }

    pub fn matches(tree: &DocumentTree, element: NodeId, selector: &str) -> Result<bool, DomError> {
        let node = tree.get(element)?;
        if node.kind != NodeKind::Element {
            return Ok(false);
        }
        let list = cached_selector_list(selector)?;
        Ok(list
            .iter()
            .any(|complex| matches_complex(tree, element, element, complex)))
    }

    pub fn closest(
        tree: &DocumentTree,
        mut element: NodeId,
        selector: &str,
    ) -> Result<Option<NodeId>, DomError> {
        if tree.get(element)?.kind != NodeKind::Element {
            return Ok(None);
        }
        let list = parse_selector_list(selector)?;
        loop {
            let node = tree.get(element)?;
            if node.kind == NodeKind::Element
                && list
                    .iter()
                    .any(|complex| matches_complex(tree, element, element, complex))
            {
                return Ok(Some(element));
            }
            let Some(parent) = node.parent else {
                return Ok(None);
            };
            element = parent;
        }
    }

    pub fn get_element_by_id(
        tree: &DocumentTree,
        root: NodeId,
        id: &str,
    ) -> Result<Option<NodeId>, DomError> {
        tree.element_by_id_in(root, false, id, None)
    }

    pub fn get_elements_by_tag_name(
        tree: &DocumentTree,
        root: NodeId,
        qualified_name: &str,
    ) -> Result<Vec<NodeId>, DomError> {
        tree.get(root)?;
        let match_all = qualified_name == "*";
        let lower = qualified_name.to_ascii_lowercase();
        let mut out = Vec::new();
        let mut stack: Vec<NodeId> = tree.children_of(root)?.iter().copied().rev().collect();
        while let Some(node_id) = stack.pop() {
            let node = tree.get(node_id)?;
            if node.kind == NodeKind::Element {
                let matched = if match_all {
                    true
                } else if node.in_html_document && node.is_html_element() {
                    node.qualified_name() == lower
                } else {
                    node.qualified_name() == qualified_name
                };
                if matched {
                    out.push(node_id);
                }
            }
            for &child in node.children.iter().rev() {
                stack.push(child);
            }
        }
        Ok(out)
    }

    pub fn get_elements_by_class_name(
        tree: &DocumentTree,
        root: NodeId,
        class_names: &str,
    ) -> Result<Vec<NodeId>, DomError> {
        tree.get(root)?;
        let classes: Vec<&str> = class_names.split_ascii_whitespace().collect();
        if classes.is_empty() {
            return Ok(Vec::new());
        }
        let is_quirks = tree.mode() == crate::tree::DocumentMode::Quirks;
        let mut out = Vec::new();
        let mut stack: Vec<NodeId> = tree.children_of(root)?.iter().copied().rev().collect();
        while let Some(node_id) = stack.pop() {
            let node = tree.get(node_id)?;
            if node.kind == NodeKind::Element
                && let Some(attr) = node.get_attribute("class")
            {
                let tokens: Vec<&str> = attr.split_ascii_whitespace().collect();
                let all_match = classes.iter().all(|target| {
                    tokens.iter().any(|tok| {
                        if is_quirks {
                            tok.eq_ignore_ascii_case(target)
                        } else {
                            tok == target
                        }
                    })
                });
                if all_match {
                    out.push(node_id);
                }
            }
            for &child in node.children.iter().rev() {
                stack.push(child);
            }
        }
        Ok(out)
    }
}

pub fn matches_complex(
    tree: &DocumentTree,
    element: NodeId,
    scope_root: NodeId,
    complex: &ComplexSelector,
) -> bool {
    complex
        .parts
        .len()
        .checked_sub(1)
        .is_some_and(|last| matches_complex_at(tree, element, scope_root, complex, last))
}

fn matches_complex_at(
    tree: &DocumentTree,
    element: NodeId,
    scope_root: NodeId,
    complex: &ComplexSelector,
    part_idx: usize,
) -> bool {
    let (combinator, ref compound) = complex.parts[part_idx];
    if !matches_compound(tree, element, scope_root, compound) {
        return false;
    }
    let Some(comb) = combinator else {
        return true;
    };
    match comb {
        Combinator::Child => {
            let Ok(Some(parent)) = tree.parent_element_of(element) else {
                return false;
            };
            matches_complex_at(tree, parent, scope_root, complex, part_idx - 1)
        }
        Combinator::Descendant => {
            let mut cur = element;
            while let Ok(Some(parent)) = tree.parent_element_of(cur) {
                if matches_complex_at(tree, parent, scope_root, complex, part_idx - 1) {
                    return true;
                }
                cur = parent;
            }
            false
        }
        Combinator::NextSibling => {
            let Ok(Some(prev)) = tree.previous_element_sibling(element) else {
                return false;
            };
            matches_complex_at(tree, prev, scope_root, complex, part_idx - 1)
        }
        Combinator::SubsequentSibling => {
            let mut cur = element;
            while let Ok(Some(prev)) = tree.previous_element_sibling(cur) {
                if matches_complex_at(tree, prev, scope_root, complex, part_idx - 1) {
                    return true;
                }
                cur = prev;
            }
            false
        }
    }
}

fn matches_compound(
    tree: &DocumentTree,
    element: NodeId,
    scope_root: NodeId,
    compound: &CompoundSelector,
) -> bool {
    let Ok(node) = tree.get(element) else {
        return false;
    };
    if node.kind != NodeKind::Element {
        return false;
    }
    compound
        .simples
        .iter()
        .all(|simple| matches_simple(tree, node, element, scope_root, simple))
}

fn matches_simple(
    tree: &DocumentTree,
    node: &DocumentNode,
    element: NodeId,
    scope_root: NodeId,
    simple: &SimpleSelector,
) -> bool {
    match simple {
        SimpleSelector::PseudoElement(_) => false,
        SimpleSelector::Universal => true,
        SimpleSelector::NoNamespace => node.namespace_uri.is_none(),
        SimpleSelector::Type(tag) => {
            if node.in_html_document && node.is_html_element() {
                node.tag_name.eq_ignore_ascii_case(tag)
            } else {
                &node.tag_name == tag
            }
        }
        SimpleSelector::Id(id) => node.attribute_index_ns(None, "id").is_some_and(|index| {
            str_eq(&node.attributes[index].1, id, tree.mode() == crate::tree::DocumentMode::Quirks)
                && tree.attribute_unpaired_units(element, index).is_none()
        }),
        SimpleSelector::Class(class) | SimpleSelector::ClassPrefix(class) => {
            let Some(attr) = node.input_attribute("class") else {
                return false;
            };
            let quirks = tree.mode() == crate::tree::DocumentMode::Quirks;
            attr.split_ascii_whitespace().any(|tok| {
                if matches!(simple, SimpleSelector::ClassPrefix(_)) {
                    let Some(head) = tok.get(..class.len()) else {
                        return false;
                    };
                    tok.as_bytes()
                        .get(class.len())
                        .is_some_and(|&next| next != b'-')
                        && if quirks {
                            !class.bytes().any(|b| b.is_ascii_uppercase())
                                && head.eq_ignore_ascii_case(class)
                        } else {
                            head == class
                        }
                } else if quirks {
                    tok.eq_ignore_ascii_case(class)
                } else {
                    tok == class
                }
            })
        }
        SimpleSelector::Attribute {
            any_namespace,
            name,
            op,
            value,
            case_insensitive,
        } => {
            let lower;
            let name = if node.in_html_document && node.is_html_element() && name.bytes().any(|b| b.is_ascii_uppercase()) {
                lower = name.to_ascii_lowercase();
                &lower
            } else {
                name
            };
            let matches_value = |index: usize| {
                let actual = node.attributes[index].1.as_str();
                if *op == AttrOp::Exists {
                    return true;
                }
                let ci = case_insensitive.unwrap_or_else(|| {
                    node.attribute_namespace(index).is_none() && node.is_html_element()
                        && matches!(
                            name.to_ascii_lowercase().as_str(),
                            "type"
                                | "lang"
                                | "dir"
                                | "rel"
                                | "target"
                                | "method"
                                | "enctype"
                                | "role"
                                | "align"
                                | "valign"
                                | "shape"
                                | "scope"
                        )
                });
                match op {
                    AttrOp::Exists => true,
                    AttrOp::Equals => str_eq(actual, value, ci),
                    AttrOp::Includes => {
                        !value.is_empty()
                            && !value.chars().any(char::is_whitespace)
                            && actual
                                .split_ascii_whitespace()
                                .any(|w| str_eq(w, value, ci))
                    }
                    AttrOp::DashMatch => {
                        str_eq(actual, value, ci)
                            || (actual.as_bytes().get(value.len()) == Some(&b'-')
                                && str_eq(&actual[..value.len()], value, ci))
                    }
                    AttrOp::Prefix => {
                        !value.is_empty()
                            && actual.len() >= value.len()
                            && actual.is_char_boundary(value.len())
                            && str_eq(&actual[..value.len()], value, ci)
                    }
                    AttrOp::Suffix => {
                        !value.is_empty()
                            && actual.len() >= value.len()
                            && actual.is_char_boundary(actual.len() - value.len())
                            && str_eq(&actual[actual.len() - value.len()..], value, ci)
                    }
                    AttrOp::Substring => {
                        if value.is_empty() {
                            false
                        } else if ci {
                            actual
                                .to_ascii_lowercase()
                                .contains(&value.to_ascii_lowercase())
                        } else {
                            actual.contains(value.as_str())
                        }
                    }
                }
            };
            if !any_namespace {
                return node.attribute_index_ns(None, name).is_some_and(matches_value);
            }
            node.attributes.iter().enumerate().any(|(i, (qualified, _))| {
                let ns = node.attribute_namespace(i);
                if ns.is_none() {
                    qualified == name && matches_value(i)
                } else {
                    node.attribute_local_name(i) == name && matches_value(i)
                }
            })
        }
        SimpleSelector::Pseudo(name) => match name.as_str() {
            "root" => tree.document_element_in(tree.node_document(element)).ok().flatten() == Some(element),
            "scope" => {
                if tree
                    .get(scope_root)
                    .is_ok_and(|n| n.kind == NodeKind::Element)
                {
                    element == scope_root
                } else {
                    tree.get(scope_root).is_ok_and(|n| n.kind == NodeKind::Document)
                        && tree.document_element_in(scope_root).ok().flatten() == Some(element)
                }
            }
            "empty" => node.children.iter().all(|&cid| {
                tree.get(cid).is_ok_and(|cn| match cn.kind {
                    NodeKind::Element => false,
                    NodeKind::Text | NodeKind::CData => cn.data.is_empty(),
                    _ => true,
                })
            }),
            "first-child" => {
                element_index(tree, element, false, false, None).is_some_and(|i| i == 1)
            }
            "last-child" => element_index(tree, element, true, false, None).is_some_and(|i| i == 1),
            "only-child" => {
                element_index(tree, element, false, false, None) == Some(1)
                    && element_index(tree, element, true, false, None) == Some(1)
            }
            "first-of-type" => {
                element_index(tree, element, false, true, None).is_some_and(|i| i == 1)
            }
            "last-of-type" => {
                element_index(tree, element, true, true, None).is_some_and(|i| i == 1)
            }
            "only-of-type" => {
                element_index(tree, element, false, true, None) == Some(1)
                    && element_index(tree, element, true, true, None) == Some(1)
            }
            "checked" => {
                if !node.is_html_element() {
                    return false;
                }
                match node.tag_name.as_str() {
                    "input" => {
                        let input_type = node.get_attribute("type").unwrap_or("text");
                        matches!(
                            input_type.to_ascii_lowercase().as_str(),
                            "checkbox" | "radio"
                        ) && tree.control_checked(element).unwrap_or(false)
                    }
                    "option" => tree.control_selected(element).unwrap_or(false),
                    _ => false,
                }
            }
            "indeterminate" if node.is_html_element() => match node.tag_name.as_str() {
                "input" => match node.input_attribute("type") {
                    Some(ty) if ty.eq_ignore_ascii_case("checkbox") => node.control.indeterminate,
                    Some(ty) if ty.eq_ignore_ascii_case("radio") => {
                        tree.radio_group_is_unchecked(node)
                    }
                    _ => false,
                },
                "progress" => node.input_attribute("value").is_none(),
                _ => false,
            },
            "disabled" => tree.is_disabled(element),
            "enabled" => {
                node.is_html_element()
                    && matches!(
                        node.tag_name.as_str(),
                        "button"
                            | "input"
                            | "select"
                            | "textarea"
                            | "optgroup"
                            | "option"
                            | "fieldset"
                    )
                    && !tree.is_disabled(element)
            }
            "required" => {
                node.is_html_element()
                    && matches!(node.tag_name.as_str(), "input" | "select" | "textarea")
                    && node.has_attribute("required")
            }
            "optional" => {
                node.is_html_element()
                    && matches!(node.tag_name.as_str(), "input" | "select" | "textarea")
                    && !node.has_attribute("required")
            }
            "read-write" => {
                node.is_html_element()
                    && matches!(node.tag_name.as_str(), "input" | "textarea")
                    && !node.has_attribute("readonly")
                    && !tree.is_disabled(element)
            }
            "read-only" => {
                !(node.is_html_element()
                    && matches!(node.tag_name.as_str(), "input" | "textarea")
                    && !node.has_attribute("readonly")
                    && !tree.is_disabled(element))
            }
            "placeholder-shown" => {
                node.is_html_element()
                    && matches!(node.tag_name.as_str(), "input" | "textarea")
                    && node
                        .get_attribute("placeholder")
                        .is_some_and(|p| !p.is_empty())
                    && tree.control_value(element).is_ok_and(|v| v.is_empty())
            }
            "hover" => tree
                .hovered_element()
                .is_some_and(|hovered| tree.contains(element, hovered)),
            "focus" | "focus-visible" => {
                tree.active_element().ok().flatten() == Some(element)
                    && tree.body().ok().flatten() != Some(element)
            }
            "focus-within" => tree
                .active_element()
                .ok()
                .flatten()
                .filter(|&a| tree.body().ok().flatten() != Some(a))
                .is_some_and(|active| tree.contains(element, active)),
            "target" => tree.target_element().ok().flatten() == Some(element),
            "any-link" | "link" => {
                node.is_html_element()
                    && matches!(node.tag_name.as_str(), "a" | "area")
                    && node.has_attribute("href")
            }
            "open" | "modal" | "popover-open" => {
                node.is_html_element() && node.has_attribute("open")
            }
            "defined" => tree.is_defined(element),
            "valid" | "invalid" => {
                tree.will_validate(element)
                    && crate::evaluate_full_control_validity(
                        tree,
                        element,
                        node.control.user_edited_value,
                    )
                    .is_ok_and(|v| v.valid == (name == "valid"))
            }
            "in-range" | "out-of-range" => {
                if node.tag_name != "input" || !tree.will_validate(element) {
                    return false;
                }
                let attr = |name| node.input_attribute(name);
                let ty = attr("type").unwrap_or("text").to_ascii_lowercase();
                crate::input_limits(&ty, attr("min"), attr("max"), attr("step"), attr("value"))
                    .is_some_and(|limits| {
                        if limits.minimum.is_none() && limits.maximum.is_none() {
                            return false;
                        }
                        let flags =
                            limits.validity(&ty, &tree.control_value(element).unwrap_or_default());
                        (flags.range_underflow || flags.range_overflow) == (name == "out-of-range")
                    })
            }
            _ => false,
        },
        SimpleSelector::Lang(ranges) => {
            let Some(lang) = inherited_lang(tree, element) else {
                return false;
            };
            let lang_lower = lang.to_ascii_lowercase();
            ranges.iter().any(|r| {
                lang_lower == *r
                    || (lang_lower.len() > r.len()
                        && lang_lower.starts_with(r)
                        && lang_lower.as_bytes()[r.len()] == b'-')
            })
        }
        SimpleSelector::Nth {
            step,
            offset,
            from_end,
            of_type,
            of_selectors,
        } => {
            if let Some(list) = of_selectors
                && !list
                    .iter()
                    .any(|c| matches_complex(tree, element, scope_root, c))
            {
                return false;
            }
            let Some(idx) = element_index(
                tree,
                element,
                *from_end,
                *of_type,
                of_selectors.as_deref().map(|s| (s, scope_root)),
            ) else {
                return false;
            };
            matches_an_plus_b(idx, *step, *offset)
        }
        SimpleSelector::Is(list) | SimpleSelector::Where(list) => list
            .iter()
            .any(|c| matches_complex(tree, element, scope_root, c)),
        SimpleSelector::Not(list) => !list
            .iter()
            .any(|c| matches_complex(tree, element, scope_root, c)),
        SimpleSelector::Has(rel_list) => rel_list
            .iter()
            .any(|rel| matches_relative(tree, element, rel)),
    }
}

fn collect_element_subtree(tree: &DocumentTree, roots: Vec<NodeId>) -> Vec<NodeId> {
    let mut list = Vec::new();
    let mut stack: Vec<NodeId> = roots.into_iter().rev().collect();
    while let Some(id) = stack.pop() {
        if let Ok(n) = tree.get(id) {
            if n.kind == NodeKind::Element {
                list.push(id);
            }
            for &child in n.children.iter().rev() {
                stack.push(child);
            }
        }
    }
    list
}

fn matches_relative(tree: &DocumentTree, anchor: NodeId, rel: &RelativeSelector) -> bool {
    let single_part = rel.selector.parts.len() == 1;
    let candidates: Vec<NodeId> = match rel.leading {
        Combinator::Child if single_part => tree.element_children_of(anchor).unwrap_or_default(),
        Combinator::Child | Combinator::Descendant => {
            let children = tree.element_children_of(anchor).unwrap_or_default();
            collect_element_subtree(tree, children)
        }
        Combinator::NextSibling if single_part => tree
            .next_element_sibling(anchor)
            .ok()
            .flatten()
            .into_iter()
            .collect(),
        Combinator::NextSibling | Combinator::SubsequentSibling => {
            let mut following = Vec::new();
            let mut cur = anchor;
            while let Ok(Some(next)) = tree.next_element_sibling(cur) {
                following.push(next);
                cur = next;
            }
            collect_element_subtree(tree, following)
        }
    };
    candidates
        .into_iter()
        .any(|cand| matches_relative_candidate(tree, anchor, cand, &rel.leading, &rel.selector))
}

fn matches_relative_candidate(
    tree: &DocumentTree,
    anchor: NodeId,
    cand: NodeId,
    leading: &Combinator,
    selector: &ComplexSelector,
) -> bool {
    matches_relative_at(
        tree,
        anchor,
        cand,
        leading,
        selector,
        selector.parts.len() - 1,
    )
}

fn matches_relative_at(
    tree: &DocumentTree,
    anchor: NodeId,
    element: NodeId,
    leading: &Combinator,
    complex: &ComplexSelector,
    part_idx: usize,
) -> bool {
    let (combinator, ref compound) = complex.parts[part_idx];
    if !matches_compound(tree, element, anchor, compound) {
        return false;
    }
    let Some(comb) = combinator else {
        return match leading {
            Combinator::Child => tree.parent_element_of(element).ok().flatten() == Some(anchor),
            Combinator::Descendant => tree.contains(anchor, element) && element != anchor,
            Combinator::NextSibling => {
                tree.previous_element_sibling(element).ok().flatten() == Some(anchor)
            }
            Combinator::SubsequentSibling => {
                let mut cur = element;
                while let Ok(Some(prev)) = tree.previous_element_sibling(cur) {
                    if prev == anchor {
                        return true;
                    }
                    cur = prev;
                }
                false
            }
        };
    };
    match comb {
        Combinator::Child => {
            let Ok(Some(parent)) = tree.parent_element_of(element) else {
                return false;
            };
            matches_relative_at(tree, anchor, parent, leading, complex, part_idx - 1)
        }
        Combinator::Descendant => {
            let mut cur = element;
            while let Ok(Some(parent)) = tree.parent_element_of(cur) {
                if parent == anchor {
                    break;
                }
                if matches_relative_at(tree, anchor, parent, leading, complex, part_idx - 1) {
                    return true;
                }
                cur = parent;
            }
            false
        }
        Combinator::NextSibling => {
            let Ok(Some(prev)) = tree.previous_element_sibling(element) else {
                return false;
            };
            matches_relative_at(tree, anchor, prev, leading, complex, part_idx - 1)
        }
        Combinator::SubsequentSibling => {
            let mut cur = element;
            while let Ok(Some(prev)) = tree.previous_element_sibling(cur) {
                if matches_relative_at(tree, anchor, prev, leading, complex, part_idx - 1) {
                    return true;
                }
                cur = prev;
            }
            false
        }
    }
}

fn element_index(
    tree: &DocumentTree,
    element: NodeId,
    from_end: bool,
    of_type: bool,
    of_filter: Option<(&[ComplexSelector], NodeId)>,
) -> Option<i32> {
    let parent_id = tree.parent_of(element).ok().flatten()?;
    let target_node = tree.get(element).ok()?;
    let siblings = tree.element_children_of(parent_id).ok()?;
    let filtered: Vec<NodeId> = siblings
        .into_iter()
        .filter(|&sib| {
            if of_type {
                let Ok(snode) = tree.get(sib) else {
                    return false;
                };
                if snode.tag_name != target_node.tag_name
                    || snode.namespace_uri != target_node.namespace_uri
                {
                    return false;
                }
            }
            if let Some((selectors, scope)) = of_filter {
                return selectors
                    .iter()
                    .any(|c| matches_complex(tree, sib, scope, c));
            }
            true
        })
        .collect();
    let pos = filtered.iter().position(|&id| id == element)?;
    let idx = if from_end {
        filtered.len() - pos
    } else {
        pos + 1
    };
    Some(idx as i32)
}

fn matches_an_plus_b(index: i32, step: i32, offset: i32) -> bool {
    if step == 0 {
        return index == offset;
    }
    let diff = i64::from(index) - i64::from(offset);
    if (diff > 0 && step < 0) || (diff < 0 && step > 0) {
        return false;
    }
    diff % i64::from(step) == 0
}

fn inherited_lang(tree: &DocumentTree, mut id: NodeId) -> Option<String> {
    while let Ok(node) = tree.get(id) {
        if node.kind == NodeKind::Element
            && let Some(lang) = node.get_attribute("lang")
        {
            return Some(lang.to_owned());
        }
        id = node.parent?;
    }
    None
}

fn str_eq(a: &str, b: &str, case_insensitive: bool) -> bool {
    if case_insensitive {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

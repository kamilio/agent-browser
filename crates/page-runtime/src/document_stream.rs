//! An HTML input stream mutates the same tree that page script sees between writes.
use super::{DomState, throw_dom_err};
use agent_browser_dom::{DocumentMode, DocumentTree, DomError, NodeId, utf16_code_units};
use html5ever::{
    Attribute, ParseOpts, QualName, parse_document,
    tendril::{StrTendril, TendrilSink},
    tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink},
};
use rquickjs::{Ctx, Function, Object, Result as JsResult};
use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(Clone)]
struct Handle {
    id: NodeId,
    name: Option<Rc<QualName>>,
    integration_point: bool,
}

impl Handle {
    fn node(id: NodeId) -> Self {
        Self {
            id,
            name: None,
            integration_point: false,
        }
    }
}

struct Sink {
    state: Rc<RefCell<DomState>>,
    doc: NodeId,
    error: RefCell<Option<DomError>>,
    // Charge all unfinished streams on this page, including incomplete tokens.
    page_units: Rc<Cell<usize>>,
    units: Cell<usize>,
}

impl Drop for Sink {
    fn drop(&mut self) {
        self.page_units
            .set(self.page_units.get() - self.units.get());
    }
}

impl Sink {
    fn edit<T>(&self, f: impl FnOnce(&mut DocumentTree) -> Result<T, DomError>) -> Option<T> {
        if self.error.borrow().is_some() {
            return None;
        }
        match f(&mut self.state.borrow_mut().tree) {
            Ok(value) => Some(value),
            Err(err) => {
                self.error.replace(Some(err));
                None
            }
        }
    }

    fn insert(&self, parent: NodeId, before: Option<NodeId>, child: NodeOrText<Handle>) {
        self.edit(|tree| match child {
            NodeOrText::AppendText(text) => tree.insert_parser_text(parent, before, text.as_ref()),
            // A script can change the hierarchy between tokens (for example by
            // supplying its own root before the parser synthesizes one at EOF).
            NodeOrText::AppendNode(node) => match tree.insert(parent, node.id, before) {
                Ok(_) | Err(DomError::HierarchyRequest(_)) => Ok(()),
                Err(err) => Err(err),
            },
        });
    }

    fn attributes(&self, target: NodeId, attrs: Vec<Attribute>) {
        self.edit(|tree| {
            for attr in attrs {
                let local = attr.name.local.as_ref();
                let ns = (!attr.name.ns.is_empty()).then_some(attr.name.ns.as_ref());
                if tree.get(target)?.attribute_index_ns(ns, local).is_some() {
                    continue;
                }
                let qualified;
                let name = if let Some(prefix) = attr.name.prefix {
                    qualified = format!("{prefix}:{local}");
                    &qualified
                } else {
                    local
                };
                tree.set_parser_attribute(target, ns, name, &attr.value)?;
            }
            Ok(())
        });
    }
}

impl TreeSink for Sink {
    type Handle = Handle;
    type Output = Result<(), DomError>;
    type ElemName<'a> = &'a QualName;

    fn finish(self) -> Self::Output {
        self.error.take().map_or(Ok(()), Err)
    }
    fn parse_error(&self, _: Cow<'static, str>) {}
    fn get_document(&self) -> Handle {
        Handle::node(self.doc)
    }
    fn elem_name<'a>(&'a self, node: &'a Handle) -> &'a QualName {
        node.name.as_deref().expect("element handle")
    }
    fn same_node(&self, a: &Handle, b: &Handle) -> bool {
        if a.id.0 != 0 || b.id.0 != 0 {
            return a.id == b.id;
        }
        matches!((&a.name, &b.name), (Some(a), Some(b)) if Rc::ptr_eq(a,b))
    }
    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.edit(|tree| {
            tree.set_document_mode(
                self.doc,
                match mode {
                    QuirksMode::NoQuirks => DocumentMode::NoQuirks,
                    QuirksMode::LimitedQuirks => DocumentMode::LimitedQuirks,
                    QuirksMode::Quirks => DocumentMode::Quirks,
                },
            );
            Ok(())
        });
    }
    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> Handle {
        let id = self
            .edit(|tree| {
                tree.charge_parser_name(&name.local, Some(&name.ns), None)?;
                tree.create_element_from_parts(Some(&name.ns), None, name.local.to_string())
            })
            .unwrap_or(NodeId(0));
        self.attributes(id, attrs);
        if name.ns == html5ever::ns!(html) {
            match name.local.as_ref() {
                "input" => {
                    self.edit(|tree| tree.reset_input_value(id));
                }
                "script" => {
                    self.edit(|tree| tree.set_force_async(id, false));
                }
                _ => {}
            }
        }
        Handle {
            id,
            name: Some(Rc::new(name)),
            integration_point: flags.mathml_annotation_xml_integration_point,
        }
    }
    fn is_mathml_annotation_xml_integration_point(&self, node: &Handle) -> bool {
        node.integration_point
    }
    fn create_comment(&self, text: StrTendril) -> Handle {
        Handle::node(
            self.edit(|tree| tree.create_comment(&text))
                .unwrap_or(NodeId(0)),
        )
    }
    fn create_pi(&self, target: StrTendril, data: StrTendril) -> Handle {
        Handle::node(
            self.edit(|tree| tree.create_processing_instruction(&target, &data))
                .unwrap_or(NodeId(0)),
        )
    }
    fn get_template_contents(&self, node: &Handle) -> Handle {
        Handle::node(
            self.edit(|tree| tree.template_content(node.id))
                .flatten()
                .unwrap_or(NodeId(0)),
        )
    }
    fn append(&self, parent: &Handle, child: NodeOrText<Handle>) {
        self.insert(parent.id, None, child);
    }
    fn append_before_sibling(&self, sibling: &Handle, child: NodeOrText<Handle>) {
        if let Some(parent) = self.edit(|tree| Ok(tree.get(sibling.id)?.parent)).flatten() {
            self.insert(parent, Some(sibling.id), child);
        }
    }
    fn append_based_on_parent_node(
        &self,
        element: &Handle,
        previous: &Handle,
        child: NodeOrText<Handle>,
    ) {
        if let Some(parent) = self.edit(|tree| Ok(tree.get(element.id)?.parent)).flatten() {
            self.insert(parent, Some(element.id), child);
        } else {
            self.append(previous, child);
        }
    }
    fn append_doctype_to_document(&self, name: StrTendril, public: StrTendril, system: StrTendril) {
        self.edit(|tree| {
            let id = tree.create_doctype(&name, &public, &system)?;
            tree.append(self.doc, id)
        });
    }
    fn add_attrs_if_missing(&self, node: &Handle, attrs: Vec<Attribute>) {
        self.attributes(node.id, attrs);
    }
    fn associate_with_form(
        &self,
        target: &Handle,
        form: &Handle,
        nodes: (&Handle, Option<&Handle>),
    ) {
        self.edit(|tree| {
            let parent = match nodes {
                (table, Some(previous)) => tree.parent_of(table.id)?.unwrap_or(previous.id),
                (node, None) => node.id,
            };
            tree.associate_with_parser_form(target.id, form.id, parent)
        });
    }
    fn remove_from_parent(&self, node: &Handle) {
        self.edit(|tree| tree.remove(node.id));
    }
    fn reparent_children(&self, node: &Handle, parent: &Handle) {
        self.edit(|tree| {
            for child in tree.children_of(node.id)?.to_vec() {
                tree.append(parent.id, child)?;
            }
            Ok(())
        });
    }
}

pub(super) fn install<'js>(
    ctx: &Ctx<'js>,
    host: &Object<'js>,
    state: Rc<RefCell<DomState>>,
    source_limit: usize,
) -> JsResult<()> {
    let page_units = Rc::new(Cell::new(0usize));
    host.set(
        "openDocumentStream",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, id: u64, scripting: bool| {
                let doc = NodeId(id);
                let limit = source_limit.min(state.borrow().tree.limits().max_text_code_units);
                if Rc::strong_count(&page_units)
                    > agent_browser_dom::DOCUMENT_RESOURCE_MAX_DOCUMENTS
                {
                    return Err(throw_dom_err(
                        &ctx,
                        DomError::ResourceLimit("Too many open HTML streams".into()),
                    ));
                }
                if doc == state.borrow().tree.root() {
                    state.borrow_mut().cancel_javascript_navigations();
                }
                let sink = Sink {
                    state: state.clone(),
                    doc,
                    error: RefCell::new(None),
                    page_units: page_units.clone(),
                    units: Cell::new(0),
                };
                let mut opts = ParseOpts::default();
                opts.tree_builder.scripting_enabled = scripting;
                let parser = RefCell::new(Some(parse_document(sink, opts)));
                state
                    .borrow_mut()
                    .tree
                    .set_document_mode(doc, DocumentMode::NoQuirks);
                Function::new(
                    ctx,
                    move |ctx: Ctx<'js>, chunk: Option<String>, abort: bool| {
                        let mut slot = parser.borrow_mut();
                        let Some(mut parser) = slot.take() else {
                            return Ok(());
                        };
                        if abort {
                            return Ok(());
                        }
                        let Some(chunk) = chunk else {
                            return parser.finish().map_err(|e| throw_dom_err(&ctx, e));
                        };
                        let sink = &parser.tokenizer.sink.sink;
                        let units = utf16_code_units(&chunk);
                        if units > limit.saturating_sub(sink.page_units.get()) {
                            return Err(throw_dom_err(
                                &ctx,
                                DomError::ResourceLimit("HTML source text limit exceeded".into()),
                            ));
                        }
                        sink.page_units.set(sink.page_units.get() + units);
                        sink.units.set(sink.units.get() + units);
                        let mut remaining = chunk.as_str();
                        while !remaining.is_empty() {
                            let mut n = remaining.len().min(4096);
                            while !remaining.is_char_boundary(n) {
                                n -= 1;
                            }
                            parser.process(remaining[..n].into());
                            if let Some(err) = parser.tokenizer.sink.sink.error.take() {
                                return Err(throw_dom_err(&ctx, err));
                            }
                            remaining = &remaining[n..];
                        }
                        *slot = Some(parser);
                        Ok(())
                    },
                )
            },
        )?,
    )
}

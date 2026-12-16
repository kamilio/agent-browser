//! An HTML input stream mutates the same tree that page script sees between writes.
use super::{DomState, throw_dom_err};
use agent_browser_dom::{DocumentMode, DocumentTree, DomError, NodeId, utf16_code_units};
use html5ever::{
    Attribute, ParseOpts, QualName, TokenizerResult, parse_document,
    tendril::StrTendril,
    tokenizer::BufferQueue,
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
    shadow_contents: bool,
    mixed_shadow_mode: bool,
}

impl Handle {
    fn node(id: NodeId) -> Self {
        Self {
            id,
            name: None,
            integration_point: false,
            shadow_contents: false,
            mixed_shadow_mode: false,
        }
    }
}

struct Sink {
    state: Rc<RefCell<DomState>>,
    doc: NodeId,
    allow_shadow: bool,
    shadow_templates: RefCell<std::collections::HashMap<NodeId, NodeId>>,
    inserted_elements: RefCell<Vec<i64>>,
    policy_metas: RefCell<Vec<u64>>,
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

    fn insert(
        &self,
        parent: NodeId,
        before: Option<NodeId>,
        shadow: bool,
        child: NodeOrText<Handle>,
    ) {
        self.edit(|tree| {
            let shadow = shadow || before.is_some_and(|id| tree.is_shadow_child(id));
            match child {
                NodeOrText::AppendText(text) => {
                    tree.insert_parser_text_in(parent, before, text.as_ref(), shadow)
                }
                NodeOrText::AppendNode(node) => {
                    let result = if shadow {
                        tree.insert_shadow_child(parent, node.id, before)
                    } else {
                        tree.insert(parent, node.id, before)
                    };
                    if result.is_ok()
                        && self.allow_shadow
                        && node.name.is_some()
                        && !self.shadow_templates.borrow().is_empty()
                    {
                        // Record parser order so children can inherit the registry of an
                        // element written in this chunk or an earlier one.
                        let parent = parent.0 as i64;
                        self.inserted_elements
                            .borrow_mut()
                            .extend([if shadow { -parent } else { parent }, node.id.0 as i64]);
                    }
                    if result.is_ok()
                        && node.name.as_deref().is_some_and(|name| {
                            name.ns == html5ever::ns!(html)
                                && name.local == html5ever::local_name!("meta")
                        })
                    {
                        self.policy_metas.borrow_mut().push(node.id.0);
                    }
                    // A script can change the hierarchy between tokens.
                    match result {
                        Ok(_) | Err(DomError::HierarchyRequest(_)) => Ok(()),
                        Err(err) => Err(err),
                    }
                }
            }
        });
    }

    fn shadow_updates(&self) -> Option<Vec<i64>> {
        if self.shadow_templates.borrow().is_empty() {
            return None;
        }
        let inserted = self.inserted_elements.take();
        (!inserted.is_empty() || !self.state.borrow().tree.pending_shadow_roots.is_empty())
            .then_some(inserted)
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
    type Output = Result<Option<Vec<i64>>, DomError>;
    type ElemName<'a> = &'a QualName;

    fn finish(self) -> Self::Output {
        match self.error.take() {
            Some(err) => Err(err),
            None => Ok(self.shadow_updates()),
        }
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
                tree.create_element_in(self.doc, Some(&name.ns), None, name.local.to_string())
            })
            .unwrap_or(NodeId(0));
        // html5ever only calls the shadow attachment hook for literal lowercase
        // modes. Preserve the original attribute when a mixed-case template is rejected.
        let mixed_shadow_mode = flags.template
            && self.allow_shadow
            && attrs.iter().any(|attr| {
                attr.name.local == html5ever::local_name!("shadowrootmode")
                    && attr.value.bytes().any(|b| b.is_ascii_uppercase())
            });
        if !attrs.is_empty() {
            self.attributes(id, attrs);
        }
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
            shadow_contents: false,
            mixed_shadow_mode,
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
    fn allow_declarative_shadow_roots(&self, _: &Handle) -> bool {
        self.allow_shadow
    }

    fn attach_declarative_shadow(&self, host: &Handle, template: &Handle, _: &[Attribute]) -> bool {
        self.edit(|tree| {
            if !tree.accepts_declarative_shadow(host.id)? {
                return Ok(false);
            }
            let Some(options) = agent_browser_dom::tree::ShadowRootOptions::from_template(
                &tree.get(template.id)?.attributes,
            ) else {
                return Ok(false);
            };
            tree.attach_shadow_root(host.id, options)?;
            tree.pending_shadow_roots.push(host.id);
            self.shadow_templates
                .borrow_mut()
                .insert(template.id, host.id);
            Ok(true)
        })
        .unwrap_or(false)
    }

    fn get_template_contents(&self, node: &Handle) -> Handle {
        if let Some(&id) = self.shadow_templates.borrow().get(&node.id) {
            return Handle {
                shadow_contents: true,
                ..Handle::node(id)
            };
        }
        Handle::node(
            self.edit(|tree| tree.template_content(node.id))
                .flatten()
                .unwrap_or(NodeId(0)),
        )
    }
    fn append(&self, parent: &Handle, child: NodeOrText<Handle>) {
        if !parent.shadow_contents
            && let NodeOrText::AppendNode(ref template) = child
            && template.mixed_shadow_mode
            && self.attach_declarative_shadow(parent, template, &[])
        {
            return;
        }
        self.insert(parent.id, None, parent.shadow_contents, child);
    }
    fn append_before_sibling(&self, sibling: &Handle, child: NodeOrText<Handle>) {
        if let Some(parent) = self.edit(|tree| Ok(tree.get(sibling.id)?.parent)).flatten() {
            self.insert(parent, Some(sibling.id), false, child);
        }
    }
    fn append_based_on_parent_node(
        &self,
        element: &Handle,
        previous: &Handle,
        child: NodeOrText<Handle>,
    ) {
        if let Some(parent) = self.edit(|tree| Ok(tree.get(element.id)?.parent)).flatten() {
            self.insert(parent, Some(element.id), false, child);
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
            move |ctx: Ctx<'js>, id: u64, scripting: bool, allow_shadow: bool| {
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
                    allow_shadow,
                    shadow_templates: Default::default(),
                    inserted_elements: Default::default(),
                    policy_metas: Default::default(),
                    error: RefCell::new(None),
                    page_units: page_units.clone(),
                    units: Cell::new(0),
                };
                let mut opts = ParseOpts::default();
                opts.tree_builder.scripting_enabled = scripting;
                let parser = RefCell::new(Some(Rc::new(parse_document(sink, opts))));
                state
                    .borrow_mut()
                    .tree
                    .set_document_mode(doc, DocumentMode::NoQuirks);
                let outer_inputs = RefCell::new(Vec::<BufferQueue>::new());
                Function::new(
                    ctx,
                    move |ctx: Ctx<'js>,
                          receiver: rquickjs::function::This<Object<'js>>,
                          chunk: Option<String>,
                          operation: String,
                          process_step: Function<'js>| {
                        let Some(current) = parser.borrow().clone() else {
                            return Ok(());
                        };
                        match operation.as_str() {
                            "abort" => {
                                parser.borrow_mut().take();
                                outer_inputs.borrow_mut().clear();
                                return Ok(());
                            }
                            "enter" => {
                                let saved = BufferQueue::default();
                                current.input_buffer.swap_with(&saved);
                                outer_inputs.borrow_mut().push(saved);
                                return Ok(());
                            }
                            "leave" => {
                                if let Some(saved) = outer_inputs.borrow_mut().pop() {
                                    while let Some(chunk) = saved.pop_front() {
                                        current.input_buffer.push_back(chunk);
                                    }
                                }
                                return Ok(());
                            }
                            _ => {}
                        }
                        let sink = &current.tokenizer.sink.sink;
                        let checkpoint = |script: Option<Handle>| -> JsResult<()> {
                            if let Some(err) = sink.error.take() {
                                return Err(throw_dom_err(&ctx, err));
                            }
                            let mut scripts = sink.policy_metas.take();
                            if scripting && let Some(script) = script {
                                sink.state.borrow_mut().unstarted_scripts.insert(script.id);
                                scripts.push(script.id.0);
                            }
                            let shadows = sink.shadow_updates();
                            if !scripts.is_empty() || shadows.is_some() {
                                process_step.call::<_, ()>((
                                    rquickjs::function::This(receiver.0.clone()),
                                    scripts,
                                    shadows,
                                ))?;
                            }
                            Ok(())
                        };
                        if operation == "close" {
                            parser.borrow_mut().take();
                            current.tokenizer.end();
                            return checkpoint(None);
                        }
                        let input = BufferQueue::default();
                        if operation == "resume" {
                            current.input_buffer.swap_with(&input);
                        } else if let Some(chunk) = chunk {
                            let units = utf16_code_units(&chunk);
                            if units > limit.saturating_sub(sink.page_units.get()) {
                                return Err(throw_dom_err(
                                    &ctx,
                                    DomError::ResourceLimit(
                                        "HTML source text limit exceeded".into(),
                                    ),
                                ));
                            }
                            sink.page_units.set(sink.page_units.get() + units);
                            sink.units.set(sink.units.get() + units);
                            if receiver.0.get::<_, Option<u64>>("blocked")?.unwrap_or(0) != 0 {
                                current.input_buffer.push_back(chunk.into());
                                return Ok(());
                            }
                            input.push_back(chunk.into());
                        }
                        while let Some(mut chunk) = input.pop_front() {
                            let mut n = chunk.len().min(4096);
                            while !chunk.is_char_boundary(n) {
                                n -= 1;
                            }
                            let tokens = BufferQueue::default();
                            tokens.push_back(chunk.subtendril(0, n as u32));
                            chunk.pop_front(n as u32);
                            input.push_front(chunk);
                            loop {
                                let result = current.tokenizer.feed(&tokens);
                                let done = matches!(result, TokenizerResult::Done);
                                checkpoint(match result {
                                    TokenizerResult::Script(script) => Some(script),
                                    _ => None,
                                })?;
                                if parser
                                    .borrow()
                                    .as_ref()
                                    .is_none_or(|p| !Rc::ptr_eq(p, &current))
                                {
                                    return Ok(());
                                }
                                if receiver.0.get::<_, Option<u64>>("blocked")?.unwrap_or(0) != 0 {
                                    // Inner writes have already buffered their remainder.
                                    // This call's continuation follows those insertions.
                                    while let Some(tail) = tokens.pop_front() {
                                        current.input_buffer.push_back(tail);
                                    }
                                    while let Some(tail) = input.pop_front() {
                                        current.input_buffer.push_back(tail);
                                    }
                                    return Ok(());
                                }
                                if done {
                                    break;
                                }
                            }
                        }
                        Ok(())
                    },
                )
            },
        )?,
    )
}

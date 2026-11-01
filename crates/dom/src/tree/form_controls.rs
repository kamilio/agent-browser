use super::{DocumentNode, DocumentTree, DomError, NodeId};

impl DocumentTree {
    pub fn register_form_control(&mut self, id: NodeId) {
        if self.custom_controls.insert(id) {
            self.revision += 1;
        }
    }
    // An unpaired UTF-16 unit and U+FFFD share the scalar rendering but not the DOMString.
    pub(super) fn same_attribute_value(
        &self,
        a: &DocumentNode,
        i: usize,
        b: &DocumentNode,
        j: usize,
    ) -> bool {
        a.attributes[i].1 == b.attributes[j].1
            && (self.unpaired_attributes.is_empty()
                || self.attribute_unpaired_units(a.id, i) == self.attribute_unpaired_units(b.id, j))
    }

    pub(super) fn form_tree_scope(&self, mut id: NodeId) -> Result<(NodeId, bool), DomError> {
        while let Some(parent) = self.parent_of(id)? {
            if self.shadow_edges.get(&id) == Some(&parent) {
                return Ok((parent, true));
            }
            id = parent;
        }
        Ok((id, false))
    }

    fn walk_form_tree(
        &self,
        (root, shadow): (NodeId, bool),
        mut visit: impl FnMut(&DocumentNode, Option<NodeId>) -> bool,
    ) -> Result<Option<NodeId>, DomError> {
        let mut stack = vec![(root, None)];
        while let Some((id, mut form)) = stack.pop() {
            let node = self.get(id)?;
            if !shadow || id != root {
                if visit(node, form) {
                    return Ok(Some(id));
                }
                if node.is_html_element() && node.tag_name == "form" {
                    form = Some(id);
                }
            }
            stack.extend(
                node.children
                    .iter()
                    .rev()
                    .filter(|child| {
                        (self.shadow_edges.get(child) == Some(&id)) == (shadow && id == root)
                    })
                    .map(|&child| (child, form)),
            );
        }
        Ok(None)
    }

    /// Called for an eligible element before its parser insertion. A streaming
    /// parser's form pointer can refer to a form removed by an earlier script.
    pub fn associate_with_parser_form(
        &mut self,
        control: NodeId,
        form: NodeId,
        parent: NodeId,
    ) -> Result<(), DomError> {
        if form != parent && self.nearest_form(parent)? != Some(form) {
            let doc = self.node_document(form);
            if self.contains(doc, form)
                && self.form_tree_scope(form)? == self.form_tree_scope(parent)?
            {
                self.parser_form_owners.insert(control, form);
            }
        }
        Ok(())
    }

    // Ordinary controls derive their owner from ancestry. Keep only the exceptional
    // parser links, which survive a move when both endpoints move in the subtree.
    pub(super) fn reset_separated_form_owners(&mut self, root: NodeId) {
        if self.nodes[&root].children.is_empty() {
            if self.nodes[&root].tag_name == "form" {
                self.parser_form_owners.retain(|_, form| *form != root);
            } else {
                self.parser_form_owners.remove(&root);
            }
            return;
        }
        let mut owners = std::mem::take(&mut self.parser_form_owners);
        owners.retain(|&control, form| self.contains(root, control) == self.contains(root, *form));
        self.parser_form_owners = owners;
    }

    fn labelable(&self, node: &DocumentNode) -> bool {
        node.is_html_element()
            && match node.tag_name.as_str() {
                "button" | "meter" | "output" | "progress" | "select" | "textarea" => true,
                "input" => !node
                    .input_attribute("type")
                    .is_some_and(|t| t.eq_ignore_ascii_case("hidden")),
                _ => self.custom_controls.contains(&node.id),
            }
    }

    fn implicit_label_control(&self, label: NodeId) -> Result<Option<NodeId>, DomError> {
        self.walk_form_tree((label, false), |n, _| self.labelable(n))
    }

    pub fn label_control(&self, label: NodeId) -> Result<Option<NodeId>, DomError> {
        let node = self.get(label)?;
        if node.tag_name != "label" || !node.is_html_element() {
            return Ok(None);
        }
        let Some(target) = node.attribute_index_ns(None, "for") else {
            return self.implicit_label_control(label);
        };
        if node.attributes[target].1.is_empty() {
            return Ok(None);
        }
        let first = self.walk_form_tree(self.form_tree_scope(label)?, |n, _| {
            n.attribute_index_ns(None, "id")
                .is_some_and(|i| self.same_attribute_value(node, target, n, i))
        })?;
        Ok(first.filter(|id| self.labelable(&self.nodes[id])))
    }

    pub fn control_labels(&self, control: NodeId) -> Result<Vec<NodeId>, DomError> {
        let node = self.get(control)?;
        let mut labels = Vec::new();
        if !self.labelable(node) {
            return Ok(labels);
        }
        let mut child = control;
        while let Some(parent) = self.parent_of(child)? {
            if self.shadow_edges.get(&child) == Some(&parent) {
                break;
            }
            let n = self.get(parent)?;
            if n.tag_name == "label"
                && n.is_html_element()
                && n.input_attribute("for").is_none()
                && self.implicit_label_control(parent)? == Some(control)
            {
                labels.push(parent);
            }
            child = parent;
        }
        labels.reverse();
        if let Some(id) = node
            .attribute_index_ns(None, "id")
            .filter(|&i| !node.attributes[i].1.is_empty())
        {
            // Resolve duplicate IDs once for the whole list. Keep implicit and
            // explicit labels in tree order even when an explicit label comes first.
            let scope = self.form_tree_scope(control)?;
            let first = self.walk_form_tree(scope, |n, _| {
                n.attribute_index_ns(None, "id")
                    .is_some_and(|i| self.same_attribute_value(node, id, n, i))
            })?;
            if first == Some(control) {
                let implicit = std::mem::take(&mut labels);
                let mut ancestors = implicit.into_iter().peekable();
                self.walk_form_tree(scope, |n, _| {
                    if ancestors.next_if_eq(&n.id).is_some()
                        || (n.tag_name == "label"
                            && n.is_html_element()
                            && n.attribute_index_ns(None, "for")
                                .is_some_and(|i| self.same_attribute_value(node, id, n, i)))
                    {
                        labels.push(n.id);
                    }
                    false
                })?;
            }
        }
        Ok(labels)
    }

    pub fn form_owner(&self, id: NodeId) -> Result<Option<NodeId>, DomError> {
        let node = self.get(id)?;
        let tag = node.tag_name.as_str();
        if !node.is_html_element()
            || !(tag == "img"
                || crate::is_form_associated_tag(tag)
                || self.custom_controls.contains(&id))
        {
            return Ok(None);
        }
        if tag != "img"
            && let Some(target) = node.attribute_index_ns(None, "form")
            && self.contains(self.node_document(id), id)
        {
            if node.attributes[target].1.is_empty() {
                return Ok(None);
            }
            let (root, shadow) = self.form_tree_scope(id)?;
            let found = self.element_by_id_in(
                root,
                shadow,
                &node.attributes[target].1,
                self.attribute_unpaired_units(id, target),
            )?;
            return Ok(found.filter(|&id| {
                self.get(id)
                    .is_ok_and(|n| n.is_html_element() && n.tag_name == "form")
            }));
        }
        if let Some(&owner) = self.parser_form_owners.get(&id) {
            return Ok(Some(owner));
        }
        self.nearest_form(id)
    }

    pub(crate) fn nearest_form(&self, mut child: NodeId) -> Result<Option<NodeId>, DomError> {
        loop {
            let n = self.get(child)?;
            if n.is_html_element() && n.tag_name == "form" {
                return Ok(Some(child));
            }
            let Some(parent) = n.parent else { break };
            if self.shadow_edges.get(&child) == Some(&parent) {
                break;
            }
            child = parent;
        }
        Ok(None)
    }

    pub fn listed_controls(&self, owner: NodeId) -> Result<Vec<NodeId>, DomError> {
        self.associated_controls(owner, false)
    }

    pub fn validation_candidates(&self, form: NodeId) -> Result<Vec<NodeId>, DomError> {
        let mut controls = self.associated_controls(form, true)?;
        controls.retain(|id| self.will_validate(*id));
        Ok(controls)
    }

    pub fn in_same_tree(&self, a: NodeId, b: NodeId) -> Result<bool, DomError> {
        Ok(self.form_tree_scope(a)? == self.form_tree_scope(b)?)
    }

    fn associated_controls(
        &self,
        owner: NodeId,
        include_images: bool,
    ) -> Result<Vec<NodeId>, DomError> {
        let container = self.get(owner)?;
        let is_form = container.tag_name == "form";
        let connected = is_form && self.contains(self.node_document(owner), owner);
        let name = container.attribute_index_ns(None, "id").filter(|&i| {
            connected
                && !container.attributes[i].1.is_empty()
                && !self.explicit_form_controls.is_empty()
        });
        let parser = is_form && !self.parser_form_owners.is_empty();
        let scope = if name.is_some() || parser {
            self.form_tree_scope(owner)?
        } else {
            (owner, false)
        };
        let target = if let Some(i) = name {
            let first = self.element_by_id_in(
                scope.0,
                scope.1,
                &container.attributes[i].1,
                self.attribute_unpaired_units(owner, i),
            )?;
            (first == Some(owner)).then_some(i)
        } else {
            None
        };
        let belongs = |n: &DocumentNode, nearest: Option<NodeId>| {
            let tag = n.tag_name.as_str();
            if n.id == owner
                || !n.is_html_element()
                || !(crate::is_form_associated_tag(tag) || self.custom_controls.contains(&n.id))
                || (!include_images
                    && is_form
                    && tag == "input"
                    && n.input_attribute("type")
                        .is_some_and(|t| t.eq_ignore_ascii_case("image")))
            {
                return false;
            }
            if !is_form {
                return true;
            }
            if connected && let Some(j) = n.attribute_index_ns(None, "form") {
                return target.is_some_and(|i| self.same_attribute_value(container, i, n, j));
            }
            self.parser_form_owners.get(&n.id).copied().or(nearest) == Some(owner)
        };
        // Walk once in tree order when sorting externally owned controls would cost
        // more than visiting the tree. Sparse associations need only the form subtree.
        let links = if target.is_some() {
            self.explicit_form_controls.len()
        } else {
            0
        } + if parser {
            self.parser_form_owners.len()
        } else {
            0
        };
        let wide = links.saturating_mul(links.max(1).ilog2() as usize + 1) >= self.node_count();
        let mut controls = Vec::new();
        self.walk_form_tree(if wide { scope } else { (owner, false) }, |n, nearest| {
            if belongs(n, nearest) {
                controls.push(n.id);
            }
            false
        })?;
        if wide || links == 0 {
            return Ok(controls);
        }
        let local = controls.len();
        if target.is_some() {
            for &id in &self.explicit_form_controls {
                let n = &self.nodes[&id];
                if belongs(n, None)
                    && !self.contains(owner, id)
                    && self.form_tree_scope(id)? == scope
                {
                    controls.push(id);
                }
            }
        }
        if parser {
            for (&id, &form) in &self.parser_form_owners {
                let n = &self.nodes[&id];
                if form == owner
                    && !(connected && n.input_attribute("form").is_some())
                    && belongs(n, None)
                    && !self.contains(owner, id)
                    && self.form_tree_scope(id)? == scope
                {
                    controls.push(id);
                }
            }
        }
        if controls.len() > local {
            controls.sort_unstable_by(|&a, &b| {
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
        }
        Ok(controls)
    }
}

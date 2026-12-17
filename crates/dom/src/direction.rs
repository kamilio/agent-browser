use crate::{DocumentNode, DocumentTree, NodeId, NodeKind};
use unicode_bidi::{BidiClass, bidi_class};

fn first_strong(text: &str) -> Option<&'static str> {
    text.chars().find_map(|ch| match bidi_class(ch) {
        BidiClass::L => Some("ltr"),
        BidiClass::R | BidiClass::AL => Some("rtl"),
        _ => None,
    })
}

fn dir(node: &DocumentNode) -> Option<&str> {
    if !node.is_html_element() {
        return None;
    }
    node.input_attribute("dir").filter(|value| {
        ["ltr", "rtl", "auto"]
            .iter()
            .any(|d| value.eq_ignore_ascii_case(d))
    })
}

fn excluded(node: &DocumentNode) -> bool {
    node.is_html_element()
        && (dir(node).is_some()
            || matches!(
                node.tag_name.as_str(),
                "bdi" | "script" | "style" | "textarea"
            ))
}

impl DocumentTree {
    pub fn shadow_children(&self, host: NodeId) -> Vec<NodeId> {
        self.get(host).map_or_else(
            |_| Vec::new(),
            |node| {
                node.children
                    .iter()
                    .copied()
                    .filter(|id| self.shadow_children.get(id) == Some(&host))
                    .collect()
            },
        )
    }

    pub fn assigned_slot(&self, node: &DocumentNode) -> Option<NodeId> {
        if self.shadow_children.is_empty() {
            return None;
        }
        if self.is_shadow_child(node) || !(node.kind == NodeKind::Element || node.kind.is_text()) {
            return None;
        }
        let parent = node.parent?;
        if !self.shadow_hosts.contains(&parent) {
            return None;
        }
        let parent = self.get(parent).ok()?;
        if self.manual_shadow_hosts.contains(&parent.id) {
            return self.manual_slot_nodes.iter().find_map(|(&slot, nodes)| {
                (nodes.contains(&node.id)
                    && self.containing_shadow_host(self.get(slot).ok()?)?.id == parent.id)
                    .then_some(slot)
            });
        }
        let name = node.input_attribute("slot").unwrap_or("");
        let mut pending = vec![parent.children.iter()];
        while let Some(siblings) = pending.last_mut() {
            let Some(&id) = siblings.next() else {
                pending.pop();
                continue;
            };
            let child = self.get(id).ok()?;
            // Enter this host's shadow roots, but never a nested host's roots.
            if self.is_shadow_child(child) != (pending.len() == 1) {
                continue;
            }
            if child.is_html_element()
                && child.tag_name == "slot"
                && child.input_attribute("name").unwrap_or("") == name
            {
                return Some(id);
            }
            if !child.children.is_empty() {
                pending.push(child.children.iter());
            }
        }
        None
    }

    pub fn assigned_nodes(&self, slot: NodeId) -> Vec<NodeId> {
        let Ok(node) = self.get(slot) else {
            return Vec::new();
        };
        let Some(host) = self.containing_shadow_host(node) else {
            return Vec::new();
        };
        if self.manual_shadow_hosts.contains(&host.id) {
            return self
                .manual_slot_nodes
                .get(&slot)
                .into_iter()
                .flatten()
                .copied()
                .filter(|&id| {
                    self.get(id)
                        .is_ok_and(|n| n.parent == Some(host.id) && !self.is_shadow_child(n))
                })
                .collect();
        }
        host.children
            .iter()
            .copied()
            .filter(|&id| {
                self.get(id)
                    .is_ok_and(|node| self.assigned_slot(node) == Some(slot))
            })
            .collect()
    }

    fn is_shadow_child(&self, node: &DocumentNode) -> bool {
        self.shadow_children
            .get(&node.id)
            .copied()
            .is_some_and(|host| node.parent == Some(host))
    }

    fn containing_shadow_host<'a>(
        &'a self,
        mut node: &'a DocumentNode,
    ) -> Option<&'a DocumentNode> {
        while let Some(parent) = node.parent {
            let parent = self.get(parent).ok()?;
            if self.is_shadow_child(node) {
                return Some(parent);
            }
            node = parent;
        }
        None
    }

    /// HTML directionality for :dir(). CSS asks for a local hint, then inherits
    /// through its own cascade, which can override HTML directionality.
    pub fn html_direction<'a>(
        &'a self,
        mut node: &'a DocumentNode,
        inherit: bool,
    ) -> Option<&'static str> {
        loop {
            if node.is_html_element() {
                let value = dir(node).unwrap_or("");
                if value.eq_ignore_ascii_case("ltr") {
                    return Some("ltr");
                }
                if value.eq_ignore_ascii_case("rtl") {
                    return Some("rtl");
                }
                let tag = node.tag_name.as_str();
                if value.eq_ignore_ascii_case("auto") || tag == "bdi" {
                    let value_input = tag == "input"
                        && !node.input_attribute("type").is_some_and(|ty| {
                            [
                                "date",
                                "month",
                                "week",
                                "time",
                                "datetime-local",
                                "number",
                                "range",
                                "color",
                                "checkbox",
                                "radio",
                                "file",
                                "image",
                            ]
                            .iter()
                            .any(|t| ty.eq_ignore_ascii_case(t))
                        });
                    if value_input || tag == "textarea" {
                        return Some(
                            first_strong(&self.control_value(node.id).ok()?).unwrap_or("ltr"),
                        );
                    }
                    if tag == "slot" {
                        let assigned = self.assigned_nodes(node.id);
                        for &id in &assigned {
                            let child = self.get(id).ok()?;
                            let direction = if child.kind.is_text() {
                                first_strong(&child.data)
                            } else if excluded(child) {
                                None
                            } else {
                                self.contained_text_direction(child)
                            };
                            if direction.is_some() {
                                return direction;
                            }
                        }
                        if !assigned.is_empty() {
                            return Some("ltr");
                        }
                    }
                    return Some(self.contained_text_direction(node).unwrap_or("ltr"));
                }
                if tag == "input"
                    && node
                        .input_attribute("type")
                        .is_some_and(|ty| ty.eq_ignore_ascii_case("tel"))
                {
                    return Some("ltr");
                }
            }
            if !inherit {
                return None;
            }
            let Some(parent) = node.parent.and_then(|id| self.get(id).ok()) else {
                return Some("ltr");
            };
            if parent.kind != NodeKind::Element {
                return Some("ltr");
            }
            node = parent;
        }
    }

    fn contained_text_direction(&self, node: &DocumentNode) -> Option<&'static str> {
        // Resolve at the first strong character without collecting a whole subtree.
        let mut pending = vec![node.children.iter()];
        while let Some(siblings) = pending.last_mut() {
            let Some(&id) = siblings.next() else {
                pending.pop();
                continue;
            };
            let child = self.get(id).ok()?;
            if self.is_shadow_child(child) {
                continue;
            }
            if child.kind.is_text() {
                if let Some(direction) = first_strong(&child.data) {
                    return Some(direction);
                }
            } else if child.kind == NodeKind::Element {
                if excluded(child) {
                    continue;
                }
                if child.is_html_element()
                    && child.tag_name == "slot"
                    && let Some(host) = self.containing_shadow_host(child)
                {
                    return self.html_direction(host, true);
                }
                if !child.children.is_empty() {
                    pending.push(child.children.iter());
                }
            }
        }
        None
    }
}

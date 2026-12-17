use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Debug, Default)]
pub(crate) struct CustomProperties {
    parent: Option<Arc<CustomProperties>>,
    local: BTreeMap<String, Option<String>>,
}

impl CustomProperties {
    pub(crate) fn get(&self, name: &str) -> Option<&String> {
        let mut cur = Some(self);
        while let Some(node) = cur {
            if let Some(val) = node.local.get(name) {
                return val.as_ref();
            }
            cur = node.parent.as_deref();
        }
        None
    }

    pub(crate) fn is_empty(&self) -> bool {
        let mut cur = Some(self);
        while let Some(node) = cur {
            if !node.local.is_empty() {
                return false;
            }
            cur = node.parent.as_deref();
        }
        true
    }

    pub(crate) fn flatten(&self) -> BTreeMap<String, String> {
        let mut chain = Vec::new();
        let mut cur = Some(self);
        while let Some(node) = cur {
            chain.push(&node.local);
            cur = node.parent.as_deref();
        }
        let mut merged = BTreeMap::new();
        for map in chain.into_iter().rev() {
            for (k, v) in map {
                if let Some(value) = v {
                    merged.insert(k.clone(), value.clone());
                } else {
                    merged.remove(k);
                }
            }
        }
        merged
    }
}

impl PartialEq for CustomProperties {
    fn eq(&self, other: &Self) -> bool {
        self.flatten() == other.flatten()
    }
}

/// Ordinary declarations belong to one element. Custom properties inherit as
/// a shared map and are copied only when that element changes a custom value.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StyleProperties {
    ordinary: BTreeMap<String, String>,
    custom: Arc<CustomProperties>,
}

impl StyleProperties {
    pub fn get(&self, name: &str) -> Option<&String> {
        if name.starts_with("--") {
            self.custom.get(name)
        } else {
            self.ordinary.get(name)
        }
    }

    pub fn contains_key(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    pub fn insert(&mut self, name: String, value: String) -> Option<String> {
        if name.starts_with("--") {
            self.set_custom(name, Some(value))
        } else {
            self.ordinary.insert(name, value)
        }
    }

    pub(crate) fn set_custom(&mut self, name: String, value: Option<String>) -> Option<String> {
        let prev = self.custom.get(&name).cloned();
        if prev == value {
            return prev;
        }
        if let Some(inner) = Arc::get_mut(&mut self.custom) {
            inner.local.insert(name, value);
        } else {
            let mut local = BTreeMap::new();
            local.insert(name, value);
            self.custom = Arc::new(CustomProperties {
                parent: Some(self.custom.clone()),
                local,
            });
        }
        prev
    }

    pub fn len(&self) -> usize {
        self.ordinary.len() + self.custom.flatten().len()
    }

    pub fn is_empty(&self) -> bool {
        self.ordinary.is_empty() && self.custom.is_empty()
    }

    pub(crate) fn ordinary(&self) -> &BTreeMap<String, String> {
        &self.ordinary
    }

    pub(crate) fn custom(&self) -> &CustomProperties {
        &self.custom
    }

    pub(crate) fn inherit(parent: &Self) -> Self {
        let mut ordinary = BTreeMap::new();
        for name in [
            "text-align",
            "text-transform",
            "text-indent",
            "border-spacing",
            "direction",
            "font-family",
            "font-weight",
            "font-style",
            "font-stretch",
            "font-variant-caps",
            "font-variant-ligatures",
            "font-variant-numeric",
            "font-variant-east-asian",
            "font-variant-alternates",
            "font-variant-position",
            "font-variant-emoji",
            "font-kerning",
            "font-optical-sizing",
            "font-feature-settings",
            "font-variation-settings",
            "font-language-override",
            "font-size-adjust",
            "line-height",
        ] {
            if let Some(value) = parent.ordinary.get(name) {
                ordinary.insert(name.to_owned(), value.clone());
            }
        }
        Self {
            ordinary,
            custom: parent.custom.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_browser_dom::{DocumentQueries, parse_html_document};

    #[test]
    fn large_inherited_variable_sets_share_storage_and_isolate_overrides() {
        let declarations = (0..600)
            .map(|i| format!("--token-{i}: value-{i};"))
            .collect::<String>();
        let html = format!(
            "<style>:root {{{declarations} --Tone: red; --tone: blue; text-align: center;}} div {{color: var(--tone); padding: 2px;}} #override {{--tone: green; color: var(--tone);}} #repeat {{--tone: blue;}}</style><body>{}<div id='override'><span id='descendant'>Child</span></div><div id='repeat'></div></body>",
            "<div>Card</div>".repeat(1000),
        );
        let mut tree = parse_html_document(&html, "https://styles.example/", None).unwrap();
        let id = |selector| {
            DocumentQueries::query_selector(&tree, tree.root(), selector)
                .unwrap()
                .unwrap()
        };
        let root = id("html");
        let child = id("div");
        let changed = id("#override");
        let descendant = id("#descendant");
        let repeated = id("#repeat");
        let styles = crate::compute_styles(&tree);
        let shared = &styles[&root].properties.custom;
        assert!(Arc::strong_count(shared) >= 1000);
        assert!(Arc::ptr_eq(shared, &styles[&child].properties.custom));
        assert!(Arc::ptr_eq(shared, &styles[&repeated].properties.custom));
        assert!(Arc::ptr_eq(
            &styles[&changed].properties.custom,
            &styles[&descendant].properties.custom
        ));
        assert_eq!(styles[&child].get_property_value("--Tone"), "red");
        assert_eq!(styles[&child].get_property_value("--tone"), "blue");
        assert_eq!(styles[&changed].get_property_value("--tone"), "green");
        assert_eq!(styles[&child].get_property_value("text-align"), "center");
        assert_eq!(styles[&child].color, "rgb(0, 0, 255)");
        assert_eq!(styles[&changed].color, "rgb(0, 128, 0)");
        let mut copied = styles[&child].clone();
        copied.properties.insert("--tone".into(), "purple".into());
        assert_eq!(styles[&child].get_property_value("--tone"), "blue");
        tree.set_attribute(changed, "style", "--tone: orange")
            .unwrap();
        let next = crate::compute_styles(&tree);
        assert_eq!(next[&descendant].get_property_value("--tone"), "orange");
        assert_eq!(next[&child].get_property_value("--tone"), "blue");
    }
}

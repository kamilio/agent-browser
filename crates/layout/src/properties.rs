use std::collections::{BTreeMap, btree_map};
use std::sync::Arc;

/// Ordinary declarations belong to one element. Custom properties inherit as
/// a shared map and are copied only when that element changes a custom value.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StyleProperties {
    ordinary: BTreeMap<String, String>,
    pub(crate) percentage_spacing: Option<Box<crate::style::PercentageSpacing>>,
    pub(crate) used_spacing: u8,
    pub(crate) has_stretch_size: bool,
    pub(crate) grid_placement: bool,
    pub(crate) explicit_inheritance: bool,
    pub(crate) vertical_writing: bool,
    pub(crate) subgrid_axes: u8,
    pub(crate) intrinsic_width: crate::style::IntrinsicWidth,
    pub(crate) size_containment: bool,
    pub(crate) skips_auto: bool,
    pub(crate) remember_axes: u8,
    pub(crate) has_overflow: bool,
    custom: Arc<BTreeMap<String, String>>,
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
            // Repeated declarations need not copy the inherited map.
            if self.custom.get(&name) == Some(&value) {
                return Some(value);
            }
            Arc::make_mut(&mut self.custom).insert(name, value)
        } else {
            if name == "writing-mode" {
                self.vertical_writing = matches!(value.as_str(), "vertical-rl" | "vertical-lr" | "sideways-rl" | "sideways-lr");
            }
            self.has_overflow |= matches!(name.as_str(), "overflow" | "overflow-x" | "overflow-y");
            self.ordinary.insert(name, value)
        }
    }

    pub(crate) fn remove_ordinary(&mut self, name: &str) {
        if name == "writing-mode" { self.vertical_writing = false; }
        self.ordinary.remove(name);
    }

    pub fn len(&self) -> usize {
        self.ordinary.len() + self.custom.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ordinary.is_empty() && self.custom.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &String)> {
        self.into_iter()
    }

    pub(crate) fn ordinary(&self) -> &BTreeMap<String, String> {
        &self.ordinary
    }

    pub fn custom(&self) -> &BTreeMap<String, String> {
        &self.custom
    }

    pub(crate) fn inherit(parent: &Self) -> Self {
        const INHERITED: [&str; 9] = ["caption-side", "direction", "list-style-position", "list-style-type",
            "text-align", "text-transform", "text-wrap-mode", "white-space", "writing-mode"];
        let mut ordinary = BTreeMap::new();
        if parent.ordinary.len() < INHERITED.len() {
            for (name, value) in &parent.ordinary {
                if INHERITED.contains(&name.as_str()) {
                    ordinary.insert(name.clone(), value.clone());
                }
            }
        } else {
            for name in INHERITED {
                if let Some(value) = parent.ordinary.get(name) {
                    ordinary.insert(name.to_owned(), value.clone());
                }
            }
        }
        Self {
            ordinary,
            custom: parent.custom.clone(),
            percentage_spacing: None,
            used_spacing: 0,
            has_stretch_size: false,
            vertical_writing: parent.vertical_writing,
            grid_placement: false,
            explicit_inheritance: false,
            subgrid_axes: 0,
            intrinsic_width: Default::default(),
            size_containment: false,
            skips_auto: false,
            remember_axes: 0,
            has_overflow: false,
        }
    }
}

impl<'a> IntoIterator for &'a StyleProperties {
    type Item = (&'a String, &'a String);
    type IntoIter =
        std::iter::Chain<btree_map::Iter<'a, String, String>, btree_map::Iter<'a, String, String>>;

    fn into_iter(self) -> Self::IntoIter {
        self.custom.iter().chain(self.ordinary.iter())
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

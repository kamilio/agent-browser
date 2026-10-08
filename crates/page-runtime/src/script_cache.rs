use std::collections::{HashMap, VecDeque};

const MAX_SCRIPTS: usize = 256;
const MAX_SOURCE_BYTES: usize = 64 * 1024 * 1024;

/// Process-wide script reuse must not retain every website visited. Active
/// documents own their sources independently, so eviction only causes a refetch.
pub(crate) struct LiveScriptCache {
    entries: HashMap<String, String>,
    order: VecDeque<String>,
    bytes: usize,
    max_entries: usize,
    max_bytes: usize,
}

impl Default for LiveScriptCache {
    fn default() -> Self {
        Self::new(MAX_SCRIPTS, MAX_SOURCE_BYTES)
    }
}

impl LiveScriptCache {
    fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
            max_entries,
            max_bytes,
        }
    }

    pub(crate) fn get(&self, url: &str) -> Option<&String> {
        self.entries.get(url)
    }

    pub(crate) fn insert(&mut self, url: String, source: String) {
        if let Some(previous) = self.entries.remove(&url) {
            self.bytes -= url.len() * 2 + previous.len();
            self.order.retain(|entry| entry != &url);
        }
        // Both the lookup table and eviction queue retain a copy of the URL.
        let bytes = url.len() * 2 + source.len();
        if self.max_entries == 0 || bytes > self.max_bytes {
            return;
        }
        while self.entries.len() >= self.max_entries || self.bytes + bytes > self.max_bytes {
            let oldest = self
                .order
                .pop_front()
                .expect("cache accounting is consistent");
            let source = self.entries.remove(&oldest).expect("queued script exists");
            self.bytes -= oldest.len() * 2 + source.len();
        }
        self.bytes += bytes;
        self.order.push_back(url.clone());
        self.entries.insert(url, source);
    }

    pub(crate) fn snapshot(&self) -> HashMap<String, String> {
        self.entries.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_unique_sites_do_not_grow_the_cache_beyond_its_limits() {
        let mut cache = LiveScriptCache::new(8, 512);
        for site in 0..1000 {
            let url = format!("https://site{site}.example/app.js");
            cache.insert(url.clone(), "const app = 'ready';".repeat(site % 4 + 1));
            assert!(cache.get(&url).is_some());
            assert!(cache.entries.len() <= 8);
            assert!(cache.bytes <= 512);
            assert_eq!(cache.entries.len(), cache.order.len());
            assert_eq!(
                cache.bytes,
                cache
                    .entries
                    .iter()
                    .map(|(url, code)| url.len() * 2 + code.len())
                    .sum()
            );
        }
        assert!(cache.get("https://site0.example/app.js").is_none());
    }

    #[test]
    fn replacements_and_oversized_sources_do_not_leave_stale_entries() {
        let mut cache = LiveScriptCache::new(2, 100);
        cache.insert("a".into(), "old".into());
        cache.insert("b".into(), "second".into());
        let active_document_source = cache.get("a").unwrap().clone();
        cache.insert("a".into(), "new".into());
        cache.insert("c".into(), "third".into());
        assert!(cache.get("b").is_none());
        assert_eq!(cache.get("a").map(String::as_str), Some("new"));
        assert_eq!(active_document_source, "old");
        cache.insert("a".into(), "x".repeat(101));
        assert!(cache.get("a").is_none());
        assert_eq!(cache.snapshot().len(), 1);
        assert_eq!(cache.bytes, 7);
    }
}

use std::collections::{HashMap, VecDeque};

const MAX_SCRIPTS: usize = 256;
const MAX_SOURCE_BYTES: usize = 64 * 1024 * 1024;

/// Process-wide script reuse must not retain every website visited. Active
/// documents own their sources independently, so eviction only causes a refetch.
pub(crate) struct LiveScriptCache {
    entries: HashMap<String, (String, bool)>,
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

    pub(crate) fn get(&self, url: &str) -> Option<&(String, bool)> {
        self.entries.get(url)
    }

    pub(crate) fn insert(&mut self, url: String, source: String, crossed_origin: bool) {
        if let Some(previous) = self.entries.remove(&url) {
            self.bytes -= url.len() * 2 + previous.0.len();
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
            self.bytes -= oldest.len() * 2 + source.0.len();
        }
        self.bytes += bytes;
        self.order.push_back(url.clone());
        self.entries.insert(url, (source, crossed_origin));
    }

    pub(crate) fn snapshot(&self) -> HashMap<String, String> {
        self.entries
            .iter()
            .map(|(url, (body, _))| (url.clone(), body.clone()))
            .collect()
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
            cache.insert(
                url.clone(),
                "const app = 'ready';".repeat(site % 4 + 1),
                false,
            );
            assert!(cache.get(&url).is_some());
            assert!(cache.entries.len() <= 8);
            assert!(cache.bytes <= 512);
            assert_eq!(cache.entries.len(), cache.order.len());
            assert_eq!(
                cache.bytes,
                cache
                    .entries
                    .iter()
                    .map(|(url, code)| url.len() * 2 + code.0.len())
                    .sum()
            );
        }
        assert!(cache.get("https://site0.example/app.js").is_none());
    }

    #[test]
    fn cached_cross_origin_redirect_back_to_the_document_still_mutes_errors() {
        use crate::{Limits, PageRuntime};
        use agent_browser_net::{CookieJar, HttpClient, InMemoryTransport};
        use std::time::Duration;

        let url = "https://page.test/entry.js";
        let mut transport = InMemoryTransport::new();
        for (from, to) in [
            (url, "https://other.test/hop"),
            ("https://other.test/hop", "https://page.test/final.js"),
        ] {
            transport.register(from, 302, vec![("Location".into(), to.into())], vec![]);
        }
        transport.register(
            "https://page.test/final.js",
            200,
            vec![],
            b"throw secret".to_vec(),
        );
        let response = HttpClient::default()
            .fetch(
                &mut transport,
                &mut CookieJar::default(),
                "GET",
                url,
                vec![],
                None,
                0,
            )
            .unwrap();
        let mut cache = LiveScriptCache::default();
        cache.insert(
            url.to_owned(),
            response.body_text(),
            response.redirected_across_origins(),
        );
        let (source, crossed_origin) = cache.get(url).unwrap().clone();
        let timeout = Duration::from_secs(2);
        let mut page = PageRuntime::load_html_with_setup(
            Limits {
                memory_bytes: 32 << 20,
                stack_bytes: 512 << 10,
                source_bytes: 1 << 20,
            },
            r#"
            <script>
              let inspected = 0;
              const secret = { get message() { inspected++; return "secret"; } };
              const seen = [];
              onerror = (...args) => { seen.push(args); return true; };
            </script>
            <script src="/entry.js"></script><script src="/entry.js"></script>
            <script src="https://other.test/fail.js"></script><script>throw secret</script>
        "#,
            "https://page.test/",
            None,
            timeout,
            |page| {
                page.with_dom_mut(|dom| {
                    dom.remember_script(url.to_owned(), source, crossed_origin)
                })?;
                page.register_module("https://other.test/fail.js", "throw secret")
            },
        )
        .unwrap();
        page.evaluate(r#"
            if (seen.length !== 4 || inspected !== 1 || seen[3][4] !== secret ||
                !seen.slice(0,3).every(args => JSON.stringify(args) === '["Script error.","",0,0,null]')) {
                throw Error("cross-origin error data escaped");
            }
        "#, "check.js", timeout).unwrap();
    }

    #[test]
    fn replacements_and_oversized_sources_do_not_leave_stale_entries() {
        let mut cache = LiveScriptCache::new(2, 100);
        cache.insert("a".into(), "old".into(), true);
        cache.insert("b".into(), "second".into(), false);
        let active_document_source = cache.get("a").unwrap().clone();
        cache.insert("a".into(), "new".into(), false);
        cache.insert("c".into(), "third".into(), false);
        assert!(cache.get("b").is_none());
        assert_eq!(cache.get("a"), Some(&("new".to_owned(), false)));
        assert_eq!(active_document_source, ("old".to_owned(), true));
        cache.insert("a".into(), "x".repeat(101), false);
        assert!(cache.get("a").is_none());
        assert_eq!(cache.snapshot().len(), 1);
        assert_eq!(cache.bytes, 7);
    }
}

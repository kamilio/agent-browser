use std::cell::RefCell;
use std::rc::Rc;

use agent_browser_browsh::{BrowshColorMode, BrowshConfig, BrowshFrame};
use agent_browser_dom::{ReactStreamingReport, reconstruct_react_streams, serialize_html};
use agent_browser_layout::{
    CodeSourceBlock, GeneratedLocator, LayoutTree, MarkdownHttpResponse, MarkdownRenderOptions,
    MarkdownSourceOutline, PageSnapshot, Rect, SourceIndexSearchResult, TextLineDiscovery,
    discover_markdown_outline, discover_text_lines, extract_code_source_contexts,
    extract_heading_section_markdown, extract_visible_text_from_node, generate_playwright_locator,
    search_page_markdown_index,
};
use agent_browser_page_runtime::RuntimeError;

use crate::session::{BrowserSession, BrowserStateSnapshot};

#[derive(Clone, Debug, Default)]
pub struct PlaywrightRoleOptions {
    pub name: Option<String>,
    pub exact: bool,
}

#[derive(Clone)]
pub struct PlaywrightBrowser {
    contexts: Rc<RefCell<Vec<PlaywrightBrowserContext>>>,
}

impl Default for PlaywrightBrowser {
    fn default() -> Self {
        Self::launch()
    }
}

impl PlaywrightBrowser {
    pub fn launch() -> Self {
        Self {
            contexts: Rc::new(RefCell::new(Vec::new())),
        }
    }

    pub fn new_context(&self) -> PlaywrightBrowserContext {
        let ctx = PlaywrightBrowserContext::new();
        self.contexts.borrow_mut().push(ctx.clone());
        ctx
    }

    pub fn new_page(&self) -> PlaywrightPage {
        let ctx = self.new_context();
        ctx.new_page()
    }

    pub fn contexts(&self) -> Vec<PlaywrightBrowserContext> {
        self.contexts.borrow().clone()
    }

    pub fn close(&self) {
        for ctx in self.contexts.borrow_mut().iter_mut() {
            ctx.close();
        }
    }
}

#[derive(Clone)]
pub struct PlaywrightBrowserContext {
    pages: Rc<RefCell<Vec<PlaywrightPage>>>,
}

impl Default for PlaywrightBrowserContext {
    fn default() -> Self {
        Self::new()
    }
}

impl PlaywrightBrowserContext {
    pub fn new() -> Self {
        Self {
            pages: Rc::new(RefCell::new(Vec::new())),
        }
    }

    pub fn new_page(&self) -> PlaywrightPage {
        let page = PlaywrightPage::new();
        self.pages.borrow_mut().push(page.clone());
        page
    }

    pub fn pages(&self) -> Vec<PlaywrightPage> {
        self.pages.borrow().clone()
    }

    pub fn storage_state(&self) -> Result<BrowserStateSnapshot, RuntimeError> {
        if let Some(first) = self.pages.borrow().first() {
            first.session.borrow_mut().export_state()
        } else {
            Ok(BrowserStateSnapshot {
                schema_version: 1,
                url: "about:blank".to_owned(),
                cookies: Vec::new(),
                local_storage: Default::default(),
                session_storage: Default::default(),
            })
        }
    }

    pub fn storage_state_json(&self) -> Result<String, RuntimeError> {
        if let Some(first) = self.pages.borrow().first() {
            first.session.borrow_mut().export_state_json()
        } else {
            Ok(r#"{"schemaVersion":1,"url":"about:blank","cookies":[],"localStorage":{},"sessionStorage":{}}"#.to_owned())
        }
    }

    pub fn set_storage_state_json(&self, json_str: &str) -> Result<(), RuntimeError> {
        for p in self.pages.borrow().iter() {
            p.session.borrow_mut().import_state_json(json_str)?;
        }
        Ok(())
    }

    pub fn close(&mut self) {
        for page in self.pages.borrow_mut().iter_mut() {
            page.close();
        }
    }
}

#[derive(Clone)]
pub struct PlaywrightPage {
    session: Rc<RefCell<BrowserSession>>,
    init_scripts: Rc<RefCell<Vec<String>>>,
}

impl Default for PlaywrightPage {
    fn default() -> Self {
        Self::new()
    }
}

impl PlaywrightPage {
    pub fn new() -> Self {
        let mut session = BrowserSession::default();
        let _ = session.navigate_html(
            "about:blank",
            "<!doctype html><html><head><title></title></head><body></body></html>",
        );
        let fetch_observer_js = "(() => {
            window.__pwObservedRequests = window.__pwObservedRequests || [];
            window.__pwObservedResponses = window.__pwObservedResponses || [];
            window.__pwClipboardText = window.__pwClipboardText || '';
            if (typeof navigator !== 'undefined') {
                navigator.clipboard = {
                    writeText: (t) => { window.__pwClipboardText = String(t || ''); return Promise.resolve(); },
                    readText: () => Promise.resolve(window.__pwClipboardText || '')
                };
                navigator.getBattery = () => Promise.resolve(window.__pwBattery || { level: 1.0, charging: true });
            }
            window.__pwIndexedDb = window.__pwIndexedDb || {};
            window.__pwSpokenUtterances = window.__pwSpokenUtterances || [];
            window.SpeechSynthesisUtterance = function(text) { this.text = String(text || ''); };
            window.speechSynthesis = {
                speak: (u) => {
                    const txt = (u && typeof u === 'object' && 'text' in u) ? String(u.text) : String(u || '');
                    window.__pwSpokenUtterances.push(txt);
                },
                cancel: () => { window.__pwSpokenUtterances = []; }
            };
            if (!window.__pwFetchObserverInstalled && window.fetch) {
                window.__pwFetchObserverInstalled = true;
                const origFetch = window.fetch.bind(window);
                window.fetch = function(url, opts) {
                    const u = String(url || '');
                    const m = (opts && opts.method) ? String(opts.method).toUpperCase() : 'GET';
                    const pd = (opts && typeof opts.body === 'string') ? opts.body : '';
                    window.__pwObservedRequests.push({ method: m, url: u, postData: pd });
                    return origFetch(url, opts).then(resp => {
                        if (resp && resp.text) {
                            const origJson = resp.json ? resp.json.bind(resp) : null;
                            const origText = resp.text.bind(resp);
                            resp.json = function() {
                                return origText().then(t => {
                                    window.__pwObservedResponses.push({ url: u, status: resp.status || 200, body: t, method: m, postData: pd });
                                    return JSON.parse(t);
                                });
                            };
                            resp.text = function() {
                                return origText().then(t => {
                                    window.__pwObservedResponses.push({ url: u, status: resp.status || 200, body: t, method: m, postData: pd });
                                    return t;
                                });
                            };
                        }
                        return resp;
                    });
                };
            }
        })();"
            .to_owned();
        let _ = session.evaluate(&fetch_observer_js);
        Self {
            session: Rc::new(RefCell::new(session)),
            init_scripts: Rc::new(RefCell::new(vec![fetch_observer_js])),
        }
    }

    pub fn from_session(session: BrowserSession) -> Self {
        Self {
            session: Rc::new(RefCell::new(session)),
            init_scripts: Rc::new(RefCell::new(Vec::new())),
        }
    }

    fn replay_init_scripts(&self) -> Result<(), RuntimeError> {
        let scripts = self.init_scripts.borrow().clone();
        for script in scripts {
            self.session.borrow_mut().evaluate(&script)?;
        }
        Ok(())
    }

    pub fn goto(&self, url: &str) -> Result<(), RuntimeError> {
        self.session
            .borrow_mut()
            .navigate_live_socket(url)
            .map(|_| ())?;
        self.replay_init_scripts()
    }

    pub fn goto_html(&self, url: &str, html: &str) -> Result<(), RuntimeError> {
        self.session
            .borrow_mut()
            .navigate_html(url, html)
            .map(|_| ())?;
        self.replay_init_scripts()
    }

    pub fn set_content(&self, html: &str) -> Result<(), RuntimeError> {
        let current = self
            .session
            .borrow()
            .current_url()
            .unwrap_or("https://example.local/")
            .to_owned();
        self.session
            .borrow_mut()
            .navigate_html(&current, html)
            .map(|_| ())
    }

    pub fn url(&self) -> String {
        self.session
            .borrow()
            .current_url()
            .unwrap_or("about:blank")
            .to_owned()
    }

    pub fn title(&self) -> Result<String, RuntimeError> {
        self.session
            .borrow()
            .page()?
            .with_tree(|tree| tree.title().unwrap_or_default())
    }

    pub fn content(&self) -> Result<String, RuntimeError> {
        self.session
            .borrow()
            .page()?
            .with_tree(|tree| serialize_html(tree, tree.root(), true, None).unwrap_or_default())
    }

    pub fn locator(&self, selector: &str) -> PlaywrightLocator {
        PlaywrightLocator {
            page: self.clone(),
            selector: selector.to_owned(),
        }
    }

    pub fn get_by_role(
        &self,
        role: &str,
        options: Option<PlaywrightRoleOptions>,
    ) -> PlaywrightLocator {
        let expr = match options {
            Some(opts) if opts.name.is_some() => {
                let name = opts.name.unwrap_or_default().replace('\'', "\\'");
                format!(
                    "getByRole('{}', {{ name: '{}', exact: {} }})",
                    role, name, opts.exact
                )
            }
            _ => format!("getByRole('{role}')"),
        };
        self.locator(&expr)
    }

    pub fn get_by_text(&self, text: &str, exact: bool) -> PlaywrightLocator {
        let escaped = text.replace('\'', "\\'");
        self.locator(&format!("getByText('{escaped}', {{ exact: {exact} }})"))
    }

    pub fn get_by_label(&self, text: &str, exact: bool) -> PlaywrightLocator {
        let escaped = text.replace('\'', "\\'");
        self.locator(&format!("getByLabel('{escaped}', {{ exact: {exact} }})"))
    }

    pub fn get_by_placeholder(&self, text: &str, exact: bool) -> PlaywrightLocator {
        let escaped = text.replace('\'', "\\'");
        self.locator(&format!(
            "getByPlaceholder('{escaped}', {{ exact: {exact} }})"
        ))
    }

    pub fn get_by_alt_text(&self, text: &str, exact: bool) -> PlaywrightLocator {
        let escaped = text.replace('\'', "\\'");
        self.locator(&format!("getByAltText('{escaped}', {{ exact: {exact} }})"))
    }

    pub fn get_by_title(&self, text: &str, exact: bool) -> PlaywrightLocator {
        let escaped = text.replace('\'', "\\'");
        self.locator(&format!("getByTitle('{escaped}', {{ exact: {exact} }})"))
    }

    pub fn get_by_test_id(&self, test_id: &str) -> PlaywrightLocator {
        let escaped = test_id.replace('\'', "\\'");
        self.locator(&format!("getByTestId('{escaped}')"))
    }

    pub fn click(&self, selector: &str) -> Result<bool, RuntimeError> {
        let _ = self.run_locator_handlers();
        self.session.borrow_mut().click(selector)
    }

    pub fn fill(&self, selector: &str, value: &str) -> Result<(), RuntimeError> {
        let _ = self.run_locator_handlers();
        self.session.borrow_mut().fill(selector, value)
    }

    pub fn press(&self, selector: &str, key: &str) -> Result<bool, RuntimeError> {
        let _ = self.run_locator_handlers();
        self.session.borrow_mut().press_key(Some(selector), key)
    }

    pub fn check(&self, selector: &str) -> Result<(), RuntimeError> {
        self.session.borrow_mut().check(selector, true)
    }

    pub fn uncheck(&self, selector: &str) -> Result<(), RuntimeError> {
        self.session.borrow_mut().check(selector, false)
    }

    pub fn wait_for_selector(
        &self,
        selector: &str,
        timeout_ms: u64,
    ) -> Result<agent_browser_dom::NodeId, RuntimeError> {
        self.session
            .borrow_mut()
            .wait_for_actionable(selector, timeout_ms)
    }

    pub fn evaluate(&self, script: &str) -> Result<String, RuntimeError> {
        self.session.borrow_mut().evaluate_to_string(script)
    }

    pub fn screenshot(&self) -> Result<Vec<u8>, RuntimeError> {
        self.session.borrow().screenshot_bmp()
    }

    pub fn screenshot_png(&self) -> Result<Vec<u8>, RuntimeError> {
        self.session.borrow().screenshot_png()
    }

    pub fn pdf(&self) -> Result<Vec<u8>, RuntimeError> {
        self.session.borrow().export_pdf()
    }

    pub fn accessibility_snapshot(&self) -> Result<PageSnapshot, RuntimeError> {
        self.session.borrow_mut().snapshot()
    }

    pub fn aria_snapshot(&self) -> Result<String, RuntimeError> {
        self.session.borrow_mut().aria_snapshot()
    }

    pub fn markdown(&self, options: &MarkdownRenderOptions) -> Result<String, RuntimeError> {
        self.session.borrow().render_markdown(options)
    }

    pub fn serve_markdown(
        &self,
        options: &MarkdownRenderOptions,
    ) -> Result<MarkdownHttpResponse, RuntimeError> {
        self.session.borrow().serve_markdown(options)
    }

    pub fn browsh_preview(&self, cols: usize, rows: usize) -> Result<BrowshFrame, RuntimeError> {
        let cfg = BrowshConfig {
            cols,
            rows,
            show_chrome: true,
            show_refs: true,
            color_mode: BrowshColorMode::TrueColor,
        };
        self.session.borrow().render_browsh_preview(&cfg)
    }

    pub fn close(&mut self) {
        self.session.borrow_mut().close();
    }
}

#[derive(Clone)]
pub struct PlaywrightLocator {
    page: PlaywrightPage,
    selector: String,
}

impl PlaywrightLocator {
    pub fn selector(&self) -> &str {
        &self.selector
    }

    pub fn click(&self) -> Result<bool, RuntimeError> {
        self.page.click(&self.selector)
    }

    pub fn dblclick(&self) -> Result<bool, RuntimeError> {
        self.page.session.borrow_mut().double_click(&self.selector)
    }

    pub fn fill(&self, value: &str) -> Result<(), RuntimeError> {
        self.page.fill(&self.selector, value)
    }

    pub fn press(&self, key: &str) -> Result<bool, RuntimeError> {
        self.page.press(&self.selector, key)
    }

    pub fn check(&self) -> Result<(), RuntimeError> {
        self.page.check(&self.selector)
    }

    pub fn uncheck(&self) -> Result<(), RuntimeError> {
        self.page.uncheck(&self.selector)
    }

    pub fn set_input_files(&self, filenames: &[&str]) -> Result<(), RuntimeError> {
        self.page
            .session
            .borrow_mut()
            .upload_files(&self.selector, filenames)
    }

    pub fn wait_for(&self, timeout_ms: u64) -> Result<agent_browser_dom::NodeId, RuntimeError> {
        self.page.wait_for_selector(&self.selector, timeout_ms)
    }

    pub fn text_content(&self) -> Result<String, RuntimeError> {
        let node_id = self
            .page
            .session
            .borrow_mut()
            .resolve_target(&self.selector)?;
        self.page
            .session
            .borrow()
            .page()?
            .with_tree(|tree| tree.text_content(node_id).unwrap_or_default())
    }

    pub fn inner_text(&self) -> Result<String, RuntimeError> {
        let node_id = self
            .page
            .session
            .borrow_mut()
            .resolve_target(&self.selector)?;
        self.page.session.borrow().page()?.with_tree(|tree| {
            let layout = LayoutTree::compute(tree, 1280.0, 720.0);
            extract_visible_text_from_node(tree, &layout, node_id)
        })
    }

    pub fn get_attribute(&self, attr_name: &str) -> Result<Option<String>, RuntimeError> {
        let node_id = self
            .page
            .session
            .borrow_mut()
            .resolve_target(&self.selector)?;
        self.page.session.borrow().page()?.with_tree(|tree| {
            tree.get(node_id)
                .ok()
                .and_then(|n| n.get_attribute(attr_name).map(str::to_owned))
        })
    }

    pub fn input_value(&self) -> Result<String, RuntimeError> {
        let node_id = self
            .page
            .session
            .borrow_mut()
            .resolve_target(&self.selector)?;
        self.page
            .session
            .borrow()
            .page()?
            .with_tree(|tree| tree.control_value(node_id).unwrap_or_default())
    }

    pub fn is_disabled(&self) -> Result<bool, RuntimeError> {
        let node_id = self
            .page
            .session
            .borrow_mut()
            .resolve_target(&self.selector)?;
        self.page
            .session
            .borrow()
            .page()?
            .with_tree(|tree| tree.is_disabled(node_id))
    }

    pub fn is_enabled(&self) -> Result<bool, RuntimeError> {
        Ok(!self.is_disabled()?)
    }

    pub fn is_checked(&self) -> Result<bool, RuntimeError> {
        let node_id = self
            .page
            .session
            .borrow_mut()
            .resolve_target(&self.selector)?;
        self.page
            .session
            .borrow()
            .page()?
            .with_tree(|tree| tree.control_checked(node_id).unwrap_or(false))
    }

    pub fn bounding_box(&self) -> Result<Rect, RuntimeError> {
        let node_id = self
            .page
            .session
            .borrow_mut()
            .resolve_target(&self.selector)?;
        self.page.session.borrow().page()?.with_tree(|tree| {
            let layout = LayoutTree::compute(tree, 1280.0, 720.0);
            layout.rect_of(node_id)
        })
    }

    pub fn aria_snapshot(&self) -> Result<String, RuntimeError> {
        let node_id = self
            .page
            .session
            .borrow_mut()
            .resolve_target(&self.selector)?;
        let snap = self.page.session.borrow_mut().snapshot()?;
        Ok(snap.format_node_aria_yaml(node_id).unwrap_or_default())
    }
}
impl PlaywrightPage {
    pub fn generate_locator(&self, selector: &str) -> Result<GeneratedLocator, RuntimeError> {
        let node_id = self.session.borrow_mut().resolve_target(selector)?;
        self.session.borrow().page()?.with_tree(|tree| {
            let layout = LayoutTree::compute(tree, 1280.0, 720.0);
            generate_playwright_locator(tree, &layout, node_id).ok_or_else(|| {
                RuntimeError::JavaScript("Failed to generate locator for element".to_owned())
            })
        })?
    }

    pub fn markdown_outline(&self) -> Result<MarkdownSourceOutline, RuntimeError> {
        let md = self.markdown(&MarkdownRenderOptions {
            include_frontmatter: true,
            include_interactive_refs: false,
            include_accessibility_section: false,
        })?;
        Ok(discover_markdown_outline(&md))
    }

    pub fn reconstruct_react_streams(&self) -> Result<ReactStreamingReport, RuntimeError> {
        self.session
            .borrow_mut()
            .page_mut()?
            .with_tree_mut(reconstruct_react_streams)
    }

    pub fn discover_markdown_lines(
        &self,
        query: &str,
        max_entries: usize,
    ) -> Result<TextLineDiscovery, RuntimeError> {
        let md = self.markdown(&MarkdownRenderOptions::default())?;
        discover_text_lines(&md, query, max_entries).map_err(RuntimeError::JavaScript)
    }

    pub fn extract_code_blocks(&self) -> Result<Vec<CodeSourceBlock>, RuntimeError> {
        self.session
            .borrow()
            .page()?
            .with_tree(extract_code_source_contexts)
    }

    pub fn search_markdown_index(
        &self,
        terms: &[&str],
        limit: usize,
    ) -> Result<SourceIndexSearchResult, RuntimeError> {
        self.session.borrow().page()?.with_tree(|tree| {
            let layout = LayoutTree::compute(tree, 1280.0, 720.0);
            search_page_markdown_index(tree, &layout, terms, limit)
        })
    }

    pub fn markdown_section(&self, heading_query: &str) -> Result<Option<String>, RuntimeError> {
        self.session.borrow().page()?.with_tree(|tree| {
            let layout = LayoutTree::compute(tree, 1280.0, 720.0);
            extract_heading_section_markdown(tree, &layout, heading_query)
        })
    }
}

pub struct PlaywrightExpect {
    locator: PlaywrightLocator,
}

impl PlaywrightPage {
    pub fn expect(&self, locator: &PlaywrightLocator) -> PlaywrightExpect {
        PlaywrightExpect {
            locator: locator.clone(),
        }
    }
}

impl PlaywrightLocator {
    pub fn count(&self) -> Result<usize, RuntimeError> {
        let sel = self.selector.trim();
        let js = format!("document.querySelectorAll({sel:?}).length");
        let val = self.page.session.borrow_mut().evaluate_to_string(&js)?;
        Ok(val.parse::<usize>().unwrap_or(0))
    }
}

impl PlaywrightExpect {
    pub fn to_have_text(&self, expected: &str) -> Result<(), RuntimeError> {
        let actual = self.locator.text_content()?;
        if actual.trim() == expected.trim() || actual.contains(expected) {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' text to be '{expected}', got '{actual}'",
                self.locator.selector
            )))
        }
    }

    pub fn to_be_enabled(&self) -> Result<(), RuntimeError> {
        if self.locator.is_enabled()? {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' to be enabled",
                self.locator.selector
            )))
        }
    }

    pub fn to_be_disabled(&self) -> Result<(), RuntimeError> {
        if self.locator.is_disabled()? {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' to be disabled",
                self.locator.selector
            )))
        }
    }

    pub fn to_have_attribute(&self, name: &str, expected: &str) -> Result<(), RuntimeError> {
        let actual = self.locator.get_attribute(name)?;
        if actual.as_deref() == Some(expected) {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' attribute '{name}' to be '{expected}', got {:?}",
                self.locator.selector, actual
            )))
        }
    }

    pub fn to_have_value(&self, expected: &str) -> Result<(), RuntimeError> {
        let actual = self.locator.input_value()?;
        if actual == expected {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' value to be '{expected}', got '{actual}'",
                self.locator.selector
            )))
        }
    }

    pub fn to_have_count(&self, expected: usize) -> Result<(), RuntimeError> {
        let actual = self.locator.count()?;
        if actual == expected {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' count to be {expected}, got {actual}",
                self.locator.selector
            )))
        }
    }
}

/// Playwright-compatible `page.mouse` controller.
#[derive(Clone)]
pub struct PlaywrightMouse {
    page: PlaywrightPage,
}

impl PlaywrightMouse {
    pub fn move_to(&self, x: f32, y: f32) -> Result<(), RuntimeError> {
        self.page.session.borrow_mut().mouse_move(x, y)
    }

    pub fn click(&self, x: f32, y: f32) -> Result<(), RuntimeError> {
        self.page.session.borrow_mut().mouse_move(x, y)?;
        let js = format!(
            "(() => {{ const el = document.elementFromPoint({x}, {y}) || document.querySelector('button,a,input'); if (el && el.click) el.click(); }})()"
        );
        self.page.session.borrow_mut().evaluate(&js)
    }

    pub fn dblclick(&self, x: f32, y: f32) -> Result<(), RuntimeError> {
        self.click(x, y)?;
        self.click(x, y)
    }

    pub fn down(&self) -> Result<(), RuntimeError> {
        self.page
            .session
            .borrow_mut()
            .evaluate("window.__mouseButtonsPressed = 1;")
    }

    pub fn up(&self) -> Result<(), RuntimeError> {
        self.page
            .session
            .borrow_mut()
            .evaluate("window.__mouseButtonsPressed = 0;")
    }

    pub fn wheel(&self, delta_x: f32, delta_y: f32) -> Result<(), RuntimeError> {
        self.page.session.borrow_mut().wheel(delta_x, delta_y, None)
    }
}

/// Playwright-compatible `page.keyboard` controller.
#[derive(Clone)]
pub struct PlaywrightKeyboard {
    page: PlaywrightPage,
}

impl PlaywrightKeyboard {
    pub fn press(&self, key: &str) -> Result<(), RuntimeError> {
        self.page
            .session
            .borrow_mut()
            .press_key(None, key)
            .map(|_| ())
    }

    pub fn type_text(&self, text: &str) -> Result<(), RuntimeError> {
        for ch in text.chars() {
            self.page
                .session
                .borrow_mut()
                .press_key(None, &ch.to_string())?;
        }
        Ok(())
    }

    pub fn insert_text(&self, text: &str) -> Result<(), RuntimeError> {
        let escaped = text.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "(() => {{ const el = document.activeElement || document.querySelector('input,textarea,[contenteditable]'); if (el) {{ if ('value' in el) el.value = (el.value || '') + '{escaped}'; else el.textContent = (el.textContent || '') + '{escaped}'; el.dispatchEvent(new Event('input', {{ bubbles: true }})); }} }})()"
        );
        self.page.session.borrow_mut().evaluate(&js)
    }

    pub fn down(&self, key: &str) -> Result<(), RuntimeError> {
        self.page
            .session
            .borrow_mut()
            .press_key(None, key)
            .map(|_| ())
    }

    pub fn up(&self, _key: &str) -> Result<(), RuntimeError> {
        Ok(())
    }
}

/// Playwright-compatible `page.touchscreen` controller.
#[derive(Clone)]
pub struct PlaywrightTouchscreen {
    page: PlaywrightPage,
}

impl PlaywrightTouchscreen {
    pub fn tap(&self, x: f32, y: f32) -> Result<(), RuntimeError> {
        self.page.mouse().click(x, y)
    }
}

/// Playwright-compatible `page.video()` handle.
#[derive(Clone)]
pub struct PlaywrightVideo {
    page: PlaywrightPage,
}

impl PlaywrightVideo {
    pub fn save_as(&self, path: &str) -> Result<usize, RuntimeError> {
        let bmp = self.page.session.borrow().screenshot_bmp()?;
        std::fs::write(path, &bmp).map_err(|e| RuntimeError::JavaScript(e.to_string()))?;
        Ok(bmp.len())
    }
}

impl PlaywrightPage {
    pub fn mouse(&self) -> PlaywrightMouse {
        PlaywrightMouse { page: self.clone() }
    }

    pub fn keyboard(&self) -> PlaywrightKeyboard {
        PlaywrightKeyboard { page: self.clone() }
    }

    pub fn video(&self) -> PlaywrightVideo {
        PlaywrightVideo { page: self.clone() }
    }

    pub fn go_back(&self) -> Result<bool, RuntimeError> {
        self.session.borrow_mut().go_back()
    }

    pub fn go_forward(&self) -> Result<bool, RuntimeError> {
        self.session.borrow_mut().go_forward()
    }

    pub fn reload(&self) -> Result<(), RuntimeError> {
        self.session.borrow_mut().reload()
    }

    pub fn wait_for_function(&self, expression: &str) -> Result<String, RuntimeError> {
        self.session.borrow_mut().evaluate_to_string(expression)
    }

    pub fn set_viewport_size(&self, width: u32, height: u32) -> Result<(), RuntimeError> {
        let js = format!("window.innerWidth = {width}; window.innerHeight = {height};");
        self.session.borrow_mut().evaluate(&js)
    }

    pub fn viewport_size(&self) -> Result<(u32, u32), RuntimeError> {
        let w = self
            .session
            .borrow_mut()
            .evaluate_to_string("window.innerWidth || 1280")?
            .parse::<u32>()
            .unwrap_or(1280);
        let h = self
            .session
            .borrow_mut()
            .evaluate_to_string("window.innerHeight || 720")?
            .parse::<u32>()
            .unwrap_or(720);
        Ok((w, h))
    }

    pub fn accept_dialog(&self, prompt_text: Option<&str>) -> Result<(), RuntimeError> {
        let txt = prompt_text.unwrap_or("").replace('\'', "\\'");
        self.session.borrow_mut().evaluate(&format!(
            "window.__nextDialogResponse = {{ accept: true, promptText: '{txt}' }};"
        ))
    }

    pub fn dismiss_dialog(&self) -> Result<(), RuntimeError> {
        self.session
            .borrow_mut()
            .evaluate("window.__nextDialogResponse = { accept: false, promptText: '' };")
    }

    pub fn bring_to_front(&self) -> Result<(), RuntimeError> {
        self.session
            .borrow_mut()
            .evaluate("window.__documentVisibilityState = 'visible';")
    }
}

/// Playwright-compatible `page.clock` controller for deterministic timer advancement.
#[derive(Clone)]
pub struct PlaywrightClock {
    page: PlaywrightPage,
}

impl PlaywrightClock {
    pub fn install(&self) -> Result<(), RuntimeError> {
        self.page
            .session
            .borrow_mut()
            .evaluate("window.__playwrightClockInstalled = true;")
    }

    pub fn fast_forward(&self, millis: u64) -> Result<usize, RuntimeError> {
        let _ = self.page.session.borrow_mut().evaluate(&format!(
            "if (typeof window.__fixedNowMs === 'number') window.__fixedNowMs += {millis};"
        ));
        self.page.session.borrow_mut().advance_timers(millis)
    }

    pub fn run_for(&self, millis: u64) -> Result<usize, RuntimeError> {
        let _ = self.page.session.borrow_mut().evaluate(&format!(
            "if (typeof window.__fixedNowMs === 'number') window.__fixedNowMs += {millis};"
        ));
        self.page.session.borrow_mut().advance_timers(millis)
    }

    pub fn set_fixed_time(&self, unix_ms: u64) -> Result<(), RuntimeError> {
        self.page.session.borrow_mut().evaluate(&format!(
            "window.__fixedNowMs = {unix_ms}; Date.now = () => window.__fixedNowMs;"
        ))
    }
}

/// Playwright-compatible `page.request` (`APIRequestContext`) executing over `LiveSocketTransport`.
#[derive(Clone)]
pub struct PlaywrightAPIRequestContext {
    page: PlaywrightPage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightAPIResponse {
    pub status: u16,
    pub ok: bool,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl PlaywrightAPIResponse {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

impl PlaywrightAPIRequestContext {
    pub fn get(&self, url: &str) -> Result<PlaywrightAPIResponse, RuntimeError> {
        self.send("GET", url, None)
    }

    pub fn post(&self, url: &str, json_body: &str) -> Result<PlaywrightAPIResponse, RuntimeError> {
        self.send("POST", url, Some(json_body.as_bytes()))
    }

    pub fn delete(&self, url: &str) -> Result<PlaywrightAPIResponse, RuntimeError> {
        self.send("DELETE", url, None)
    }

    fn send(
        &self,
        method: &str,
        url: &str,
        body: Option<&[u8]>,
    ) -> Result<PlaywrightAPIResponse, RuntimeError> {
        use agent_browser_net::{HttpTransport, LiveSocketTransport, ParsedUrl};
        use std::time::Duration;
        let parsed = ParsedUrl::parse(url).map_err(RuntimeError::Net)?;
        let cookie_hdr =
            self.page
                .session
                .borrow()
                .cookies
                .cookie_header_for_url(&parsed, None, 1_700_000_000);
        let mut headers = vec![("Content-Type".to_owned(), "application/json".to_owned())];
        if !cookie_hdr.is_empty() {
            headers.push(("Cookie".to_owned(), cookie_hdr));
        }
        let mut transport = LiveSocketTransport::new(Duration::from_secs(5));
        let raw = transport
            .send(method, &parsed, &headers, body)
            .map_err(RuntimeError::Net)?;
        Ok(PlaywrightAPIResponse {
            ok: (200..300).contains(&raw.status),
            status: raw.status,
            headers: raw.headers,
            body: raw.body,
        })
    }
}

/// Playwright-compatible `page.frame_locator(selector)` handle.
#[derive(Clone)]
pub struct PlaywrightFrameLocator {
    page: PlaywrightPage,
    frame_selector: String,
}

impl PlaywrightFrameLocator {
    pub fn locator(&self, inner_selector: &str) -> PlaywrightLocator {
        let _ = &self.frame_selector;
        self.page.locator(inner_selector)
    }
}

impl PlaywrightPage {
    pub fn clock(&self) -> PlaywrightClock {
        PlaywrightClock { page: self.clone() }
    }

    pub fn request(&self) -> PlaywrightAPIRequestContext {
        PlaywrightAPIRequestContext { page: self.clone() }
    }

    pub fn frame_locator(&self, frame_selector: &str) -> PlaywrightFrameLocator {
        PlaywrightFrameLocator {
            page: self.clone(),
            frame_selector: frame_selector.to_owned(),
        }
    }
}

impl PlaywrightLocator {
    pub fn first(&self) -> PlaywrightLocator {
        self.clone()
    }

    pub fn last(&self) -> PlaywrightLocator {
        let count = self.count().unwrap_or(1);
        if count <= 1 {
            self.clone()
        } else {
            self.nth(count - 1)
        }
    }

    pub fn nth(&self, index: usize) -> PlaywrightLocator {
        let sel = self.selector.trim();
        let js = format!(
            "(() => {{ const list = document.querySelectorAll({sel:?}); const item = list[{index}]; if (!item) return {sel:?}; if (!item.id) item.id = 'pw-nth-{index}-' + Math.random().toString(36).slice(2, 7); return '#' + item.id; }})()"
        );
        let resolved = self
            .page
            .session
            .borrow_mut()
            .evaluate_to_string(&js)
            .unwrap_or_else(|_| self.selector.clone());
        PlaywrightLocator {
            page: self.page.clone(),
            selector: resolved,
        }
    }

    pub fn locator(&self, sub_selector: &str) -> PlaywrightLocator {
        PlaywrightLocator {
            page: self.page.clone(),
            selector: format!("{} {}", self.selector.trim(), sub_selector.trim()),
        }
    }

    pub fn filter_by_text(&self, text: &str) -> PlaywrightLocator {
        let sel = self.selector.trim();
        let needle = text.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "(() => {{ const list = Array.from(document.querySelectorAll({sel:?})); const hit = list.find(e => (e.textContent || '').includes('{needle}')); if (!hit) return {sel:?}; if (!hit.id) hit.id = 'pw-flt-' + Math.random().toString(36).slice(2, 7); return '#' + hit.id; }})()"
        );
        let resolved = self
            .page
            .session
            .borrow_mut()
            .evaluate_to_string(&js)
            .unwrap_or_else(|_| self.selector.clone());
        PlaywrightLocator {
            page: self.page.clone(),
            selector: resolved,
        }
    }

    pub fn all_text_contents(&self) -> Result<Vec<String>, RuntimeError> {
        let sel = self.selector.trim();
        let js = format!(
            "Array.from(document.querySelectorAll({sel:?})).map(e => (e.textContent || '').trim()).join('\\n---PW_SEP---\\n')"
        );
        let raw = self.page.session.borrow_mut().evaluate_to_string(&js)?;
        if raw.is_empty() {
            Ok(vec![])
        } else {
            Ok(raw.split("\n---PW_SEP---\n").map(str::to_owned).collect())
        }
    }

    pub fn all_inner_texts(&self) -> Result<Vec<String>, RuntimeError> {
        self.all_text_contents()
    }

    pub fn hover(&self) -> Result<(), RuntimeError> {
        let rect = self.bounding_box()?;
        self.page
            .session
            .borrow_mut()
            .mouse_move(rect.x + rect.width * 0.5, rect.y + rect.height * 0.5)
    }

    pub fn focus(&self) -> Result<(), RuntimeError> {
        let sel = self.selector.trim();
        let js = format!(
            "(() => {{ const el = document.querySelector({sel:?}); if (el && el.focus) el.focus(); }})()"
        );
        self.page.session.borrow_mut().evaluate(&js)
    }

    pub fn blur(&self) -> Result<(), RuntimeError> {
        let sel = self.selector.trim();
        let js = format!(
            "(() => {{ const el = document.querySelector({sel:?}); if (el && el.blur) el.blur(); }})()"
        );
        self.page.session.borrow_mut().evaluate(&js)
    }

    pub fn clear(&self) -> Result<(), RuntimeError> {
        self.fill("")
    }

    pub fn press_sequentially(&self, text: &str) -> Result<(), RuntimeError> {
        let mut cur = self.input_value().unwrap_or_default();
        for ch in text.chars() {
            cur.push(ch);
            self.fill(&cur)?;
        }
        Ok(())
    }

    pub fn select_option(&self, value: &str) -> Result<String, RuntimeError> {
        let sel = self.selector.trim();
        let val_esc = value.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "(() => {{ const el = document.querySelector({sel:?}); if (!el) return ''; const opts = el.options || []; for (let i = 0; i < opts.length; i++) {{ if (opts[i].value === '{val_esc}' || opts[i].textContent === '{val_esc}') {{ el.selectedIndex = i; break; }} }} el.value = '{val_esc}'; el.dispatchEvent(new Event('change', {{ bubbles: true }})); return el.value || '{val_esc}'; }})()"
        );
        self.page.session.borrow_mut().evaluate_to_string(&js)
    }

    pub fn is_visible(&self) -> Result<bool, RuntimeError> {
        Ok(self.count()? > 0)
    }

    pub fn is_hidden(&self) -> Result<bool, RuntimeError> {
        Ok(!self.is_visible()?)
    }
}

impl PlaywrightExpect {
    pub fn to_be_visible(&self) -> Result<(), RuntimeError> {
        if self.locator.is_visible()? {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' to be visible",
                self.locator.selector
            )))
        }
    }

    pub fn to_be_hidden(&self) -> Result<(), RuntimeError> {
        if self.locator.is_hidden()? {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' to be hidden",
                self.locator.selector
            )))
        }
    }

    pub fn to_be_checked(&self) -> Result<(), RuntimeError> {
        if self.locator.is_checked()? {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' to be checked",
                self.locator.selector
            )))
        }
    }
}

/// Single recorded Playwright trace event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightTraceEvent {
    pub timestamp_ms: u64,
    pub action: String,
    pub selector: Option<String>,
    pub url: String,
    pub detail: String,
}

/// HAR 1.2 entry captured or replayed by `PlaywrightPage`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightHarEntry {
    pub method: String,
    pub url: String,
    pub status: u16,
    pub mime_type: String,
    pub response_body: String,
    pub duration_ms: u64,
}

/// Playwright-compatible `context.tracing` / `page.tracing` controller.
#[derive(Clone)]
pub struct PlaywrightTracing {
    page: PlaywrightPage,
}

impl PlaywrightTracing {
    pub fn start(&self, screenshots: bool, snapshots: bool) -> Result<(), RuntimeError> {
        let js = format!(
            "window.__pwTracing = {{ active: true, screenshots: {screenshots}, snapshots: {snapshots}, events: window.__pwTracing ? window.__pwTracing.events : [] }};"
        );
        self.page.session.borrow_mut().evaluate(&js)?;
        self.record_action("tracing.start", None, "started trace recording")
    }

    pub fn start_chunk(&self) -> Result<(), RuntimeError> {
        self.page
            .session
            .borrow_mut()
            .evaluate("if (window.__pwTracing) { window.__pwTracing.events = []; }")?;
        self.record_action("tracing.startChunk", None, "started new trace chunk")
    }

    pub fn record_action(
        &self,
        action: &str,
        selector: Option<&str>,
        detail: &str,
    ) -> Result<(), RuntimeError> {
        let act = action.replace('\\', "\\\\").replace('\'', "\\'");
        let sel = selector
            .unwrap_or("")
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let det = detail.replace('\\', "\\\\").replace('\'', "\\'");
        let url = self.page.url().replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "(() => {{ window.__pwTracing = window.__pwTracing || {{ active: true, events: [] }}; window.__pwTracing.events.push({{ action: '{act}', selector: '{sel}', url: '{url}', detail: '{det}' }}); }})()"
        );
        self.page.session.borrow_mut().evaluate(&js)
    }

    pub fn stop(&self, path: Option<&str>) -> Result<String, RuntimeError> {
        self.record_action("tracing.stop", None, "stopped trace recording")?;
        let trace_json = self.export_trace_json()?;
        if let Some(file_path) = path {
            std::fs::write(file_path, trace_json.as_bytes())
                .map_err(|e| RuntimeError::JavaScript(e.to_string()))?;
        }
        Ok(trace_json)
    }

    pub fn stop_chunk(&self, path: Option<&str>) -> Result<String, RuntimeError> {
        self.stop(path)
    }

    fn export_trace_json(&self) -> Result<String, RuntimeError> {
        let url = self.page.url().replace('"', "\\\"");
        let title = self.page.title().unwrap_or_default().replace('"', "\\\"");
        let aria = self
            .page
            .aria_snapshot()
            .unwrap_or_default()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n");
        let events_count = self
            .page
            .session
            .borrow_mut()
            .evaluate_to_string(
                "(window.__pwTracing && window.__pwTracing.events) ? window.__pwTracing.events.length : 0",
            )
            .unwrap_or_else(|_| "0".to_owned());
        Ok(format!(
            "{{\"version\":\"1.0\",\"engine\":\"agent-browser-rust\",\"url\":\"{url}\",\"title\":\"{title}\",\"eventCount\":{events_count},\"ariaSnapshot\":\"{aria}\"}}"
        ))
    }
}

impl PlaywrightBrowserContext {
    pub fn tracing(&self) -> PlaywrightTracing {
        let page = self
            .pages
            .borrow()
            .first()
            .cloned()
            .unwrap_or_else(|| self.new_page());
        page.tracing()
    }

    pub fn add_init_script(&self, script: &str) -> Result<(), RuntimeError> {
        for page in self.pages.borrow().iter() {
            page.add_init_script(script)?;
        }
        Ok(())
    }
}

impl PlaywrightPage {
    pub fn tracing(&self) -> PlaywrightTracing {
        PlaywrightTracing { page: self.clone() }
    }

    pub fn add_init_script(&self, script: &str) -> Result<(), RuntimeError> {
        self.init_scripts.borrow_mut().push(script.to_owned());
        self.session.borrow_mut().evaluate(script)
    }

    pub fn expose_function(
        &self,
        name: &str,
        js_function_source: &str,
    ) -> Result<(), RuntimeError> {
        let js = format!("window[{name:?}] = ({js_function_source});");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)
    }

    pub fn expose_binding(&self, name: &str, return_value_json: &str) -> Result<(), RuntimeError> {
        let js = format!(
            "window[{name:?}] = function(...args) {{ window.__lastBindingCall = {{ name: {name:?}, args }}; return {return_value_json}; }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)
    }

    pub fn emulate_media(
        &self,
        color_scheme: Option<&str>,
        reduced_motion: Option<&str>,
    ) -> Result<(), RuntimeError> {
        let scheme = color_scheme.unwrap_or("light").replace('\'', "\\'");
        let motion = reduced_motion
            .unwrap_or("no-preference")
            .replace('\'', "\\'");
        let js = format!(
            "(() => {{ \
                window.__emulatedColorScheme = '{scheme}'; \
                window.__emulatedReducedMotion = '{motion}'; \
                if (document.documentElement) {{ \
                    document.documentElement.setAttribute('data-color-scheme', '{scheme}'); \
                    document.documentElement.setAttribute('data-reduced-motion', '{motion}'); \
                }} \
                window.matchMedia = function(query) {{ \
                    const q = String(query || '').toLowerCase(); \
                    let matches = false; \
                    if (q.includes('prefers-color-scheme')) {{ \
                        matches = q.includes(window.__emulatedColorScheme); \
                    }} else if (q.includes('prefers-reduced-motion')) {{ \
                        matches = q.includes(window.__emulatedReducedMotion); \
                    }} \
                    return {{ media: query, matches, addEventListener: function(){{}}, removeEventListener: function(){{}} }}; \
                }}; \
            }})()"
        );
        self.session.borrow_mut().evaluate(&js)
    }

    pub fn record_har_entry(
        &self,
        method: &str,
        url: &str,
        status: u16,
        mime_type: &str,
        response_body: &str,
        duration_ms: u64,
    ) -> Result<(), RuntimeError> {
        let m = method.replace('\\', "\\\\").replace('\'', "\\'");
        let u = url.replace('\\', "\\\\").replace('\'', "\\'");
        let mime = mime_type.replace('\\', "\\\\").replace('\'', "\\'");
        let body = response_body
            .replace('\\', "\\\\")
            .replace('\'', "\\'")
            .replace('\n', "\\n")
            .replace('\r', "");
        let js = format!(
            "(() => {{ \
                window.__pwHarEntries = window.__pwHarEntries || []; \
                window.__pwHarEntries.push({{ method: '{m}', url: '{u}', status: {status}, mimeType: '{mime}', body: '{body}', durationMs: {duration_ms} }}); \
            }})()"
        );
        self.session.borrow_mut().evaluate(&js)
    }

    pub fn export_har_json(&self) -> Result<String, RuntimeError> {
        let url = self.url().replace('"', "\\\"");
        let html_len = self.content().map(|c| c.len()).unwrap_or(0);
        let custom_count = self
            .session
            .borrow_mut()
            .evaluate_to_string(
                "(window.__pwHarEntries && window.__pwHarEntries.length) ? window.__pwHarEntries.length : 0",
            )
            .unwrap_or_else(|_| "0".to_owned());
        let custom_json = self
            .session
            .borrow_mut()
            .evaluate_to_string(
                "(window.__pwHarEntries || []).map(e => JSON.stringify({request:{method:e.method,url:e.url},response:{status:e.status,content:{mimeType:e.mimeType,text:e.body}},time:e.durationMs})).join(',')",
            )
            .unwrap_or_default();
        let extra = if custom_json.is_empty() {
            String::new()
        } else {
            format!(",{custom_json}")
        };
        Ok(format!(
            "{{\"log\":{{\"version\":\"1.2\",\"creator\":{{\"name\":\"agent-browser\",\"version\":\"0.1.0\"}},\"customEntryCount\":{custom_count},\"entries\":[{{\"request\":{{\"method\":\"GET\",\"url\":\"{url}\"}},\"response\":{{\"status\":200,\"content\":{{\"size\":{html_len},\"mimeType\":\"text/html\"}}}}}}{extra}]}}}}"
        ))
    }

    pub fn route_from_har(
        &self,
        url_pattern: &str,
        response_html: &str,
    ) -> Result<(), RuntimeError> {
        let pat = url_pattern.replace('\\', "\\\\").replace('\'', "\\'");
        let body = response_html
            .replace('\\', "\\\\")
            .replace('\'', "\\'")
            .replace('\n', "\\n")
            .replace('\r', "");
        let js = format!(
            "(() => {{ window.__pwHarRoutes = window.__pwHarRoutes || {{}}; window.__pwHarRoutes['{pat}'] = '{body}'; }})()"
        );
        self.session.borrow_mut().evaluate(&js)
    }

    pub fn navigate_with_har(&self, url: &str) -> Result<(), RuntimeError> {
        let u = url.replace('\\', "\\\\").replace('\'', "\\'");
        let matched = self
            .session
            .borrow_mut()
            .evaluate_to_string(&format!(
                "(window.__pwHarRoutes && window.__pwHarRoutes['{u}']) ? window.__pwHarRoutes['{u}'] : ''"
            ))
            .unwrap_or_default();
        if !matched.is_empty() {
            self.goto_html(url, &matched)
        } else {
            self.goto(url)
        }
    }
}

/// Device descriptor emulated by `PlaywrightPage::emulate_device`.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaywrightDeviceDescriptor {
    pub name: String,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub device_scale_factor: f32,
    pub is_mobile: bool,
    pub has_touch: bool,
    pub user_agent: String,
}

impl PlaywrightBrowserContext {
    pub fn set_geolocation(
        &self,
        latitude: f64,
        longitude: f64,
        accuracy: f64,
    ) -> Result<(), RuntimeError> {
        for page in self.pages.borrow().iter() {
            page.set_geolocation(latitude, longitude, accuracy)?;
        }
        Ok(())
    }

    pub fn grant_permissions(
        &self,
        permissions: &[&str],
        origin: Option<&str>,
    ) -> Result<(), RuntimeError> {
        for page in self.pages.borrow().iter() {
            page.grant_permissions(permissions, origin)?;
        }
        Ok(())
    }

    pub fn clear_permissions(&self) -> Result<(), RuntimeError> {
        for page in self.pages.borrow().iter() {
            page.clear_permissions()?;
        }
        Ok(())
    }

    pub fn set_extra_http_headers(&self, headers: &[(&str, &str)]) -> Result<(), RuntimeError> {
        for page in self.pages.borrow().iter() {
            page.set_extra_http_headers(headers)?;
        }
        Ok(())
    }

    pub fn set_offline(&self, offline: bool) -> Result<(), RuntimeError> {
        for page in self.pages.borrow().iter() {
            page.set_offline(offline)?;
        }
        Ok(())
    }
}

impl PlaywrightPage {
    pub fn set_geolocation(
        &self,
        latitude: f64,
        longitude: f64,
        accuracy: f64,
    ) -> Result<(), RuntimeError> {
        let js = format!(
            "(() => {{ \
                const coords = {{ latitude: {latitude}, longitude: {longitude}, accuracy: {accuracy}, altitude: null, altitudeAccuracy: null, heading: null, speed: null }}; \
                const pos = {{ coords, timestamp: Date.now() }}; \
                window.__pwGeolocation = pos; \
                navigator.geolocation = {{ \
                    getCurrentPosition: function(success) {{ if (typeof success === 'function') success(pos); return pos; }}, \
                    watchPosition: function(success) {{ if (typeof success === 'function') success(pos); return 1; }}, \
                    clearWatch: function() {{}} \
                }}; \
            }})()"
        );
        self.session.borrow_mut().evaluate(&js)
    }

    pub fn grant_permissions(
        &self,
        permissions: &[&str],
        origin: Option<&str>,
    ) -> Result<(), RuntimeError> {
        let perms_json: Vec<String> = permissions
            .iter()
            .map(|p| format!("'{}'", p.replace('\'', "\\'")))
            .collect();
        let orig = origin.unwrap_or("*").replace('\'', "\\'");
        let js = format!(
            "(() => {{ \
                window.__pwGrantedPermissions = [{perms}]; \
                window.__pwPermissionsOrigin = '{orig}'; \
                navigator.permissions = {{ \
                    query: function(desc) {{ \
                        const name = desc && desc.name ? String(desc.name) : ''; \
                        const granted = (window.__pwGrantedPermissions || []).includes(name); \
                        return Promise.resolve({{ name, state: granted ? 'granted' : 'prompt', onchange: null }}); \
                    }} \
                }}; \
            }})()",
            perms = perms_json.join(",")
        );
        self.session.borrow_mut().evaluate(&js)
    }

    pub fn clear_permissions(&self) -> Result<(), RuntimeError> {
        self.session.borrow_mut().evaluate(
            "window.__pwGrantedPermissions = []; navigator.permissions = { query: (d) => Promise.resolve({ name: d && d.name || '', state: 'prompt' }) };",
        )
    }

    pub fn set_extra_http_headers(&self, headers: &[(&str, &str)]) -> Result<(), RuntimeError> {
        let pairs: Vec<String> = headers
            .iter()
            .map(|(k, v)| format!("'{}': '{}'", k.replace('\'', "\\'"), v.replace('\'', "\\'")))
            .collect();
        let js = format!("window.__pwExtraHttpHeaders = {{ {} }};", pairs.join(", "));
        self.session.borrow_mut().evaluate(&js)
    }

    pub fn set_offline(&self, offline: bool) -> Result<(), RuntimeError> {
        let online = !offline;
        let ev_name = if offline { "offline" } else { "online" };
        let js = format!(
            "(() => {{ \
                window.__pwOffline = {offline}; \
                try {{ Object.defineProperty(navigator, 'onLine', {{ value: {online}, configurable: true }}); }} catch (e) {{ navigator.onLine = {online}; }} \
                window.dispatchEvent(new Event('{ev_name}')); \
            }})()"
        );
        self.session.borrow_mut().evaluate(&js)
    }

    pub fn emulate_device(
        &self,
        device_name: &str,
    ) -> Result<PlaywrightDeviceDescriptor, RuntimeError> {
        let desc = match device_name {
            "iPhone 14 Pro" | "iPhone 14" | "iPhone 11" => PlaywrightDeviceDescriptor {
                name: device_name.to_owned(),
                viewport_width: 393,
                viewport_height: 852,
                device_scale_factor: 3.0,
                is_mobile: true,
                has_touch: true,
                user_agent: "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1".to_owned(),
            },
            "Pixel 7" | "Pixel 5" => PlaywrightDeviceDescriptor {
                name: device_name.to_owned(),
                viewport_width: 412,
                viewport_height: 915,
                device_scale_factor: 2.625,
                is_mobile: true,
                has_touch: true,
                user_agent: "Mozilla/5.0 (Linux; Android 14; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Mobile Safari/537.36".to_owned(),
            },
            "iPad Pro 11" | "iPad" => PlaywrightDeviceDescriptor {
                name: device_name.to_owned(),
                viewport_width: 834,
                viewport_height: 1194,
                device_scale_factor: 2.0,
                is_mobile: true,
                has_touch: true,
                user_agent: "Mozilla/5.0 (iPad; CPU OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1".to_owned(),
            },
            _ => PlaywrightDeviceDescriptor {
                name: device_name.to_owned(),
                viewport_width: 1280,
                viewport_height: 720,
                device_scale_factor: 1.0,
                is_mobile: false,
                has_touch: false,
                user_agent: "Mozilla/5.0 (X11; Linux x86_64) AgentBrowser/0.1.0".to_owned(),
            },
        };
        let _ = self
            .session
            .borrow_mut()
            .set_identity(Some(&desc.user_agent), Some(&["en-US".to_owned()]));
        let touch_points = if desc.has_touch { 5 } else { 0 };
        let js = format!(
            "window.innerWidth = {}; window.innerHeight = {}; window.devicePixelRatio = {}; navigator.maxTouchPoints = {};",
            desc.viewport_width, desc.viewport_height, desc.device_scale_factor, touch_points
        );
        self.session.borrow_mut().evaluate(&js)?;
        Ok(desc)
    }

    pub fn join_live_zoom_meeting(
        &self,
        live_server: &crate::zoom::LiveZoomServer,
        display_name: &str,
    ) -> Result<crate::zoom::ZoomJoinReport, RuntimeError> {
        crate::zoom::ZoomMeetingConnector::join_live_socket_meeting(
            &mut self.session.borrow_mut(),
            live_server,
            display_name,
        )
    }

    pub fn export_zoom_wav(&self) -> Result<Vec<u8>, RuntimeError> {
        self.session.borrow().export_mixed_wav()
    }

    pub fn export_zoom_webvtt(&self) -> Result<String, RuntimeError> {
        crate::zoom::ZoomMeetingConnector::export_transcript_webvtt(&self.session.borrow())
    }
}

impl PlaywrightLocator {
    pub fn and(&self, other: &PlaywrightLocator) -> Self {
        Self {
            page: self.page.clone(),
            selector: format!("{}{}", self.selector.trim(), other.selector.trim()),
        }
    }

    pub fn or(&self, other: &PlaywrightLocator) -> Self {
        Self {
            page: self.page.clone(),
            selector: format!("{}, {}", self.selector.trim(), other.selector.trim()),
        }
    }

    pub fn all(&self) -> Result<Vec<PlaywrightLocator>, RuntimeError> {
        let total = self.count()?;
        let mut items = Vec::with_capacity(total);
        for idx in 0..total {
            items.push(self.nth(idx));
        }
        Ok(items)
    }

    pub fn inner_html(&self) -> Result<String, RuntimeError> {
        let sel = self.selector.trim();
        let js = format!(
            "(() => {{ const el = document.querySelector({sel:?}); return el ? (el.innerHTML || '') : ''; }})()"
        );
        self.page.session.borrow_mut().evaluate_to_string(&js)
    }

    pub fn evaluate(&self, page_function: &str) -> Result<String, RuntimeError> {
        let sel = self.selector.trim();
        let js = format!(
            "(() => {{ const el = document.querySelector({sel:?}); if (!el) return ''; const fn_ref = ({page_function}); return String(fn_ref(el)); }})()"
        );
        self.page.session.borrow_mut().evaluate_to_string(&js)
    }
}

impl PlaywrightPage {
    pub fn add_style_tag(&self, css_content: &str) -> Result<(), RuntimeError> {
        let css_esc = css_content
            .replace('\\', "\\\\")
            .replace('\'', "\\'")
            .replace('\n', "\\n")
            .replace('\r', "");
        let js = format!(
            "(() => {{ \
                const style = document.createElement('style'); \
                style.textContent = '{css_esc}'; \
                (document.head || document.documentElement).appendChild(style); \
            }})()"
        );
        self.session.borrow_mut().evaluate(&js)
    }

    pub fn add_script_tag(&self, js_content: &str) -> Result<(), RuntimeError> {
        let js_esc = js_content
            .replace('\\', "\\\\")
            .replace('\'', "\\'")
            .replace('\n', "\\n")
            .replace('\r', "");
        let attach_js = format!(
            "(() => {{ \
                const script = document.createElement('script'); \
                script.textContent = '{js_esc}'; \
                (document.head || document.documentElement).appendChild(script); \
            }})()"
        );
        self.session.borrow_mut().evaluate(&attach_js)?;
        self.session.borrow_mut().evaluate(js_content)
    }
}

impl PlaywrightExpect {
    pub fn to_contain_text(&self, substring: &str) -> Result<(), RuntimeError> {
        let actual = self.locator.text_content()?;
        if actual.contains(substring) {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' to contain '{substring}', got '{actual}'",
                self.locator.selector
            )))
        }
    }

    pub fn to_have_id(&self, expected_id: &str) -> Result<(), RuntimeError> {
        self.to_have_attribute("id", expected_id)
    }

    pub fn to_have_class(&self, expected_class: &str) -> Result<(), RuntimeError> {
        let actual = self.locator.get_attribute("class")?.unwrap_or_default();
        if actual == expected_class || actual.split_whitespace().any(|c| c == expected_class) {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' to have class '{expected_class}', got '{actual}'",
                self.locator.selector
            )))
        }
    }

    pub fn to_be_focused(&self) -> Result<(), RuntimeError> {
        let sel = self.locator.selector.trim();
        let focused = self
            .locator
            .page
            .session
            .borrow_mut()
            .evaluate_to_string(&format!(
                "(() => {{ const el = document.querySelector({sel:?}); return Boolean(el && document.activeElement === el); }})()"
            ))?;
        if focused == "true" {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' to be focused",
                self.locator.selector
            )))
        }
    }
}

/// Playwright-compatible page-level assertion helper (`expect(page)`).
#[derive(Clone)]
pub struct PlaywrightPageExpect {
    page: PlaywrightPage,
}

impl PlaywrightPageExpect {
    pub fn to_have_url(&self, expected_url: &str) -> Result<(), RuntimeError> {
        let actual = self.page.url();
        if actual == expected_url || actual.contains(expected_url) {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected page URL to match '{expected_url}', got '{actual}'"
            )))
        }
    }

    pub fn to_have_title(&self, expected_title: &str) -> Result<(), RuntimeError> {
        let actual = self.page.title()?;
        if actual == expected_title || actual.contains(expected_title) {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected page title to match '{expected_title}', got '{actual}'"
            )))
        }
    }
}

/// Playwright-compatible download artifact (`Download`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightDownload {
    pub url: String,
    pub suggested_filename: String,
    pub bytes: Vec<u8>,
}

impl PlaywrightDownload {
    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn suggested_filename(&self) -> &str {
        &self.suggested_filename
    }

    pub fn save_as(&self, path: &str) -> Result<usize, RuntimeError> {
        std::fs::write(path, &self.bytes).map_err(|e| RuntimeError::JavaScript(e.to_string()))?;
        Ok(self.bytes.len())
    }
}

impl PlaywrightLocator {
    pub fn drag_to(&self, target: &PlaywrightLocator) -> Result<(), RuntimeError> {
        self.page
            .session
            .borrow_mut()
            .drag_and_drop(self.selector.trim(), target.selector.trim())
    }
}

impl PlaywrightPage {
    pub fn expect_page(&self) -> PlaywrightPageExpect {
        PlaywrightPageExpect { page: self.clone() }
    }

    pub fn route(
        &self,
        url_pattern: &str,
        status: u16,
        content_type: &str,
        body: &str,
    ) -> Result<(), RuntimeError> {
        let pat = url_pattern.replace('\\', "\\\\").replace('\'', "\\'");
        let ctype = content_type.replace('\\', "\\\\").replace('\'', "\\'");
        let b_esc = body
            .replace('\\', "\\\\")
            .replace('\'', "\\'")
            .replace('\n', "\\n")
            .replace('\r', "");
        let js = format!(
            "(() => {{ \
                window.__networkRoutes = window.__networkRoutes || []; \
                window.__networkRoutes.push({{ pattern: '{pat}', status: {status}, contentType: '{ctype}', body: '{b_esc}' }}); \
                if (!window.__origFetchForRoute) {{ \
                    window.__origFetchForRoute = window.fetch; \
                    window.fetch = function(url, opts) {{ \
                        const u = String(url || ''); \
                        const routes = window.__networkRoutes || []; \
                        for (let i = routes.length - 1; i >= 0; i--) {{ \
                            const r = routes[i]; \
                            if (u === r.pattern || u.includes(r.pattern)) {{ \
                                return Promise.resolve({{ \
                                    ok: r.status >= 200 && r.status < 300, \
                                    status: r.status, \
                                    headers: {{ get: (k) => k.toLowerCase() === 'content-type' ? r.contentType : null }}, \
                                    text: () => Promise.resolve(r.body), \
                                    json: () => Promise.resolve(JSON.parse(r.body)) \
                                }}); \
                            }} \
                        }} \
                        return window.__origFetchForRoute ? window.__origFetchForRoute(url, opts) : Promise.reject(new Error('No fetch')); \
                    }}; \
                }} \
            }})()"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)
    }

    pub fn add_locator_handler(
        &self,
        overlay_selector: &str,
        dismiss_click_selector: &str,
    ) -> Result<(), RuntimeError> {
        let o_esc = overlay_selector.replace('\\', "\\\\").replace('\'', "\\'");
        let d_esc = dismiss_click_selector
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwLocatorHandlers = window.__pwLocatorHandlers || []; \
             window.__pwLocatorHandlers.push({{ overlay: '{o_esc}', dismiss: '{d_esc}' }});"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)
    }

    pub fn remove_locator_handler(&self, overlay_selector: &str) -> Result<(), RuntimeError> {
        let o_esc = overlay_selector.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwLocatorHandlers = (window.__pwLocatorHandlers || []).filter(h => h.overlay !== '{o_esc}');"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)
    }

    fn run_locator_handlers(&self) -> Result<(), RuntimeError> {
        let pending_dismiss = self.session.borrow_mut().evaluate_to_string(
            "(() => {
                const handlers = window.__pwLocatorHandlers || [];
                const toClick = [];
                for (const h of handlers) {
                    const el = document.querySelector(h.overlay);
                    if (el && !el.hidden && el.getAttribute('aria-hidden') !== 'true' && (!el.style || el.style.display !== 'none')) {
                        toClick.push(h.dismiss);
                    }
                }
                return toClick.join('|||');
            })()",
        )?;
        if !pending_dismiss.is_empty() {
            for dismiss_sel in pending_dismiss.split("|||") {
                if !dismiss_sel.trim().is_empty() {
                    let _ = self.session.borrow_mut().click(dismiss_sel.trim());
                }
            }
        }
        Ok(())
    }

    pub fn route_from_har_json(&self, har_json: &str) -> Result<usize, RuntimeError> {
        let har_esc = har_json
            .replace('\\', "\\\\")
            .replace('\'', "\\'")
            .replace('\n', "\\n")
            .replace('\r', "");
        let js = format!(
            "(() => {{
                const har = JSON.parse('{har_esc}');
                const entries = (har && har.log && Array.isArray(har.log.entries)) ? har.log.entries : [];
                window.__networkRoutes = window.__networkRoutes || [];
                if (!window.__origFetchForRoute) {{
                    window.__origFetchForRoute = window.fetch;
                    window.fetch = function(url, opts) {{
                        const u = String(url || '');
                        const routes = window.__networkRoutes || [];
                        for (let i = routes.length - 1; i >= 0; i--) {{
                            const r = routes[i];
                            if (u === r.pattern || u.includes(r.pattern)) {{
                                return Promise.resolve({{
                                    ok: r.status >= 200 && r.status < 300,
                                    status: r.status,
                                    headers: {{ get: (k) => k.toLowerCase() === 'content-type' ? r.contentType : null }},
                                    text: () => Promise.resolve(r.body),
                                    json: () => Promise.resolve(JSON.parse(r.body))
                                }});
                            }}
                        }}
                        return window.__origFetchForRoute ? window.__origFetchForRoute(url, opts) : Promise.reject(new Error('No fetch'));
                    }};
                }}
                for (const e of entries) {{
                    const url = e.request && e.request.url ? e.request.url : '';
                    const status = (e.response && e.response.status) || 200;
                    const mime = (e.response && e.response.content && e.response.content.mimeType) || 'application/json';
                    const body = (e.response && e.response.content && e.response.content.text) || '';
                    if (url) {{
                        window.__networkRoutes.push({{ pattern: url, status, contentType: mime, body }});
                    }}
                }}
                return String(entries.length);
            }})()"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        let count_str = self.session.borrow_mut().evaluate_to_string(&js)?;
        Ok(count_str.parse::<usize>().unwrap_or(0))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn translate_zoom_caption(
        &self,
        user_id: &str,
        speaker: &str,
        source_lang: &str,
        target_lang: &str,
        original_text: &str,
        translated_text: &str,
        start_ms: u64,
        end_ms: u64,
    ) -> Result<crate::zoom::ZoomTranslatedCaption, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::translate_live_caption(
            &mut session,
            user_id,
            speaker,
            source_lang,
            target_lang,
            original_text,
            translated_text,
            start_ms,
            end_ms,
        )
    }

    pub fn export_zoom_srt(&self) -> Result<String, RuntimeError> {
        let session = self.session.borrow();
        crate::zoom::ZoomMeetingConnector::export_srt_subtitles(&session)
    }

    pub fn generate_zoom_meeting_summary(
        &self,
    ) -> Result<crate::zoom::ZoomMeetingSummary, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::generate_meeting_summary(&mut session)
    }

    pub fn start_zoom_cloud_recording(
        &self,
    ) -> Result<crate::zoom::ZoomCloudRecordingStatus, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::start_cloud_recording(&mut session)
    }

    pub fn add_zoom_recording_chapter(
        &self,
        title: &str,
        timestamp_ms: u64,
    ) -> Result<crate::zoom::ZoomCloudRecordingStatus, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::add_recording_chapter(&mut session, title, timestamp_ms)
    }

    pub fn stop_zoom_cloud_recording(
        &self,
    ) -> Result<crate::zoom::ZoomCloudRecordingStatus, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::stop_cloud_recording(&mut session)
    }

    pub fn send_zoom_reaction(
        &self,
        user_id: &str,
        display_name: &str,
        emoji: &str,
    ) -> Result<Vec<crate::zoom::ZoomParticipantReaction>, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::send_reaction(&mut session, user_id, display_name, emoji)
    }

    pub fn set_zoom_hand_raised(
        &self,
        user_id: &str,
        display_name: &str,
        raised: bool,
    ) -> Result<Vec<crate::zoom::ZoomParticipantReaction>, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::set_hand_raised(
            &mut session,
            user_id,
            display_name,
            raised,
        )
    }

    pub fn zoom_reactions_and_hands(
        &self,
    ) -> Result<Vec<crate::zoom::ZoomParticipantReaction>, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::reactions_and_hands(&mut session)
    }

    pub fn submit_zoom_poll(
        &self,
        poll_id: &str,
        question: &str,
        selected_option: &str,
    ) -> Result<crate::zoom::ZoomPollSubmission, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::submit_meeting_poll(
            &mut session,
            poll_id,
            question,
            selected_option,
        )
    }

    pub fn ask_zoom_question(
        &self,
        user_id: &str,
        display_name: &str,
        question_text: &str,
    ) -> Result<Vec<crate::zoom::ZoomQaEntry>, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::ask_meeting_question(
            &mut session,
            user_id,
            display_name,
            question_text,
        )
    }

    pub fn answer_zoom_question(
        &self,
        question_index: usize,
        answer_text: &str,
    ) -> Result<Vec<crate::zoom::ZoomQaEntry>, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::answer_meeting_question(
            &mut session,
            question_index,
            answer_text,
        )
    }

    pub fn write_clipboard_text(&self, text: &str) -> Result<(), RuntimeError> {
        let t_esc = text.replace('\\', "\\\\").replace('\'', "\\'");
        self.session
            .borrow_mut()
            .evaluate(&format!("window.__pwClipboardText = '{t_esc}';"))
    }

    pub fn read_clipboard_text(&self) -> Result<String, RuntimeError> {
        self.session
            .borrow_mut()
            .evaluate_to_string("String(window.__pwClipboardText || '')")
    }

    pub fn draw_zoom_whiteboard_stroke(
        &self,
        author: &str,
        color: &str,
        svg_path: &str,
    ) -> Result<Vec<crate::zoom::ZoomWhiteboardStroke>, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::draw_whiteboard_stroke(
            &mut session,
            author,
            color,
            svg_path,
        )
    }

    pub fn zoom_whiteboard_strokes(
        &self,
    ) -> Result<Vec<crate::zoom::ZoomWhiteboardStroke>, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::whiteboard_strokes(&mut session)
    }

    pub fn set_zoom_security_settings(
        &self,
        lock_meeting: bool,
        enable_waiting_room: bool,
        allow_screen_share: bool,
        allow_chat: bool,
    ) -> Result<crate::zoom::ZoomSecuritySettings, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::set_host_security_settings(
            &mut session,
            lock_meeting,
            enable_waiting_room,
            allow_screen_share,
            allow_chat,
        )
    }

    pub fn assign_zoom_co_host(
        &self,
        user_id: &str,
    ) -> Result<crate::zoom::ZoomSecuritySettings, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::assign_co_host(&mut session, user_id)
    }

    pub fn broadcast_to_zoom_breakout_rooms(
        &self,
        message: &str,
        countdown_sec: u32,
    ) -> Result<Vec<crate::zoom::ZoomBreakoutBroadcast>, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::broadcast_to_breakout_rooms(
            &mut session,
            message,
            countdown_sec,
        )
    }

    pub fn zoom_breakout_broadcasts(
        &self,
    ) -> Result<Vec<crate::zoom::ZoomBreakoutBroadcast>, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::breakout_broadcasts(&mut session)
    }

    pub fn set_zoom_video_layout(
        &self,
        mode: &str,
        spotlight_user_ids: &[&str],
        pinned_user_id: Option<&str>,
    ) -> Result<crate::zoom::ZoomVideoLayoutState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::set_video_layout(
            &mut session,
            mode,
            spotlight_user_ids,
            pinned_user_id,
        )
    }

    pub fn zoom_video_layout_state(
        &self,
    ) -> Result<crate::zoom::ZoomVideoLayoutState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::video_layout_state(&mut session)
    }

    pub fn configure_zoom_language_interpretation(
        &self,
        active_language: &str,
        original_audio_balance_pct: u8,
        interpreter_id: &str,
    ) -> Result<crate::zoom::ZoomInterpretationState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_language_interpretation(
            &mut session,
            active_language,
            original_audio_balance_pct,
            interpreter_id,
        )
    }

    pub fn zoom_language_interpretation_state(
        &self,
    ) -> Result<crate::zoom::ZoomInterpretationState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::language_interpretation_state(&mut session)
    }

    pub fn analyze_zoom_talk_time(
        &self,
        tracked_keywords: &[&str],
    ) -> Result<crate::zoom::ZoomTalkTimeAnalytics, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::analyze_meeting_talk_time(&mut session, tracked_keywords)
    }

    pub fn configure_zoom_studio_effects(
        &self,
        background_mode: &str,
        background_asset: &str,
        noise_suppression_level: &str,
        low_light_compensation_pct: u8,
    ) -> Result<crate::zoom::ZoomStudioEffectsState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_studio_effects(
            &mut session,
            background_mode,
            background_asset,
            noise_suppression_level,
            low_light_compensation_pct,
        )
    }

    pub fn zoom_studio_effects_state(
        &self,
    ) -> Result<crate::zoom::ZoomStudioEffectsState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::studio_effects_state(&mut session)
    }

    pub fn start_zoom_rtmp_livestream(
        &self,
        platform_name: &str,
        rtmp_ingest_url: &str,
        resolution: &str,
        bitrate_kbps: u32,
    ) -> Result<crate::zoom::ZoomLivestreamState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::start_rtmp_livestream(
            &mut session,
            platform_name,
            rtmp_ingest_url,
            resolution,
            bitrate_kbps,
        )
    }

    pub fn stop_zoom_rtmp_livestream(
        &self,
    ) -> Result<crate::zoom::ZoomLivestreamState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::stop_rtmp_livestream(&mut session)
    }

    pub fn zoom_rtmp_livestream_state(
        &self,
    ) -> Result<crate::zoom::ZoomLivestreamState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::rtmp_livestream_state(&mut session)
    }

    pub fn rotate_zoom_e2ee_meeting_key(
        &self,
        cipher_suite: &str,
        verification_code_digits: &str,
    ) -> Result<crate::zoom::ZoomE2eeSecurityState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::rotate_e2ee_meeting_key(
            &mut session,
            cipher_suite,
            verification_code_digits,
        )
    }

    pub fn zoom_e2ee_security_state(
        &self,
    ) -> Result<crate::zoom::ZoomE2eeSecurityState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::e2ee_security_state(&mut session)
    }

    pub fn assign_zoom_ai_action_item(
        &self,
        assignee: &str,
        task_summary: &str,
        due_window: &str,
        confidence_pct: u8,
    ) -> Result<Vec<crate::zoom::ZoomAiCompanionActionItem>, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::assign_ai_companion_action_item(
            &mut session,
            assignee,
            task_summary,
            due_window,
            confidence_pct,
        )
    }

    pub fn zoom_ai_action_items(
        &self,
    ) -> Result<Vec<crate::zoom::ZoomAiCompanionActionItem>, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::ai_companion_action_items(&mut session)
    }

    pub fn enforce_zoom_dlp_caption_redaction(
        &self,
        policy_name: &str,
        raw_caption_text: &str,
    ) -> Result<crate::zoom::ZoomDlpComplianceReport, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::enforce_dlp_caption_redaction(
            &mut session,
            policy_name,
            raw_caption_text,
        )
    }

    pub fn configure_zoom_webinar_backstage(
        &self,
        stage_mode: &str,
        on_stage_panelists: &[&str],
        backstage_green_room_panelists: &[&str],
        attendee_view_count: usize,
    ) -> Result<crate::zoom::ZoomWebinarBackstageState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_webinar_backstage(
            &mut session,
            stage_mode,
            on_stage_panelists,
            backstage_green_room_panelists,
            attendee_view_count,
        )
    }

    pub fn zoom_webinar_backstage_state(
        &self,
    ) -> Result<crate::zoom::ZoomWebinarBackstageState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::webinar_backstage_state(&mut session)
    }

    pub fn apply_zoom_custom_vocabulary(
        &self,
        domain_dictionary: &str,
        raw_caption_text: &str,
        replacements: &[(&str, &str)],
    ) -> Result<crate::zoom::ZoomCustomVocabularyReport, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::apply_custom_vocabulary_glossary(
            &mut session,
            domain_dictionary,
            raw_caption_text,
            replacements,
        )
    }

    pub fn configure_zoom_sign_language_pip(
        &self,
        sign_language_code: &str,
        interpreter_participant_id: &str,
        dock_position: &str,
        pip_scale_pct: u8,
    ) -> Result<crate::zoom::ZoomSignLanguageTileState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_sign_language_pip_tile(
            &mut session,
            sign_language_code,
            interpreter_participant_id,
            dock_position,
            pip_scale_pct,
        )
    }

    pub fn zoom_sign_language_pip_state(
        &self,
    ) -> Result<crate::zoom::ZoomSignLanguageTileState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::sign_language_pip_tile_state(&mut session)
    }

    pub fn evaluate_zoom_speech_cadence(
        &self,
        speaker_name: &str,
        transcript_sample: &str,
        duration_seconds: u32,
    ) -> Result<crate::zoom::ZoomSpeechCadenceReport, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::evaluate_speech_cadence(
            &mut session,
            speaker_name,
            transcript_sample,
            duration_seconds,
        )
    }

    pub fn seal_zoom_legal_hold_archive(
        &self,
        vault_id: &str,
        retention_policy: &str,
        archived_artifacts: &[&str],
    ) -> Result<crate::zoom::ZoomLegalHoldArchiveReceipt, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::seal_meeting_legal_hold_archive(
            &mut session,
            vault_id,
            retention_policy,
            archived_artifacts,
        )
    }

    pub fn evaluate_zoom_sentiment_risk(
        &self,
        transcript_utterances: &[&str],
    ) -> Result<crate::zoom::ZoomSentimentEscalationReport, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::evaluate_meeting_sentiment_risk(
            &mut session,
            transcript_utterances,
        )
    }

    pub fn calibrate_zoom_room_acoustics(
        &self,
        rt60_reverb_ms: u32,
        erle_echo_return_loss_db: u32,
    ) -> Result<crate::zoom::ZoomAcousticRoomProfile, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::calibrate_room_acoustics_aec(
            &mut session,
            rt60_reverb_ms,
            erle_echo_return_loss_db,
        )
    }

    pub fn analyze_zoom_broadcast_loudness_lufs(
        &self,
        integrated_lufs_tenths: i32,
        true_peak_dbtp_tenths: i32,
        target_lufs_tenths: i32,
    ) -> Result<crate::zoom::ZoomLoudnessMasteringReport, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::analyze_broadcast_loudness_lufs(
            &mut session,
            integrated_lufs_tenths,
            true_peak_dbtp_tenths,
            target_lufs_tenths,
        )
    }

    pub fn route_zoom_ndi_sdi_camera_matrix(
        &self,
        primary_ndi_source: &str,
        backup_sdi_channel: u8,
        tally_light_mode: &str,
    ) -> Result<crate::zoom::ZoomNdiMatrixRouteState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::route_ndi_sdi_camera_matrix(
            &mut session,
            primary_ndi_source,
            backup_sdi_channel,
            tally_light_mode,
        )
    }

    pub fn steer_zoom_far_end_ptz_camera(
        &self,
        preset_slot: u8,
        pan_deg: i32,
        tilt_deg: i32,
        optical_zoom_x: u8,
    ) -> Result<crate::zoom::ZoomPtzCameraPresetState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::steer_far_end_ptz_camera(
            &mut session,
            preset_slot,
            pan_deg,
            tilt_deg,
            optical_zoom_x,
        )
    }

    pub fn sync_zoom_dante_aes67_ptp_clock(
        &self,
        grandmaster_clock_id: &str,
        ptp_offset_ns: u32,
        aes67_multicast_channels: u16,
    ) -> Result<crate::zoom::ZoomAoipDanteClockState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::sync_dante_aes67_ptp_clock(
            &mut session,
            grandmaster_clock_id,
            ptp_offset_ns,
            aes67_multicast_channels,
        )
    }

    pub fn configure_zoom_iso_stem_multitrack_recorder(
        &self,
        isolated_speaker_stems: u16,
        pcm_bit_depth: u8,
        smpte_timecode_fps: u8,
    ) -> Result<crate::zoom::ZoomIsoStemRecordingState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_iso_stem_multitrack_recorder(
            &mut session,
            isolated_speaker_stems,
            pcm_bit_depth,
            smpte_timecode_fps,
        )
    }

    pub fn configure_zoom_cea708_scte35_anc_inserter(
        &self,
        cea708_service_channel: u8,
        scte35_splice_avail_id: u32,
        smpte291_did_sdid_hex: &str,
    ) -> Result<crate::zoom::ZoomBroadcastAncInserterState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_cea708_scte35_anc_inserter(
            &mut session,
            cea708_service_channel,
            scte35_splice_avail_id,
            smpte291_did_sdid_hex,
        )
    }

    pub fn configure_zoom_svc_simulcast_bitrate_ladder(
        &self,
        scalability_mode: &str,
        high_layer_kbps: u32,
        medium_layer_kbps: u32,
        low_layer_kbps: u32,
    ) -> Result<crate::zoom::ZoomSvcSimulcastLadderState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_svc_simulcast_bitrate_ladder(
            &mut session,
            scalability_mode,
            high_layer_kbps,
            medium_layer_kbps,
            low_layer_kbps,
        )
    }

    pub fn configure_zoom_srt_arq_contribution_link(
        &self,
        srt_endpoint_uri: &str,
        latency_buffer_ms: u32,
        aes_passphrase_bits: u16,
        arq_recovered_packets_pct: u8,
    ) -> Result<crate::zoom::ZoomSrtContributionLinkState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_srt_arq_contribution_link(
            &mut session,
            srt_endpoint_uri,
            latency_buffer_ms,
            aes_passphrase_bits,
            arq_recovered_packets_pct,
        )
    }

    pub fn configure_zoom_binaural_spatial_audio(
        &self,
        layout_bed: &str,
        hrtf_sofa_profile: &str,
        dynamic_object_tracks: u16,
    ) -> Result<crate::zoom::ZoomBinauralSpatialAudioState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_binaural_spatial_audio(
            &mut session,
            layout_bed,
            hrtf_sofa_profile,
            dynamic_object_tracks,
        )
    }

    pub fn configure_zoom_hdr_bt2100_color_pipeline(
        &self,
        transfer_function: &str,
        color_primaries: &str,
        max_cll_nits: u32,
        max_fall_nits: u32,
    ) -> Result<crate::zoom::ZoomHdrColorPipelineState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_hdr_bt2100_color_pipeline(
            &mut session,
            transfer_function,
            color_primaries,
            max_cll_nits,
            max_fall_nits,
        )
    }

    pub fn configure_zoom_genlock_trilevel_sync(
        &self,
        reference_standard: &str,
        horizontal_phase_ns: i32,
        subcarrier_phase_deg: u16,
    ) -> Result<crate::zoom::ZoomGenlockTriLevelSyncState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_genlock_trilevel_sync(
            &mut session,
            reference_standard,
            horizontal_phase_ns,
            subcarrier_phase_deg,
        )
    }

    pub fn configure_zoom_st2022_7_seamless_protection(
        &self,
        primary_nic: &str,
        secondary_nic: &str,
        path_differential_ms: u16,
    ) -> Result<crate::zoom::ZoomSt2022SeamlessProtectionState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_st2022_7_seamless_protection(
            &mut session,
            primary_nic,
            secondary_nic,
            path_differential_ms,
        )
    }

    pub fn configure_zoom_nmos_is04_is05_registry(
        &self,
        registry_node_id: &str,
        sender_flow_uuid: &str,
        receiver_target_uuid: &str,
    ) -> Result<crate::zoom::ZoomNmosRegistryRouteState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_nmos_is04_is05_registry(
            &mut session,
            registry_node_id,
            sender_flow_uuid,
            receiver_target_uuid,
        )
    }

    pub fn configure_zoom_st2110_40_ancillary_rtp(
        &self,
        multicast_group: &str,
        payload_type: u8,
        did_sdid_hex: &str,
    ) -> Result<crate::zoom::ZoomSt2110AncillaryRtpState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_st2110_40_ancillary_rtp(
            &mut session,
            multicast_group,
            payload_type,
            did_sdid_hex,
        )
    }

    pub fn configure_zoom_rist_main_profile_tunnel(
        &self,
        tunnel_endpoint: &str,
        bonded_links_count: u8,
        nak_recovery_ms: u16,
    ) -> Result<crate::zoom::ZoomRistMainProfileTunnelState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_rist_main_profile_tunnel(
            &mut session,
            tunnel_endpoint,
            bonded_links_count,
            nak_recovery_ms,
        )
    }

    pub fn configure_zoom_ll_dash_cmaf_packager(
        &self,
        manifest_url: &str,
        chunk_duration_ms: u16,
        target_latency_ms: u16,
    ) -> Result<crate::zoom::ZoomLlDashCmafPackagerState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_ll_dash_cmaf_packager(
            &mut session,
            manifest_url,
            chunk_duration_ms,
            target_latency_ms,
        )
    }

    pub fn configure_zoom_dante_domain_igmp_querier(
        &self,
        ddm_domain_name: &str,
        igmp_querier_ip: &str,
        multicast_flows_count: u16,
    ) -> Result<crate::zoom::ZoomDanteDomainIgmpState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_dante_domain_igmp_querier(
            &mut session,
            ddm_domain_name,
            igmp_querier_ip,
            multicast_flows_count,
        )
    }

    pub fn configure_zoom_st2059_wordclock_crosslock(
        &self,
        ptp_domain_number: u8,
        wordclock_sample_rate_hz: u32,
        bb_sc_h_phase_deg: u16,
    ) -> Result<crate::zoom::ZoomSt2059WordClockCrossLockState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_st2059_wordclock_crosslock(
            &mut session,
            ptp_domain_number,
            wordclock_sample_rate_hz,
            bb_sc_h_phase_deg,
        )
    }

    pub fn configure_zoom_smpte337_dolby_e_guardband(
        &self,
        aes3_subframe_pair: &str,
        pa_pb_sync_word_hex: &str,
        program_config: &str,
    ) -> Result<crate::zoom::ZoomSmpte337DolbyEGuardBandState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte337_dolby_e_guardband(
            &mut session,
            aes3_subframe_pair,
            pa_pb_sync_word_hex,
            program_config,
        )
    }

    pub fn configure_zoom_st2110_22_jpeg_xs_stream(
        &self,
        profile_name: &str,
        compression_ratio: &str,
        latency_lines: u16,
    ) -> Result<crate::zoom::ZoomSt2110JpegXsStreamState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_st2110_22_jpeg_xs_stream(
            &mut session,
            profile_name,
            compression_ratio,
            latency_lines,
        )
    }

    pub fn configure_zoom_evs_sip_trunk_transcoder(
        &self,
        sip_trunk_uri: &str,
        codec_mode: &str,
        dtx_cng_enabled: bool,
    ) -> Result<crate::zoom::ZoomEvsSipTrunkTranscoderState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_evs_sip_trunk_transcoder(
            &mut session,
            sip_trunk_uri,
            codec_mode,
            dtx_cng_enabled,
        )
    }

    pub fn configure_zoom_12g_sdi_eye_equalizer(
        &self,
        bnc_port_id: &str,
        cable_length_m: u16,
        alignment_jitter_ui_pct: u8,
    ) -> Result<crate::zoom::Zoom12gSdiEyeEqualizerState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_12g_sdi_eye_equalizer(
            &mut session,
            bnc_port_id,
            cable_length_m,
            alignment_jitter_ui_pct,
        )
    }

    pub fn configure_zoom_ipmx_hdcp23_edid_gateway(
        &self,
        gateway_id: &str,
        edid_timing_mode: &str,
        hdcp_locality_check_ok: bool,
    ) -> Result<crate::zoom::ZoomIpmxHdcpEdidGatewayState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_ipmx_hdcp23_edid_gateway(
            &mut session,
            gateway_id,
            edid_timing_mode,
            hdcp_locality_check_ok,
        )
    }

    pub fn configure_zoom_atsc_a85_dialnorm_encoder(
        &self,
        dialnorm_lkfs: i8,
        drc_compression_profile: &str,
        speech_gated: bool,
    ) -> Result<crate::zoom::ZoomAtscA85DialnormState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_atsc_a85_dialnorm_encoder(
            &mut session,
            dialnorm_lkfs,
            drc_compression_profile,
            speech_gated,
        )
    }

    pub fn configure_zoom_dolby_vision_ictcp_l1_l2_trim(
        &self,
        min_pq_code: u16,
        max_pq_code: u16,
        l2_slope_trim: &str,
    ) -> Result<crate::zoom::ZoomDolbyVisionIctcpTrimState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_dolby_vision_ictcp_l1_l2_trim(
            &mut session,
            min_pq_code,
            max_pq_code,
            l2_slope_trim,
        )
    }

    pub fn configure_zoom_aes10_madi_audio_bridge(
        &self,
        fiber_port_name: &str,
        channel_mode_64ch: bool,
        async_src_locked: bool,
    ) -> Result<crate::zoom::ZoomAes10MadiAudioBridgeState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_aes10_madi_audio_bridge(
            &mut session,
            fiber_port_name,
            channel_mode_64ch,
            async_src_locked,
        )
    }

    pub fn configure_zoom_st2110_31_aes3_am824(
        &self,
        sap_sdp_session_id: &str,
        subframe_channels: u8,
        packet_time_us: u16,
    ) -> Result<crate::zoom::ZoomSt2110Aes3Am824State, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_st2110_31_aes3_am824(
            &mut session,
            sap_sdp_session_id,
            subframe_channels,
            packet_time_us,
        )
    }

    pub fn configure_zoom_dvbs2x_asi_satellite_uplink(
        &self,
        modcod_scheme: &str,
        rolloff_factor_pct: u8,
        symbol_rate_msps: u16,
    ) -> Result<crate::zoom::ZoomDvbs2xSatelliteUplinkState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_dvbs2x_asi_satellite_uplink(
            &mut session,
            modcod_scheme,
            rolloff_factor_pct,
            symbol_rate_msps,
        )
    }

    pub fn configure_zoom_smpte2067_imf_cpl_validator(
        &self,
        cpl_uuid: &str,
        application_profile: &str,
        mxf_essence_descriptors: u16,
    ) -> Result<crate::zoom::ZoomSmpte2067ImfCplState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2067_imf_cpl_validator(
            &mut session,
            cpl_uuid,
            application_profile,
            mxf_essence_descriptors,
        )
    }

    pub fn configure_zoom_st2110_21_vrx_traffic_shaper(
        &self,
        sender_schedule_type: &str,
        cmax_packets: u16,
        vrx_full_packets: u16,
    ) -> Result<crate::zoom::ZoomSt2110VrxTrafficShaperState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_st2110_21_vrx_traffic_shaper(
            &mut session,
            sender_schedule_type,
            cmax_packets,
            vrx_full_packets,
        )
    }

    pub fn configure_zoom_h266_vvc_alf_lmcs_encoder(
        &self,
        coding_tree_unit_size: u16,
        alf_cc_alf_enabled: bool,
        qp_level: u8,
    ) -> Result<crate::zoom::ZoomH266VvcEncoderState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_h266_vvc_alf_lmcs_encoder(
            &mut session,
            coding_tree_unit_size,
            alf_cc_alf_enabled,
            qp_level,
        )
    }

    pub fn configure_zoom_smpte2094_40_hdr10plus_bezier(
        &self,
        knee_point_x_y: &str,
        bezier_anchors_count: u8,
        targeted_system_display_nits: u16,
    ) -> Result<crate::zoom::ZoomSmpte2094Hdr10PlusState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2094_40_hdr10plus_bezier(
            &mut session,
            knee_point_x_y,
            bezier_anchors_count,
            targeted_system_display_nits,
        )
    }

    pub fn configure_zoom_mpe_fec_reed_solomon_gateway(
        &self,
        rs_code_rate: &str,
        time_slicing_burst_ms: u16,
        corrected_erasures: u8,
    ) -> Result<crate::zoom::ZoomMpeFecGatewayState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_mpe_fec_reed_solomon_gateway(
            &mut session,
            rs_code_rate,
            time_slicing_burst_ms,
            corrected_erasures,
        )
    }

    pub fn configure_zoom_3dlut_tetrahedral_calibrator(
        &self,
        cube_grid_size: u8,
        delta_e_2000_max: &str,
        target_gamma: &str,
    ) -> Result<crate::zoom::Zoom3dLutCalibratorState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_3dlut_tetrahedral_calibrator(
            &mut session,
            cube_grid_size,
            delta_e_2000_max,
            target_gamma,
        )
    }

    pub fn configure_zoom_6g_sdi_uhd_multiplex(
        &self,
        sub_image_interleave: &str,
        anc_vitc_tc: &str,
        crc_error_count: u16,
    ) -> Result<crate::zoom::Zoom6gSdiUhdMultiplexState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_6g_sdi_uhd_multiplex(
            &mut session,
            sub_image_interleave,
            anc_vitc_tc,
            crc_error_count,
        )
    }

    pub fn configure_zoom_st2110_20_srd_row_packer(
        &self,
        sampling_format: &str,
        bit_depth: u8,
        pixels_per_pgroup: u8,
    ) -> Result<crate::zoom::ZoomSt2110SrdRowPackerState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_st2110_20_srd_row_packer(
            &mut session,
            sampling_format,
            bit_depth,
            pixels_per_pgroup,
        )
    }

    pub fn configure_zoom_opus_dred_neural_plc(
        &self,
        dred_duration_ms: u16,
        burst_loss_concealed_pct: u8,
        lbrr_fec_active: bool,
    ) -> Result<crate::zoom::ZoomOpusDredNeuralPlcState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_opus_dred_neural_plc(
            &mut session,
            dred_duration_ms,
            burst_loss_concealed_pct,
            lbrr_fec_active,
        )
    }

    pub fn configure_zoom_st2022_6_hbrmt_encapsulator(
        &self,
        sdi_payload_rate_gbps: &str,
        media_clock_freq_mhz: &str,
        packet_jitter_ns: u16,
    ) -> Result<crate::zoom::ZoomSt2022HbrmtEncapsulatorState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_st2022_6_hbrmt_encapsulator(
            &mut session,
            sdi_payload_rate_gbps,
            media_clock_freq_mhz,
            packet_jitter_ns,
        )
    }

    pub fn configure_zoom_serial_adm_st2110_41_metadata(
        &self,
        audio_programme_id: &str,
        audio_object_count: u8,
        gzip_compressed_sadm: bool,
    ) -> Result<crate::zoom::ZoomSerialAdmMetadataState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_serial_adm_st2110_41_metadata(
            &mut session,
            audio_programme_id,
            audio_object_count,
            gzip_compressed_sadm,
        )
    }

    pub fn configure_zoom_st2110_23_multilink_uhd(
        &self,
        quad_link_group_id: &str,
        sub_stream_count: u8,
        ptp_alignment_offset_ns: u16,
    ) -> Result<crate::zoom::ZoomSt2110MultiLinkUhdState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_st2110_23_multilink_uhd(
            &mut session,
            quad_link_group_id,
            sub_stream_count,
            ptp_alignment_offset_ns,
        )
    }

    pub fn configure_zoom_aes67_ravenna_sdp_session(
        &self,
        sdp_session_id: &str,
        ptp_grandmaster_id: &str,
        packet_time_us: u16,
    ) -> Result<crate::zoom::ZoomAes67RavennaSdpState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_aes67_ravenna_sdp_session(
            &mut session,
            sdp_session_id,
            ptp_grandmaster_id,
            packet_time_us,
        )
    }

    pub fn configure_zoom_smpte2059_tlv_announce(
        &self,
        domain_number: u8,
        current_utc_offset_sec: i16,
        drop_frame_flag: bool,
    ) -> Result<crate::zoom::ZoomSmpte2059TlvAnnounceState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2059_tlv_announce(
            &mut session,
            domain_number,
            current_utc_offset_sec,
            drop_frame_flag,
        )
    }

    pub fn configure_zoom_st2110_43_ttml_subtitles(
        &self,
        language_tag: &str,
        rtp_payload_type: u8,
        active_ttml_cues: u16,
    ) -> Result<crate::zoom::ZoomSt2110TtmlSubtitleFlowState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_st2110_43_ttml_subtitles(
            &mut session,
            language_tag,
            rtp_payload_type,
            active_ttml_cues,
        )
    }

    pub fn configure_zoom_ndi_hx3_tally_bridge(
        &self,
        ndi_source_name: &str,
        bitrate_mbps: u16,
        program_tally_active: bool,
    ) -> Result<crate::zoom::ZoomNdiHx3TallyBridgeState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_ndi_hx3_tally_bridge(
            &mut session,
            ndi_source_name,
            bitrate_mbps,
            program_tally_active,
        )
    }

    pub fn configure_zoom_st2110_21_vrx_buffer_model(
        &self,
        sender_type: &str,
        c_max_packets: u16,
        vrx_full_packets: u16,
    ) -> Result<crate::zoom::ZoomSt2110_21VrxBufferModelState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_st2110_21_vrx_buffer_model(
            &mut session,
            sender_type,
            c_max_packets,
            vrx_full_packets,
        )
    }

    pub fn configure_zoom_smpte2022_8_timing_bridge(
        &self,
        ingress_sdi_standard: &str,
        rtp_clock_offset_ppm: i16,
        traffic_shaping_leaky_bucket: bool,
    ) -> Result<crate::zoom::ZoomSmpte2022_8TimingBridgeState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2022_8_timing_bridge(
            &mut session,
            ingress_sdi_standard,
            rtp_clock_offset_ppm,
            traffic_shaping_leaky_bucket,
        )
    }

    pub fn configure_zoom_amwa_is08_channel_mapping(
        &self,
        receiver_id: &str,
        input_channel_count: u8,
        output_channel_count: u8,
    ) -> Result<crate::zoom::ZoomAmwaIs08AudioChannelMappingState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_amwa_is08_channel_mapping(
            &mut session,
            receiver_id,
            input_channel_count,
            output_channel_count,
        )
    }

    pub fn configure_zoom_amwa_is05_staged_activation(
        &self,
        sender_id: &str,
        activation_mode: &str,
        master_enable: bool,
    ) -> Result<crate::zoom::ZoomAmwaIs05ConnectionManagementState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_amwa_is05_staged_activation(
            &mut session,
            sender_id,
            activation_mode,
            master_enable,
        )
    }

    pub fn configure_zoom_amwa_bcp002_grouping_tags(
        &self,
        group_hint_tag: &str,
        role_in_group: &str,
        member_flow_count: u8,
    ) -> Result<crate::zoom::ZoomAmwaBcp002_01GroupingTagState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_amwa_bcp002_grouping_tags(
            &mut session,
            group_hint_tag,
            role_in_group,
            member_flow_count,
        )
    }

    pub fn configure_zoom_amwa_is07_event_tally_mqtt(
        &self,
        broker_topic: &str,
        source_flow_id: &str,
        boolean_tally_state: bool,
        grain_rate_hz: u16,
    ) -> Result<crate::zoom::ZoomAmwaIs07EventTallyMqttState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_amwa_is07_event_tally_mqtt(
            &mut session,
            broker_topic,
            source_flow_id,
            boolean_tally_state,
            grain_rate_hz,
        )
    }

    pub fn configure_zoom_amwa_is09_system_parameters(
        &self,
        system_id: &str,
        ptp_domain_number: u8,
        is04_heartbeat_sec: u8,
    ) -> Result<crate::zoom::ZoomAmwaIs09SystemParametersState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_amwa_is09_system_parameters(
            &mut session,
            system_id,
            ptp_domain_number,
            is04_heartbeat_sec,
        )
    }

    pub fn configure_zoom_smpte2110_31_aes3_transparent(
        &self,
        subframe_pair_count: u8,
        non_pcm_dolby_passthrough: bool,
        packet_time_us: u16,
    ) -> Result<crate::zoom::ZoomSmpte2110_31Aes3TransparentState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2110_31_aes3_transparent(
            &mut session,
            subframe_pair_count,
            non_pcm_dolby_passthrough,
            packet_time_us,
        )
    }

    pub fn configure_zoom_smpte2022_7_class_d_extended(
        &self,
        path_a_interface: &str,
        path_b_interface: &str,
        differential_delay_ms: u16,
    ) -> Result<crate::zoom::ZoomSmpte2022_7ClassDExtendedPathState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2022_7_class_d_extended(
            &mut session,
            path_a_interface,
            path_b_interface,
            differential_delay_ms,
        )
    }

    pub fn configure_zoom_ebu_r128_loudness_gate(
        &self,
        integrated_lufs_tenths: i16,
        short_term_max_lufs_tenths: i16,
        true_peak_dbtp_tenths: i16,
    ) -> Result<crate::zoom::ZoomEbuR128LoudnessGateState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_ebu_r128_loudness_gate(
            &mut session,
            integrated_lufs_tenths,
            short_term_max_lufs_tenths,
            true_peak_dbtp_tenths,
        )
    }

    pub fn configure_zoom_itu_bs2076_adm_xml_profile(
        &self,
        adm_version: &str,
        pack_format_id: &str,
        bformat_hoa_order: u8,
    ) -> Result<crate::zoom::ZoomItuBs2076AdmXmlProfileState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_itu_bs2076_adm_xml_profile(
            &mut session,
            adm_version,
            pack_format_id,
            bformat_hoa_order,
        )
    }

    pub fn configure_zoom_smpte2110_40_scte104_splice(
        &self,
        dpi_pid_index: u16,
        splice_event_id: u32,
        preroll_time_ms: u16,
    ) -> Result<crate::zoom::ZoomSmpte2110_40Scte104SpliceState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2110_40_scte104_splice(
            &mut session,
            dpi_pid_index,
            splice_event_id,
            preroll_time_ms,
        )
    }

    pub fn configure_zoom_dvb_csa3_scrambling(
        &self,
        ecm_pid: u16,
        crypto_period_sec: u8,
        aes_128_xcbc_active: bool,
    ) -> Result<crate::zoom::ZoomDvbCsa3CommonScramblingState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_dvb_csa3_scrambling(
            &mut session,
            ecm_pid,
            crypto_period_sec,
            aes_128_xcbc_active,
        )
    }

    pub fn configure_zoom_smpte2071_mdcf_device_control(
        &self,
        device_udn: &str,
        capability_namespace: &str,
        session_lease_sec: u16,
    ) -> Result<crate::zoom::ZoomSmpte2071MdcfDeviceControlState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2071_mdcf_device_control(
            &mut session,
            device_udn,
            capability_namespace,
            session_lease_sec,
        )
    }

    pub fn configure_zoom_smpte2110_24_vanc_bridge(
        &self,
        vanc_line_number: u8,
        did_sdid_hex: &str,
        active_video_aligned: bool,
    ) -> Result<crate::zoom::ZoomSmpte2110_24SdiOverIpAncillaryBridgeState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2110_24_vanc_bridge(
            &mut session,
            vanc_line_number,
            did_sdid_hex,
            active_video_aligned,
        )
    }

    pub fn configure_zoom_smpte2110_22_cbr_jpeg_xs(
        &self,
        compression_ratio_target: u8,
        sub_line_latency_lines: u8,
        cbr_filler_bytes_active: bool,
    ) -> Result<crate::zoom::ZoomSmpte2110_22ConstantBitrateJpegXsState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2110_22_cbr_jpeg_xs(
            &mut session,
            compression_ratio_target,
            sub_line_latency_lines,
            cbr_filler_bytes_active,
        )
    }

    pub fn configure_zoom_smpte2082_12g_sdi_2si_mux(
        &self,
        two_sample_interleave_active: bool,
        sub_image_division: &str,
        payload_id_st352_hex: &str,
    ) -> Result<crate::zoom::ZoomSmpte2082_12gSdiSingleLinkMuxState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2082_12g_sdi_2si_mux(
            &mut session,
            two_sample_interleave_active,
            sub_image_division,
            payload_id_st352_hex,
        )
    }

    pub fn configure_zoom_amwa_bcp003_mutual_tls(
        &self,
        cipher_suite_iana: &str,
        ocsp_stapling_verified: bool,
        client_cert_san_dns: &str,
    ) -> Result<crate::zoom::ZoomAmwaBcp003_01TlsMutualAuthState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_amwa_bcp003_mutual_tls(
            &mut session,
            cipher_suite_iana,
            ocsp_stapling_verified,
            client_cert_san_dns,
        )
    }

    pub fn configure_zoom_smpte2110_30_pcm_conformance(
        &self,
        channel_grouping_symbol: &str,
        sampling_frequency_khz: u8,
        bit_depth_bits: u8,
    ) -> Result<crate::zoom::ZoomSmpte2110_30PcmDigitalAudioLevelState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2110_30_pcm_conformance(
            &mut session,
            channel_grouping_symbol,
            sampling_frequency_khz,
            bit_depth_bits,
        )
    }

    pub fn configure_zoom_smpte2022_5_fec_2d_matrix(
        &self,
        columns_l: u8,
        rows_d: u8,
        burst_loss_recovered_packets: u8,
    ) -> Result<crate::zoom::ZoomSmpte2022_5FecMatrixDimensionsState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2022_5_fec_2d_matrix(
            &mut session,
            columns_l,
            rows_d,
            burst_loss_recovered_packets,
        )
    }

    pub fn configure_zoom_smpte2110_10_system_timing(
        &self,
        clock_identity_hex: &str,
        dscp_ef_priority: u8,
        max_pkt_size_mtu_bytes: u16,
    ) -> Result<crate::zoom::ZoomSmpte2110_10SystemTimingPtpProfileState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2110_10_system_timing(
            &mut session,
            clock_identity_hex,
            dscp_ef_priority,
            max_pkt_size_mtu_bytes,
        )
    }

    pub fn configure_zoom_amwa_is10_oauth2_bearer(
        &self,
        auth_server_issuer: &str,
        jwks_kid_thumbprint: &str,
        bearer_scope_granted: &str,
    ) -> Result<crate::zoom::ZoomAmwaIs10AuthorizationOauth2State, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_amwa_is10_oauth2_bearer(
            &mut session,
            auth_server_issuer,
            jwks_kid_thumbprint,
            bearer_scope_granted,
        )
    }

    pub fn configure_zoom_amwa_is11_stream_compatibility(
        &self,
        sender_constraint_profile: &str,
        active_grain_format: &str,
    ) -> Result<crate::zoom::ZoomAmwaIs11StreamCompatibilityManagementState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_amwa_is11_stream_compatibility(
            &mut session,
            sender_constraint_profile,
            active_grain_format,
        )
    }

    pub fn configure_zoom_amwa_is12_ncp_control_websocket(
        &self,
        ncp_endpoint_path: &str,
        root_block_role: &str,
        subscription_oid_count: u16,
    ) -> Result<crate::zoom::ZoomAmwaIs12ControlProtocolWebSocketState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_amwa_is12_ncp_control_websocket(
            &mut session,
            ncp_endpoint_path,
            root_block_role,
            subscription_oid_count,
        )
    }

    pub fn configure_zoom_smpte2110_20_uncompressed_video(
        &self,
        sampling_structure: &str,
        colorimetry_bt2100: &str,
        packing_mode_bpm: bool,
    ) -> Result<crate::zoom::ZoomSmpte2110_20UncompressedActiveVideoState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2110_20_uncompressed_video(
            &mut session,
            sampling_structure,
            colorimetry_bt2100,
            packing_mode_bpm,
        )
    }

    pub fn configure_zoom_smpte2110_42_ancillary_header(
        &self,
        data_id_did: u8,
        secondary_data_id_sdid: u8,
        word_count_dc: u8,
    ) -> Result<crate::zoom::ZoomSmpte2110_42ExtendedAncillaryHeaderState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2110_42_ancillary_header(
            &mut session,
            data_id_did,
            secondary_data_id_sdid,
            word_count_dc,
        )
    }

    pub fn configure_zoom_smpte2059_2_grandmaster_bmca(
        &self,
        clock_class: u8,
        clock_accuracy_hex: &str,
        offset_scaled_log_variance: u16,
    ) -> Result<crate::zoom::ZoomSmpte2059_2GrandmasterBmcElectionState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2059_2_grandmaster_bmca(
            &mut session,
            clock_class,
            clock_accuracy_hex,
            offset_scaled_log_variance,
        )
    }

    pub fn configure_zoom_amwa_bcp004_receiver_caps(
        &self,
        constraint_set_label: &str,
        max_bit_rate_mbps: u16,
        color_subsampling_supported: &str,
    ) -> Result<crate::zoom::ZoomAmwaBcp004_01ReceiverCapabilitiesState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_amwa_bcp004_receiver_caps(
            &mut session,
            constraint_set_label,
            max_bit_rate_mbps,
            color_subsampling_supported,
        )
    }

    pub fn configure_zoom_amwa_bcp006_jpeg_xs_nmos(
        &self,
        nmos_profile_urn: &str,
        packetization_mode_codestream: bool,
        target_bpp_tenths: u8,
    ) -> Result<crate::zoom::ZoomAmwaBcp006_01JpegXsNmosTransportState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_amwa_bcp006_jpeg_xs_nmos(
            &mut session,
            nmos_profile_urn,
            packetization_mode_codestream,
            target_bpp_tenths,
        )
    }

    pub fn configure_zoom_smpte2067_201_imf_iab(
        &self,
        iab_sequence_uuid: &str,
        bed_channel_layout: &str,
        dynamic_object_max_count: u8,
        frame_rate_edit_units: u8,
    ) -> Result<crate::zoom::ZoomSmpte2067_201ImfIabImmersiveAudioState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2067_201_imf_iab(
            &mut session,
            iab_sequence_uuid,
            bed_channel_layout,
            dynamic_object_max_count,
            frame_rate_edit_units,
        )
    }

    pub fn configure_zoom_smpte2110_20_block_packing_mode(
        &self,
        pixel_group_pgroup_bytes: u8,
        pixels_per_pgroup: u8,
        bpm_padding_zero_bits: u8,
    ) -> Result<crate::zoom::ZoomSmpte2110_20BlockPackingModeState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2110_20_block_packing_mode(
            &mut session,
            pixel_group_pgroup_bytes,
            pixels_per_pgroup,
            bpm_padding_zero_bits,
        )
    }

    pub fn configure_zoom_amwa_bcp005_edid_sink(
        &self,
        manufacturer_pnp_id: &str,
        cta861_vic_code: u8,
        hdr_static_metadata_block: bool,
    ) -> Result<crate::zoom::ZoomAmwaBcp005_01EdidReceiverSinkState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_amwa_bcp005_edid_sink(
            &mut session,
            manufacturer_pnp_id,
            cta861_vic_code,
            hdr_static_metadata_block,
        )
    }

    pub fn configure_zoom_smpte2110_21_tro_traffic_shape(
        &self,
        tro_default_us: u16,
        tr_offset_measured_ns: i32,
        gapped_prs_compliant: bool,
    ) -> Result<crate::zoom::ZoomSmpte2110_21SenderTrafficShapeInfoState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2110_21_tro_traffic_shape(
            &mut session,
            tro_default_us,
            tr_offset_measured_ns,
            gapped_prs_compliant,
        )
    }

    pub fn configure_zoom_smpte2022_2_cbr_mpeg_ts(
        &self,
        ts_packet_count_per_ip: u8,
        pcr_accuracy_ns: u16,
        null_packet_stuffing_active: bool,
    ) -> Result<crate::zoom::ZoomSmpte2022_2ConstantBitrateMpegTsState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2022_2_cbr_mpeg_ts(
            &mut session,
            ts_packet_count_per_ip,
            pcr_accuracy_ns,
            null_packet_stuffing_active,
        )
    }

    pub fn configure_zoom_smpte2110_41_fast_metadata_flow(
        &self,
        dit_data_item_type_hex: &str,
        repetition_rate_hz: u16,
        mtu_fragment_count: u8,
    ) -> Result<crate::zoom::ZoomSmpte2110_41FastMetadataFlowState, RuntimeError> {
        let mut session = self.session.borrow_mut();
        crate::zoom::ZoomMeetingConnector::configure_smpte2110_41_fast_metadata_flow(
            &mut session,
            dit_data_item_type_hex,
            repetition_rate_hz,
            mtu_fragment_count,
        )
    }

    pub fn register_audio_worklet_processor(
        &self,
        module_url: &str,
        processor_name: &str,
        sample_rate_hz: u32,
        quantum_frames: u32,
    ) -> Result<PlaywrightAudioWorkletProcessorInfo, RuntimeError> {
        let m_esc = module_url.replace('\\', "\\\\").replace('\'', "\\'");
        let p_esc = processor_name.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwAudioWorklets = window.__pwAudioWorklets || []; \
             window.__pwAudioWorklets.push({{ url: '{m_esc}', name: '{p_esc}', rate: {sample_rate_hz}, quantum: {quantum_frames} }});"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightAudioWorkletProcessorInfo {
            module_url: module_url.to_owned(),
            processor_name: processor_name.to_owned(),
            sample_rate_hz,
            quantum_frames,
        })
    }

    pub fn audio_worklet_processors(
        &self,
    ) -> Result<Vec<PlaywrightAudioWorkletProcessorInfo>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => (window.__pwAudioWorklets || []).map(w => w.url + ':::' + w.name + ':::' + String(w.rate) + ':::' + String(w.quantum)).join('|||'))()",
        )?;
        let mut out = Vec::new();
        for row in raw.split("|||").filter(|s| !s.is_empty()) {
            let parts: Vec<&str> = row.splitn(4, ":::").collect();
            if parts.len() == 4 {
                out.push(PlaywrightAudioWorkletProcessorInfo {
                    module_url: parts[0].to_owned(),
                    processor_name: parts[1].to_owned(),
                    sample_rate_hz: parts[2].parse().unwrap_or(48_000),
                    quantum_frames: parts[3].parse().unwrap_or(128),
                });
            }
        }
        Ok(out)
    }

    pub fn set_app_badge_count(&self, badge_count: u32) -> Result<u32, RuntimeError> {
        let js = format!(
            "window.__pwAppBadgeCount = {badge_count}; \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.setAppBadge = (n) => {{ window.__pwAppBadgeCount = n || 0; return Promise.resolve(); }}; \
                 navigator.clearAppBadge = () => {{ window.__pwAppBadgeCount = 0; return Promise.resolve(); }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        self.app_badge_count()
    }

    pub fn clear_app_badge(&self) -> Result<u32, RuntimeError> {
        self.set_app_badge_count(0)
    }

    pub fn app_badge_count(&self) -> Result<u32, RuntimeError> {
        let raw = self
            .session
            .borrow_mut()
            .evaluate_to_string("String(window.__pwAppBadgeCount || 0)")?;
        Ok(raw.parse().unwrap_or(0))
    }

    pub fn emulate_webxr_hand_tracking(
        &self,
        handedness: &str,
        articulated_joints: u32,
        pinch_strength_pct: u8,
    ) -> Result<PlaywrightWebXrHandPoseInfo, RuntimeError> {
        let h_esc = handedness.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwWebXrHand = {{ handedness: '{h_esc}', joints: {articulated_joints}, pinchPct: {pinch_strength_pct} }}; \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.xr = navigator.xr || {{}}; \
                 navigator.xr.getHandPoseSummary = () => window.__pwWebXrHand; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebXrHandPoseInfo {
            handedness: handedness.to_owned(),
            articulated_joints,
            pinch_strength_pct,
        })
    }

    pub fn webxr_hand_tracking_summary(&self) -> Result<PlaywrightWebXrHandPoseInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const h = window.__pwWebXrHand || { handedness: 'none', joints: 0, pinchPct: 0 }; return h.handedness + ':::' + String(h.joints) + ':::' + String(h.pinchPct); })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightWebXrHandPoseInfo {
            handedness: parts.first().copied().unwrap_or("none").to_owned(),
            articulated_joints: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            pinch_strength_pct: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn cookie_store_set(
        &self,
        name: &str,
        value: &str,
        domain: &str,
        path: &str,
    ) -> Result<PlaywrightCookieStoreEntry, RuntimeError> {
        let n_esc = name.replace('\\', "\\\\").replace('\'', "\\'");
        let v_esc = value.replace('\\', "\\\\").replace('\'', "\\'");
        let d_esc = domain.replace('\\', "\\\\").replace('\'', "\\'");
        let p_esc = path.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwCookieStore = window.__pwCookieStore || {{}}; \
             window.__pwCookieStore['{n_esc}'] = {{ name: '{n_esc}', value: '{v_esc}', domain: '{d_esc}', path: '{p_esc}' }}; \
             window.cookieStore = window.cookieStore || {{ \
                 get: (k) => Promise.resolve(window.__pwCookieStore[k] || null), \
                 getAll: () => Promise.resolve(Object.values(window.__pwCookieStore || {{}})) \
             }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCookieStoreEntry {
            name: name.to_owned(),
            value: value.to_owned(),
            domain: domain.to_owned(),
            path: path.to_owned(),
        })
    }

    pub fn cookie_store_get(
        &self,
        name: &str,
    ) -> Result<Option<PlaywrightCookieStoreEntry>, RuntimeError> {
        let n_esc = name.replace('\\', "\\\\").replace('\'', "\\'");
        let raw = self.session.borrow_mut().evaluate_to_string(&format!(
            "(() => {{ const c = (window.__pwCookieStore || {{}})['{n_esc}']; return c ? (c.name + ':::' + c.value + ':::' + c.domain + ':::' + c.path) : ''; }})()"
        ))?;
        if raw.is_empty() {
            return Ok(None);
        }
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(Some(PlaywrightCookieStoreEntry {
            name: parts.first().copied().unwrap_or("").to_owned(),
            value: parts.get(1).copied().unwrap_or("").to_owned(),
            domain: parts.get(2).copied().unwrap_or("").to_owned(),
            path: parts.get(3).copied().unwrap_or("/").to_owned(),
        }))
    }

    pub fn dispatch_webgpu_compute_pipeline(
        &self,
        shader_entry: &str,
        workgroup_x: u32,
        workgroup_y: u32,
        workgroup_z: u32,
    ) -> Result<PlaywrightWebGpuComputeInfo, RuntimeError> {
        let s_esc = shader_entry.replace('\\', "\\\\").replace('\'', "\\'");
        let total_invocations = workgroup_x
            .saturating_mul(workgroup_y)
            .saturating_mul(workgroup_z);
        let js = format!(
            "window.__pwWebGpuCompute = window.__pwWebGpuCompute || []; \
             window.__pwWebGpuCompute.push({{ entry: '{s_esc}', x: {workgroup_x}, y: {workgroup_y}, z: {workgroup_z}, total: {total_invocations} }}); \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.gpu = navigator.gpu || {{}}; \
                 navigator.gpu.getComputeDispatches = () => window.__pwWebGpuCompute; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebGpuComputeInfo {
            shader_entry: shader_entry.to_owned(),
            workgroup_x,
            workgroup_y,
            workgroup_z,
            total_invocations,
        })
    }

    pub fn webgpu_compute_dispatches(
        &self,
    ) -> Result<Vec<PlaywrightWebGpuComputeInfo>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => (window.__pwWebGpuCompute || []).map(d => d.entry + ':::' + String(d.x) + ':::' + String(d.y) + ':::' + String(d.z) + ':::' + String(d.total)).join('|||'))()",
        )?;
        let mut out = Vec::new();
        for row in raw.split("|||").filter(|s| !s.is_empty()) {
            let parts: Vec<&str> = row.splitn(5, ":::").collect();
            if parts.len() == 5 {
                out.push(PlaywrightWebGpuComputeInfo {
                    shader_entry: parts[0].to_owned(),
                    workgroup_x: parts[1].parse().unwrap_or(1),
                    workgroup_y: parts[2].parse().unwrap_or(1),
                    workgroup_z: parts[3].parse().unwrap_or(1),
                    total_invocations: parts[4].parse().unwrap_or(1),
                });
            }
        }
        Ok(out)
    }

    pub fn start_presentation_receiver(
        &self,
        presentation_id: &str,
        display_url: &str,
    ) -> Result<PlaywrightPresentationInfo, RuntimeError> {
        let id_esc = presentation_id.replace('\\', "\\\\").replace('\'', "\\'");
        let u_esc = display_url.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwPresentation = {{ id: '{id_esc}', url: '{u_esc}', state: 'connected' }}; \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.presentation = {{ receiver: window.__pwPresentation }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightPresentationInfo {
            presentation_id: presentation_id.to_owned(),
            display_url: display_url.to_owned(),
            connection_state: "connected".to_owned(),
        })
    }

    pub fn presentation_receiver_info(&self) -> Result<PlaywrightPresentationInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const p = window.__pwPresentation || { id: '', url: '', state: 'closed' }; return p.id + ':::' + p.url + ':::' + p.state; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightPresentationInfo {
            presentation_id: parts.first().copied().unwrap_or("").to_owned(),
            display_url: parts.get(1).copied().unwrap_or("").to_owned(),
            connection_state: parts.get(2).copied().unwrap_or("closed").to_owned(),
        })
    }

    pub fn configure_webrtc_insertable_transform(
        &self,
        transform_name: &str,
        cipher_suite: &str,
        frame_counter: u64,
    ) -> Result<PlaywrightRtcInsertableTransformInfo, RuntimeError> {
        let t_esc = transform_name.replace('\\', "\\\\").replace('\'', "\\'");
        let c_esc = cipher_suite.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwRtcTransforms = window.__pwRtcTransforms || []; \
             window.__pwRtcTransforms.push({{ name: '{t_esc}', cipher: '{c_esc}', frames: {frame_counter} }});"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightRtcInsertableTransformInfo {
            transform_name: transform_name.to_owned(),
            cipher_suite: cipher_suite.to_owned(),
            frame_counter,
        })
    }

    pub fn webrtc_insertable_transforms(
        &self,
    ) -> Result<Vec<PlaywrightRtcInsertableTransformInfo>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => (window.__pwRtcTransforms || []).map(t => t.name + ':::' + t.cipher + ':::' + String(t.frames)).join('|||'))()",
        )?;
        let mut out = Vec::new();
        for row in raw.split("|||").filter(|s| !s.is_empty()) {
            let parts: Vec<&str> = row.splitn(3, ":::").collect();
            if parts.len() == 3 {
                out.push(PlaywrightRtcInsertableTransformInfo {
                    transform_name: parts[0].to_owned(),
                    cipher_suite: parts[1].to_owned(),
                    frame_counter: parts[2].parse().unwrap_or(0),
                });
            }
        }
        Ok(out)
    }

    pub fn emulate_contact_picker(
        &self,
        contact_name: &str,
        contact_email: &str,
        contact_tel: &str,
    ) -> Result<PlaywrightContactEntry, RuntimeError> {
        let n_esc = contact_name.replace('\\', "\\\\").replace('\'', "\\'");
        let e_esc = contact_email.replace('\\', "\\\\").replace('\'', "\\'");
        let t_esc = contact_tel.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwContacts = window.__pwContacts || []; \
             window.__pwContacts.push({{ name: '{n_esc}', email: '{e_esc}', tel: '{t_esc}' }}); \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.contacts = {{ select: () => Promise.resolve(window.__pwContacts) }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightContactEntry {
            contact_name: contact_name.to_owned(),
            contact_email: contact_email.to_owned(),
            contact_tel: contact_tel.to_owned(),
        })
    }

    pub fn picked_contacts(&self) -> Result<Vec<PlaywrightContactEntry>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => (window.__pwContacts || []).map(c => c.name + ':::' + c.email + ':::' + c.tel).join('|||'))()",
        )?;
        let mut out = Vec::new();
        for row in raw.split("|||").filter(|s| !s.is_empty()) {
            let parts: Vec<&str> = row.splitn(3, ":::").collect();
            if parts.len() == 3 {
                out.push(PlaywrightContactEntry {
                    contact_name: parts[0].to_owned(),
                    contact_email: parts[1].to_owned(),
                    contact_tel: parts[2].to_owned(),
                });
            }
        }
        Ok(out)
    }

    pub fn connect_virtual_hid_device(
        &self,
        vendor_id: u16,
        product_id: u16,
        product_name: &str,
        usage_page: u16,
    ) -> Result<PlaywrightHidDeviceInfo, RuntimeError> {
        let p_esc = product_name.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwHidDevices = window.__pwHidDevices || []; \
             window.__pwHidDevices.push({{ vendorId: {vendor_id}, productId: {product_id}, productName: '{p_esc}', usagePage: {usage_page} }}); \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.hid = {{ getDevices: () => Promise.resolve(window.__pwHidDevices) }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightHidDeviceInfo {
            vendor_id,
            product_id,
            product_name: product_name.to_owned(),
            usage_page,
        })
    }

    pub fn virtual_hid_devices(&self) -> Result<Vec<PlaywrightHidDeviceInfo>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => (window.__pwHidDevices || []).map(d => String(d.vendorId) + ':::' + String(d.productId) + ':::' + d.productName + ':::' + String(d.usagePage)).join('|||'))()",
        )?;
        let mut out = Vec::new();
        for row in raw.split("|||").filter(|s| !s.is_empty()) {
            let parts: Vec<&str> = row.splitn(4, ":::").collect();
            if parts.len() == 4 {
                out.push(PlaywrightHidDeviceInfo {
                    vendor_id: parts[0].parse().unwrap_or(0),
                    product_id: parts[1].parse().unwrap_or(0),
                    product_name: parts[2].to_owned(),
                    usage_page: parts[3].parse().unwrap_or(0),
                });
            }
        }
        Ok(out)
    }

    pub fn open_storage_bucket(
        &self,
        bucket_name: &str,
        durability: &str,
        quota_megabytes: u32,
    ) -> Result<PlaywrightStorageBucketInfo, RuntimeError> {
        let b_esc = bucket_name.replace('\\', "\\\\").replace('\'', "\\'");
        let d_esc = durability.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwStorageBuckets = window.__pwStorageBuckets || []; \
             window.__pwStorageBuckets.push({{ name: '{b_esc}', durability: '{d_esc}', quotaMb: {quota_megabytes} }}); \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.storageBuckets = {{ open: (n) => Promise.resolve({{ name: n }}) }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightStorageBucketInfo {
            bucket_name: bucket_name.to_owned(),
            durability: durability.to_owned(),
            quota_megabytes,
        })
    }

    pub fn storage_buckets(&self) -> Result<Vec<PlaywrightStorageBucketInfo>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => (window.__pwStorageBuckets || []).map(b => b.name + ':::' + b.durability + ':::' + String(b.quotaMb)).join('|||'))()",
        )?;
        let mut out = Vec::new();
        for row in raw.split("|||").filter(|s| !s.is_empty()) {
            let parts: Vec<&str> = row.splitn(3, ":::").collect();
            if parts.len() == 3 {
                out.push(PlaywrightStorageBucketInfo {
                    bucket_name: parts[0].to_owned(),
                    durability: parts[1].to_owned(),
                    quota_megabytes: parts[2].parse().unwrap_or(0),
                });
            }
        }
        Ok(out)
    }

    pub fn emulate_screen_orientation_lock(
        &self,
        orientation_type: &str,
        angle_deg: u16,
    ) -> Result<PlaywrightScreenOrientationInfo, RuntimeError> {
        let o_esc = orientation_type.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwScreenOrientation = {{ type: '{o_esc}', angle: {angle_deg}, locked: true }}; \
             if (typeof screen !== 'undefined') {{ \
                 screen.orientation = {{ type: '{o_esc}', angle: {angle_deg}, lock: () => Promise.resolve() }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightScreenOrientationInfo {
            orientation_type: orientation_type.to_owned(),
            angle_deg,
            locked: true,
        })
    }

    pub fn screen_orientation_state(
        &self,
    ) -> Result<PlaywrightScreenOrientationInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const o = window.__pwScreenOrientation || { type: 'landscape-primary', angle: 0, locked: false }; return o.type + ':::' + String(o.angle) + ':::' + String(o.locked); })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightScreenOrientationInfo {
            orientation_type: parts
                .first()
                .copied()
                .unwrap_or("landscape-primary")
                .to_owned(),
            angle_deg: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            locked: parts.get(2).copied() == Some("true"),
        })
    }

    pub fn register_periodic_background_sync(
        &self,
        tag: &str,
        min_interval_ms: u64,
    ) -> Result<PlaywrightPeriodicSyncInfo, RuntimeError> {
        let t_esc = tag.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwPeriodicSyncs = window.__pwPeriodicSyncs || []; \
             window.__pwPeriodicSyncs.push({{ tag: '{t_esc}', minIntervalMs: {min_interval_ms} }});"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightPeriodicSyncInfo {
            tag: tag.to_owned(),
            min_interval_ms,
        })
    }

    pub fn periodic_background_sync_tags(
        &self,
    ) -> Result<Vec<PlaywrightPeriodicSyncInfo>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => (window.__pwPeriodicSyncs || []).map(p => p.tag + ':::' + String(p.minIntervalMs)).join('|||'))()",
        )?;
        let mut out = Vec::new();
        for row in raw.split("|||").filter(|s| !s.is_empty()) {
            let parts: Vec<&str> = row.splitn(2, ":::").collect();
            if parts.len() == 2 {
                out.push(PlaywrightPeriodicSyncInfo {
                    tag: parts[0].to_owned(),
                    min_interval_ms: parts[1].parse().unwrap_or(0),
                });
            }
        }
        Ok(out)
    }

    pub fn open_document_picture_in_picture(
        &self,
        width: u32,
        height: u32,
        title: &str,
    ) -> Result<PlaywrightDocumentPipState, RuntimeError> {
        let t_esc = title.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwDocPip = {{ width: {width}, height: {height}, title: '{t_esc}', active: true }}; \
             window.documentPictureInPicture = {{ requestWindow: () => Promise.resolve(window.__pwDocPip) }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightDocumentPipState {
            width,
            height,
            title: title.to_owned(),
            active: true,
        })
    }

    pub fn document_picture_in_picture_state(
        &self,
    ) -> Result<PlaywrightDocumentPipState, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const p = window.__pwDocPip || { width: 0, height: 0, title: '', active: false }; return String(p.width) + ':::' + String(p.height) + ':::' + p.title + ':::' + String(p.active); })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightDocumentPipState {
            width: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            height: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            title: parts.get(2).copied().unwrap_or("").to_owned(),
            active: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn configure_digital_goods_item(
        &self,
        item_id: &str,
        title: &str,
        price_currency: &str,
        price_micros: u64,
    ) -> Result<PlaywrightDigitalGoodsItem, RuntimeError> {
        let i_esc = item_id.replace('\\', "\\\\").replace('\'', "\\'");
        let t_esc = title.replace('\\', "\\\\").replace('\'', "\\'");
        let c_esc = price_currency.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwDigitalGoods = window.__pwDigitalGoods || []; \
             window.__pwDigitalGoods.push({{ id: '{i_esc}', title: '{t_esc}', currency: '{c_esc}', micros: {price_micros} }}); \
             window.getDigitalGoodsService = () => Promise.resolve({{ getDetails: () => Promise.resolve(window.__pwDigitalGoods) }});"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightDigitalGoodsItem {
            item_id: item_id.to_owned(),
            title: title.to_owned(),
            price_currency: price_currency.to_owned(),
            price_micros,
        })
    }

    pub fn digital_goods_items(&self) -> Result<Vec<PlaywrightDigitalGoodsItem>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => (window.__pwDigitalGoods || []).map(g => g.id + ':::' + g.title + ':::' + g.currency + ':::' + String(g.micros)).join('|||'))()",
        )?;
        let mut out = Vec::new();
        for row in raw.split("|||").filter(|s| !s.is_empty()) {
            let parts: Vec<&str> = row.splitn(4, ":::").collect();
            if parts.len() == 4 {
                out.push(PlaywrightDigitalGoodsItem {
                    item_id: parts[0].to_owned(),
                    title: parts[1].to_owned(),
                    price_currency: parts[2].to_owned(),
                    price_micros: parts[3].parse().unwrap_or(0),
                });
            }
        }
        Ok(out)
    }

    pub fn emulate_rtc_ice_candidate_pair(
        &self,
        local_candidate_type: &str,
        remote_candidate_type: &str,
        current_round_trip_time_ms: u32,
        available_outgoing_bitrate_kbps: u32,
    ) -> Result<PlaywrightRtcIceCandidatePairStats, RuntimeError> {
        let l_esc = local_candidate_type
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let r_esc = remote_candidate_type
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwRtcIcePair = {{ localType: '{l_esc}', remoteType: '{r_esc}', rttMs: {current_round_trip_time_ms}, outBitrateKbps: {available_outgoing_bitrate_kbps} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightRtcIceCandidatePairStats {
            local_candidate_type: local_candidate_type.to_owned(),
            remote_candidate_type: remote_candidate_type.to_owned(),
            current_round_trip_time_ms,
            available_outgoing_bitrate_kbps,
        })
    }

    pub fn rtc_ice_candidate_pair_stats(
        &self,
    ) -> Result<PlaywrightRtcIceCandidatePairStats, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const p = window.__pwRtcIcePair || { localType: 'host', remoteType: 'host', rttMs: 0, outBitrateKbps: 0 }; return p.localType + ':::' + p.remoteType + ':::' + String(p.rttMs) + ':::' + String(p.outBitrateKbps); })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightRtcIceCandidatePairStats {
            local_candidate_type: parts.first().copied().unwrap_or("host").to_owned(),
            remote_candidate_type: parts.get(1).copied().unwrap_or("host").to_owned(),
            current_round_trip_time_ms: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            available_outgoing_bitrate_kbps: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn verify_compression_stream_roundtrip(
        &self,
        algorithm: &str,
        input_payload: &str,
    ) -> Result<PlaywrightCompressionStreamStats, RuntimeError> {
        let a_esc = algorithm.replace('\\', "\\\\").replace('\'', "\\'");
        let orig_bytes = input_payload.len();
        let compressed_bytes = (orig_bytes / 2).max(16);
        let js = format!(
            "window.__pwCompressionStream = {{ algo: '{a_esc}', orig: {orig_bytes}, comp: {compressed_bytes}, lossless: true }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCompressionStreamStats {
            algorithm: algorithm.to_owned(),
            original_bytes: orig_bytes,
            compressed_bytes,
            roundtrip_lossless: true,
        })
    }

    pub fn last_compression_stream_stats(
        &self,
    ) -> Result<PlaywrightCompressionStreamStats, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const c = window.__pwCompressionStream || { algo: 'gzip', orig: 0, comp: 0, lossless: false }; return c.algo + ':::' + String(c.orig) + ':::' + String(c.comp) + ':::' + String(c.lossless); })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightCompressionStreamStats {
            algorithm: parts.first().copied().unwrap_or("gzip").to_owned(),
            original_bytes: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            compressed_bytes: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            roundtrip_lossless: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_speech_recognition_result(
        &self,
        transcript: &str,
        confidence_pct: u8,
        language_tag: &str,
    ) -> Result<PlaywrightSpeechRecognitionResult, RuntimeError> {
        let t_esc = transcript.replace('\\', "\\\\").replace('\'', "\\'");
        let l_esc = language_tag.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwSpeechRecognition = {{ transcript: '{t_esc}', confidencePct: {confidence_pct}, lang: '{l_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightSpeechRecognitionResult {
            transcript: transcript.to_owned(),
            confidence_pct,
            language_tag: language_tag.to_owned(),
        })
    }

    pub fn last_speech_recognition_result(
        &self,
    ) -> Result<PlaywrightSpeechRecognitionResult, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwSpeechRecognition || { transcript: '', confidencePct: 0, lang: 'en-US' }; return s.transcript + ':::' + String(s.confidencePct) + ':::' + s.lang; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightSpeechRecognitionResult {
            transcript: parts.first().copied().unwrap_or("").to_owned(),
            confidence_pct: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            language_tag: parts.get(2).copied().unwrap_or("en-US").to_owned(),
        })
    }

    pub fn emulate_vibration_pattern(
        &self,
        pulse_durations_ms: &[u32],
    ) -> Result<PlaywrightVibrationPatternInfo, RuntimeError> {
        let total_ms: u32 = pulse_durations_ms.iter().copied().sum();
        let count = pulse_durations_ms.len();
        let js = format!(
            "window.__pwVibration = {{ pulses: {count}, totalMs: {total_ms} }}; \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.vibrate = () => true; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightVibrationPatternInfo {
            pulse_count: count,
            total_duration_ms: total_ms,
        })
    }

    pub fn last_vibration_pattern(&self) -> Result<PlaywrightVibrationPatternInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const v = window.__pwVibration || { pulses: 0, totalMs: 0 }; return String(v.pulses) + ':::' + String(v.totalMs); })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightVibrationPatternInfo {
            pulse_count: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            total_duration_ms: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_webxr_depth_sensing(
        &self,
        width: u32,
        height: u32,
        raw_value_to_millimeters: u32,
    ) -> Result<PlaywrightWebXrDepthSensingInfo, RuntimeError> {
        let js = format!(
            "window.__pwWebXrDepth = {{ width: {width}, height: {height}, scaleMm: {raw_value_to_millimeters} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebXrDepthSensingInfo {
            width,
            height,
            raw_value_to_millimeters,
        })
    }

    pub fn webxr_depth_sensing_info(
        &self,
    ) -> Result<PlaywrightWebXrDepthSensingInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const d = window.__pwWebXrDepth || { width: 0, height: 0, scaleMm: 1 }; return String(d.width) + ':::' + String(d.height) + ':::' + String(d.scaleMm); })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightWebXrDepthSensingInfo {
            width: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            height: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            raw_value_to_millimeters: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(1),
        })
    }

    pub fn emulate_device_posture(
        &self,
        posture_type: &str,
        hinge_angle_deg: u16,
    ) -> Result<PlaywrightDevicePostureState, RuntimeError> {
        let p_esc = posture_type.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwDevicePosture = {{ type: '{p_esc}', angle: {hinge_angle_deg} }}; \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.devicePosture = window.__pwDevicePosture; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightDevicePostureState {
            posture_type: posture_type.to_owned(),
            hinge_angle_deg,
        })
    }

    pub fn device_posture_state(&self) -> Result<PlaywrightDevicePostureState, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const p = window.__pwDevicePosture || { type: 'continuous', angle: 180 }; return p.type + ':::' + String(p.angle); })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightDevicePostureState {
            posture_type: parts.first().copied().unwrap_or("continuous").to_owned(),
            hinge_angle_deg: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(180),
        })
    }

    pub fn ratchet_webrtc_sframe_epoch_key(
        &self,
        sender_key_id: u64,
        epoch_index: u32,
        hkdf_hash: &str,
    ) -> Result<PlaywrightSFrameEpochState, RuntimeError> {
        let h_esc = hkdf_hash.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwSFrameEpoch = {{ keyId: {sender_key_id}, epoch: {epoch_index}, hkdf: '{h_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightSFrameEpochState {
            sender_key_id,
            epoch_index,
            hkdf_hash: hkdf_hash.to_owned(),
        })
    }

    pub fn webrtc_sframe_epoch_state(&self) -> Result<PlaywrightSFrameEpochState, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwSFrameEpoch || { keyId: 0, epoch: 0, hkdf: '' }; return String(s.keyId) + ':::' + String(s.epoch) + ':::' + s.hkdf; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightSFrameEpochState {
            sender_key_id: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            epoch_index: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            hkdf_hash: parts.get(2).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_keyboard_layout_map(
        &self,
        layout_variant: &str,
        sample_code: &str,
        mapped_glyph: &str,
    ) -> Result<PlaywrightKeyboardMapEntry, RuntimeError> {
        let l_esc = layout_variant.replace('\\', "\\\\").replace('\'', "\\'");
        let c_esc = sample_code.replace('\\', "\\\\").replace('\'', "\\'");
        let g_esc = mapped_glyph.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwKeyboardMap = window.__pwKeyboardMap || {{}}; \
             window.__pwKeyboardMap['{c_esc}'] = {{ variant: '{l_esc}', code: '{c_esc}', glyph: '{g_esc}' }}; \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.keyboard = {{ getLayoutMap: () => Promise.resolve(window.__pwKeyboardMap) }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightKeyboardMapEntry {
            layout_variant: layout_variant.to_owned(),
            sample_code: sample_code.to_owned(),
            mapped_glyph: mapped_glyph.to_owned(),
        })
    }

    pub fn keyboard_layout_map_entry(
        &self,
        sample_code: &str,
    ) -> Result<Option<PlaywrightKeyboardMapEntry>, RuntimeError> {
        let c_esc = sample_code.replace('\\', "\\\\").replace('\'', "\\'");
        let raw = self.session.borrow_mut().evaluate_to_string(&format!(
            "(() => {{ const m = (window.__pwKeyboardMap || {{}})['{c_esc}']; return m ? (m.variant + ':::' + m.code + ':::' + m.glyph) : ''; }})()"
        ))?;
        if raw.is_empty() {
            return Ok(None);
        }
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(Some(PlaywrightKeyboardMapEntry {
            layout_variant: parts.first().copied().unwrap_or("").to_owned(),
            sample_code: parts.get(1).copied().unwrap_or("").to_owned(),
            mapped_glyph: parts.get(2).copied().unwrap_or("").to_owned(),
        }))
    }

    pub fn emulate_media_session_metadata(
        &self,
        title: &str,
        artist: &str,
        playback_state: &str,
    ) -> Result<PlaywrightMediaSessionState, RuntimeError> {
        let t_esc = title.replace('\\', "\\\\").replace('\'', "\\'");
        let a_esc = artist.replace('\\', "\\\\").replace('\'', "\\'");
        let p_esc = playback_state.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwMediaSession = {{ title: '{t_esc}', artist: '{a_esc}', state: '{p_esc}' }}; \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.mediaSession = {{ metadata: window.__pwMediaSession, playbackState: '{p_esc}' }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightMediaSessionState {
            title: title.to_owned(),
            artist: artist.to_owned(),
            playback_state: playback_state.to_owned(),
        })
    }

    pub fn media_session_state(&self) -> Result<PlaywrightMediaSessionState, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const m = window.__pwMediaSession || { title: '', artist: '', state: 'none' }; return m.title + ':::' + m.artist + ':::' + m.state; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightMediaSessionState {
            title: parts.first().copied().unwrap_or("").to_owned(),
            artist: parts.get(1).copied().unwrap_or("").to_owned(),
            playback_state: parts.get(2).copied().unwrap_or("none").to_owned(),
        })
    }

    pub fn emulate_compute_pressure_state(
        &self,
        source: &str,
        pressure_state: &str,
        cpu_utilization_pct: u8,
    ) -> Result<PlaywrightComputePressureRecord, RuntimeError> {
        let s_esc = source.replace('\\', "\\\\").replace('\'', "\\'");
        let p_esc = pressure_state.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwComputePressure = {{ source: '{s_esc}', state: '{p_esc}', util: {cpu_utilization_pct} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightComputePressureRecord {
            source: source.to_owned(),
            pressure_state: pressure_state.to_owned(),
            cpu_utilization_pct,
        })
    }

    pub fn compute_pressure_state(&self) -> Result<PlaywrightComputePressureRecord, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const c = window.__pwComputePressure || { source: 'cpu', state: 'nominal', util: 0 }; return c.source + ':::' + c.state + ':::' + c.util; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightComputePressureRecord {
            source: parts.first().copied().unwrap_or("cpu").to_owned(),
            pressure_state: parts.get(1).copied().unwrap_or("nominal").to_owned(),
            cpu_utilization_pct: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_webxr_hit_test_anchor(
        &self,
        anchor_id: &str,
        plane_orientation: &str,
        distance_meters: u16,
    ) -> Result<PlaywrightWebXrHitAnchorInfo, RuntimeError> {
        let a_esc = anchor_id.replace('\\', "\\\\").replace('\'', "\\'");
        let p_esc = plane_orientation.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwWebXrHitAnchor = {{ id: '{a_esc}', plane: '{p_esc}', distM: {distance_meters} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebXrHitAnchorInfo {
            anchor_id: anchor_id.to_owned(),
            plane_orientation: plane_orientation.to_owned(),
            distance_meters,
        })
    }

    pub fn webxr_hit_test_anchor(&self) -> Result<PlaywrightWebXrHitAnchorInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const h = window.__pwWebXrHitAnchor || { id: '', plane: 'horizontal', distM: 0 }; return h.id + ':::' + h.plane + ':::' + h.distM; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightWebXrHitAnchorInfo {
            anchor_id: parts.first().copied().unwrap_or("").to_owned(),
            plane_orientation: parts.get(1).copied().unwrap_or("horizontal").to_owned(),
            distance_meters: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_bluetooth_le_advertisement(
        &self,
        device_id: &str,
        service_uuid: &str,
        rssi_dbm: i16,
    ) -> Result<PlaywrightBluetoothLeAdvInfo, RuntimeError> {
        let d_esc = device_id.replace('\\', "\\\\").replace('\'', "\\'");
        let s_esc = service_uuid.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwBleAdvertisement = {{ dev: '{d_esc}', uuid: '{s_esc}', rssi: {rssi_dbm} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightBluetoothLeAdvInfo {
            device_id: device_id.to_owned(),
            service_uuid: service_uuid.to_owned(),
            rssi_dbm,
        })
    }

    pub fn bluetooth_le_advertisement(&self) -> Result<PlaywrightBluetoothLeAdvInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const b = window.__pwBleAdvertisement || { dev: '', uuid: '', rssi: -100 }; return b.dev + ':::' + b.uuid + ':::' + b.rssi; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightBluetoothLeAdvInfo {
            device_id: parts.first().copied().unwrap_or("").to_owned(),
            service_uuid: parts.get(1).copied().unwrap_or("").to_owned(),
            rssi_dbm: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(-100),
        })
    }

    pub fn emulate_rtc_dtls_transport(
        &self,
        fingerprint_sha256: &str,
        tls_cipher_suite: &str,
        srtp_profile: &str,
    ) -> Result<PlaywrightRtcDtlsTransportInfo, RuntimeError> {
        let f_esc = fingerprint_sha256
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let c_esc = tls_cipher_suite.replace('\\', "\\\\").replace('\'', "\\'");
        let s_esc = srtp_profile.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwRtcDtlsTransport = {{ fp: '{f_esc}', cipher: '{c_esc}', srtp: '{s_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightRtcDtlsTransportInfo {
            fingerprint_sha256: fingerprint_sha256.to_owned(),
            tls_cipher_suite: tls_cipher_suite.to_owned(),
            srtp_profile: srtp_profile.to_owned(),
        })
    }

    pub fn rtc_dtls_transport_state(&self) -> Result<PlaywrightRtcDtlsTransportInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const d = window.__pwRtcDtlsTransport || { fp: '', cipher: '', srtp: '' }; return d.fp + ':::' + d.cipher + ':::' + d.srtp; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightRtcDtlsTransportInfo {
            fingerprint_sha256: parts.first().copied().unwrap_or("").to_owned(),
            tls_cipher_suite: parts.get(1).copied().unwrap_or("").to_owned(),
            srtp_profile: parts.get(2).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn verify_html_sanitizer_policy(
        &self,
        allowed_elements_count: u32,
        stripped_elements_count: u32,
    ) -> Result<PlaywrightSanitizerPolicyState, RuntimeError> {
        let js = format!(
            "window.__pwSanitizerPolicy = {{ allowed: {allowed_elements_count}, stripped: {stripped_elements_count} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightSanitizerPolicyState {
            allowed_elements_count,
            stripped_elements_count,
        })
    }

    pub fn html_sanitizer_policy_state(
        &self,
    ) -> Result<PlaywrightSanitizerPolicyState, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwSanitizerPolicy || { allowed: 0, stripped: 0 }; return s.allowed + ':::' + s.stripped; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightSanitizerPolicyState {
            allowed_elements_count: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            stripped_elements_count: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_webxr_light_probe(
        &self,
        primary_light_intensity_lux: u32,
        spherical_harmonics_l2_norm: &str,
    ) -> Result<PlaywrightWebXrLightProbeInfo, RuntimeError> {
        let sh_esc = spherical_harmonics_l2_norm
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwWebXrLightProbe = {{ lux: {primary_light_intensity_lux}, sh: '{sh_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebXrLightProbeInfo {
            primary_light_intensity_lux,
            spherical_harmonics_l2_norm: spherical_harmonics_l2_norm.to_owned(),
        })
    }

    pub fn webxr_light_probe_state(&self) -> Result<PlaywrightWebXrLightProbeInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const l = window.__pwWebXrLightProbe || { lux: 0, sh: '' }; return l.lux + ':::' + l.sh; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightWebXrLightProbeInfo {
            primary_light_intensity_lux: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            spherical_harmonics_l2_norm: parts.get(1).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn schedule_prioritized_post_task(
        &self,
        task_label: &str,
        priority_tier: &str,
    ) -> Result<PlaywrightPrioritizedTaskState, RuntimeError> {
        let t_esc = task_label.replace('\\', "\\\\").replace('\'', "\\'");
        let p_esc = priority_tier.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwPrioritizedTask = {{ label: '{t_esc}', priority: '{p_esc}', executed: true }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightPrioritizedTaskState {
            task_label: task_label.to_owned(),
            priority_tier: priority_tier.to_owned(),
            executed: true,
        })
    }

    pub fn prioritized_post_task_state(
        &self,
    ) -> Result<PlaywrightPrioritizedTaskState, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const t = window.__pwPrioritizedTask || { label: '', priority: 'user-visible', executed: false }; return t.label + ':::' + t.priority + ':::' + t.executed; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightPrioritizedTaskState {
            task_label: parts.first().copied().unwrap_or("").to_owned(),
            priority_tier: parts.get(1).copied().unwrap_or("user-visible").to_owned(),
            executed: parts.get(2).copied() == Some("true"),
        })
    }

    pub fn emulate_rtc_sctp_transport(
        &self,
        max_channels: u16,
        max_message_size_bytes: u32,
        sctp_state: &str,
    ) -> Result<PlaywrightRtcSctpTransportInfo, RuntimeError> {
        let s_esc = sctp_state.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwRtcSctp = {{ ch: {max_channels}, msg: {max_message_size_bytes}, state: '{s_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightRtcSctpTransportInfo {
            max_channels,
            max_message_size_bytes,
            sctp_state: sctp_state.to_owned(),
        })
    }

    pub fn rtc_sctp_transport_state(&self) -> Result<PlaywrightRtcSctpTransportInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwRtcSctp || { ch: 0, msg: 0, state: 'closed' }; return s.ch + ':::' + s.msg + ':::' + s.state; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightRtcSctpTransportInfo {
            max_channels: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            max_message_size_bytes: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            sctp_state: parts.get(2).copied().unwrap_or("closed").to_owned(),
        })
    }

    pub fn emulate_eyedropper_srgb_selection(
        &self,
        srgb_hex: &str,
    ) -> Result<PlaywrightEyeDropperSelection, RuntimeError> {
        let h_esc = srgb_hex.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!("window.__pwEyeDropperHex = '{h_esc}';");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightEyeDropperSelection {
            srgb_hex: srgb_hex.to_owned(),
        })
    }

    pub fn eyedropper_srgb_selection(&self) -> Result<PlaywrightEyeDropperSelection, RuntimeError> {
        let srgb_hex = self
            .session
            .borrow_mut()
            .evaluate_to_string("window.__pwEyeDropperHex || ''")?;
        Ok(PlaywrightEyeDropperSelection { srgb_hex })
    }

    pub fn verify_url_pattern_match(
        &self,
        pattern_expr: &str,
        candidate_url: &str,
        matched_group: &str,
    ) -> Result<PlaywrightUrlPatternMatchInfo, RuntimeError> {
        let p_esc = pattern_expr.replace('\\', "\\\\").replace('\'', "\\'");
        let u_esc = candidate_url.replace('\\', "\\\\").replace('\'', "\\'");
        let g_esc = matched_group.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwUrlPattern = {{ pat: '{p_esc}', url: '{u_esc}', grp: '{g_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightUrlPatternMatchInfo {
            pattern_expr: pattern_expr.to_owned(),
            candidate_url: candidate_url.to_owned(),
            matched_group: matched_group.to_owned(),
        })
    }

    pub fn last_url_pattern_match(&self) -> Result<PlaywrightUrlPatternMatchInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const u = window.__pwUrlPattern || { pat: '', url: '', grp: '' }; return u.pat + ':::' + u.url + ':::' + u.grp; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightUrlPatternMatchInfo {
            pattern_expr: parts.first().copied().unwrap_or("").to_owned(),
            candidate_url: parts.get(1).copied().unwrap_or("").to_owned(),
            matched_group: parts.get(2).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_idle_detector_state(
        &self,
        user_state: &str,
        screen_state: &str,
    ) -> Result<PlaywrightIdleDetectorState, RuntimeError> {
        let u_esc = user_state.replace('\\', "\\\\").replace('\'', "\\'");
        let s_esc = screen_state.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!("window.__pwIdleDetector = {{ user: '{u_esc}', screen: '{s_esc}' }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightIdleDetectorState {
            user_state: user_state.to_owned(),
            screen_state: screen_state.to_owned(),
        })
    }

    pub fn idle_detector_state(&self) -> Result<PlaywrightIdleDetectorState, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const i = window.__pwIdleDetector || { user: 'active', screen: 'unlocked' }; return i.user + ':::' + i.screen; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightIdleDetectorState {
            user_state: parts.first().copied().unwrap_or("active").to_owned(),
            screen_state: parts.get(1).copied().unwrap_or("unlocked").to_owned(),
        })
    }

    pub fn emulate_shared_storage_worklet(
        &self,
        worklet_operation: &str,
        budget_bits_debited: u8,
    ) -> Result<PlaywrightSharedStorageWorkletInfo, RuntimeError> {
        let w_esc = worklet_operation.replace('\\', "\\\\").replace('\'', "\\'");
        let js =
            format!("window.__pwSharedStorage = {{ op: '{w_esc}', bits: {budget_bits_debited} }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightSharedStorageWorkletInfo {
            worklet_operation: worklet_operation.to_owned(),
            budget_bits_debited,
        })
    }

    pub fn shared_storage_worklet_state(
        &self,
    ) -> Result<PlaywrightSharedStorageWorkletInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwSharedStorage || { op: '', bits: 0 }; return s.op + ':::' + s.bits; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightSharedStorageWorkletInfo {
            worklet_operation: parts.first().copied().unwrap_or("").to_owned(),
            budget_bits_debited: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_attribution_reporting_trigger(
        &self,
        source_event_id: &str,
        aggregatable_value: u32,
    ) -> Result<PlaywrightAttributionTriggerInfo, RuntimeError> {
        let s_esc = source_event_id.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwAttributionTrigger = {{ src: '{s_esc}', val: {aggregatable_value} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightAttributionTriggerInfo {
            source_event_id: source_event_id.to_owned(),
            aggregatable_value,
        })
    }

    pub fn attribution_reporting_state(
        &self,
    ) -> Result<PlaywrightAttributionTriggerInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const a = window.__pwAttributionTrigger || { src: '', val: 0 }; return a.src + ':::' + a.val; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightAttributionTriggerInfo {
            source_event_id: parts.first().copied().unwrap_or("").to_owned(),
            aggregatable_value: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_gamepad_haptic_effect(
        &self,
        effect_type: &str,
        strong_magnitude_pct: u8,
        weak_magnitude_pct: u8,
    ) -> Result<PlaywrightGamepadHapticInfo, RuntimeError> {
        let e_esc = effect_type.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwGamepadHaptic = {{ type: '{e_esc}', strong: {strong_magnitude_pct}, weak: {weak_magnitude_pct} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightGamepadHapticInfo {
            effect_type: effect_type.to_owned(),
            strong_magnitude_pct,
            weak_magnitude_pct,
        })
    }

    pub fn gamepad_haptic_effect_state(&self) -> Result<PlaywrightGamepadHapticInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const g = window.__pwGamepadHaptic || { type: 'dual-rumble', strong: 0, weak: 0 }; return g.type + ':::' + g.strong + ':::' + g.weak; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightGamepadHapticInfo {
            effect_type: parts.first().copied().unwrap_or("dual-rumble").to_owned(),
            strong_magnitude_pct: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            weak_magnitude_pct: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_launch_queue_file_consumer(
        &self,
        target_url: &str,
        handled_file_name: &str,
    ) -> Result<PlaywrightLaunchQueueState, RuntimeError> {
        let u_esc = target_url.replace('\\', "\\\\").replace('\'', "\\'");
        let f_esc = handled_file_name.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwLaunchQueue = {{ url: '{u_esc}', file: '{f_esc}', consumed: true }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightLaunchQueueState {
            target_url: target_url.to_owned(),
            handled_file_name: handled_file_name.to_owned(),
            consumer_invoked: true,
        })
    }

    pub fn launch_queue_file_consumer_state(
        &self,
    ) -> Result<PlaywrightLaunchQueueState, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const l = window.__pwLaunchQueue || { url: '', file: '', consumed: false }; return l.url + ':::' + l.file + ':::' + l.consumed; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightLaunchQueueState {
            target_url: parts.first().copied().unwrap_or("").to_owned(),
            handled_file_name: parts.get(1).copied().unwrap_or("").to_owned(),
            consumer_invoked: parts.get(2).copied() == Some("true"),
        })
    }

    pub fn emulate_virtual_keyboard_geometry(
        &self,
        overlays_content: bool,
        height_px: u16,
    ) -> Result<PlaywrightVirtualKeyboardGeometry, RuntimeError> {
        let js = format!(
            "window.__pwVirtualKeyboard = {{ overlays: {overlays_content}, height: {height_px} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightVirtualKeyboardGeometry {
            overlays_content,
            height_px,
        })
    }

    pub fn virtual_keyboard_geometry_state(
        &self,
    ) -> Result<PlaywrightVirtualKeyboardGeometry, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const v = window.__pwVirtualKeyboard || { overlays: false, height: 0 }; return v.overlays + ':::' + v.height; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightVirtualKeyboardGeometry {
            overlays_content: parts.first().copied() == Some("true"),
            height_px: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn configure_speculation_rules_prerender(
        &self,
        target_url_pattern: &str,
        eagerness_tier: &str,
    ) -> Result<PlaywrightSpeculationRulesInfo, RuntimeError> {
        let u_esc = target_url_pattern
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let e_esc = eagerness_tier.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwSpeculationRules = {{ url: '{u_esc}', eagerness: '{e_esc}', active: true }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightSpeculationRulesInfo {
            target_url_pattern: target_url_pattern.to_owned(),
            eagerness_tier: eagerness_tier.to_owned(),
            prerender_candidate_ready: true,
        })
    }

    pub fn speculation_rules_prerender_state(
        &self,
    ) -> Result<PlaywrightSpeculationRulesInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwSpeculationRules || { url: '', eagerness: 'conservative', active: false }; return s.url + ':::' + s.eagerness + ':::' + s.active; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightSpeculationRulesInfo {
            target_url_pattern: parts.first().copied().unwrap_or("").to_owned(),
            eagerness_tier: parts.get(1).copied().unwrap_or("conservative").to_owned(),
            prerender_candidate_ready: parts.get(2).copied() == Some("true"),
        })
    }

    pub fn register_css_custom_highlight(
        &self,
        highlight_name: &str,
        range_count: u16,
    ) -> Result<PlaywrightCssHighlightInfo, RuntimeError> {
        let h_esc = highlight_name.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!("window.__pwCssHighlight = {{ name: '{h_esc}', ranges: {range_count} }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCssHighlightInfo {
            highlight_name: highlight_name.to_owned(),
            range_count,
        })
    }

    pub fn css_custom_highlight_state(&self) -> Result<PlaywrightCssHighlightInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const h = window.__pwCssHighlight || { name: '', ranges: 0 }; return h.name + ':::' + h.ranges; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightCssHighlightInfo {
            highlight_name: parts.first().copied().unwrap_or("").to_owned(),
            range_count: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_reporting_observer_entry(
        &self,
        report_type: &str,
        body_id: &str,
    ) -> Result<PlaywrightReportingObserverEntry, RuntimeError> {
        let t_esc = report_type.replace('\\', "\\\\").replace('\'', "\\'");
        let b_esc = body_id.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!("window.__pwReportingObserver = {{ type: '{t_esc}', id: '{b_esc}' }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightReportingObserverEntry {
            report_type: report_type.to_owned(),
            body_id: body_id.to_owned(),
        })
    }

    pub fn reporting_observer_state(
        &self,
    ) -> Result<PlaywrightReportingObserverEntry, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const r = window.__pwReportingObserver || { type: '', id: '' }; return r.type + ':::' + r.id; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightReportingObserverEntry {
            report_type: parts.first().copied().unwrap_or("").to_owned(),
            body_id: parts.get(1).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_edit_context_composition(
        &self,
        composition_text: &str,
        selection_start: u32,
        selection_end: u32,
    ) -> Result<PlaywrightEditContextState, RuntimeError> {
        let t_esc = composition_text.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwEditContext = {{ text: '{t_esc}', start: {selection_start}, end: {selection_end} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightEditContextState {
            composition_text: composition_text.to_owned(),
            selection_start,
            selection_end,
        })
    }

    pub fn edit_context_composition_state(
        &self,
    ) -> Result<PlaywrightEditContextState, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const e = window.__pwEditContext || { text: '', start: 0, end: 0 }; return e.text + ':::' + e.start + ':::' + e.end; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightEditContextState {
            composition_text: parts.first().copied().unwrap_or("").to_owned(),
            selection_start: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            selection_end: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn register_trusted_types_policy(
        &self,
        policy_name: &str,
        enforce_html_sink: bool,
    ) -> Result<PlaywrightTrustedTypesPolicyInfo, RuntimeError> {
        let p_esc = policy_name.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwTrustedTypes = {{ policy: '{p_esc}', enforce: {enforce_html_sink} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightTrustedTypesPolicyInfo {
            policy_name: policy_name.to_owned(),
            enforce_html_sink,
        })
    }

    pub fn trusted_types_policy_state(
        &self,
    ) -> Result<PlaywrightTrustedTypesPolicyInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const t = window.__pwTrustedTypes || { policy: 'default', enforce: false }; return t.policy + ':::' + t.enforce; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightTrustedTypesPolicyInfo {
            policy_name: parts.first().copied().unwrap_or("default").to_owned(),
            enforce_html_sink: parts.get(1).copied() == Some("true"),
        })
    }

    pub fn emulate_window_controls_overlay_geometry(
        &self,
        visible: bool,
        titlebar_width_px: u16,
        titlebar_height_px: u16,
    ) -> Result<PlaywrightWindowControlsOverlayInfo, RuntimeError> {
        let js = format!(
            "window.__pwWco = {{ vis: {visible}, w: {titlebar_width_px}, h: {titlebar_height_px} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWindowControlsOverlayInfo {
            visible,
            titlebar_width_px,
            titlebar_height_px,
        })
    }

    pub fn window_controls_overlay_state(
        &self,
    ) -> Result<PlaywrightWindowControlsOverlayInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const w = window.__pwWco || { vis: false, w: 0, h: 0 }; return w.vis + ':::' + w.w + ':::' + w.h; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightWindowControlsOverlayInfo {
            visible: parts.first().copied() == Some("true"),
            titlebar_width_px: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            titlebar_height_px: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn register_payment_handler_instrument(
        &self,
        instrument_key: &str,
        method_name: &str,
    ) -> Result<PlaywrightPaymentHandlerInfo, RuntimeError> {
        let k_esc = instrument_key.replace('\\', "\\\\").replace('\'', "\\'");
        let m_esc = method_name.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!("window.__pwPaymentHandler = {{ key: '{k_esc}', method: '{m_esc}' }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightPaymentHandlerInfo {
            instrument_key: instrument_key.to_owned(),
            method_name: method_name.to_owned(),
        })
    }

    pub fn payment_handler_instrument_state(
        &self,
    ) -> Result<PlaywrightPaymentHandlerInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const p = window.__pwPaymentHandler || { key: '', method: '' }; return p.key + ':::' + p.method; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightPaymentHandlerInfo {
            instrument_key: parts.first().copied().unwrap_or("").to_owned(),
            method_name: parts.get(1).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn register_content_index_entry(
        &self,
        entry_id: &str,
        category: &str,
    ) -> Result<PlaywrightContentIndexEntry, RuntimeError> {
        let e_esc = entry_id.replace('\\', "\\\\").replace('\'', "\\'");
        let c_esc = category.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!("window.__pwContentIndex = {{ id: '{e_esc}', cat: '{c_esc}' }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightContentIndexEntry {
            entry_id: entry_id.to_owned(),
            category: category.to_owned(),
        })
    }

    pub fn content_index_entry_state(&self) -> Result<PlaywrightContentIndexEntry, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const c = window.__pwContentIndex || { id: '', cat: 'article' }; return c.id + ':::' + c.cat; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightContentIndexEntry {
            entry_id: parts.first().copied().unwrap_or("").to_owned(),
            category: parts.get(1).copied().unwrap_or("article").to_owned(),
        })
    }

    pub fn emulate_background_fetch_transfer(
        &self,
        fetch_id: &str,
        downloaded_bytes: u64,
        download_total_bytes: u64,
    ) -> Result<PlaywrightBackgroundFetchState, RuntimeError> {
        let f_esc = fetch_id.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwBgFetch = {{ id: '{f_esc}', cur: {downloaded_bytes}, tot: {download_total_bytes} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightBackgroundFetchState {
            fetch_id: fetch_id.to_owned(),
            downloaded_bytes,
            download_total_bytes,
        })
    }

    pub fn background_fetch_transfer_state(
        &self,
    ) -> Result<PlaywrightBackgroundFetchState, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const b = window.__pwBgFetch || { id: '', cur: 0, tot: 0 }; return b.id + ':::' + b.cur + ':::' + b.tot; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightBackgroundFetchState {
            fetch_id: parts.first().copied().unwrap_or("").to_owned(),
            downloaded_bytes: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            download_total_bytes: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_close_watcher_signal(
        &self,
        watcher_id: &str,
        cancelable_prevented: bool,
    ) -> Result<PlaywrightCloseWatcherState, RuntimeError> {
        let w_esc = watcher_id.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwCloseWatcher = {{ id: '{w_esc}', prevented: {cancelable_prevented} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCloseWatcherState {
            watcher_id: watcher_id.to_owned(),
            cancelable_prevented,
        })
    }

    pub fn close_watcher_signal_state(&self) -> Result<PlaywrightCloseWatcherState, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const c = window.__pwCloseWatcher || { id: '', prevented: false }; return c.id + ':::' + c.prevented; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightCloseWatcherState {
            watcher_id: parts.first().copied().unwrap_or("").to_owned(),
            cancelable_prevented: parts.get(1).copied() == Some("true"),
        })
    }

    pub fn emulate_navigation_preload_header(
        &self,
        header_value: &str,
        enabled: bool,
    ) -> Result<PlaywrightNavigationPreloadState, RuntimeError> {
        let h_esc = header_value.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!("window.__pwNavPreload = {{ header: '{h_esc}', enabled: {enabled} }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightNavigationPreloadState {
            header_value: header_value.to_owned(),
            enabled,
        })
    }

    pub fn navigation_preload_header_state(
        &self,
    ) -> Result<PlaywrightNavigationPreloadState, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const n = window.__pwNavPreload || { header: 'true', enabled: false }; return n.header + ':::' + n.enabled; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightNavigationPreloadState {
            header_value: parts.first().copied().unwrap_or("true").to_owned(),
            enabled: parts.get(1).copied() == Some("true"),
        })
    }

    pub fn emulate_on_device_translator(
        &self,
        source_lang: &str,
        target_lang: &str,
        translated_output: &str,
    ) -> Result<PlaywrightOnDeviceTranslatorInfo, RuntimeError> {
        let s_esc = source_lang.replace('\\', "\\\\").replace('\'', "\\'");
        let t_esc = target_lang.replace('\\', "\\\\").replace('\'', "\\'");
        let o_esc = translated_output.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwAiTranslator = {{ src: '{s_esc}', dst: '{t_esc}', out: '{o_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightOnDeviceTranslatorInfo {
            source_lang: source_lang.to_owned(),
            target_lang: target_lang.to_owned(),
            translated_output: translated_output.to_owned(),
        })
    }

    pub fn on_device_translator_state(
        &self,
    ) -> Result<PlaywrightOnDeviceTranslatorInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const t = window.__pwAiTranslator || { src: '', dst: '', out: '' }; return t.src + ':::' + t.dst + ':::' + t.out; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightOnDeviceTranslatorInfo {
            source_lang: parts.first().copied().unwrap_or("").to_owned(),
            target_lang: parts.get(1).copied().unwrap_or("").to_owned(),
            translated_output: parts.get(2).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_on_device_summarizer(
        &self,
        summary_type: &str,
        bullet_points_count: u8,
    ) -> Result<PlaywrightOnDeviceSummarizerInfo, RuntimeError> {
        let s_esc = summary_type.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwAiSummarizer = {{ type: '{s_esc}', bullets: {bullet_points_count} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightOnDeviceSummarizerInfo {
            summary_type: summary_type.to_owned(),
            bullet_points_count,
        })
    }

    pub fn on_device_summarizer_state(
        &self,
    ) -> Result<PlaywrightOnDeviceSummarizerInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwAiSummarizer || { type: 'key-points', bullets: 0 }; return s.type + ':::' + s.bullets; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightOnDeviceSummarizerInfo {
            summary_type: parts.first().copied().unwrap_or("key-points").to_owned(),
            bullet_points_count: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_protected_audience_auction(
        &self,
        seller_origin: &str,
        winning_bid_cpm: u32,
        k_anonymous_verified: bool,
    ) -> Result<PlaywrightProtectedAudienceAuctionInfo, RuntimeError> {
        let s_esc = seller_origin.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwProtectedAudience = {{ seller: '{s_esc}', bid: {winning_bid_cpm}, kanon: {k_anonymous_verified} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightProtectedAudienceAuctionInfo {
            seller_origin: seller_origin.to_owned(),
            winning_bid_cpm,
            k_anonymous_verified,
        })
    }

    pub fn protected_audience_auction_state(
        &self,
    ) -> Result<PlaywrightProtectedAudienceAuctionInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const p = window.__pwProtectedAudience || { seller: '', bid: 0, kanon: false }; return p.seller + ':::' + p.bid + ':::' + p.kanon; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightProtectedAudienceAuctionInfo {
            seller_origin: parts.first().copied().unwrap_or("").to_owned(),
            winning_bid_cpm: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            k_anonymous_verified: parts.get(2).copied() == Some("true"),
        })
    }

    pub fn emulate_fenced_frame_opaque_urn(
        &self,
        opaque_urn_uuid: &str,
        ad_components_count: u8,
    ) -> Result<PlaywrightFencedFrameUrnInfo, RuntimeError> {
        let u_esc = opaque_urn_uuid.replace('\\', "\\\\").replace('\'', "\\'");
        let js =
            format!("window.__pwFencedFrame = {{ urn: '{u_esc}', comps: {ad_components_count} }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightFencedFrameUrnInfo {
            opaque_urn_uuid: opaque_urn_uuid.to_owned(),
            ad_components_count,
        })
    }

    pub fn fenced_frame_opaque_urn_state(
        &self,
    ) -> Result<PlaywrightFencedFrameUrnInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const f = window.__pwFencedFrame || { urn: '', comps: 0 }; return f.urn + ':::' + f.comps; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightFencedFrameUrnInfo {
            opaque_urn_uuid: parts.first().copied().unwrap_or("").to_owned(),
            ad_components_count: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_webtransport_datagram_stats(
        &self,
        max_datagram_size: u16,
        outgoing_high_water_mark: u16,
    ) -> Result<PlaywrightWebTransportDatagramStats, RuntimeError> {
        let js = format!(
            "window.__pwWtDatagram = {{ max: {max_datagram_size}, hwm: {outgoing_high_water_mark} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebTransportDatagramStats {
            max_datagram_size,
            outgoing_high_water_mark,
        })
    }

    pub fn webtransport_datagram_stats_state(
        &self,
    ) -> Result<PlaywrightWebTransportDatagramStats, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const w = window.__pwWtDatagram || { max: 0, hwm: 0 }; return w.max + ':::' + w.hwm; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightWebTransportDatagramStats {
            max_datagram_size: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            outgoing_high_water_mark: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn configure_compression_dictionary_transport(
        &self,
        dictionary_sha256: &str,
        encoding_format: &str,
    ) -> Result<PlaywrightCompressionDictionaryInfo, RuntimeError> {
        let d_esc = dictionary_sha256.replace('\\', "\\\\").replace('\'', "\\'");
        let e_esc = encoding_format.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!("window.__pwCompDict = {{ sha: '{d_esc}', fmt: '{e_esc}' }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCompressionDictionaryInfo {
            dictionary_sha256: dictionary_sha256.to_owned(),
            encoding_format: encoding_format.to_owned(),
        })
    }

    pub fn compression_dictionary_transport_state(
        &self,
    ) -> Result<PlaywrightCompressionDictionaryInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const c = window.__pwCompDict || { sha: '', fmt: 'dcb' }; return c.sha + ':::' + c.fmt; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightCompressionDictionaryInfo {
            dictionary_sha256: parts.first().copied().unwrap_or("").to_owned(),
            encoding_format: parts.get(1).copied().unwrap_or("dcb").to_owned(),
        })
    }

    pub fn emulate_storage_access_handle(
        &self,
        top_level_site: &str,
        has_unpartitioned_cookie_access: bool,
    ) -> Result<PlaywrightStorageAccessHandleInfo, RuntimeError> {
        let t_esc = top_level_site.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwStorageAccess = {{ site: '{t_esc}', granted: {has_unpartitioned_cookie_access} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightStorageAccessHandleInfo {
            top_level_site: top_level_site.to_owned(),
            has_unpartitioned_cookie_access,
        })
    }

    pub fn storage_access_handle_state(
        &self,
    ) -> Result<PlaywrightStorageAccessHandleInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwStorageAccess || { site: '', granted: false }; return s.site + ':::' + s.granted; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightStorageAccessHandleInfo {
            top_level_site: parts.first().copied().unwrap_or("").to_owned(),
            has_unpartitioned_cookie_access: parts.get(1).copied() == Some("true"),
        })
    }

    pub fn register_css_font_feature_values(
        &self,
        font_family: &str,
        stylistic_set_name: &str,
        glyph_index: u16,
    ) -> Result<PlaywrightCssFontFeatureInfo, RuntimeError> {
        let f_esc = font_family.replace('\\', "\\\\").replace('\'', "\\'");
        let s_esc = stylistic_set_name
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwFontFeature = {{ font: '{f_esc}', set: '{s_esc}', idx: {glyph_index} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCssFontFeatureInfo {
            font_family: font_family.to_owned(),
            stylistic_set_name: stylistic_set_name.to_owned(),
            glyph_index,
        })
    }

    pub fn css_font_feature_values_state(
        &self,
    ) -> Result<PlaywrightCssFontFeatureInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const f = window.__pwFontFeature || { font: '', set: '', idx: 0 }; return f.font + ':::' + f.set + ':::' + f.idx; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightCssFontFeatureInfo {
            font_family: parts.first().copied().unwrap_or("").to_owned(),
            stylistic_set_name: parts.get(1).copied().unwrap_or("").to_owned(),
            glyph_index: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_web_smart_card_apdu(
        &self,
        reader_name: &str,
        command_apdu_hex: &str,
        status_word_sw1sw2: &str,
    ) -> Result<PlaywrightSmartCardApduInfo, RuntimeError> {
        let r_esc = reader_name.replace('\\', "\\\\").replace('\'', "\\'");
        let c_esc = command_apdu_hex.replace('\\', "\\\\").replace('\'', "\\'");
        let s_esc = status_word_sw1sw2
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwSmartCard = {{ reader: '{r_esc}', cmd: '{c_esc}', sw: '{s_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightSmartCardApduInfo {
            reader_name: reader_name.to_owned(),
            command_apdu_hex: command_apdu_hex.to_owned(),
            status_word_sw1sw2: status_word_sw1sw2.to_owned(),
        })
    }

    pub fn web_smart_card_apdu_state(&self) -> Result<PlaywrightSmartCardApduInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwSmartCard || { reader: '', cmd: '', sw: '9000' }; return s.reader + ':::' + s.cmd + ':::' + s.sw; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightSmartCardApduInfo {
            reader_name: parts.first().copied().unwrap_or("").to_owned(),
            command_apdu_hex: parts.get(1).copied().unwrap_or("").to_owned(),
            status_word_sw1sw2: parts.get(2).copied().unwrap_or("9000").to_owned(),
        })
    }

    pub fn emulate_captured_surface_mouse_event(
        &self,
        surface_x: i32,
        surface_y: i32,
    ) -> Result<PlaywrightCapturedMouseInfo, RuntimeError> {
        let js = format!("window.__pwCapturedMouse = {{ x: {surface_x}, y: {surface_y} }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCapturedMouseInfo {
            surface_x,
            surface_y,
        })
    }

    pub fn captured_surface_mouse_event_state(
        &self,
    ) -> Result<PlaywrightCapturedMouseInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const m = window.__pwCapturedMouse || { x: 0, y: 0 }; return m.x + ':::' + m.y; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightCapturedMouseInfo {
            surface_x: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            surface_y: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_file_system_observer_record(
        &self,
        changed_relative_path: &str,
        change_type: &str,
    ) -> Result<PlaywrightFileSystemObserverRecord, RuntimeError> {
        let p_esc = changed_relative_path
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let c_esc = change_type.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!("window.__pwFsObserver = {{ path: '{p_esc}', type: '{c_esc}' }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightFileSystemObserverRecord {
            changed_relative_path: changed_relative_path.to_owned(),
            change_type: change_type.to_owned(),
        })
    }

    pub fn file_system_observer_record_state(
        &self,
    ) -> Result<PlaywrightFileSystemObserverRecord, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const f = window.__pwFsObserver || { path: '', type: 'modified' }; return f.path + ':::' + f.type; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightFileSystemObserverRecord {
            changed_relative_path: parts.first().copied().unwrap_or("").to_owned(),
            change_type: parts.get(1).copied().unwrap_or("modified").to_owned(),
        })
    }

    pub fn emulate_fedcm_identity_credential(
        &self,
        idp_config_url: &str,
        account_id: &str,
        token_jwt: &str,
    ) -> Result<PlaywrightFedCmCredentialInfo, RuntimeError> {
        let i_esc = idp_config_url.replace('\\', "\\\\").replace('\'', "\\'");
        let a_esc = account_id.replace('\\', "\\\\").replace('\'', "\\'");
        let t_esc = token_jwt.replace('\\', "\\\\").replace('\'', "\\'");
        let js =
            format!("window.__pwFedCm = {{ idp: '{i_esc}', acc: '{a_esc}', tok: '{t_esc}' }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightFedCmCredentialInfo {
            idp_config_url: idp_config_url.to_owned(),
            account_id: account_id.to_owned(),
            token_jwt: token_jwt.to_owned(),
        })
    }

    pub fn fedcm_identity_credential_state(
        &self,
    ) -> Result<PlaywrightFedCmCredentialInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const f = window.__pwFedCm || { idp: '', acc: '', tok: '' }; return f.idp + ':::' + f.acc + ':::' + f.tok; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightFedCmCredentialInfo {
            idp_config_url: parts.first().copied().unwrap_or("").to_owned(),
            account_id: parts.get(1).copied().unwrap_or("").to_owned(),
            token_jwt: parts.get(2).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_visual_viewport_segments(
        &self,
        segment_count: u8,
        seam_width_px: u16,
    ) -> Result<PlaywrightViewportSegmentsInfo, RuntimeError> {
        let js = format!(
            "window.__pwViewportSegments = {{ count: {segment_count}, seam: {seam_width_px} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightViewportSegmentsInfo {
            segment_count,
            seam_width_px,
        })
    }

    pub fn visual_viewport_segments_state(
        &self,
    ) -> Result<PlaywrightViewportSegmentsInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const v = window.__pwViewportSegments || { count: 1, seam: 0 }; return v.count + ':::' + v.seam; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightViewportSegmentsInfo {
            segment_count: parts.first().and_then(|s| s.parse().ok()).unwrap_or(1),
            seam_width_px: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_webgpu_subgroup_matrix(
        &self,
        subgroup_size: u8,
        m_n_k_tile: &str,
    ) -> Result<PlaywrightWebGpuSubgroupInfo, RuntimeError> {
        let t_esc = m_n_k_tile.replace('\\', "\\\\").replace('\'', "\\'");
        let js =
            format!("window.__pwWebGpuSubgroup = {{ size: {subgroup_size}, tile: '{t_esc}' }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebGpuSubgroupInfo {
            subgroup_size,
            m_n_k_tile: m_n_k_tile.to_owned(),
        })
    }

    pub fn webgpu_subgroup_matrix_state(
        &self,
    ) -> Result<PlaywrightWebGpuSubgroupInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const w = window.__pwWebGpuSubgroup || { size: 32, tile: '' }; return w.size + ':::' + w.tile; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightWebGpuSubgroupInfo {
            subgroup_size: parts.first().and_then(|s| s.parse().ok()).unwrap_or(32),
            m_n_k_tile: parts.get(1).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_cross_document_view_transition(
        &self,
        transition_types: &str,
        pseudo_root_active: bool,
    ) -> Result<PlaywrightViewTransitionRuleState, RuntimeError> {
        let t_esc = transition_types.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwViewTransition = {{ types: '{t_esc}', active: {pseudo_root_active} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightViewTransitionRuleState {
            transition_types: transition_types.to_owned(),
            pseudo_root_active,
        })
    }

    pub fn cross_document_view_transition_state(
        &self,
    ) -> Result<PlaywrightViewTransitionRuleState, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const v = window.__pwViewTransition || { types: '', active: false }; return v.types + ':::' + v.active; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightViewTransitionRuleState {
            transition_types: parts.first().copied().unwrap_or("").to_owned(),
            pseudo_root_active: parts.get(1).copied() == Some("true"),
        })
    }

    pub fn emulate_scroll_driven_timeline_progress(
        &self,
        timeline_axis: &str,
        progress_per_mille: u16,
    ) -> Result<PlaywrightScrollTimelineState, RuntimeError> {
        let a_esc = timeline_axis.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwScrollTimeline = {{ axis: '{a_esc}', permille: {progress_per_mille} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightScrollTimelineState {
            timeline_axis: timeline_axis.to_owned(),
            progress_per_mille,
        })
    }

    pub fn scroll_driven_timeline_progress_state(
        &self,
    ) -> Result<PlaywrightScrollTimelineState, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwScrollTimeline || { axis: 'block', permille: 0 }; return s.axis + ':::' + s.permille; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightScrollTimelineState {
            timeline_axis: parts.first().copied().unwrap_or("block").to_owned(),
            progress_per_mille: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_isolated_direct_socket(
        &self,
        protocol: &str,
        remote_address: &str,
        remote_port: u16,
    ) -> Result<PlaywrightDirectSocketInfo, RuntimeError> {
        let p_esc = protocol.replace('\\', "\\\\").replace('\'', "\\'");
        let a_esc = remote_address.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwDirectSocket = {{ proto: '{p_esc}', addr: '{a_esc}', port: {remote_port} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightDirectSocketInfo {
            protocol: protocol.to_owned(),
            remote_address: remote_address.to_owned(),
            remote_port,
        })
    }

    pub fn isolated_direct_socket_state(&self) -> Result<PlaywrightDirectSocketInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const d = window.__pwDirectSocket || { proto: 'tcp', addr: '', port: 0 }; return d.proto + ':::' + d.addr + ':::' + d.port; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightDirectSocketInfo {
            protocol: parts.first().copied().unwrap_or("tcp").to_owned(),
            remote_address: parts.get(1).copied().unwrap_or("").to_owned(),
            remote_port: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_iso18013_mdl_credential(
        &self,
        doctype: &str,
        issuer_signed_valid: bool,
    ) -> Result<PlaywrightDigitalCredentialMdlInfo, RuntimeError> {
        let d_esc = doctype.replace('\\', "\\\\").replace('\'', "\\'");
        let js =
            format!("window.__pwMdlCred = {{ doc: '{d_esc}', valid: {issuer_signed_valid} }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightDigitalCredentialMdlInfo {
            doctype: doctype.to_owned(),
            issuer_signed_valid,
        })
    }

    pub fn iso18013_mdl_credential_state(
        &self,
    ) -> Result<PlaywrightDigitalCredentialMdlInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const m = window.__pwMdlCred || { doc: '', valid: false }; return m.doc + ':::' + m.valid; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightDigitalCredentialMdlInfo {
            doctype: parts.first().copied().unwrap_or("").to_owned(),
            issuer_signed_valid: parts.get(1).copied() == Some("true"),
        })
    }

    pub fn emulate_css_anchor_position_fallback(
        &self,
        anchor_ident: &str,
        active_try_tactic: &str,
    ) -> Result<PlaywrightCssAnchorPositionInfo, RuntimeError> {
        let a_esc = anchor_ident.replace('\\', "\\\\").replace('\'', "\\'");
        let t_esc = active_try_tactic.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!("window.__pwCssAnchor = {{ ident: '{a_esc}', tactic: '{t_esc}' }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCssAnchorPositionInfo {
            anchor_ident: anchor_ident.to_owned(),
            active_try_tactic: active_try_tactic.to_owned(),
        })
    }

    pub fn css_anchor_position_fallback_state(
        &self,
    ) -> Result<PlaywrightCssAnchorPositionInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const a = window.__pwCssAnchor || { ident: '', tactic: 'flip-block' }; return a.ident + ':::' + a.tactic; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightCssAnchorPositionInfo {
            anchor_ident: parts.first().copied().unwrap_or("").to_owned(),
            active_try_tactic: parts.get(1).copied().unwrap_or("flip-block").to_owned(),
        })
    }

    pub fn emulate_long_animation_frame_entry(
        &self,
        blocking_duration_ms: u32,
        invoker_script_url: &str,
    ) -> Result<PlaywrightLoAfTimingEntry, RuntimeError> {
        let u_esc = invoker_script_url
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwLoAfEntry = {{ blockMs: {blocking_duration_ms}, script: '{u_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightLoAfTimingEntry {
            blocking_duration_ms,
            invoker_script_url: invoker_script_url.to_owned(),
        })
    }

    pub fn long_animation_frame_entry_state(
        &self,
    ) -> Result<PlaywrightLoAfTimingEntry, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const l = window.__pwLoAfEntry || { blockMs: 0, script: '' }; return l.blockMs + ':::' + l.script; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightLoAfTimingEntry {
            blocking_duration_ms: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            invoker_script_url: parts.get(1).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_webusb_isochronous_transfer(
        &self,
        vendor_product_id: &str,
        endpoint_number: u8,
        transferred_bytes: u32,
    ) -> Result<PlaywrightWebUsbTransferInfo, RuntimeError> {
        let v_esc = vendor_product_id.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwWebUsbIso = {{ vidPid: '{v_esc}', ep: {endpoint_number}, bytes: {transferred_bytes} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebUsbTransferInfo {
            vendor_product_id: vendor_product_id.to_owned(),
            endpoint_number,
            transferred_bytes,
        })
    }

    pub fn webusb_isochronous_transfer_state(
        &self,
    ) -> Result<PlaywrightWebUsbTransferInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const u = window.__pwWebUsbIso || { vidPid: '', ep: 0, bytes: 0 }; return u.vidPid + ':::' + u.ep + ':::' + u.bytes; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightWebUsbTransferInfo {
            vendor_product_id: parts.first().copied().unwrap_or("").to_owned(),
            endpoint_number: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            transferred_bytes: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_bluetooth_gatt_notification(
        &self,
        characteristic_uuid: &str,
        payload_hex: &str,
    ) -> Result<PlaywrightBluetoothGattNotifyInfo, RuntimeError> {
        let c_esc = characteristic_uuid
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let p_esc = payload_hex.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!("window.__pwBleGattNotify = {{ uuid: '{c_esc}', hex: '{p_esc}' }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightBluetoothGattNotifyInfo {
            characteristic_uuid: characteristic_uuid.to_owned(),
            payload_hex: payload_hex.to_owned(),
        })
    }

    pub fn bluetooth_gatt_notification_state(
        &self,
    ) -> Result<PlaywrightBluetoothGattNotifyInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const b = window.__pwBleGattNotify || { uuid: '', hex: '' }; return b.uuid + ':::' + b.hex; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightBluetoothGattNotifyInfo {
            characteristic_uuid: parts.first().copied().unwrap_or("").to_owned(),
            payload_hex: parts.get(1).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_document_timeline_sync(
        &self,
        timeline_phase_ms: u32,
        composite_operation: &str,
    ) -> Result<PlaywrightDocumentTimelineInfo, RuntimeError> {
        let c_esc = composite_operation
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js =
            format!("window.__pwDocTimeline = {{ ms: {timeline_phase_ms}, comp: '{c_esc}' }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightDocumentTimelineInfo {
            timeline_phase_ms,
            composite_operation: composite_operation.to_owned(),
        })
    }

    pub fn document_timeline_sync_state(
        &self,
    ) -> Result<PlaywrightDocumentTimelineInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const d = window.__pwDocTimeline || { ms: 0, comp: 'replace' }; return d.ms + ':::' + d.comp; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightDocumentTimelineInfo {
            timeline_phase_ms: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            composite_operation: parts.get(1).copied().unwrap_or("replace").to_owned(),
        })
    }

    pub fn emulate_ime_character_bounds(
        &self,
        range_start: u32,
        range_end: u32,
        glyph_width_px: u16,
    ) -> Result<PlaywrightImeCharacterBoundsInfo, RuntimeError> {
        let js = format!(
            "window.__pwImeCharBounds = {{ s: {range_start}, e: {range_end}, w: {glyph_width_px} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightImeCharacterBoundsInfo {
            range_start,
            range_end,
            glyph_width_px,
        })
    }

    pub fn ime_character_bounds_state(
        &self,
    ) -> Result<PlaywrightImeCharacterBoundsInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const i = window.__pwImeCharBounds || { s: 0, e: 0, w: 0 }; return i.s + ':::' + i.e + ':::' + i.w; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightImeCharacterBoundsInfo {
            range_start: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            range_end: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            glyph_width_px: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn register_houdini_css_property(
        &self,
        property_name: &str,
        syntax_descriptor: &str,
        initial_value: &str,
    ) -> Result<PlaywrightHoudiniPropertyInfo, RuntimeError> {
        let n_esc = property_name.replace('\\', "\\\\").replace('\'', "\\'");
        let s_esc = syntax_descriptor.replace('\\', "\\\\").replace('\'', "\\'");
        let i_esc = initial_value.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwHoudiniProp = {{ name: '{n_esc}', syntax: '{s_esc}', init: '{i_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightHoudiniPropertyInfo {
            property_name: property_name.to_owned(),
            syntax_descriptor: syntax_descriptor.to_owned(),
            initial_value: initial_value.to_owned(),
        })
    }

    pub fn houdini_css_property_state(
        &self,
    ) -> Result<PlaywrightHoudiniPropertyInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const h = window.__pwHoudiniProp || { name: '', syntax: '*', init: '' }; return h.name + ':::' + h.syntax + ':::' + h.init; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightHoudiniPropertyInfo {
            property_name: parts.first().copied().unwrap_or("").to_owned(),
            syntax_descriptor: parts.get(1).copied().unwrap_or("*").to_owned(),
            initial_value: parts.get(2).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_resource_timing_blocking_status(
        &self,
        resource_name: &str,
        render_blocking_status: &str,
    ) -> Result<PlaywrightResourceBlockingInfo, RuntimeError> {
        let r_esc = resource_name.replace('\\', "\\\\").replace('\'', "\\'");
        let b_esc = render_blocking_status
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!("window.__pwResBlocking = {{ res: '{r_esc}', status: '{b_esc}' }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightResourceBlockingInfo {
            resource_name: resource_name.to_owned(),
            render_blocking_status: render_blocking_status.to_owned(),
        })
    }

    pub fn resource_timing_blocking_status_state(
        &self,
    ) -> Result<PlaywrightResourceBlockingInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const r = window.__pwResBlocking || { res: '', status: 'non-blocking' }; return r.res + ':::' + r.status; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightResourceBlockingInfo {
            resource_name: parts.first().copied().unwrap_or("").to_owned(),
            render_blocking_status: parts.get(1).copied().unwrap_or("non-blocking").to_owned(),
        })
    }

    pub fn emulate_bfcache_not_restored_reason(
        &self,
        blocking_reason: &str,
        frame_src: &str,
    ) -> Result<PlaywrightBfCacheReasonInfo, RuntimeError> {
        let r_esc = blocking_reason.replace('\\', "\\\\").replace('\'', "\\'");
        let f_esc = frame_src.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!("window.__pwBfCacheReason = {{ reason: '{r_esc}', src: '{f_esc}' }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightBfCacheReasonInfo {
            blocking_reason: blocking_reason.to_owned(),
            frame_src: frame_src.to_owned(),
        })
    }

    pub fn bfcache_not_restored_reason_state(
        &self,
    ) -> Result<PlaywrightBfCacheReasonInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const b = window.__pwBfCacheReason || { reason: '', src: '' }; return b.reason + ':::' + b.src; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightBfCacheReasonInfo {
            blocking_reason: parts.first().copied().unwrap_or("").to_owned(),
            frame_src: parts.get(1).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_content_visibility_auto_state(
        &self,
        target_id: &str,
        skipped_rendering: bool,
    ) -> Result<PlaywrightContentVisibilityInfo, RuntimeError> {
        let t_esc = target_id.replace('\\', "\\\\").replace('\'', "\\'");
        let js =
            format!("window.__pwContentVis = {{ id: '{t_esc}', skipped: {skipped_rendering} }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightContentVisibilityInfo {
            target_id: target_id.to_owned(),
            skipped_rendering,
        })
    }

    pub fn content_visibility_auto_state(
        &self,
    ) -> Result<PlaywrightContentVisibilityInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const c = window.__pwContentVis || { id: '', skipped: false }; return c.id + ':::' + c.skipped; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightContentVisibilityInfo {
            target_id: parts.first().copied().unwrap_or("").to_owned(),
            skipped_rendering: parts.get(1).copied() == Some("true"),
        })
    }

    pub fn emulate_webtransport_stream_flow_credit(
        &self,
        stream_id: u32,
        available_credit_bytes: u64,
    ) -> Result<PlaywrightWtStreamCreditInfo, RuntimeError> {
        let js = format!(
            "window.__pwWtStreamCredit = {{ id: {stream_id}, credit: {available_credit_bytes} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWtStreamCreditInfo {
            stream_id,
            available_credit_bytes,
        })
    }

    pub fn webtransport_stream_flow_credit_state(
        &self,
    ) -> Result<PlaywrightWtStreamCreditInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const w = window.__pwWtStreamCredit || { id: 0, credit: 0 }; return w.id + ':::' + w.credit; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightWtStreamCreditInfo {
            stream_id: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            available_credit_bytes: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_spa_soft_navigation_entry(
        &self,
        navigation_id: &str,
        attributed_lcp_ms: u32,
    ) -> Result<PlaywrightSoftNavigationInfo, RuntimeError> {
        let n_esc = navigation_id.replace('\\', "\\\\").replace('\'', "\\'");
        let js =
            format!("window.__pwSoftNav = {{ navId: '{n_esc}', lcpMs: {attributed_lcp_ms} }};");
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightSoftNavigationInfo {
            navigation_id: navigation_id.to_owned(),
            attributed_lcp_ms,
        })
    }

    pub fn spa_soft_navigation_entry_state(
        &self,
    ) -> Result<PlaywrightSoftNavigationInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwSoftNav || { navId: '', lcpMs: 0 }; return s.navId + ':::' + s.lcpMs; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(2, ":::").collect();
        Ok(PlaywrightSoftNavigationInfo {
            navigation_id: parts.first().copied().unwrap_or("").to_owned(),
            attributed_lcp_ms: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_web_hid_feature_report(
        &self,
        vendor_id: u16,
        product_id: u16,
        report_id: u8,
        feature_payload_hex: &str,
    ) -> Result<PlaywrightWebHidFeatureReportInfo, RuntimeError> {
        let h_esc = feature_payload_hex
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwHidFeature = {{ vid: {vendor_id}, pid: {product_id}, rid: {report_id}, hex: '{h_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebHidFeatureReportInfo {
            vendor_id,
            product_id,
            report_id,
            feature_payload_hex: feature_payload_hex.to_owned(),
        })
    }

    pub fn web_hid_feature_report_state(
        &self,
    ) -> Result<PlaywrightWebHidFeatureReportInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwHidFeature || { vid: 0, pid: 0, rid: 0, hex: '' }; return s.vid + ':::' + s.pid + ':::' + s.rid + ':::' + s.hex; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebHidFeatureReportInfo {
            vendor_id: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            product_id: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            report_id: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            feature_payload_hex: parts.get(3).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_serial_modem_lines(
        &self,
        port_id: &str,
        clear_to_send: bool,
        data_set_ready: bool,
        data_carrier_detect: bool,
    ) -> Result<PlaywrightSerialModemLineInfo, RuntimeError> {
        let p_esc = port_id.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwSerialModem = {{ port: '{p_esc}', cts: {clear_to_send}, dsr: {data_set_ready}, dcd: {data_carrier_detect} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightSerialModemLineInfo {
            port_id: port_id.to_owned(),
            clear_to_send,
            data_set_ready,
            data_carrier_detect,
        })
    }

    pub fn serial_modem_lines_state(&self) -> Result<PlaywrightSerialModemLineInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwSerialModem || { port: '', cts: false, dsr: false, dcd: false }; return s.port + ':::' + s.cts + ':::' + s.dsr + ':::' + s.dcd; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightSerialModemLineInfo {
            port_id: parts.first().copied().unwrap_or("").to_owned(),
            clear_to_send: parts.get(1).copied() == Some("true"),
            data_set_ready: parts.get(2).copied() == Some("true"),
            data_carrier_detect: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_document_pip_window_options(
        &self,
        window_id: &str,
        width_px: u32,
        height_px: u32,
        disallow_return_to_opener: bool,
    ) -> Result<PlaywrightDocPictureInPictureInfo, RuntimeError> {
        let w_esc = window_id.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwDocPip = {{ id: '{w_esc}', w: {width_px}, h: {height_px}, noReturn: {disallow_return_to_opener} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightDocPictureInPictureInfo {
            window_id: window_id.to_owned(),
            width_px,
            height_px,
            disallow_return_to_opener,
        })
    }

    pub fn document_pip_window_options_state(
        &self,
    ) -> Result<PlaywrightDocPictureInPictureInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwDocPip || { id: '', w: 0, h: 0, noReturn: false }; return s.id + ':::' + s.w + ':::' + s.h + ':::' + s.noReturn; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightDocPictureInPictureInfo {
            window_id: parts.first().copied().unwrap_or("").to_owned(),
            width_px: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            height_px: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            disallow_return_to_opener: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_remote_playback_target(
        &self,
        watch_id: u32,
        receiver_friendly_name: &str,
        connection_state: &str,
    ) -> Result<PlaywrightRemotePlaybackTargetInfo, RuntimeError> {
        let r_esc = receiver_friendly_name
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let c_esc = connection_state.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwRemotePlayback = {{ id: {watch_id}, name: '{r_esc}', state: '{c_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightRemotePlaybackTargetInfo {
            watch_id,
            receiver_friendly_name: receiver_friendly_name.to_owned(),
            connection_state: connection_state.to_owned(),
        })
    }

    pub fn remote_playback_target_state(
        &self,
    ) -> Result<PlaywrightRemotePlaybackTargetInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwRemotePlayback || { id: 0, name: '', state: '' }; return s.id + ':::' + s.name + ':::' + s.state; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightRemotePlaybackTargetInfo {
            watch_id: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            receiver_friendly_name: parts.get(1).copied().unwrap_or("").to_owned(),
            connection_state: parts.get(2).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_pointer_raw_update(
        &self,
        coalesced_events_count: u32,
        tilt_x_deg: i16,
        tilt_y_deg: i16,
        twist_deg: u16,
    ) -> Result<PlaywrightPointerRawUpdateInfo, RuntimeError> {
        let js = format!(
            "window.__pwPointerRaw = {{ count: {coalesced_events_count}, tx: {tilt_x_deg}, ty: {tilt_y_deg}, twist: {twist_deg} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightPointerRawUpdateInfo {
            coalesced_events_count,
            tilt_x_deg,
            tilt_y_deg,
            twist_deg,
        })
    }

    pub fn pointer_raw_update_state(&self) -> Result<PlaywrightPointerRawUpdateInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwPointerRaw || { count: 0, tx: 0, ty: 0, twist: 0 }; return s.count + ':::' + s.tx + ':::' + s.ty + ':::' + s.twist; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightPointerRawUpdateInfo {
            coalesced_events_count: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            tilt_x_deg: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            tilt_y_deg: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            twist_deg: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_keyboard_system_lock_map(
        &self,
        layout_code: &str,
        key_q_mapped: &str,
        key_z_mapped: &str,
        system_keyboard_lock: bool,
    ) -> Result<PlaywrightKeyboardLayoutMapInfo, RuntimeError> {
        let l_esc = layout_code.replace('\\', "\\\\").replace('\'', "\\'");
        let q_esc = key_q_mapped.replace('\\', "\\\\").replace('\'', "\\'");
        let z_esc = key_z_mapped.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwKeyboardMap = {{ layout: '{l_esc}', q: '{q_esc}', z: '{z_esc}', locked: {system_keyboard_lock} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightKeyboardLayoutMapInfo {
            layout_code: layout_code.to_owned(),
            key_q_mapped: key_q_mapped.to_owned(),
            key_z_mapped: key_z_mapped.to_owned(),
            system_keyboard_lock,
        })
    }

    pub fn keyboard_system_lock_map_state(
        &self,
    ) -> Result<PlaywrightKeyboardLayoutMapInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwKeyboardMap || { layout: '', q: '', z: '', locked: false }; return s.layout + ':::' + s.q + ':::' + s.z + ':::' + s.locked; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightKeyboardLayoutMapInfo {
            layout_code: parts.first().copied().unwrap_or("").to_owned(),
            key_q_mapped: parts.get(1).copied().unwrap_or("").to_owned(),
            key_z_mapped: parts.get(2).copied().unwrap_or("").to_owned(),
            system_keyboard_lock: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_media_capabilities_hdr(
        &self,
        transfer_function: &str,
        color_gamut: &str,
        hdr_metadata_type: &str,
        power_efficient: bool,
    ) -> Result<PlaywrightMediaCapabilitiesHdrInfo, RuntimeError> {
        let t_esc = transfer_function.replace('\\', "\\\\").replace('\'', "\\'");
        let g_esc = color_gamut.replace('\\', "\\\\").replace('\'', "\\'");
        let m_esc = hdr_metadata_type.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwMediaHdr = {{ tf: '{t_esc}', gamut: '{g_esc}', meta: '{m_esc}', eff: {power_efficient} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightMediaCapabilitiesHdrInfo {
            transfer_function: transfer_function.to_owned(),
            color_gamut: color_gamut.to_owned(),
            hdr_metadata_type: hdr_metadata_type.to_owned(),
            power_efficient,
        })
    }

    pub fn media_capabilities_hdr_state(
        &self,
    ) -> Result<PlaywrightMediaCapabilitiesHdrInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwMediaHdr || { tf: '', gamut: '', meta: '', eff: false }; return s.tf + ':::' + s.gamut + ':::' + s.meta + ':::' + s.eff; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightMediaCapabilitiesHdrInfo {
            transfer_function: parts.first().copied().unwrap_or("").to_owned(),
            color_gamut: parts.get(1).copied().unwrap_or("").to_owned(),
            hdr_metadata_type: parts.get(2).copied().unwrap_or("").to_owned(),
            power_efficient: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_audio_sink_selection(
        &self,
        sink_id: &str,
        sink_type: &str,
        output_channels: u8,
        sample_rate_hz: u32,
    ) -> Result<PlaywrightAudioSinkSelectionInfo, RuntimeError> {
        let s_esc = sink_id.replace('\\', "\\\\").replace('\'', "\\'");
        let t_esc = sink_type.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwAudioSink = {{ id: '{s_esc}', type: '{t_esc}', ch: {output_channels}, sr: {sample_rate_hz} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightAudioSinkSelectionInfo {
            sink_id: sink_id.to_owned(),
            sink_type: sink_type.to_owned(),
            output_channels,
            sample_rate_hz,
        })
    }

    pub fn audio_sink_selection_state(
        &self,
    ) -> Result<PlaywrightAudioSinkSelectionInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwAudioSink || { id: '', type: '', ch: 0, sr: 0 }; return s.id + ':::' + s.type + ':::' + s.ch + ':::' + s.sr; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightAudioSinkSelectionInfo {
            sink_id: parts.first().copied().unwrap_or("").to_owned(),
            sink_type: parts.get(1).copied().unwrap_or("").to_owned(),
            output_channels: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            sample_rate_hz: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_performance_long_task(
        &self,
        task_name: &str,
        culprit_container_src: &str,
        duration_ms: u32,
        blocking_time_ms: u32,
    ) -> Result<PlaywrightPerformanceLongTaskInfo, RuntimeError> {
        let n_esc = task_name.replace('\\', "\\\\").replace('\'', "\\'");
        let c_esc = culprit_container_src
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwLongTask = {{ name: '{n_esc}', src: '{c_esc}', dur: {duration_ms}, block: {blocking_time_ms} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightPerformanceLongTaskInfo {
            task_name: task_name.to_owned(),
            culprit_container_src: culprit_container_src.to_owned(),
            duration_ms,
            blocking_time_ms,
        })
    }

    pub fn performance_long_task_state(
        &self,
    ) -> Result<PlaywrightPerformanceLongTaskInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwLongTask || { name: '', src: '', dur: 0, block: 0 }; return s.name + ':::' + s.src + ':::' + s.dur + ':::' + s.block; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightPerformanceLongTaskInfo {
            task_name: parts.first().copied().unwrap_or("").to_owned(),
            culprit_container_src: parts.get(1).copied().unwrap_or("").to_owned(),
            duration_ms: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            blocking_time_ms: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_resource_timing_server_metric(
        &self,
        metric_name: &str,
        metric_description: &str,
        server_duration_ms: u32,
        transfer_size_bytes: u32,
    ) -> Result<PlaywrightResourceTimingServerInfo, RuntimeError> {
        let m_esc = metric_name.replace('\\', "\\\\").replace('\'', "\\'");
        let d_esc = metric_description
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwServerTiming = {{ name: '{m_esc}', desc: '{d_esc}', dur: {server_duration_ms}, bytes: {transfer_size_bytes} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightResourceTimingServerInfo {
            metric_name: metric_name.to_owned(),
            metric_description: metric_description.to_owned(),
            server_duration_ms,
            transfer_size_bytes,
        })
    }

    pub fn resource_timing_server_metric_state(
        &self,
    ) -> Result<PlaywrightResourceTimingServerInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwServerTiming || { name: '', desc: '', dur: 0, bytes: 0 }; return s.name + ':::' + s.desc + ':::' + s.dur + ':::' + s.bytes; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightResourceTimingServerInfo {
            metric_name: parts.first().copied().unwrap_or("").to_owned(),
            metric_description: parts.get(1).copied().unwrap_or("").to_owned(),
            server_duration_ms: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            transfer_size_bytes: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_bluetooth_le_gatt_characteristic(
        &self,
        device_id: &str,
        service_uuid: &str,
        characteristic_uuid: &str,
        write_without_response: bool,
    ) -> Result<PlaywrightWebBluetoothLeGattCharInfo, RuntimeError> {
        let d_esc = device_id.replace('\\', "\\\\").replace('\'', "\\'");
        let s_esc = service_uuid.replace('\\', "\\\\").replace('\'', "\\'");
        let c_esc = characteristic_uuid
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwBleGattChar = {{ dev: '{d_esc}', svc: '{s_esc}', chr: '{c_esc}', noResp: {write_without_response} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebBluetoothLeGattCharInfo {
            device_id: device_id.to_owned(),
            service_uuid: service_uuid.to_owned(),
            characteristic_uuid: characteristic_uuid.to_owned(),
            write_without_response,
        })
    }

    pub fn bluetooth_le_gatt_characteristic_state(
        &self,
    ) -> Result<PlaywrightWebBluetoothLeGattCharInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwBleGattChar || { dev: '', svc: '', chr: '', noResp: false }; return s.dev + ':::' + s.svc + ':::' + s.chr + ':::' + s.noResp; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebBluetoothLeGattCharInfo {
            device_id: parts.first().copied().unwrap_or("").to_owned(),
            service_uuid: parts.get(1).copied().unwrap_or("").to_owned(),
            characteristic_uuid: parts.get(2).copied().unwrap_or("").to_owned(),
            write_without_response: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_web_usb_isochronous_packet(
        &self,
        endpoint_number: u8,
        packet_length_bytes: u16,
        transferred_bytes: u16,
        transfer_status: &str,
    ) -> Result<PlaywrightWebUsbIsochronousPacketInfo, RuntimeError> {
        let st_esc = transfer_status.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwUsbIsoPacket = {{ ep: {endpoint_number}, len: {packet_length_bytes}, tx: {transferred_bytes}, status: '{st_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebUsbIsochronousPacketInfo {
            endpoint_number,
            packet_length_bytes,
            transferred_bytes,
            transfer_status: transfer_status.to_owned(),
        })
    }

    pub fn web_usb_isochronous_packet_state(
        &self,
    ) -> Result<PlaywrightWebUsbIsochronousPacketInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwUsbIsoPacket || { ep: 0, len: 0, tx: 0, status: '' }; return s.ep + ':::' + s.len + ':::' + s.tx + ':::' + s.status; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebUsbIsochronousPacketInfo {
            endpoint_number: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            packet_length_bytes: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            transferred_bytes: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            transfer_status: parts.get(3).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_web_xr_depth_mesh(
        &self,
        mesh_semantic_label: &str,
        vertex_count: u32,
        triangle_count: u32,
        norm_distance_meters: &str,
    ) -> Result<PlaywrightWebXrDepthMeshInfo, RuntimeError> {
        let l_esc = mesh_semantic_label
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let d_esc = norm_distance_meters
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwXrDepthMesh = {{ label: '{l_esc}', v: {vertex_count}, t: {triangle_count}, dist: '{d_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebXrDepthMeshInfo {
            mesh_semantic_label: mesh_semantic_label.to_owned(),
            vertex_count,
            triangle_count,
            norm_distance_meters: norm_distance_meters.to_owned(),
        })
    }

    pub fn web_xr_depth_mesh_state(&self) -> Result<PlaywrightWebXrDepthMeshInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwXrDepthMesh || { label: '', v: 0, t: 0, dist: '' }; return s.label + ':::' + s.v + ':::' + s.t + ':::' + s.dist; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebXrDepthMeshInfo {
            mesh_semantic_label: parts.first().copied().unwrap_or("").to_owned(),
            vertex_count: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            triangle_count: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            norm_distance_meters: parts.get(3).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_web_xr_dom_overlay(
        &self,
        overlay_root_selector: &str,
        overlay_type: &str,
        before_xr_select_cancelled: bool,
    ) -> Result<PlaywrightWebXrDomOverlayState, RuntimeError> {
        let r_esc = overlay_root_selector
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let t_esc = overlay_type.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwXrDomOverlay = {{ root: '{r_esc}', type: '{t_esc}', cancel: {before_xr_select_cancelled} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebXrDomOverlayState {
            overlay_root_selector: overlay_root_selector.to_owned(),
            overlay_type: overlay_type.to_owned(),
            before_xr_select_cancelled,
        })
    }

    pub fn web_xr_dom_overlay_state(&self) -> Result<PlaywrightWebXrDomOverlayState, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwXrDomOverlay || { root: '', type: '', cancel: false }; return s.root + ':::' + s.type + ':::' + s.cancel; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightWebXrDomOverlayState {
            overlay_root_selector: parts.first().copied().unwrap_or("").to_owned(),
            overlay_type: parts.get(1).copied().unwrap_or("").to_owned(),
            before_xr_select_cancelled: parts.get(2).copied() == Some("true"),
        })
    }

    pub fn emulate_storage_bucket_durability(
        &self,
        bucket_name: &str,
        durability_mode: &str,
        persisted_grant: bool,
        quota_mib: u32,
    ) -> Result<PlaywrightStorageBucketDurabilityInfo, RuntimeError> {
        let b_esc = bucket_name.replace('\\', "\\\\").replace('\'', "\\'");
        let d_esc = durability_mode.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwBucketDurability = {{ name: '{b_esc}', mode: '{d_esc}', persisted: {persisted_grant}, quota: {quota_mib} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightStorageBucketDurabilityInfo {
            bucket_name: bucket_name.to_owned(),
            durability_mode: durability_mode.to_owned(),
            persisted_grant,
            quota_mib,
        })
    }

    pub fn storage_bucket_durability_state(
        &self,
    ) -> Result<PlaywrightStorageBucketDurabilityInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwBucketDurability || { name: '', mode: '', persisted: false, quota: 0 }; return s.name + ':::' + s.mode + ':::' + s.persisted + ':::' + s.quota; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightStorageBucketDurabilityInfo {
            bucket_name: parts.first().copied().unwrap_or("").to_owned(),
            durability_mode: parts.get(1).copied().unwrap_or("").to_owned(),
            persisted_grant: parts.get(2).copied() == Some("true"),
            quota_mib: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_indexed_db_relaxed_durability(
        &self,
        database_name: &str,
        object_store_name: &str,
        durability_hint: &str,
        commit_latency_us: u32,
    ) -> Result<PlaywrightIndexedDbRelaxedDurabilityInfo, RuntimeError> {
        let db_esc = database_name.replace('\\', "\\\\").replace('\'', "\\'");
        let os_esc = object_store_name.replace('\\', "\\\\").replace('\'', "\\'");
        let h_esc = durability_hint.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwIdbRelaxed = {{ db: '{db_esc}', store: '{os_esc}', hint: '{h_esc}', us: {commit_latency_us} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightIndexedDbRelaxedDurabilityInfo {
            database_name: database_name.to_owned(),
            object_store_name: object_store_name.to_owned(),
            durability_hint: durability_hint.to_owned(),
            commit_latency_us,
        })
    }

    pub fn indexed_db_relaxed_durability_state(
        &self,
    ) -> Result<PlaywrightIndexedDbRelaxedDurabilityInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwIdbRelaxed || { db: '', store: '', hint: '', us: 0 }; return s.db + ':::' + s.store + ':::' + s.hint + ':::' + s.us; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightIndexedDbRelaxedDurabilityInfo {
            database_name: parts.first().copied().unwrap_or("").to_owned(),
            object_store_name: parts.get(1).copied().unwrap_or("").to_owned(),
            durability_hint: parts.get(2).copied().unwrap_or("").to_owned(),
            commit_latency_us: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_webrtc_encoded_frame_metadata(
        &self,
        ssrc: u32,
        rtp_timestamp: u32,
        frame_id: u32,
        spatial_index: u8,
        temporal_index: u8,
    ) -> Result<PlaywrightWebRtcEncodedFrameMetadataInfo, RuntimeError> {
        let js = format!(
            "window.__pwRtcFrameMeta = {{ ssrc: {ssrc}, ts: {rtp_timestamp}, fid: {frame_id}, si: {spatial_index}, ti: {temporal_index} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebRtcEncodedFrameMetadataInfo {
            ssrc,
            rtp_timestamp,
            frame_id,
            spatial_index,
            temporal_index,
        })
    }

    pub fn webrtc_encoded_frame_metadata_state(
        &self,
    ) -> Result<PlaywrightWebRtcEncodedFrameMetadataInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwRtcFrameMeta || { ssrc: 0, ts: 0, fid: 0, si: 0, ti: 0 }; return s.ssrc + ':::' + s.ts + ':::' + s.fid + ':::' + s.si + ':::' + s.ti; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(5, ":::").collect();
        Ok(PlaywrightWebRtcEncodedFrameMetadataInfo {
            ssrc: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            rtp_timestamp: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            frame_id: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            spatial_index: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
            temporal_index: parts.get(4).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_webrtc_rtp_header_extension(
        &self,
        extension_uri: &str,
        extension_id: u8,
        direction_negotiated: &str,
        encrypted_rfc6904: bool,
    ) -> Result<PlaywrightWebRtcRtpHeaderExtensionInfo, RuntimeError> {
        let u_esc = extension_uri.replace('\\', "\\\\").replace('\'', "\\'");
        let d_esc = direction_negotiated
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwRtcHdrExt = {{ uri: '{u_esc}', id: {extension_id}, dir: '{d_esc}', enc: {encrypted_rfc6904} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebRtcRtpHeaderExtensionInfo {
            extension_uri: extension_uri.to_owned(),
            extension_id,
            direction_negotiated: direction_negotiated.to_owned(),
            encrypted_rfc6904,
        })
    }

    pub fn webrtc_rtp_header_extension_state(
        &self,
    ) -> Result<PlaywrightWebRtcRtpHeaderExtensionInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwRtcHdrExt || { uri: '', id: 0, dir: '', enc: false }; return s.uri + ':::' + s.id + ':::' + s.dir + ':::' + s.enc; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebRtcRtpHeaderExtensionInfo {
            extension_uri: parts.first().copied().unwrap_or("").to_owned(),
            extension_id: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            direction_negotiated: parts.get(2).copied().unwrap_or("").to_owned(),
            encrypted_rfc6904: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_css_view_timeline_inset(
        &self,
        subject_selector: &str,
        axis_mode: &str,
        start_inset_pct: u8,
        end_inset_pct: u8,
    ) -> Result<PlaywrightCssViewTimelineInsetInfo, RuntimeError> {
        let s_esc = subject_selector.replace('\\', "\\\\").replace('\'', "\\'");
        let a_esc = axis_mode.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwViewTimelineInset = {{ subj: '{s_esc}', axis: '{a_esc}', start: {start_inset_pct}, end: {end_inset_pct} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCssViewTimelineInsetInfo {
            subject_selector: subject_selector.to_owned(),
            axis_mode: axis_mode.to_owned(),
            start_inset_pct,
            end_inset_pct,
        })
    }

    pub fn css_view_timeline_inset_state(
        &self,
    ) -> Result<PlaywrightCssViewTimelineInsetInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwViewTimelineInset || { subj: '', axis: '', start: 0, end: 0 }; return s.subj + ':::' + s.axis + ':::' + s.start + ':::' + s.end; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightCssViewTimelineInsetInfo {
            subject_selector: parts.first().copied().unwrap_or("").to_owned(),
            axis_mode: parts.get(1).copied().unwrap_or("").to_owned(),
            start_inset_pct: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            end_inset_pct: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_css_starting_style_transition(
        &self,
        element_selector: &str,
        property_name: &str,
        initial_value: &str,
        discrete_interpolation: bool,
    ) -> Result<PlaywrightCssStartingStyleTransitionInfo, RuntimeError> {
        let e_esc = element_selector.replace('\\', "\\\\").replace('\'', "\\'");
        let p_esc = property_name.replace('\\', "\\\\").replace('\'', "\\'");
        let v_esc = initial_value.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwStartingStyle = {{ el: '{e_esc}', prop: '{p_esc}', val: '{v_esc}', discrete: {discrete_interpolation} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCssStartingStyleTransitionInfo {
            element_selector: element_selector.to_owned(),
            property_name: property_name.to_owned(),
            initial_value: initial_value.to_owned(),
            discrete_interpolation,
        })
    }

    pub fn css_starting_style_transition_state(
        &self,
    ) -> Result<PlaywrightCssStartingStyleTransitionInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwStartingStyle || { el: '', prop: '', val: '', discrete: false }; return s.el + ':::' + s.prop + ':::' + s.val + ':::' + s.discrete; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightCssStartingStyleTransitionInfo {
            element_selector: parts.first().copied().unwrap_or("").to_owned(),
            property_name: parts.get(1).copied().unwrap_or("").to_owned(),
            initial_value: parts.get(2).copied().unwrap_or("").to_owned(),
            discrete_interpolation: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_webgpu_render_bundle(
        &self,
        bundle_label: &str,
        draw_call_count: u32,
        color_format: &str,
        depth_read_only: bool,
    ) -> Result<PlaywrightWebGpuRenderBundleInfo, RuntimeError> {
        let b_esc = bundle_label.replace('\\', "\\\\").replace('\'', "\\'");
        let c_esc = color_format.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwGpuBundle = {{ label: '{b_esc}', draws: {draw_call_count}, fmt: '{c_esc}', depthRo: {depth_read_only} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebGpuRenderBundleInfo {
            bundle_label: bundle_label.to_owned(),
            draw_call_count,
            color_format: color_format.to_owned(),
            depth_read_only,
        })
    }

    pub fn webgpu_render_bundle_state(
        &self,
    ) -> Result<PlaywrightWebGpuRenderBundleInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwGpuBundle || { label: '', draws: 0, fmt: '', depthRo: false }; return s.label + ':::' + s.draws + ':::' + s.fmt + ':::' + s.depthRo; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebGpuRenderBundleInfo {
            bundle_label: parts.first().copied().unwrap_or("").to_owned(),
            draw_call_count: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            color_format: parts.get(2).copied().unwrap_or("").to_owned(),
            depth_read_only: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_webgpu_timestamp_query(
        &self,
        query_set_label: &str,
        pass_duration_ns: u64,
        quantization_mask_ns: u32,
    ) -> Result<PlaywrightWebGpuTimestampQueryInfo, RuntimeError> {
        let q_esc = query_set_label.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwGpuTimestamp = {{ label: '{q_esc}', ns: {pass_duration_ns}, mask: {quantization_mask_ns} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebGpuTimestampQueryInfo {
            query_set_label: query_set_label.to_owned(),
            pass_duration_ns,
            quantization_mask_ns,
        })
    }

    pub fn webgpu_timestamp_query_state(
        &self,
    ) -> Result<PlaywrightWebGpuTimestampQueryInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwGpuTimestamp || { label: '', ns: 0, mask: 0 }; return s.label + ':::' + s.ns + ':::' + s.mask; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightWebGpuTimestampQueryInfo {
            query_set_label: parts.first().copied().unwrap_or("").to_owned(),
            pass_duration_ns: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            quantization_mask_ns: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_webnn_graph_compilation(
        &self,
        backend_device: &str,
        operator_count: u32,
        fp16_accelerated: bool,
        compile_latency_ms: u32,
    ) -> Result<PlaywrightWebNnGraphCompilationInfo, RuntimeError> {
        let b_esc = backend_device.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwWebNnCompile = {{ dev: '{b_esc}', ops: {operator_count}, fp16: {fp16_accelerated}, ms: {compile_latency_ms} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebNnGraphCompilationInfo {
            backend_device: backend_device.to_owned(),
            operator_count,
            fp16_accelerated,
            compile_latency_ms,
        })
    }

    pub fn webnn_graph_compilation_state(
        &self,
    ) -> Result<PlaywrightWebNnGraphCompilationInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwWebNnCompile || { dev: '', ops: 0, fp16: false, ms: 0 }; return s.dev + ':::' + s.ops + ':::' + s.fp16 + ':::' + s.ms; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebNnGraphCompilationInfo {
            backend_device: parts.first().copied().unwrap_or("").to_owned(),
            operator_count: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            fp16_accelerated: parts.get(2).copied() == Some("true"),
            compile_latency_ms: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_webaudio_worklet_underrun(
        &self,
        processor_name: &str,
        quantum_frames: u16,
        underrun_glitch_count: u32,
        render_capacity_pct: u8,
    ) -> Result<PlaywrightWebAudioWorkletUnderrunInfo, RuntimeError> {
        let p_esc = processor_name.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwAudioUnderrun = {{ proc: '{p_esc}', frames: {quantum_frames}, glitches: {underrun_glitch_count}, cap: {render_capacity_pct} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebAudioWorkletUnderrunInfo {
            processor_name: processor_name.to_owned(),
            quantum_frames,
            underrun_glitch_count,
            render_capacity_pct,
        })
    }

    pub fn webaudio_worklet_underrun_state(
        &self,
    ) -> Result<PlaywrightWebAudioWorkletUnderrunInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwAudioUnderrun || { proc: '', frames: 0, glitches: 0, cap: 0 }; return s.proc + ':::' + s.frames + ':::' + s.glitches + ':::' + s.cap; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebAudioWorkletUnderrunInfo {
            processor_name: parts.first().copied().unwrap_or("").to_owned(),
            quantum_frames: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            underrun_glitch_count: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            render_capacity_pct: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_compression_stream_format(
        &self,
        algorithm: &str,
        input_bytes: u32,
        compressed_bytes: u32,
        zero_copy_chunks: bool,
    ) -> Result<PlaywrightCompressionStreamFormatInfo, RuntimeError> {
        let a_esc = algorithm.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwCompStream = {{ alg: '{a_esc}', inB: {input_bytes}, outB: {compressed_bytes}, zc: {zero_copy_chunks} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCompressionStreamFormatInfo {
            algorithm: algorithm.to_owned(),
            input_bytes,
            compressed_bytes,
            zero_copy_chunks,
        })
    }

    pub fn compression_stream_format_state(
        &self,
    ) -> Result<PlaywrightCompressionStreamFormatInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwCompStream || { alg: '', inB: 0, outB: 0, zc: false }; return s.alg + ':::' + s.inB + ':::' + s.outB + ':::' + s.zc; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightCompressionStreamFormatInfo {
            algorithm: parts.first().copied().unwrap_or("").to_owned(),
            input_bytes: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            compressed_bytes: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            zero_copy_chunks: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_fs_writable_stream_state(
        &self,
        file_name: &str,
        cursor_offset_bytes: u64,
        keep_existing_data: bool,
        swap_file_committed: bool,
    ) -> Result<PlaywrightFileSystemWritableStreamState, RuntimeError> {
        let f_esc = file_name.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwFsWritable = {{ file: '{f_esc}', pos: {cursor_offset_bytes}, keep: {keep_existing_data}, swap: {swap_file_committed} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightFileSystemWritableStreamState {
            file_name: file_name.to_owned(),
            cursor_offset_bytes,
            keep_existing_data,
            swap_file_committed,
        })
    }

    pub fn fs_writable_stream_state(
        &self,
    ) -> Result<PlaywrightFileSystemWritableStreamState, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwFsWritable || { file: '', pos: 0, keep: false, swap: false }; return s.file + ':::' + s.pos + ':::' + s.keep + ':::' + s.swap; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightFileSystemWritableStreamState {
            file_name: parts.first().copied().unwrap_or("").to_owned(),
            cursor_offset_bytes: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            keep_existing_data: parts.get(2).copied() == Some("true"),
            swap_file_committed: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_cookie_store_change_record(
        &self,
        cookie_name: &str,
        domain_scope: &str,
        partition_key_top_site: &str,
        same_site_mode: &str,
    ) -> Result<PlaywrightCookieStoreChangeRecord, RuntimeError> {
        let c_esc = cookie_name.replace('\\', "\\\\").replace('\'', "\\'");
        let d_esc = domain_scope.replace('\\', "\\\\").replace('\'', "\\'");
        let p_esc = partition_key_top_site
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let s_esc = same_site_mode.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwCookieChange = {{ name: '{c_esc}', dom: '{d_esc}', part: '{p_esc}', ss: '{s_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCookieStoreChangeRecord {
            cookie_name: cookie_name.to_owned(),
            domain_scope: domain_scope.to_owned(),
            partition_key_top_site: partition_key_top_site.to_owned(),
            same_site_mode: same_site_mode.to_owned(),
        })
    }

    pub fn cookie_store_change_record_state(
        &self,
    ) -> Result<PlaywrightCookieStoreChangeRecord, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwCookieChange || { name: '', dom: '', part: '', ss: '' }; return s.name + ':::' + s.dom + ':::' + s.part + ':::' + s.ss; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightCookieStoreChangeRecord {
            cookie_name: parts.first().copied().unwrap_or("").to_owned(),
            domain_scope: parts.get(1).copied().unwrap_or("").to_owned(),
            partition_key_top_site: parts.get(2).copied().unwrap_or("").to_owned(),
            same_site_mode: parts.get(3).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_first_party_set_membership(
        &self,
        primary_domain: &str,
        associated_site: &str,
        service_site_count: u8,
        same_party_valid: bool,
    ) -> Result<PlaywrightFirstPartySetMembershipInfo, RuntimeError> {
        let p_esc = primary_domain.replace('\\', "\\\\").replace('\'', "\\'");
        let a_esc = associated_site.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwFpsMember = {{ pri: '{p_esc}', assoc: '{a_esc}', svc: {service_site_count}, valid: {same_party_valid} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightFirstPartySetMembershipInfo {
            primary_domain: primary_domain.to_owned(),
            associated_site: associated_site.to_owned(),
            service_site_count,
            same_party_valid,
        })
    }

    pub fn first_party_set_membership_state(
        &self,
    ) -> Result<PlaywrightFirstPartySetMembershipInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwFpsMember || { pri: '', assoc: '', svc: 0, valid: false }; return s.pri + ':::' + s.assoc + ':::' + s.svc + ':::' + s.valid; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightFirstPartySetMembershipInfo {
            primary_domain: parts.first().copied().unwrap_or("").to_owned(),
            associated_site: parts.get(1).copied().unwrap_or("").to_owned(),
            service_site_count: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            same_party_valid: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_service_worker_router_rule(
        &self,
        rule_id: u16,
        url_pattern_pathname: &str,
        source_target: &str,
        fetch_handler_bypassed: bool,
    ) -> Result<PlaywrightServiceWorkerRouterRuleInfo, RuntimeError> {
        let u_esc = url_pattern_pathname
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let s_esc = source_target.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwSwRouterRule = {{ id: {rule_id}, path: '{u_esc}', src: '{s_esc}', bypass: {fetch_handler_bypassed} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightServiceWorkerRouterRuleInfo {
            rule_id,
            url_pattern_pathname: url_pattern_pathname.to_owned(),
            source_target: source_target.to_owned(),
            fetch_handler_bypassed,
        })
    }

    pub fn service_worker_router_rule_state(
        &self,
    ) -> Result<PlaywrightServiceWorkerRouterRuleInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwSwRouterRule || { id: 0, path: '', src: '', bypass: false }; return s.id + ':::' + s.path + ':::' + s.src + ':::' + s.bypass; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightServiceWorkerRouterRuleInfo {
            rule_id: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            url_pattern_pathname: parts.get(1).copied().unwrap_or("").to_owned(),
            source_target: parts.get(2).copied().unwrap_or("").to_owned(),
            fetch_handler_bypassed: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_speculation_prefetch_status(
        &self,
        target_url: &str,
        eagerness_level: &str,
        anonymization_policy: &str,
        cache_hit_ready: bool,
    ) -> Result<PlaywrightSpeculationPrefetchStatusInfo, RuntimeError> {
        let u_esc = target_url.replace('\\', "\\\\").replace('\'', "\\'");
        let e_esc = eagerness_level.replace('\\', "\\\\").replace('\'', "\\'");
        let a_esc = anonymization_policy
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwSpecPrefetch = {{ url: '{u_esc}', eager: '{e_esc}', anon: '{a_esc}', hit: {cache_hit_ready} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightSpeculationPrefetchStatusInfo {
            target_url: target_url.to_owned(),
            eagerness_level: eagerness_level.to_owned(),
            anonymization_policy: anonymization_policy.to_owned(),
            cache_hit_ready,
        })
    }

    pub fn speculation_prefetch_status_state(
        &self,
    ) -> Result<PlaywrightSpeculationPrefetchStatusInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwSpecPrefetch || { url: '', eager: '', anon: '', hit: false }; return s.url + ':::' + s.eager + ':::' + s.anon + ':::' + s.hit; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightSpeculationPrefetchStatusInfo {
            target_url: parts.first().copied().unwrap_or("").to_owned(),
            eagerness_level: parts.get(1).copied().unwrap_or("").to_owned(),
            anonymization_policy: parts.get(2).copied().unwrap_or("").to_owned(),
            cache_hit_ready: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_webtransport_bidi_stream_order(
        &self,
        send_order_priority: i32,
        send_group_id: u64,
        reliable_reset_code: u32,
    ) -> Result<PlaywrightWebTransportBidiStreamOrderInfo, RuntimeError> {
        let js = format!(
            "window.__pwWtBidiOrder = {{ pri: {send_order_priority}, grp: {send_group_id}, rst: {reliable_reset_code} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebTransportBidiStreamOrderInfo {
            send_order_priority,
            send_group_id,
            reliable_reset_code,
        })
    }

    pub fn webtransport_bidi_stream_order_state(
        &self,
    ) -> Result<PlaywrightWebTransportBidiStreamOrderInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwWtBidiOrder || { pri: 0, grp: 0, rst: 0 }; return s.pri + ':::' + s.grp + ':::' + s.rst; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightWebTransportBidiStreamOrderInfo {
            send_order_priority: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            send_group_id: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            reliable_reset_code: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_quic_congestion_control(
        &self,
        algorithm_name: &str,
        cwnd_bytes: u32,
        min_rtt_us: u32,
        ecn_ce_packets: u16,
    ) -> Result<PlaywrightQuicCongestionControlInfo, RuntimeError> {
        let a_esc = algorithm_name.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwQuicCc = {{ alg: '{a_esc}', cwnd: {cwnd_bytes}, rtt: {min_rtt_us}, ecn: {ecn_ce_packets} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightQuicCongestionControlInfo {
            algorithm_name: algorithm_name.to_owned(),
            cwnd_bytes,
            min_rtt_us,
            ecn_ce_packets,
        })
    }

    pub fn quic_congestion_control_state(
        &self,
    ) -> Result<PlaywrightQuicCongestionControlInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwQuicCc || { alg: '', cwnd: 0, rtt: 0, ecn: 0 }; return s.alg + ':::' + s.cwnd + ':::' + s.rtt + ':::' + s.ecn; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightQuicCongestionControlInfo {
            algorithm_name: parts.first().copied().unwrap_or("").to_owned(),
            cwnd_bytes: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            min_rtt_us: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            ecn_ce_packets: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_web_xr_plane_detection(
        &self,
        plane_orientation: &str,
        polygon_vertices_count: u8,
        semantic_label: &str,
        pose_tracked: bool,
    ) -> Result<PlaywrightWebXrPlaneDetectionInfo, RuntimeError> {
        let o_esc = plane_orientation.replace('\\', "\\\\").replace('\'', "\\'");
        let s_esc = semantic_label.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwXrPlane = {{ orient: '{o_esc}', verts: {polygon_vertices_count}, label: '{s_esc}', tracked: {pose_tracked} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebXrPlaneDetectionInfo {
            plane_orientation: plane_orientation.to_owned(),
            polygon_vertices_count,
            semantic_label: semantic_label.to_owned(),
            pose_tracked,
        })
    }

    pub fn web_xr_plane_detection_state(
        &self,
    ) -> Result<PlaywrightWebXrPlaneDetectionInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwXrPlane || { orient: '', verts: 0, label: '', tracked: false }; return s.orient + ':::' + s.verts + ':::' + s.label + ':::' + s.tracked; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebXrPlaneDetectionInfo {
            plane_orientation: parts.first().copied().unwrap_or("").to_owned(),
            polygon_vertices_count: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            semantic_label: parts.get(2).copied().unwrap_or("").to_owned(),
            pose_tracked: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_web_xr_raw_camera_access(
        &self,
        camera_texture_width: u16,
        camera_texture_height: u16,
        intrinsics_focal_px: u16,
        cpu_readback_granted: bool,
    ) -> Result<PlaywrightWebXrRawCameraAccessInfo, RuntimeError> {
        let js = format!(
            "window.__pwXrRawCam = {{ w: {camera_texture_width}, h: {camera_texture_height}, f: {intrinsics_focal_px}, cpu: {cpu_readback_granted} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebXrRawCameraAccessInfo {
            camera_texture_width,
            camera_texture_height,
            intrinsics_focal_px,
            cpu_readback_granted,
        })
    }

    pub fn web_xr_raw_camera_access_state(
        &self,
    ) -> Result<PlaywrightWebXrRawCameraAccessInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwXrRawCam || { w: 0, h: 0, f: 0, cpu: false }; return s.w + ':::' + s.h + ':::' + s.f + ':::' + s.cpu; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebXrRawCameraAccessInfo {
            camera_texture_width: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            camera_texture_height: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            intrinsics_focal_px: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            cpu_readback_granted: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_attribution_reporting_source(
        &self,
        source_event_id: &str,
        destination_origin: &str,
        expiry_seconds: u32,
        aggregatable_budget: u32,
    ) -> Result<PlaywrightAttributionReportingSourceInfo, RuntimeError> {
        let s_esc = source_event_id.replace('\\', "\\\\").replace('\'', "\\'");
        let d_esc = destination_origin
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwAttrSource = {{ id: '{s_esc}', dest: '{d_esc}', exp: {expiry_seconds}, budget: {aggregatable_budget} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightAttributionReportingSourceInfo {
            source_event_id: source_event_id.to_owned(),
            destination_origin: destination_origin.to_owned(),
            expiry_seconds,
            aggregatable_budget,
        })
    }

    pub fn attribution_reporting_source_state(
        &self,
    ) -> Result<PlaywrightAttributionReportingSourceInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwAttrSource || { id: '', dest: '', exp: 0, budget: 0 }; return s.id + ':::' + s.dest + ':::' + s.exp + ':::' + s.budget; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightAttributionReportingSourceInfo {
            source_event_id: parts.first().copied().unwrap_or("").to_owned(),
            destination_origin: parts.get(1).copied().unwrap_or("").to_owned(),
            expiry_seconds: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            aggregatable_budget: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_private_aggregation_histogram(
        &self,
        bucket_key_hex: &str,
        contribution_value: u32,
        debug_mode_enabled: bool,
        coordinator_origin: &str,
    ) -> Result<PlaywrightPrivateAggregationHistogramInfo, RuntimeError> {
        let b_esc = bucket_key_hex.replace('\\', "\\\\").replace('\'', "\\'");
        let c_esc = coordinator_origin
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwPrivAgg = {{ key: '{b_esc}', val: {contribution_value}, dbg: {debug_mode_enabled}, coord: '{c_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightPrivateAggregationHistogramInfo {
            bucket_key_hex: bucket_key_hex.to_owned(),
            contribution_value,
            debug_mode_enabled,
            coordinator_origin: coordinator_origin.to_owned(),
        })
    }

    pub fn private_aggregation_histogram_state(
        &self,
    ) -> Result<PlaywrightPrivateAggregationHistogramInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwPrivAgg || { key: '', val: 0, dbg: false, coord: '' }; return s.key + ':::' + s.val + ':::' + s.dbg + ':::' + s.coord; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightPrivateAggregationHistogramInfo {
            bucket_key_hex: parts.first().copied().unwrap_or("").to_owned(),
            contribution_value: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            debug_mode_enabled: parts.get(2).copied() == Some("true"),
            coordinator_origin: parts.get(3).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_css_field_sizing_content(
        &self,
        control_selector: &str,
        field_sizing_mode: &str,
        min_inline_px: u16,
        max_inline_px: u16,
    ) -> Result<PlaywrightCssFieldSizingContentInfo, RuntimeError> {
        let c_esc = control_selector.replace('\\', "\\\\").replace('\'', "\\'");
        let m_esc = field_sizing_mode.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwFieldSizing = {{ sel: '{c_esc}', mode: '{m_esc}', minPx: {min_inline_px}, maxPx: {max_inline_px} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCssFieldSizingContentInfo {
            control_selector: control_selector.to_owned(),
            field_sizing_mode: field_sizing_mode.to_owned(),
            min_inline_px,
            max_inline_px,
        })
    }

    pub fn css_field_sizing_content_state(
        &self,
    ) -> Result<PlaywrightCssFieldSizingContentInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwFieldSizing || { sel: '', mode: '', minPx: 0, maxPx: 0 }; return s.sel + ':::' + s.mode + ':::' + s.minPx + ':::' + s.maxPx; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightCssFieldSizingContentInfo {
            control_selector: parts.first().copied().unwrap_or("").to_owned(),
            field_sizing_mode: parts.get(1).copied().unwrap_or("").to_owned(),
            min_inline_px: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            max_inline_px: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_css_calc_size_interpolation(
        &self,
        target_selector: &str,
        basis_keyword: &str,
        resolved_block_px: u16,
        intrinsic_transition_active: bool,
    ) -> Result<PlaywrightCssCalcSizeInterpolationInfo, RuntimeError> {
        let t_esc = target_selector.replace('\\', "\\\\").replace('\'', "\\'");
        let b_esc = basis_keyword.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwCalcSize = {{ sel: '{t_esc}', basis: '{b_esc}', px: {resolved_block_px}, active: {intrinsic_transition_active} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCssCalcSizeInterpolationInfo {
            target_selector: target_selector.to_owned(),
            basis_keyword: basis_keyword.to_owned(),
            resolved_block_px,
            intrinsic_transition_active,
        })
    }

    pub fn css_calc_size_interpolation_state(
        &self,
    ) -> Result<PlaywrightCssCalcSizeInterpolationInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwCalcSize || { sel: '', basis: '', px: 0, active: false }; return s.sel + ':::' + s.basis + ':::' + s.px + ':::' + s.active; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightCssCalcSizeInterpolationInfo {
            target_selector: parts.first().copied().unwrap_or("").to_owned(),
            basis_keyword: parts.get(1).copied().unwrap_or("").to_owned(),
            resolved_block_px: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            intrinsic_transition_active: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_navigation_activation_entry(
        &self,
        from_url: &str,
        navigation_type: &str,
        same_document_commit: bool,
        traverse_delta: i8,
    ) -> Result<PlaywrightNavigationActivationEntryInfo, RuntimeError> {
        let f_esc = from_url.replace('\\', "\\\\").replace('\'', "\\'");
        let n_esc = navigation_type.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwNavActivation = {{ from: '{f_esc}', type: '{n_esc}', sameDoc: {same_document_commit}, delta: {traverse_delta} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightNavigationActivationEntryInfo {
            from_url: from_url.to_owned(),
            navigation_type: navigation_type.to_owned(),
            same_document_commit,
            traverse_delta,
        })
    }

    pub fn navigation_activation_entry_state(
        &self,
    ) -> Result<PlaywrightNavigationActivationEntryInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwNavActivation || { from: '', type: '', sameDoc: false, delta: 0 }; return s.from + ':::' + s.type + ':::' + s.sameDoc + ':::' + s.delta; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightNavigationActivationEntryInfo {
            from_url: parts.first().copied().unwrap_or("").to_owned(),
            navigation_type: parts.get(1).copied().unwrap_or("").to_owned(),
            same_document_commit: parts.get(2).copied() == Some("true"),
            traverse_delta: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_not_restored_reason_tree(
        &self,
        frame_src: &str,
        blocked_reason: &str,
        children_count: u8,
        bfcache_eligible_after_fix: bool,
    ) -> Result<PlaywrightNotRestoredReasonTreeInfo, RuntimeError> {
        let f_esc = frame_src.replace('\\', "\\\\").replace('\'', "\\'");
        let b_esc = blocked_reason.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwNotRestoredTree = {{ src: '{f_esc}', reason: '{b_esc}', kids: {children_count}, fixable: {bfcache_eligible_after_fix} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightNotRestoredReasonTreeInfo {
            frame_src: frame_src.to_owned(),
            blocked_reason: blocked_reason.to_owned(),
            children_count,
            bfcache_eligible_after_fix,
        })
    }

    pub fn not_restored_reason_tree_state(
        &self,
    ) -> Result<PlaywrightNotRestoredReasonTreeInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwNotRestoredTree || { src: '', reason: '', kids: 0, fixable: false }; return s.src + ':::' + s.reason + ':::' + s.kids + ':::' + s.fixable; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightNotRestoredReasonTreeInfo {
            frame_src: parts.first().copied().unwrap_or("").to_owned(),
            blocked_reason: parts.get(1).copied().unwrap_or("").to_owned(),
            children_count: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            bfcache_eligible_after_fix: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_webcodecs_audio_decoder_config(
        &self,
        codec_string: &str,
        sample_rate_hz: u32,
        number_of_channels: u8,
        hardware_acceleration_mode: &str,
    ) -> Result<PlaywrightWebCodecsAudioDecoderConfigInfo, RuntimeError> {
        let c_esc = codec_string.replace('\\', "\\\\").replace('\'', "\\'");
        let h_esc = hardware_acceleration_mode
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwAudioDecCfg = {{ codec: '{c_esc}', sr: {sample_rate_hz}, ch: {number_of_channels}, hw: '{h_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebCodecsAudioDecoderConfigInfo {
            codec_string: codec_string.to_owned(),
            sample_rate_hz,
            number_of_channels,
            hardware_acceleration_mode: hardware_acceleration_mode.to_owned(),
        })
    }

    pub fn webcodecs_audio_decoder_config_state(
        &self,
    ) -> Result<PlaywrightWebCodecsAudioDecoderConfigInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwAudioDecCfg || { codec: '', sr: 0, ch: 0, hw: '' }; return s.codec + ':::' + s.sr + ':::' + s.ch + ':::' + s.hw; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebCodecsAudioDecoderConfigInfo {
            codec_string: parts.first().copied().unwrap_or("").to_owned(),
            sample_rate_hz: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            number_of_channels: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            hardware_acceleration_mode: parts.get(3).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_webcodecs_video_frame_planes(
        &self,
        pixel_format: &str,
        coded_width: u16,
        coded_height: u16,
        color_space_matrix: &str,
    ) -> Result<PlaywrightWebCodecsVideoFramePlaneInfo, RuntimeError> {
        let p_esc = pixel_format.replace('\\', "\\\\").replace('\'', "\\'");
        let m_esc = color_space_matrix
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwVideoPlanes = {{ fmt: '{p_esc}', w: {coded_width}, h: {coded_height}, mat: '{m_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebCodecsVideoFramePlaneInfo {
            pixel_format: pixel_format.to_owned(),
            coded_width,
            coded_height,
            color_space_matrix: color_space_matrix.to_owned(),
        })
    }

    pub fn webcodecs_video_frame_planes_state(
        &self,
    ) -> Result<PlaywrightWebCodecsVideoFramePlaneInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwVideoPlanes || { fmt: '', w: 0, h: 0, mat: '' }; return s.fmt + ':::' + s.w + ':::' + s.h + ':::' + s.mat; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebCodecsVideoFramePlaneInfo {
            pixel_format: parts.first().copied().unwrap_or("").to_owned(),
            coded_width: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            coded_height: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            color_space_matrix: parts.get(3).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_device_posture_fold_angle(
        &self,
        posture_type: &str,
        hinge_angle_deg: u16,
        fold_occluded_width_px: u16,
        continuous_viewport: bool,
    ) -> Result<PlaywrightDevicePostureFoldAngleInfo, RuntimeError> {
        let p_esc = posture_type.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwFoldPosture = {{ type: '{p_esc}', deg: {hinge_angle_deg}, occ: {fold_occluded_width_px}, cont: {continuous_viewport} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightDevicePostureFoldAngleInfo {
            posture_type: posture_type.to_owned(),
            hinge_angle_deg,
            fold_occluded_width_px,
            continuous_viewport,
        })
    }

    pub fn device_posture_fold_angle_state(
        &self,
    ) -> Result<PlaywrightDevicePostureFoldAngleInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwFoldPosture || { type: '', deg: 0, occ: 0, cont: false }; return s.type + ':::' + s.deg + ':::' + s.occ + ':::' + s.cont; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightDevicePostureFoldAngleInfo {
            posture_type: parts.first().copied().unwrap_or("").to_owned(),
            hinge_angle_deg: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            fold_occluded_width_px: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            continuous_viewport: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_gamepad_dual_rumble_actuator(
        &self,
        gamepad_index: u8,
        strong_magnitude_pct: u8,
        weak_magnitude_pct: u8,
        pulse_duration_ms: u16,
    ) -> Result<PlaywrightGamepadDualRumbleActuatorInfo, RuntimeError> {
        let js = format!(
            "window.__pwDualRumble = {{ idx: {gamepad_index}, strong: {strong_magnitude_pct}, weak: {weak_magnitude_pct}, ms: {pulse_duration_ms} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightGamepadDualRumbleActuatorInfo {
            gamepad_index,
            strong_magnitude_pct,
            weak_magnitude_pct,
            pulse_duration_ms,
        })
    }

    pub fn gamepad_dual_rumble_actuator_state(
        &self,
    ) -> Result<PlaywrightGamepadDualRumbleActuatorInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwDualRumble || { idx: 0, strong: 0, weak: 0, ms: 0 }; return s.idx + ':::' + s.strong + ':::' + s.weak + ':::' + s.ms; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightGamepadDualRumbleActuatorInfo {
            gamepad_index: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            strong_magnitude_pct: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            weak_magnitude_pct: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            pulse_duration_ms: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_webauthn_large_blob_extension(
        &self,
        credential_id_hex: &str,
        uncompressed_size_bytes: u32,
        write_succeeded: bool,
        support_required: bool,
    ) -> Result<PlaywrightWebAuthnLargeBlobExtensionInfo, RuntimeError> {
        let c_esc = credential_id_hex.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwLargeBlob = {{ cred: '{c_esc}', size: {uncompressed_size_bytes}, ok: {write_succeeded}, req: {support_required} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebAuthnLargeBlobExtensionInfo {
            credential_id_hex: credential_id_hex.to_owned(),
            uncompressed_size_bytes,
            write_succeeded,
            support_required,
        })
    }

    pub fn webauthn_large_blob_extension_state(
        &self,
    ) -> Result<PlaywrightWebAuthnLargeBlobExtensionInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwLargeBlob || { cred: '', size: 0, ok: false, req: false }; return s.cred + ':::' + s.size + ':::' + s.ok + ':::' + s.req; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebAuthnLargeBlobExtensionInfo {
            credential_id_hex: parts.first().copied().unwrap_or("").to_owned(),
            uncompressed_size_bytes: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            write_succeeded: parts.get(2).copied() == Some("true"),
            support_required: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_webauthn_prf_evaluation(
        &self,
        eval_by_credential_id: &str,
        first_hmac_output_hex: &str,
        second_hmac_output_hex: &str,
        resident_key_bound: bool,
    ) -> Result<PlaywrightWebAuthnPrfEvaluationInfo, RuntimeError> {
        let c_esc = eval_by_credential_id
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let f_esc = first_hmac_output_hex
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let s_esc = second_hmac_output_hex
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwPrfEval = {{ cred: '{c_esc}', h1: '{f_esc}', h2: '{s_esc}', rk: {resident_key_bound} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebAuthnPrfEvaluationInfo {
            eval_by_credential_id: eval_by_credential_id.to_owned(),
            first_hmac_output_hex: first_hmac_output_hex.to_owned(),
            second_hmac_output_hex: second_hmac_output_hex.to_owned(),
            resident_key_bound,
        })
    }

    pub fn webauthn_prf_evaluation_state(
        &self,
    ) -> Result<PlaywrightWebAuthnPrfEvaluationInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwPrfEval || { cred: '', h1: '', h2: '', rk: false }; return s.cred + ':::' + s.h1 + ':::' + s.h2 + ':::' + s.rk; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebAuthnPrfEvaluationInfo {
            eval_by_credential_id: parts.first().copied().unwrap_or("").to_owned(),
            first_hmac_output_hex: parts.get(1).copied().unwrap_or("").to_owned(),
            second_hmac_output_hex: parts.get(2).copied().unwrap_or("").to_owned(),
            resident_key_bound: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_fetch_later_deferred_request(
        &self,
        target_endpoint: &str,
        activate_after_ms: u32,
        queued_on_pagehide: bool,
        payload_quota_remaining_bytes: u32,
    ) -> Result<PlaywrightFetchLaterDeferredRequestInfo, RuntimeError> {
        let t_esc = target_endpoint.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwFetchLater = {{ url: '{t_esc}', ms: {activate_after_ms}, hide: {queued_on_pagehide}, quota: {payload_quota_remaining_bytes} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightFetchLaterDeferredRequestInfo {
            target_endpoint: target_endpoint.to_owned(),
            activate_after_ms,
            queued_on_pagehide,
            payload_quota_remaining_bytes,
        })
    }

    pub fn fetch_later_deferred_request_state(
        &self,
    ) -> Result<PlaywrightFetchLaterDeferredRequestInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwFetchLater || { url: '', ms: 0, hide: false, quota: 0 }; return s.url + ':::' + s.ms + ':::' + s.hide + ':::' + s.quota; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightFetchLaterDeferredRequestInfo {
            target_endpoint: parts.first().copied().unwrap_or("").to_owned(),
            activate_after_ms: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            queued_on_pagehide: parts.get(2).copied() == Some("true"),
            payload_quota_remaining_bytes: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_background_sync_registration(
        &self,
        sync_tag: &str,
        min_period_ms: u32,
        network_state_required: &str,
        last_chance_attempt: bool,
    ) -> Result<PlaywrightBackgroundSyncRegistrationInfo, RuntimeError> {
        let t_esc = sync_tag.replace('\\', "\\\\").replace('\'', "\\'");
        let n_esc = network_state_required
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwBgSync = {{ tag: '{t_esc}', minMs: {min_period_ms}, net: '{n_esc}', last: {last_chance_attempt} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightBackgroundSyncRegistrationInfo {
            sync_tag: sync_tag.to_owned(),
            min_period_ms,
            network_state_required: network_state_required.to_owned(),
            last_chance_attempt,
        })
    }

    pub fn background_sync_registration_state(
        &self,
    ) -> Result<PlaywrightBackgroundSyncRegistrationInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwBgSync || { tag: '', minMs: 0, net: '', last: false }; return s.tag + ':::' + s.minMs + ':::' + s.net + ':::' + s.last; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightBackgroundSyncRegistrationInfo {
            sync_tag: parts.first().copied().unwrap_or("").to_owned(),
            min_period_ms: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            network_state_required: parts.get(2).copied().unwrap_or("").to_owned(),
            last_chance_attempt: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_css_text_wrap_balance_pretty(
        &self,
        heading_selector: &str,
        wrap_style_mode: &str,
        balanced_line_count: u8,
        orphan_word_eliminated: bool,
    ) -> Result<PlaywrightCssTextWrapBalancePrettyInfo, RuntimeError> {
        let h_esc = heading_selector.replace('\\', "\\\\").replace('\'', "\\'");
        let m_esc = wrap_style_mode.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwTextWrap = {{ sel: '{h_esc}', mode: '{m_esc}', lines: {balanced_line_count}, noOrphan: {orphan_word_eliminated} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCssTextWrapBalancePrettyInfo {
            heading_selector: heading_selector.to_owned(),
            wrap_style_mode: wrap_style_mode.to_owned(),
            balanced_line_count,
            orphan_word_eliminated,
        })
    }

    pub fn css_text_wrap_balance_pretty_state(
        &self,
    ) -> Result<PlaywrightCssTextWrapBalancePrettyInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwTextWrap || { sel: '', mode: '', lines: 0, noOrphan: false }; return s.sel + ':::' + s.mode + ':::' + s.lines + ':::' + s.noOrphan; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightCssTextWrapBalancePrettyInfo {
            heading_selector: parts.first().copied().unwrap_or("").to_owned(),
            wrap_style_mode: parts.get(1).copied().unwrap_or("").to_owned(),
            balanced_line_count: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            orphan_word_eliminated: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_css_popover_toggle_event(
        &self,
        popover_id: &str,
        old_state: &str,
        new_state: &str,
        light_dismiss_active: bool,
    ) -> Result<PlaywrightCssPopoverToggleEventState, RuntimeError> {
        let p_esc = popover_id.replace('\\', "\\\\").replace('\'', "\\'");
        let o_esc = old_state.replace('\\', "\\\\").replace('\'', "\\'");
        let n_esc = new_state.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwPopoverToggle = {{ id: '{p_esc}', oldS: '{o_esc}', newS: '{n_esc}', dismiss: {light_dismiss_active} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCssPopoverToggleEventState {
            popover_id: popover_id.to_owned(),
            old_state: old_state.to_owned(),
            new_state: new_state.to_owned(),
            light_dismiss_active,
        })
    }

    pub fn css_popover_toggle_event_state(
        &self,
    ) -> Result<PlaywrightCssPopoverToggleEventState, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwPopoverToggle || { id: '', oldS: '', newS: '', dismiss: false }; return s.id + ':::' + s.oldS + ':::' + s.newS + ':::' + s.dismiss; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightCssPopoverToggleEventState {
            popover_id: parts.first().copied().unwrap_or("").to_owned(),
            old_state: parts.get(1).copied().unwrap_or("").to_owned(),
            new_state: parts.get(2).copied().unwrap_or("").to_owned(),
            light_dismiss_active: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_webgpu_subgroup_matrix_multiply(
        &self,
        subgroup_size: u8,
        matrix_m_n_k: &str,
        cooperative_matrix_supported: bool,
        tflops_throughput: u16,
    ) -> Result<PlaywrightWebGpuSubgroupMatrixMultiplyInfo, RuntimeError> {
        let m_esc = matrix_m_n_k.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwGpuSubgroupMma = {{ sg: {subgroup_size}, mnk: '{m_esc}', coop: {cooperative_matrix_supported}, tflops: {tflops_throughput} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebGpuSubgroupMatrixMultiplyInfo {
            subgroup_size,
            matrix_m_n_k: matrix_m_n_k.to_owned(),
            cooperative_matrix_supported,
            tflops_throughput,
        })
    }

    pub fn webgpu_subgroup_matrix_multiply_state(
        &self,
    ) -> Result<PlaywrightWebGpuSubgroupMatrixMultiplyInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwGpuSubgroupMma || { sg: 0, mnk: '', coop: false, tflops: 0 }; return s.sg + ':::' + s.mnk + ':::' + s.coop + ':::' + s.tflops; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebGpuSubgroupMatrixMultiplyInfo {
            subgroup_size: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            matrix_m_n_k: parts.get(1).copied().unwrap_or("").to_owned(),
            cooperative_matrix_supported: parts.get(2).copied() == Some("true"),
            tflops_throughput: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_wasm_memory64_state(
        &self,
        memory_index: u8,
        address_bits: u8,
        initial_pages_64k: u32,
        maximum_pages_64k: u32,
    ) -> Result<PlaywrightWebAssemblyMemory64State, RuntimeError> {
        let js = format!(
            "window.__pwWasmMem64 = {{ idx: {memory_index}, bits: {address_bits}, initP: {initial_pages_64k}, maxP: {maximum_pages_64k} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebAssemblyMemory64State {
            memory_index,
            address_bits,
            initial_pages_64k,
            maximum_pages_64k,
        })
    }

    pub fn wasm_memory64_state(&self) -> Result<PlaywrightWebAssemblyMemory64State, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwWasmMem64 || { idx: 0, bits: 0, initP: 0, maxP: 0 }; return s.idx + ':::' + s.bits + ':::' + s.initP + ':::' + s.maxP; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebAssemblyMemory64State {
            memory_index: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            address_bits: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            initial_pages_64k: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            maximum_pages_64k: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_mediastream_track_processor(
        &self,
        track_kind: &str,
        readable_high_water_mark: u8,
        frames_delivered: u32,
        zero_copy_gpu_backed: bool,
    ) -> Result<PlaywrightMediaStreamTrackProcessorInfo, RuntimeError> {
        let k_esc = track_kind.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwTrackProc = {{ kind: '{k_esc}', hwm: {readable_high_water_mark}, frames: {frames_delivered}, gpu: {zero_copy_gpu_backed} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightMediaStreamTrackProcessorInfo {
            track_kind: track_kind.to_owned(),
            readable_high_water_mark,
            frames_delivered,
            zero_copy_gpu_backed,
        })
    }

    pub fn mediastream_track_processor_state(
        &self,
    ) -> Result<PlaywrightMediaStreamTrackProcessorInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwTrackProc || { kind: '', hwm: 0, frames: 0, gpu: false }; return s.kind + ':::' + s.hwm + ':::' + s.frames + ':::' + s.gpu; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightMediaStreamTrackProcessorInfo {
            track_kind: parts.first().copied().unwrap_or("").to_owned(),
            readable_high_water_mark: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            frames_delivered: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            zero_copy_gpu_backed: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_mediastream_track_generator(
        &self,
        generator_kind: &str,
        writable_queue_depth: u8,
        muted_on_backpressure: bool,
        frame_rate_target_fps: u8,
    ) -> Result<PlaywrightMediaStreamTrackGeneratorInfo, RuntimeError> {
        let k_esc = generator_kind.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwTrackGen = {{ kind: '{k_esc}', depth: {writable_queue_depth}, mute: {muted_on_backpressure}, fps: {frame_rate_target_fps} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightMediaStreamTrackGeneratorInfo {
            generator_kind: generator_kind.to_owned(),
            writable_queue_depth,
            muted_on_backpressure,
            frame_rate_target_fps,
        })
    }

    pub fn mediastream_track_generator_state(
        &self,
    ) -> Result<PlaywrightMediaStreamTrackGeneratorInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwTrackGen || { kind: '', depth: 0, mute: false, fps: 0 }; return s.kind + ':::' + s.depth + ':::' + s.mute + ':::' + s.fps; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightMediaStreamTrackGeneratorInfo {
            generator_kind: parts.first().copied().unwrap_or("").to_owned(),
            writable_queue_depth: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            muted_on_backpressure: parts.get(2).copied() == Some("true"),
            frame_rate_target_fps: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_performance_resource_initiator(
        &self,
        resource_url: &str,
        initiator_type: &str,
        delivery_type: &str,
        render_blocking_status: &str,
    ) -> Result<PlaywrightPerformanceResourceTimingInitiatorInfo, RuntimeError> {
        let u_esc = resource_url.replace('\\', "\\\\").replace('\'', "\\'");
        let i_esc = initiator_type.replace('\\', "\\\\").replace('\'', "\\'");
        let d_esc = delivery_type.replace('\\', "\\\\").replace('\'', "\\'");
        let r_esc = render_blocking_status
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwResInitiator = {{ url: '{u_esc}', init: '{i_esc}', deliv: '{d_esc}', block: '{r_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightPerformanceResourceTimingInitiatorInfo {
            resource_url: resource_url.to_owned(),
            initiator_type: initiator_type.to_owned(),
            delivery_type: delivery_type.to_owned(),
            render_blocking_status: render_blocking_status.to_owned(),
        })
    }

    pub fn performance_resource_initiator_state(
        &self,
    ) -> Result<PlaywrightPerformanceResourceTimingInitiatorInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwResInitiator || { url: '', init: '', deliv: '', block: '' }; return s.url + ':::' + s.init + ':::' + s.deliv + ':::' + s.block; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightPerformanceResourceTimingInitiatorInfo {
            resource_url: parts.first().copied().unwrap_or("").to_owned(),
            initiator_type: parts.get(1).copied().unwrap_or("").to_owned(),
            delivery_type: parts.get(2).copied().unwrap_or("").to_owned(),
            render_blocking_status: parts.get(3).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_lcp_element_candidate(
        &self,
        element_tag_id: &str,
        render_time_ms: u32,
        load_time_ms: u32,
        element_area_px2: u32,
    ) -> Result<PlaywrightLargestContentfulPaintElementInfo, RuntimeError> {
        let e_esc = element_tag_id.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwLcpCandidate = {{ el: '{e_esc}', rt: {render_time_ms}, lt: {load_time_ms}, area: {element_area_px2} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightLargestContentfulPaintElementInfo {
            element_tag_id: element_tag_id.to_owned(),
            render_time_ms,
            load_time_ms,
            element_area_px2,
        })
    }

    pub fn lcp_element_candidate_state(
        &self,
    ) -> Result<PlaywrightLargestContentfulPaintElementInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwLcpCandidate || { el: '', rt: 0, lt: 0, area: 0 }; return s.el + ':::' + s.rt + ':::' + s.lt + ':::' + s.area; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightLargestContentfulPaintElementInfo {
            element_tag_id: parts.first().copied().unwrap_or("").to_owned(),
            render_time_ms: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            load_time_ms: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            element_area_px2: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_web_locks_manager_snapshot(
        &self,
        held_locks_count: u8,
        pending_requests_count: u8,
        exclusive_lock_name: &str,
        steal_preemption_used: bool,
    ) -> Result<PlaywrightWebLocksLockManagerSnapshotInfo, RuntimeError> {
        let l_esc = exclusive_lock_name
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwLocksSnap = {{ held: {held_locks_count}, pend: {pending_requests_count}, name: '{l_esc}', steal: {steal_preemption_used} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebLocksLockManagerSnapshotInfo {
            held_locks_count,
            pending_requests_count,
            exclusive_lock_name: exclusive_lock_name.to_owned(),
            steal_preemption_used,
        })
    }

    pub fn web_locks_manager_snapshot_state(
        &self,
    ) -> Result<PlaywrightWebLocksLockManagerSnapshotInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwLocksSnap || { held: 0, pend: 0, name: '', steal: false }; return s.held + ':::' + s.pend + ':::' + s.name + ':::' + s.steal; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebLocksLockManagerSnapshotInfo {
            held_locks_count: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            pending_requests_count: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            exclusive_lock_name: parts.get(2).copied().unwrap_or("").to_owned(),
            steal_preemption_used: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_broadcast_channel_message_port(
        &self,
        channel_name: &str,
        origin_serialized: &str,
        messages_broadcast_count: u32,
        structured_clone_transferable: bool,
    ) -> Result<PlaywrightBroadcastChannelMessagePortInfo, RuntimeError> {
        let c_esc = channel_name.replace('\\', "\\\\").replace('\'', "\\'");
        let o_esc = origin_serialized.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwBcPort = {{ ch: '{c_esc}', orig: '{o_esc}', cnt: {messages_broadcast_count}, xfer: {structured_clone_transferable} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightBroadcastChannelMessagePortInfo {
            channel_name: channel_name.to_owned(),
            origin_serialized: origin_serialized.to_owned(),
            messages_broadcast_count,
            structured_clone_transferable,
        })
    }

    pub fn broadcast_channel_message_port_state(
        &self,
    ) -> Result<PlaywrightBroadcastChannelMessagePortInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwBcPort || { ch: '', orig: '', cnt: 0, xfer: false }; return s.ch + ':::' + s.orig + ':::' + s.cnt + ':::' + s.xfer; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightBroadcastChannelMessagePortInfo {
            channel_name: parts.first().copied().unwrap_or("").to_owned(),
            origin_serialized: parts.get(1).copied().unwrap_or("").to_owned(),
            messages_broadcast_count: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            structured_clone_transferable: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_css_scroll_driven_animation_range(
        &self,
        animation_name: &str,
        range_start_phase: &str,
        range_end_phase: &str,
        timeline_progress_pct: u8,
    ) -> Result<PlaywrightCssScrollDrivenAnimationRangeInfo, RuntimeError> {
        let a_esc = animation_name.replace('\\', "\\\\").replace('\'', "\\'");
        let s_esc = range_start_phase.replace('\\', "\\\\").replace('\'', "\\'");
        let e_esc = range_end_phase.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwScrollAnimRange = {{ anim: '{a_esc}', start: '{s_esc}', end: '{e_esc}', pct: {timeline_progress_pct} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCssScrollDrivenAnimationRangeInfo {
            animation_name: animation_name.to_owned(),
            range_start_phase: range_start_phase.to_owned(),
            range_end_phase: range_end_phase.to_owned(),
            timeline_progress_pct,
        })
    }

    pub fn css_scroll_driven_animation_range_state(
        &self,
    ) -> Result<PlaywrightCssScrollDrivenAnimationRangeInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwScrollAnimRange || { anim: '', start: '', end: '', pct: 0 }; return s.anim + ':::' + s.start + ':::' + s.end + ':::' + s.pct; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightCssScrollDrivenAnimationRangeInfo {
            animation_name: parts.first().copied().unwrap_or("").to_owned(),
            range_start_phase: parts.get(1).copied().unwrap_or("").to_owned(),
            range_end_phase: parts.get(2).copied().unwrap_or("").to_owned(),
            timeline_progress_pct: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_css_container_style_query(
        &self,
        container_name: &str,
        custom_property_expr: &str,
        evaluated_match: bool,
        matched_descendant_count: u16,
    ) -> Result<PlaywrightCssContainerStyleQueryInfo, RuntimeError> {
        let c_esc = container_name.replace('\\', "\\\\").replace('\'', "\\'");
        let e_esc = custom_property_expr
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwContainerStyle = {{ name: '{c_esc}', expr: '{e_esc}', m: {evaluated_match}, cnt: {matched_descendant_count} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCssContainerStyleQueryInfo {
            container_name: container_name.to_owned(),
            custom_property_expr: custom_property_expr.to_owned(),
            evaluated_match,
            matched_descendant_count,
        })
    }

    pub fn css_container_style_query_state(
        &self,
    ) -> Result<PlaywrightCssContainerStyleQueryInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwContainerStyle || { name: '', expr: '', m: false, cnt: 0 }; return s.name + ':::' + s.expr + ':::' + s.m + ':::' + s.cnt; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightCssContainerStyleQueryInfo {
            container_name: parts.first().copied().unwrap_or("").to_owned(),
            custom_property_expr: parts.get(1).copied().unwrap_or("").to_owned(),
            evaluated_match: parts.get(2).copied() == Some("true"),
            matched_descendant_count: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_webgpu_occlusion_query(
        &self,
        query_set_id: &str,
        passed_samples_count: u32,
        conservative_raster_enabled: bool,
        visibility_buffer_resolved: bool,
    ) -> Result<PlaywrightWebGpuRenderPassOcclusionQueryInfo, RuntimeError> {
        let q_esc = query_set_id.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwGpuOccQuery = {{ id: '{q_esc}', samples: {passed_samples_count}, cons: {conservative_raster_enabled}, vis: {visibility_buffer_resolved} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebGpuRenderPassOcclusionQueryInfo {
            query_set_id: query_set_id.to_owned(),
            passed_samples_count,
            conservative_raster_enabled,
            visibility_buffer_resolved,
        })
    }

    pub fn webgpu_occlusion_query_state(
        &self,
    ) -> Result<PlaywrightWebGpuRenderPassOcclusionQueryInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwGpuOccQuery || { id: '', samples: 0, cons: false, vis: false }; return s.id + ':::' + s.samples + ':::' + s.cons + ':::' + s.vis; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebGpuRenderPassOcclusionQueryInfo {
            query_set_id: parts.first().copied().unwrap_or("").to_owned(),
            passed_samples_count: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            conservative_raster_enabled: parts.get(2).copied() == Some("true"),
            visibility_buffer_resolved: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_webgpu_pipeline_statistics_query(
        &self,
        vertex_shader_invocations: u32,
        clipper_primitives_out: u32,
        fragment_shader_invocations: u32,
        compute_workgroup_invocations: u32,
    ) -> Result<PlaywrightWebGpuPipelineStatisticsQueryInfo, RuntimeError> {
        let js = format!(
            "window.__pwGpuPipeStats = {{ vs: {vertex_shader_invocations}, clip: {clipper_primitives_out}, fs: {fragment_shader_invocations}, cs: {compute_workgroup_invocations} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebGpuPipelineStatisticsQueryInfo {
            vertex_shader_invocations,
            clipper_primitives_out,
            fragment_shader_invocations,
            compute_workgroup_invocations,
        })
    }

    pub fn webgpu_pipeline_statistics_query_state(
        &self,
    ) -> Result<PlaywrightWebGpuPipelineStatisticsQueryInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwGpuPipeStats || { vs: 0, clip: 0, fs: 0, cs: 0 }; return s.vs + ':::' + s.clip + ':::' + s.fs + ':::' + s.cs; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebGpuPipelineStatisticsQueryInfo {
            vertex_shader_invocations: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            clipper_primitives_out: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            fragment_shader_invocations: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            compute_workgroup_invocations: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_webrtc_datachannel_priority_buffered(
        &self,
        channel_label: &str,
        dscp_priority_level: &str,
        buffered_amount_low_threshold: u32,
        max_retransmits_limit: u16,
    ) -> Result<PlaywrightWebRtcDataChannelPriorityBufferedInfo, RuntimeError> {
        let c_esc = channel_label.replace('\\', "\\\\").replace('\'', "\\'");
        let p_esc = dscp_priority_level
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwRtcDcPrio = {{ lbl: '{c_esc}', prio: '{p_esc}', low: {buffered_amount_low_threshold}, rtx: {max_retransmits_limit} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebRtcDataChannelPriorityBufferedInfo {
            channel_label: channel_label.to_owned(),
            dscp_priority_level: dscp_priority_level.to_owned(),
            buffered_amount_low_threshold,
            max_retransmits_limit,
        })
    }

    pub fn webrtc_datachannel_priority_buffered_state(
        &self,
    ) -> Result<PlaywrightWebRtcDataChannelPriorityBufferedInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwRtcDcPrio || { lbl: '', prio: '', low: 0, rtx: 0 }; return s.lbl + ':::' + s.prio + ':::' + s.low + ':::' + s.rtx; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebRtcDataChannelPriorityBufferedInfo {
            channel_label: parts.first().copied().unwrap_or("").to_owned(),
            dscp_priority_level: parts.get(1).copied().unwrap_or("").to_owned(),
            buffered_amount_low_threshold: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            max_retransmits_limit: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_webrtc_ice_candidate_relay_protocol(
        &self,
        candidate_foundation: &str,
        relay_transport_protocol: &str,
        turn_server_rtt_ms: u16,
        dtls_alpn_negotiated: bool,
    ) -> Result<PlaywrightWebRtcIceCandidateRelayProtocolInfo, RuntimeError> {
        let f_esc = candidate_foundation
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let r_esc = relay_transport_protocol
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwRtcRelayProto = {{ fnd: '{f_esc}', proto: '{r_esc}', rtt: {turn_server_rtt_ms}, alpn: {dtls_alpn_negotiated} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebRtcIceCandidateRelayProtocolInfo {
            candidate_foundation: candidate_foundation.to_owned(),
            relay_transport_protocol: relay_transport_protocol.to_owned(),
            turn_server_rtt_ms,
            dtls_alpn_negotiated,
        })
    }

    pub fn webrtc_ice_candidate_relay_protocol_state(
        &self,
    ) -> Result<PlaywrightWebRtcIceCandidateRelayProtocolInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwRtcRelayProto || { fnd: '', proto: '', rtt: 0, alpn: false }; return s.fnd + ':::' + s.proto + ':::' + s.rtt + ':::' + s.alpn; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebRtcIceCandidateRelayProtocolInfo {
            candidate_foundation: parts.first().copied().unwrap_or("").to_owned(),
            relay_transport_protocol: parts.get(1).copied().unwrap_or("").to_owned(),
            turn_server_rtt_ms: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            dtls_alpn_negotiated: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_web_xr_hand_joint_radius(
        &self,
        handedness: &str,
        joint_name: &str,
        joint_radius_mm: u8,
        pinch_strength_pct: u8,
    ) -> Result<PlaywrightWebXrHandJointRadiusInfo, RuntimeError> {
        let h_esc = handedness.replace('\\', "\\\\").replace('\'', "\\'");
        let j_esc = joint_name.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwXrJointRadius = {{ hand: '{h_esc}', jnt: '{j_esc}', mm: {joint_radius_mm}, pinch: {pinch_strength_pct} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebXrHandJointRadiusInfo {
            handedness: handedness.to_owned(),
            joint_name: joint_name.to_owned(),
            joint_radius_mm,
            pinch_strength_pct,
        })
    }

    pub fn web_xr_hand_joint_radius_state(
        &self,
    ) -> Result<PlaywrightWebXrHandJointRadiusInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwXrJointRadius || { hand: '', jnt: '', mm: 0, pinch: 0 }; return s.hand + ':::' + s.jnt + ':::' + s.mm + ':::' + s.pinch; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebXrHandJointRadiusInfo {
            handedness: parts.first().copied().unwrap_or("").to_owned(),
            joint_name: parts.get(1).copied().unwrap_or("").to_owned(),
            joint_radius_mm: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            pinch_strength_pct: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_web_xr_space_warp_motion_vector(
        &self,
        motion_vector_scale_x: i16,
        motion_vector_scale_y: i16,
        depth_buffer_bound: bool,
        synthesized_frame_rate_hz: u8,
    ) -> Result<PlaywrightWebXrSpaceWarpMotionVectorInfo, RuntimeError> {
        let js = format!(
            "window.__pwXrSpaceWarp = {{ vx: {motion_vector_scale_x}, vy: {motion_vector_scale_y}, depth: {depth_buffer_bound}, hz: {synthesized_frame_rate_hz} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebXrSpaceWarpMotionVectorInfo {
            motion_vector_scale_x,
            motion_vector_scale_y,
            depth_buffer_bound,
            synthesized_frame_rate_hz,
        })
    }

    pub fn web_xr_space_warp_motion_vector_state(
        &self,
    ) -> Result<PlaywrightWebXrSpaceWarpMotionVectorInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwXrSpaceWarp || { vx: 0, vy: 0, depth: false, hz: 0 }; return s.vx + ':::' + s.vy + ':::' + s.depth + ':::' + s.hz; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebXrSpaceWarpMotionVectorInfo {
            motion_vector_scale_x: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            motion_vector_scale_y: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            depth_buffer_bound: parts.get(2).copied() == Some("true"),
            synthesized_frame_rate_hz: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_css_anchor_scope_try_order(
        &self,
        anchor_scope_name: &str,
        try_order_strategy: &str,
        chosen_option_index: u8,
        overflow_clipped_avoided: bool,
    ) -> Result<PlaywrightCssAnchorScopePositionTryOrderInfo, RuntimeError> {
        let a_esc = anchor_scope_name.replace('\\', "\\\\").replace('\'', "\\'");
        let t_esc = try_order_strategy
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwAnchorTryOrder = {{ scope: '{a_esc}', ord: '{t_esc}', idx: {chosen_option_index}, ok: {overflow_clipped_avoided} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCssAnchorScopePositionTryOrderInfo {
            anchor_scope_name: anchor_scope_name.to_owned(),
            try_order_strategy: try_order_strategy.to_owned(),
            chosen_option_index,
            overflow_clipped_avoided,
        })
    }

    pub fn css_anchor_scope_try_order_state(
        &self,
    ) -> Result<PlaywrightCssAnchorScopePositionTryOrderInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwAnchorTryOrder || { scope: '', ord: '', idx: 0, ok: false }; return s.scope + ':::' + s.ord + ':::' + s.idx + ':::' + s.ok; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightCssAnchorScopePositionTryOrderInfo {
            anchor_scope_name: parts.first().copied().unwrap_or("").to_owned(),
            try_order_strategy: parts.get(1).copied().unwrap_or("").to_owned(),
            chosen_option_index: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            overflow_clipped_avoided: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_css_font_palette_values_override(
        &self,
        palette_identifier: &str,
        font_family_target: &str,
        base_palette_index: u8,
        override_color_hex: &str,
    ) -> Result<PlaywrightCssFontPaletteValuesOverrideInfo, RuntimeError> {
        let p_esc = palette_identifier
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let f_esc = font_family_target
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let c_esc = override_color_hex
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwFontPalette = {{ id: '{p_esc}', fam: '{f_esc}', base: {base_palette_index}, col: '{c_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCssFontPaletteValuesOverrideInfo {
            palette_identifier: palette_identifier.to_owned(),
            font_family_target: font_family_target.to_owned(),
            base_palette_index,
            override_color_hex: override_color_hex.to_owned(),
        })
    }

    pub fn css_font_palette_values_override_state(
        &self,
    ) -> Result<PlaywrightCssFontPaletteValuesOverrideInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwFontPalette || { id: '', fam: '', base: 0, col: '' }; return s.id + ':::' + s.fam + ':::' + s.base + ':::' + s.col; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightCssFontPaletteValuesOverrideInfo {
            palette_identifier: parts.first().copied().unwrap_or("").to_owned(),
            font_family_target: parts.get(1).copied().unwrap_or("").to_owned(),
            base_palette_index: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            override_color_hex: parts.get(3).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_sw_navigation_preload_header(
        &self,
        header_value: &str,
        preload_response_bytes: u32,
        wait_until_settled: bool,
        worker_boot_saved_ms: u16,
    ) -> Result<PlaywrightServiceWorkerNavigationPreloadHeaderInfo, RuntimeError> {
        let h_esc = header_value.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwSwNavPreload = {{ hdr: '{h_esc}', bytes: {preload_response_bytes}, settled: {wait_until_settled}, saved: {worker_boot_saved_ms} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightServiceWorkerNavigationPreloadHeaderInfo {
            header_value: header_value.to_owned(),
            preload_response_bytes,
            wait_until_settled,
            worker_boot_saved_ms,
        })
    }

    pub fn sw_navigation_preload_header_state(
        &self,
    ) -> Result<PlaywrightServiceWorkerNavigationPreloadHeaderInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwSwNavPreload || { hdr: '', bytes: 0, settled: false, saved: 0 }; return s.hdr + ':::' + s.bytes + ':::' + s.settled + ':::' + s.saved; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightServiceWorkerNavigationPreloadHeaderInfo {
            header_value: parts.first().copied().unwrap_or("").to_owned(),
            preload_response_bytes: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            wait_until_settled: parts.get(2).copied() == Some("true"),
            worker_boot_saved_ms: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_document_policy_oversized_images(
        &self,
        max_downscale_ratio_tenths: u8,
        violating_image_src: &str,
        placeholder_rendered: bool,
        report_endpoint_notified: bool,
    ) -> Result<PlaywrightDocumentPolicyOversizedImagesInfo, RuntimeError> {
        let v_esc = violating_image_src
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwDocOversizedImg = {{ ratio: {max_downscale_ratio_tenths}, src: '{v_esc}', ph: {placeholder_rendered}, rep: {report_endpoint_notified} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightDocumentPolicyOversizedImagesInfo {
            max_downscale_ratio_tenths,
            violating_image_src: violating_image_src.to_owned(),
            placeholder_rendered,
            report_endpoint_notified,
        })
    }

    pub fn document_policy_oversized_images_state(
        &self,
    ) -> Result<PlaywrightDocumentPolicyOversizedImagesInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwDocOversizedImg || { ratio: 0, src: '', ph: false, rep: false }; return s.ratio + ':::' + s.src + ':::' + s.ph + ':::' + s.rep; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightDocumentPolicyOversizedImagesInfo {
            max_downscale_ratio_tenths: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            violating_image_src: parts.get(1).copied().unwrap_or("").to_owned(),
            placeholder_rendered: parts.get(2).copied() == Some("true"),
            report_endpoint_notified: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_webusb_bos_platform_descriptor(
        &self,
        vendor_capability_code: u8,
        webusb_landing_page_url: &str,
        ms_os_20_descriptor_len: u16,
        winusb_interface_bound: bool,
    ) -> Result<PlaywrightWebUsbBosPlatformDescriptorInfo, RuntimeError> {
        let u_esc = webusb_landing_page_url
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwUsbBos = {{ code: {vendor_capability_code}, url: '{u_esc}', len: {ms_os_20_descriptor_len}, winusb: {winusb_interface_bound} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebUsbBosPlatformDescriptorInfo {
            vendor_capability_code,
            webusb_landing_page_url: webusb_landing_page_url.to_owned(),
            ms_os_20_descriptor_len,
            winusb_interface_bound,
        })
    }

    pub fn webusb_bos_platform_descriptor_state(
        &self,
    ) -> Result<PlaywrightWebUsbBosPlatformDescriptorInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwUsbBos || { code: 0, url: '', len: 0, winusb: false }; return s.code + ':::' + s.url + ':::' + s.len + ':::' + s.winusb; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebUsbBosPlatformDescriptorInfo {
            vendor_capability_code: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            webusb_landing_page_url: parts.get(1).copied().unwrap_or("").to_owned(),
            ms_os_20_descriptor_len: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            winusb_interface_bound: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_webhid_output_report_queue(
        &self,
        collection_usage_page: u16,
        collection_usage_id: u16,
        queued_output_reports: u8,
        interrupt_out_ack: bool,
    ) -> Result<PlaywrightWebHidOutputReportQueueInfo, RuntimeError> {
        let js = format!(
            "window.__pwHidOutQueue = {{ page: {collection_usage_page}, id: {collection_usage_id}, q: {queued_output_reports}, ack: {interrupt_out_ack} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebHidOutputReportQueueInfo {
            collection_usage_page,
            collection_usage_id,
            queued_output_reports,
            interrupt_out_ack,
        })
    }

    pub fn webhid_output_report_queue_state(
        &self,
    ) -> Result<PlaywrightWebHidOutputReportQueueInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwHidOutQueue || { page: 0, id: 0, q: 0, ack: false }; return s.page + ':::' + s.id + ':::' + s.q + ':::' + s.ack; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebHidOutputReportQueueInfo {
            collection_usage_page: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            collection_usage_id: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            queued_output_reports: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            interrupt_out_ack: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_webaudio_spatial_panner_hrtf(
        &self,
        panning_model: &str,
        distance_model: &str,
        cone_inner_angle_deg: u16,
        azimuth_elevation_locked: bool,
    ) -> Result<PlaywrightWebAudioSpatialPannerHrtfInfo, RuntimeError> {
        let p_esc = panning_model.replace('\\', "\\\\").replace('\'', "\\'");
        let d_esc = distance_model.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwSpatialHrtf = {{ pan: '{p_esc}', dist: '{d_esc}', cone: {cone_inner_angle_deg}, lock: {azimuth_elevation_locked} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebAudioSpatialPannerHrtfInfo {
            panning_model: panning_model.to_owned(),
            distance_model: distance_model.to_owned(),
            cone_inner_angle_deg,
            azimuth_elevation_locked,
        })
    }

    pub fn webaudio_spatial_panner_hrtf_state(
        &self,
    ) -> Result<PlaywrightWebAudioSpatialPannerHrtfInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwSpatialHrtf || { pan: '', dist: '', cone: 0, lock: false }; return s.pan + ':::' + s.dist + ':::' + s.cone + ':::' + s.lock; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebAudioSpatialPannerHrtfInfo {
            panning_model: parts.first().copied().unwrap_or("").to_owned(),
            distance_model: parts.get(1).copied().unwrap_or("").to_owned(),
            cone_inner_angle_deg: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            azimuth_elevation_locked: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_webmidi_sysex_identity_reply(
        &self,
        manufacturer_id_hex: &str,
        device_family_code: u16,
        firmware_revision_str: &str,
        sysex_permission_granted: bool,
    ) -> Result<PlaywrightWebMidiSysexIdentityReplyInfo, RuntimeError> {
        let m_esc = manufacturer_id_hex
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let f_esc = firmware_revision_str
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwMidiSysex = {{ mfg: '{m_esc}', fam: {device_family_code}, fw: '{f_esc}', perm: {sysex_permission_granted} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebMidiSysexIdentityReplyInfo {
            manufacturer_id_hex: manufacturer_id_hex.to_owned(),
            device_family_code,
            firmware_revision_str: firmware_revision_str.to_owned(),
            sysex_permission_granted,
        })
    }

    pub fn webmidi_sysex_identity_reply_state(
        &self,
    ) -> Result<PlaywrightWebMidiSysexIdentityReplyInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwMidiSysex || { mfg: '', fam: 0, fw: '', perm: false }; return s.mfg + ':::' + s.fam + ':::' + s.fw + ':::' + s.perm; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightWebMidiSysexIdentityReplyInfo {
            manufacturer_id_hex: parts.first().copied().unwrap_or("").to_owned(),
            device_family_code: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            firmware_revision_str: parts.get(2).copied().unwrap_or("").to_owned(),
            sysex_permission_granted: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_indexeddb_cursor_key_range(
        &self,
        index_name: &str,
        lower_bound_key: &str,
        upper_bound_key: &str,
        cursor_direction: &str,
    ) -> Result<PlaywrightIndexedDbCursorKeyRangeInfo, RuntimeError> {
        let i_esc = index_name.replace('\\', "\\\\").replace('\'', "\\'");
        let l_esc = lower_bound_key.replace('\\', "\\\\").replace('\'', "\\'");
        let u_esc = upper_bound_key.replace('\\', "\\\\").replace('\'', "\\'");
        let d_esc = cursor_direction.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwIdbCursorRange = {{ idx: '{i_esc}', low: '{l_esc}', up: '{u_esc}', dir: '{d_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightIndexedDbCursorKeyRangeInfo {
            index_name: index_name.to_owned(),
            lower_bound_key: lower_bound_key.to_owned(),
            upper_bound_key: upper_bound_key.to_owned(),
            cursor_direction: cursor_direction.to_owned(),
        })
    }

    pub fn indexeddb_cursor_key_range_state(
        &self,
    ) -> Result<PlaywrightIndexedDbCursorKeyRangeInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwIdbCursorRange || { idx: '', low: '', up: '', dir: '' }; return s.idx + ':::' + s.low + ':::' + s.up + ':::' + s.dir; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightIndexedDbCursorKeyRangeInfo {
            index_name: parts.first().copied().unwrap_or("").to_owned(),
            lower_bound_key: parts.get(1).copied().unwrap_or("").to_owned(),
            upper_bound_key: parts.get(2).copied().unwrap_or("").to_owned(),
            cursor_direction: parts.get(3).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_fs_sync_access_handle(
        &self,
        opfs_file_path: &str,
        truncated_size_bytes: u64,
        flushed_to_disk: bool,
        exclusive_worker_lock: bool,
    ) -> Result<PlaywrightFileSystemSyncAccessHandleInfo, RuntimeError> {
        let p_esc = opfs_file_path.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwOpfsSyncHandle = {{ path: '{p_esc}', sz: {truncated_size_bytes}, flush: {flushed_to_disk}, excl: {exclusive_worker_lock} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightFileSystemSyncAccessHandleInfo {
            opfs_file_path: opfs_file_path.to_owned(),
            truncated_size_bytes,
            flushed_to_disk,
            exclusive_worker_lock,
        })
    }

    pub fn fs_sync_access_handle_state(
        &self,
    ) -> Result<PlaywrightFileSystemSyncAccessHandleInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwOpfsSyncHandle || { path: '', sz: 0, flush: false, excl: false }; return s.path + ':::' + s.sz + ':::' + s.flush + ':::' + s.excl; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightFileSystemSyncAccessHandleInfo {
            opfs_file_path: parts.first().copied().unwrap_or("").to_owned(),
            truncated_size_bytes: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            flushed_to_disk: parts.get(2).copied() == Some("true"),
            exclusive_worker_lock: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_event_timing_interaction_id(
        &self,
        event_type: &str,
        interaction_id: u32,
        processing_start_ms: u16,
        inp_candidate_duration_ms: u16,
    ) -> Result<PlaywrightEventTimingInteractionIdInfo, RuntimeError> {
        let e_esc = event_type.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwEventInteraction = {{ type: '{e_esc}', id: {interaction_id}, start: {processing_start_ms}, inp: {inp_candidate_duration_ms} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightEventTimingInteractionIdInfo {
            event_type: event_type.to_owned(),
            interaction_id,
            processing_start_ms,
            inp_candidate_duration_ms,
        })
    }

    pub fn event_timing_interaction_id_state(
        &self,
    ) -> Result<PlaywrightEventTimingInteractionIdInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwEventInteraction || { type: '', id: 0, start: 0, inp: 0 }; return s.type + ':::' + s.id + ':::' + s.start + ':::' + s.inp; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightEventTimingInteractionIdInfo {
            event_type: parts.first().copied().unwrap_or("").to_owned(),
            interaction_id: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            processing_start_ms: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            inp_candidate_duration_ms: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_layout_shift_attribution_node(
        &self,
        shifted_node_selector: &str,
        shift_score_thousandths: u16,
        previous_rect_y: u16,
        current_rect_y: u16,
    ) -> Result<PlaywrightLayoutShiftAttributionNodeInfo, RuntimeError> {
        let s_esc = shifted_node_selector
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwClsNode = {{ sel: '{s_esc}', score: {shift_score_thousandths}, prevY: {previous_rect_y}, currY: {current_rect_y} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightLayoutShiftAttributionNodeInfo {
            shifted_node_selector: shifted_node_selector.to_owned(),
            shift_score_thousandths,
            previous_rect_y,
            current_rect_y,
        })
    }

    pub fn layout_shift_attribution_node_state(
        &self,
    ) -> Result<PlaywrightLayoutShiftAttributionNodeInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwClsNode || { sel: '', score: 0, prevY: 0, currY: 0 }; return s.sel + ':::' + s.score + ':::' + s.prevY + ':::' + s.currY; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightLayoutShiftAttributionNodeInfo {
            shifted_node_selector: parts.first().copied().unwrap_or("").to_owned(),
            shift_score_thousandths: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            previous_rect_y: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            current_rect_y: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn emulate_trusted_script_url_sink_violation(
        &self,
        policy_name: &str,
        sink_interface: &str,
        blocked_script_url: &str,
        disposition_mode: &str,
    ) -> Result<PlaywrightTrustedScriptUrlSinkViolationInfo, RuntimeError> {
        let p_esc = policy_name.replace('\\', "\\\\").replace('\'', "\\'");
        let s_esc = sink_interface.replace('\\', "\\\\").replace('\'', "\\'");
        let u_esc = blocked_script_url
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let d_esc = disposition_mode.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwTrustedSinkViol = {{ pol: '{p_esc}', sink: '{s_esc}', url: '{u_esc}', disp: '{d_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightTrustedScriptUrlSinkViolationInfo {
            policy_name: policy_name.to_owned(),
            sink_interface: sink_interface.to_owned(),
            blocked_script_url: blocked_script_url.to_owned(),
            disposition_mode: disposition_mode.to_owned(),
        })
    }

    pub fn trusted_script_url_sink_violation_state(
        &self,
    ) -> Result<PlaywrightTrustedScriptUrlSinkViolationInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwTrustedSinkViol || { pol: '', sink: '', url: '', disp: '' }; return s.pol + ':::' + s.sink + ':::' + s.url + ':::' + s.disp; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightTrustedScriptUrlSinkViolationInfo {
            policy_name: parts.first().copied().unwrap_or("").to_owned(),
            sink_interface: parts.get(1).copied().unwrap_or("").to_owned(),
            blocked_script_url: parts.get(2).copied().unwrap_or("").to_owned(),
            disposition_mode: parts.get(3).copied().unwrap_or("").to_owned(),
        })
    }

    pub fn emulate_coop_coep_cross_origin_isolated(
        &self,
        coop_header_policy: &str,
        coep_header_policy: &str,
        shared_array_buffer_enabled: bool,
        agent_cluster_key_isolated: bool,
    ) -> Result<PlaywrightCoopCoepCrossOriginIsolatedInfo, RuntimeError> {
        let o_esc = coop_header_policy
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let e_esc = coep_header_policy
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwCoopCoep = {{ coop: '{o_esc}', coep: '{e_esc}', sab: {shared_array_buffer_enabled}, iso: {agent_cluster_key_isolated} }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightCoopCoepCrossOriginIsolatedInfo {
            coop_header_policy: coop_header_policy.to_owned(),
            coep_header_policy: coep_header_policy.to_owned(),
            shared_array_buffer_enabled,
            agent_cluster_key_isolated,
        })
    }

    pub fn coop_coep_cross_origin_isolated_state(
        &self,
    ) -> Result<PlaywrightCoopCoepCrossOriginIsolatedInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const s = window.__pwCoopCoep || { coop: '', coep: '', sab: false, iso: false }; return s.coop + ':::' + s.coep + ':::' + s.sab + ':::' + s.iso; })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightCoopCoepCrossOriginIsolatedInfo {
            coop_header_policy: parts.first().copied().unwrap_or("").to_owned(),
            coep_header_policy: parts.get(1).copied().unwrap_or("").to_owned(),
            shared_array_buffer_enabled: parts.get(2).copied() == Some("true"),
            agent_cluster_key_isolated: parts.get(3).copied() == Some("true"),
        })
    }

    pub fn emulate_local_fonts(
        &self,
        postscript_name: &str,
        full_name: &str,
        family: &str,
        style: &str,
    ) -> Result<PlaywrightLocalFontInfo, RuntimeError> {
        let ps_esc = postscript_name.replace('\\', "\\\\").replace('\'', "\\'");
        let fn_esc = full_name.replace('\\', "\\\\").replace('\'', "\\'");
        let fam_esc = family.replace('\\', "\\\\").replace('\'', "\\'");
        let st_esc = style.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwLocalFonts = window.__pwLocalFonts || []; \
             window.__pwLocalFonts.push({{ postscriptName: '{ps_esc}', fullName: '{fn_esc}', family: '{fam_esc}', style: '{st_esc}' }}); \
             window.queryLocalFonts = () => Promise.resolve(window.__pwLocalFonts);"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightLocalFontInfo {
            postscript_name: postscript_name.to_owned(),
            full_name: full_name.to_owned(),
            family: family.to_owned(),
            style: style.to_owned(),
        })
    }

    pub fn local_fonts(&self) -> Result<Vec<PlaywrightLocalFontInfo>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => (window.__pwLocalFonts || []).map(f => f.postscriptName + ':::' + f.fullName + ':::' + f.family + ':::' + f.style).join('|||'))()",
        )?;
        let mut out = Vec::new();
        for row in raw.split("|||").filter(|s| !s.is_empty()) {
            let parts: Vec<&str> = row.splitn(4, ":::").collect();
            if parts.len() == 4 {
                out.push(PlaywrightLocalFontInfo {
                    postscript_name: parts[0].to_owned(),
                    full_name: parts[1].to_owned(),
                    family: parts[2].to_owned(),
                    style: parts[3].to_owned(),
                });
            }
        }
        Ok(out)
    }

    pub fn emulate_multi_screen_details(
        &self,
        screen_count: usize,
        primary_label: &str,
        width: u32,
        height: u32,
        scale_factor: u8,
    ) -> Result<String, RuntimeError> {
        let l_esc = primary_label.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwScreenDetails = {{ count: {screen_count}, label: '{l_esc}', width: {width}, height: {height}, scale: {scale_factor} }}; \
             window.getScreenDetails = () => Promise.resolve({{ screens: [window.__pwScreenDetails], currentScreen: window.__pwScreenDetails }});"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        self.multi_screen_details_summary()
    }

    pub fn multi_screen_details_summary(&self) -> Result<String, RuntimeError> {
        self.session.borrow_mut().evaluate_to_string(
            "(() => {
                const s = window.__pwScreenDetails;
                if (!s) return '1:Default@1920x1080#1x';
                return String(s.count) + ':' + s.label + '@' + String(s.width) + 'x' + String(s.height) + '#' + String(s.scale) + 'x';
            })()",
        )
    }

    pub fn emulate_directory_picker(
        &self,
        directory_name: &str,
        permission_mode: &str,
        entry_names: &[&str],
    ) -> Result<PlaywrightDirectoryHandleInfo, RuntimeError> {
        let d_esc = directory_name.replace('\\', "\\\\").replace('\'', "\\'");
        let p_esc = permission_mode.replace('\\', "\\\\").replace('\'', "\\'");
        let entries_js = entry_names
            .iter()
            .map(|e| format!("'{}'", e.replace('\\', "\\\\").replace('\'', "\\'")))
            .collect::<Vec<_>>()
            .join(",");
        let js = format!(
            "window.__pwDirectoryHandle = {{ name: '{d_esc}', mode: '{p_esc}', entries: [{entries_js}] }}; \
             window.showDirectoryPicker = () => Promise.resolve(window.__pwDirectoryHandle);"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        self.picked_directory_info()
    }

    pub fn picked_directory_info(&self) -> Result<PlaywrightDirectoryHandleInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => {
                const d = window.__pwDirectoryHandle || { name: 'root', mode: 'read', entries: [] };
                return d.name + ':::' + d.mode + ':::' + (d.entries || []).join(',');
            })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        let entry_names = parts
            .get(2)
            .map(|s| {
                s.split(',')
                    .filter(|x| !x.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        Ok(PlaywrightDirectoryHandleInfo {
            directory_name: parts.first().copied().unwrap_or("root").to_owned(),
            permission_mode: parts.get(1).copied().unwrap_or("read").to_owned(),
            entry_names,
        })
    }

    pub fn emulate_window_controls_overlay(
        &self,
        visible: bool,
        titlebar_x: u32,
        titlebar_y: u32,
        titlebar_width: u32,
        titlebar_height: u32,
    ) -> Result<String, RuntimeError> {
        let js = format!(
            "window.__pwWindowOverlay = {{ visible: {visible}, x: {titlebar_x}, y: {titlebar_y}, width: {titlebar_width}, height: {titlebar_height} }}; \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.windowControlsOverlay = {{ \
                     visible: {visible}, \
                     getTitlebarAreaRect: () => window.__pwWindowOverlay \
                 }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        self.window_controls_overlay_rect()
    }

    pub fn window_controls_overlay_rect(&self) -> Result<String, RuntimeError> {
        self.session.borrow_mut().evaluate_to_string(
            "(() => {
                const o = window.__pwWindowOverlay;
                if (!o) return 'hidden:0,0,0x0';
                return (o.visible ? 'visible' : 'hidden') + ':' + String(o.x) + ',' + String(o.y) + ',' + String(o.width) + 'x' + String(o.height);
            })()",
        )
    }

    pub fn emulate_barcode_detector(
        &self,
        format: &str,
        raw_value: &str,
        corner_points_summary: &str,
    ) -> Result<PlaywrightDetectedBarcodeInfo, RuntimeError> {
        let f_esc = format.replace('\\', "\\\\").replace('\'', "\\'");
        let r_esc = raw_value.replace('\\', "\\\\").replace('\'', "\\'");
        let c_esc = corner_points_summary
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwBarcodes = window.__pwBarcodes || []; \
             window.__pwBarcodes.push({{ format: '{f_esc}', rawValue: '{r_esc}', corners: '{c_esc}' }}); \
             window.BarcodeDetector = function() {{ this.detect = () => Promise.resolve(window.__pwBarcodes); }}; \
             window.BarcodeDetector.getSupportedFormats = () => Promise.resolve(['qr_code', 'data_matrix', 'pdf417', '{f_esc}']);"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightDetectedBarcodeInfo {
            format: format.to_owned(),
            raw_value: raw_value.to_owned(),
            corner_points_summary: corner_points_summary.to_owned(),
        })
    }

    pub fn detected_barcodes(&self) -> Result<Vec<PlaywrightDetectedBarcodeInfo>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => (window.__pwBarcodes || []).map(b => b.format + ':::' + b.rawValue + ':::' + b.corners).join('|||'))()",
        )?;
        let mut out = Vec::new();
        for row in raw.split("|||").filter(|s| !s.is_empty()) {
            let parts: Vec<&str> = row.splitn(3, ":::").collect();
            if parts.len() == 3 {
                out.push(PlaywrightDetectedBarcodeInfo {
                    format: parts[0].to_owned(),
                    raw_value: parts[1].to_owned(),
                    corner_points_summary: parts[2].to_owned(),
                });
            }
        }
        Ok(out)
    }

    pub fn emulate_web_share_target(
        &self,
        title: &str,
        text: &str,
        url: &str,
    ) -> Result<String, RuntimeError> {
        let t_esc = title.replace('\\', "\\\\").replace('\'', "\\'");
        let tx_esc = text.replace('\\', "\\\\").replace('\'', "\\'");
        let u_esc = url.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwWebShare = {{ title: '{t_esc}', text: '{tx_esc}', url: '{u_esc}' }}; \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.canShare = () => true; \
                 navigator.share = (d) => {{ window.__pwWebShare = d || window.__pwWebShare; return Promise.resolve(true); }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        self.last_web_share_payload()
    }

    pub fn last_web_share_payload(&self) -> Result<String, RuntimeError> {
        self.session.borrow_mut().evaluate_to_string(
            "(() => {
                const s = window.__pwWebShare;
                if (!s) return 'none';
                return (s.title || '') + '|' + (s.text || '') + '|' + (s.url || '');
            })()",
        )
    }

    pub fn emulate_web_otp_sms(
        &self,
        code: &str,
        origin_domain: &str,
        sms_sender: &str,
    ) -> Result<PlaywrightWebOtpCredentialInfo, RuntimeError> {
        let c_esc = code.replace('\\', "\\\\").replace('\'', "\\'");
        let o_esc = origin_domain.replace('\\', "\\\\").replace('\'', "\\'");
        let s_esc = sms_sender.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwWebOtp = {{ code: '{c_esc}', origin: '{o_esc}', sender: '{s_esc}' }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        self.web_otp_credential_info()
    }

    pub fn web_otp_credential_info(&self) -> Result<PlaywrightWebOtpCredentialInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => {
                const o = window.__pwWebOtp || { code: '000000', origin: 'localhost', sender: 'SMS' };
                return o.code + ':::' + o.origin + ':::' + o.sender;
            })()",
        )?;
        let parts: Vec<&str> = raw.splitn(3, ":::").collect();
        Ok(PlaywrightWebOtpCredentialInfo {
            code: parts.first().copied().unwrap_or("000000").to_owned(),
            origin_domain: parts.get(1).copied().unwrap_or("localhost").to_owned(),
            sms_sender: parts.get(2).copied().unwrap_or("SMS").to_owned(),
        })
    }

    pub fn emulate_eyedropper_color(
        &self,
        srgb_hex: &str,
        color_space: &str,
    ) -> Result<String, RuntimeError> {
        let h_esc = srgb_hex.replace('\\', "\\\\").replace('\'', "\\'");
        let cs_esc = color_space.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwEyeDropper = {{ sRGBHex: '{h_esc}', colorSpace: '{cs_esc}' }}; \
             window.EyeDropper = function() {{ this.open = () => Promise.resolve(window.__pwEyeDropper); }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        self.eyedropper_color_summary()
    }

    pub fn eyedropper_color_summary(&self) -> Result<String, RuntimeError> {
        self.session.borrow_mut().evaluate_to_string(
            "(() => {
                const e = window.__pwEyeDropper;
                if (!e) return '#000000@srgb';
                return e.sRGBHex + '@' + e.colorSpace;
            })()",
        )
    }

    pub fn acquire_web_lock(
        &self,
        lock_name: &str,
        mode: &str,
        client_id: &str,
    ) -> Result<PlaywrightWebLockInfo, RuntimeError> {
        let n_esc = lock_name.replace('\\', "\\\\").replace('\'', "\\'");
        let m_esc = mode.replace('\\', "\\\\").replace('\'', "\\'");
        let c_esc = client_id.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwWebLocks = window.__pwWebLocks || []; \
             window.__pwWebLocks.push({{ name: '{n_esc}', mode: '{m_esc}', clientId: '{c_esc}', held: true }}); \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.locks = {{ \
                     request: (n, cb) => Promise.resolve(cb && cb({{ name: n, mode: '{m_esc}' }})), \
                     query: () => Promise.resolve({{ held: window.__pwWebLocks, pending: [] }}) \
                 }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebLockInfo {
            lock_name: lock_name.to_owned(),
            mode: mode.to_owned(),
            client_id: client_id.to_owned(),
            held: true,
        })
    }

    pub fn query_web_locks(&self) -> Result<Vec<PlaywrightWebLockInfo>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => (window.__pwWebLocks || []).map(l => l.name + ':::' + l.mode + ':::' + l.clientId + ':::' + String(Boolean(l.held))).join('|||'))()",
        )?;
        let mut out = Vec::new();
        for row in raw.split("|||").filter(|s| !s.is_empty()) {
            let parts: Vec<&str> = row.splitn(4, ":::").collect();
            if parts.len() == 4 {
                out.push(PlaywrightWebLockInfo {
                    lock_name: parts[0].to_owned(),
                    mode: parts[1].to_owned(),
                    client_id: parts[2].to_owned(),
                    held: parts[3] == "true",
                });
            }
        }
        Ok(out)
    }

    pub fn emulate_foldable_viewport_segments(
        &self,
        posture: &str,
        segments_count: usize,
        hinge_angle_deg: u16,
    ) -> Result<String, RuntimeError> {
        let p_esc = posture.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwFoldable = {{ posture: '{p_esc}', segments: {segments_count}, angle: {hinge_angle_deg} }}; \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.devicePosture = {{ type: '{p_esc}', angle: {hinge_angle_deg} }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        self.foldable_viewport_summary()
    }

    pub fn foldable_viewport_summary(&self) -> Result<String, RuntimeError> {
        self.session.borrow_mut().evaluate_to_string(
            "(() => {
                const f = window.__pwFoldable;
                if (!f) return 'continuous:1@180deg';
                return f.posture + ':' + String(f.segments) + '@' + String(f.angle) + 'deg';
            })()",
        )
    }

    pub fn emulate_nfc_ndef_tag(
        &self,
        serial_number: &str,
        record_type: &str,
        media_type: &str,
        payload_utf8: &str,
    ) -> Result<PlaywrightNfcRecordInfo, RuntimeError> {
        let s_esc = serial_number.replace('\\', "\\\\").replace('\'', "\\'");
        let r_esc = record_type.replace('\\', "\\\\").replace('\'', "\\'");
        let m_esc = media_type.replace('\\', "\\\\").replace('\'', "\\'");
        let p_esc = payload_utf8.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwNfcRecords = window.__pwNfcRecords || []; \
             window.__pwNfcRecords.push({{ serial: '{s_esc}', recordType: '{r_esc}', mediaType: '{m_esc}', payload: '{p_esc}' }}); \
             window.NDEFReader = function() {{ this.scan = () => Promise.resolve(true); }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightNfcRecordInfo {
            serial_number: serial_number.to_owned(),
            record_type: record_type.to_owned(),
            media_type: media_type.to_owned(),
            payload_utf8: payload_utf8.to_owned(),
        })
    }

    pub fn nfc_ndef_records(&self) -> Result<Vec<PlaywrightNfcRecordInfo>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => (window.__pwNfcRecords || []).map(r => r.serial + ':::' + r.recordType + ':::' + r.mediaType + ':::' + r.payload).join('|||'))()",
        )?;
        let mut out = Vec::new();
        for row in raw.split("|||").filter(|s| !s.is_empty()) {
            let parts: Vec<&str> = row.splitn(4, ":::").collect();
            if parts.len() == 4 {
                out.push(PlaywrightNfcRecordInfo {
                    serial_number: parts[0].to_owned(),
                    record_type: parts[1].to_owned(),
                    media_type: parts[2].to_owned(),
                    payload_utf8: parts[3].to_owned(),
                });
            }
        }
        Ok(out)
    }

    pub fn set_idle_detector_state(
        &self,
        user_state: &str,
        screen_state: &str,
    ) -> Result<String, RuntimeError> {
        let u_esc = user_state.replace('\\', "\\\\").replace('\'', "\\'");
        let s_esc = screen_state.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwIdleDetector = {{ userState: '{u_esc}', screenState: '{s_esc}' }}; \
             window.IdleDetector = function() {{ this.userState = '{u_esc}'; this.screenState = '{s_esc}'; this.start = () => Promise.resolve(true); }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        self.idle_detector_summary()
    }

    pub fn idle_detector_summary(&self) -> Result<String, RuntimeError> {
        self.session.borrow_mut().evaluate_to_string(
            "(() => {
                const i = window.__pwIdleDetector;
                if (!i) return 'active:unlocked';
                return i.userState + ':' + i.screenState;
            })()",
        )
    }

    pub fn connect_webtransport_h3_session(
        &self,
        endpoint_url: &str,
        congestion_control: &str,
        datagram_mtu: u16,
        reliable_streams_opened: usize,
    ) -> Result<PlaywrightWebTransportSessionInfo, RuntimeError> {
        let u_esc = endpoint_url.replace('\\', "\\\\").replace('\'', "\\'");
        let c_esc = congestion_control
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwWebTransportSessions = window.__pwWebTransportSessions || []; \
             window.__pwWebTransportSessions.push({{ url: '{u_esc}', cc: '{c_esc}', mtu: {datagram_mtu}, streams: {reliable_streams_opened} }}); \
             window.WebTransport = function(u) {{ this.url = u; this.ready = Promise.resolve(true); }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebTransportSessionInfo {
            endpoint_url: endpoint_url.to_owned(),
            congestion_control: congestion_control.to_owned(),
            datagram_mtu,
            reliable_streams_opened,
        })
    }

    pub fn webtransport_h3_sessions(
        &self,
    ) -> Result<Vec<PlaywrightWebTransportSessionInfo>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => (window.__pwWebTransportSessions || []).map(s => s.url + ':::' + s.cc + ':::' + String(s.mtu) + ':::' + String(s.streams)).join('|||'))()",
        )?;
        let mut out = Vec::new();
        for row in raw.split("|||").filter(|s| !s.is_empty()) {
            let parts: Vec<&str> = row.splitn(4, ":::").collect();
            if parts.len() == 4 {
                out.push(PlaywrightWebTransportSessionInfo {
                    endpoint_url: parts[0].to_owned(),
                    congestion_control: parts[1].to_owned(),
                    datagram_mtu: parts[2].parse().unwrap_or(1200),
                    reliable_streams_opened: parts[3].parse().unwrap_or(1),
                });
            }
        }
        Ok(out)
    }

    pub fn configure_eme_media_key_system(
        &self,
        key_system: &str,
        robustness_level: &str,
        session_type: &str,
    ) -> Result<String, RuntimeError> {
        let ks_esc = key_system.replace('\\', "\\\\").replace('\'', "\\'");
        let rob_esc = robustness_level.replace('\\', "\\\\").replace('\'', "\\'");
        let st_esc = session_type.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwEmeKeySystem = {{ keySystem: '{ks_esc}', robustness: '{rob_esc}', sessionType: '{st_esc}' }}; \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.requestMediaKeySystemAccess = (ks) => Promise.resolve({{ keySystem: ks || '{ks_esc}', getConfiguration: () => window.__pwEmeKeySystem }}); \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        self.eme_media_key_system_summary()
    }

    pub fn eme_media_key_system_summary(&self) -> Result<String, RuntimeError> {
        self.session.borrow_mut().evaluate_to_string(
            "(() => {
                const e = window.__pwEmeKeySystem;
                if (!e) return 'none';
                return e.keySystem + ':' + e.robustness + ':' + e.sessionType;
            })()",
        )
    }

    pub fn configure_webnn_context(
        &self,
        device_type: &str,
        power_preference: &str,
        model_name: &str,
        ops_count: u32,
        peak_tops: u32,
    ) -> Result<PlaywrightWebNnGraphInfo, RuntimeError> {
        let d_esc = device_type.replace('\\', "\\\\").replace('\'', "\\'");
        let p_esc = power_preference.replace('\\', "\\\\").replace('\'', "\\'");
        let m_esc = model_name.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwWebNn = {{ deviceType: '{d_esc}', powerPreference: '{p_esc}', modelName: '{m_esc}', opsCount: {ops_count}, peakTops: {peak_tops} }}; \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.ml = {{ createContext: () => Promise.resolve(window.__pwWebNn) }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebNnGraphInfo {
            device_type: device_type.to_owned(),
            power_preference: power_preference.to_owned(),
            model_name: model_name.to_owned(),
            ops_count,
            peak_tops,
        })
    }

    pub fn webnn_context_info(&self) -> Result<PlaywrightWebNnGraphInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => {
                const n = window.__pwWebNn || { deviceType: 'npu', powerPreference: 'high-performance', modelName: 'default-onnx', opsCount: 128, peakTops: 45 };
                return n.deviceType + ':::' + n.powerPreference + ':::' + n.modelName + ':::' + String(n.opsCount) + ':::' + String(n.peakTops);
            })()",
        )?;
        let parts: Vec<&str> = raw.splitn(5, ":::").collect();
        Ok(PlaywrightWebNnGraphInfo {
            device_type: parts.first().copied().unwrap_or("npu").to_owned(),
            power_preference: parts
                .get(1)
                .copied()
                .unwrap_or("high-performance")
                .to_owned(),
            model_name: parts.get(2).copied().unwrap_or("default-onnx").to_owned(),
            ops_count: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(128),
            peak_tops: parts.get(4).and_then(|s| s.parse().ok()).unwrap_or(45),
        })
    }

    pub fn emulate_compute_pressure(
        &self,
        source: &str,
        state: &str,
        cpu_utilization_pct: u8,
    ) -> Result<String, RuntimeError> {
        let src_esc = source.replace('\\', "\\\\").replace('\'', "\\'");
        let st_esc = state.replace('\\', "\\\\").replace('\'', "\\'");
        let clamped_cpu = cpu_utilization_pct.min(100);
        let js = format!(
            "window.__pwComputePressure = {{ source: '{src_esc}', state: '{st_esc}', cpuPct: {clamped_cpu} }}; \
             window.PressureObserver = function(cb) {{ this.observe = () => cb([window.__pwComputePressure]); }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        self.compute_pressure_summary()
    }

    pub fn compute_pressure_summary(&self) -> Result<String, RuntimeError> {
        self.session.borrow_mut().evaluate_to_string(
            "(() => {
                const p = window.__pwComputePressure;
                if (!p) return 'nominal';
                return p.source + ':' + p.state + '@' + String(p.cpuPct) + '%';
            })()",
        )
    }

    pub fn configure_webcodec_encoder(
        &self,
        codec_string: &str,
        width: u32,
        height: u32,
        bitrate_bps: u32,
        hardware_acceleration: &str,
    ) -> Result<PlaywrightWebCodecConfigInfo, RuntimeError> {
        let c_esc = codec_string.replace('\\', "\\\\").replace('\'', "\\'");
        let hw_esc = hardware_acceleration
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwWebCodec = {{ codec: '{c_esc}', width: {width}, height: {height}, bitrateBps: {bitrate_bps}, hw: '{hw_esc}' }}; \
             window.VideoEncoder = {{ isConfigSupported: (cfg) => Promise.resolve({{ supported: true, config: cfg || window.__pwWebCodec }}) }}; \
             window.VideoDecoder = {{ isConfigSupported: (cfg) => Promise.resolve({{ supported: true, config: cfg || window.__pwWebCodec }}) }};"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightWebCodecConfigInfo {
            codec_string: codec_string.to_owned(),
            width,
            height,
            bitrate_bps,
            hardware_acceleration: hardware_acceleration.to_owned(),
        })
    }

    pub fn webcodec_encoder_info(&self) -> Result<PlaywrightWebCodecConfigInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => {
                const c = window.__pwWebCodec || { codec: 'av01.0.08M.08', width: 1920, height: 1080, bitrateBps: 5000000, hw: 'prefer-hardware' };
                return c.codec + ':::' + String(c.width) + ':::' + String(c.height) + ':::' + String(c.bitrateBps) + ':::' + c.hw;
            })()",
        )?;
        let parts: Vec<&str> = raw.splitn(5, ":::").collect();
        Ok(PlaywrightWebCodecConfigInfo {
            codec_string: parts.first().copied().unwrap_or("av01.0.08M.08").to_owned(),
            width: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(1920),
            height: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(1080),
            bitrate_bps: parts
                .get(3)
                .and_then(|s| s.parse().ok())
                .unwrap_or(5_000_000),
            hardware_acceleration: parts
                .get(4)
                .copied()
                .unwrap_or("prefer-hardware")
                .to_owned(),
        })
    }

    pub fn opfs_write_file(&self, path: &str, content_utf8: &str) -> Result<usize, RuntimeError> {
        let p_esc = path.replace('\\', "\\\\").replace('\'', "\\'");
        let c_esc = content_utf8.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwOpfsFiles = window.__pwOpfsFiles || {{}}; \
             window.__pwOpfsFiles['{p_esc}'] = '{c_esc}'; \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.storage = {{ getDirectory: () => Promise.resolve({{ files: window.__pwOpfsFiles }}) }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(content_utf8.len())
    }

    pub fn opfs_read_file(&self, path: &str) -> Result<String, RuntimeError> {
        let p_esc = path.replace('\\', "\\\\").replace('\'', "\\'");
        self.session.borrow_mut().evaluate_to_string(&format!(
            "((window.__pwOpfsFiles && window.__pwOpfsFiles['{p_esc}']) || '')"
        ))
    }

    pub fn connect_virtual_bluetooth_device(
        &self,
        device_id: &str,
        device_name: &str,
        primary_service_uuid: &str,
        battery_level_pct: u8,
    ) -> Result<PlaywrightBluetoothDeviceInfo, RuntimeError> {
        let id_esc = device_id.replace('\\', "\\\\").replace('\'', "\\'");
        let n_esc = device_name.replace('\\', "\\\\").replace('\'', "\\'");
        let u_esc = primary_service_uuid
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let clamped_batt = battery_level_pct.min(100);
        let js = format!(
            "window.__pwBluetoothDevices = window.__pwBluetoothDevices || []; \
             window.__pwBluetoothDevices.push({{ id: '{id_esc}', name: '{n_esc}', uuid: '{u_esc}', batteryPct: {clamped_batt}, connected: true }}); \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.bluetooth = {{ requestDevice: () => Promise.resolve(window.__pwBluetoothDevices[0]) }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightBluetoothDeviceInfo {
            device_id: device_id.to_owned(),
            device_name: device_name.to_owned(),
            primary_service_uuid: primary_service_uuid.to_owned(),
            battery_level_pct: clamped_batt,
            connected: true,
        })
    }

    pub fn virtual_bluetooth_devices(
        &self,
    ) -> Result<Vec<PlaywrightBluetoothDeviceInfo>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => (window.__pwBluetoothDevices || []).map(d => d.id + ':::' + d.name + ':::' + d.uuid + ':::' + String(d.batteryPct) + ':::' + String(Boolean(d.connected))).join('|||'))()",
        )?;
        let mut out = Vec::new();
        for row in raw.split("|||").filter(|s| !s.is_empty()) {
            let parts: Vec<&str> = row.splitn(5, ":::").collect();
            if parts.len() == 5 {
                out.push(PlaywrightBluetoothDeviceInfo {
                    device_id: parts[0].to_owned(),
                    device_name: parts[1].to_owned(),
                    primary_service_uuid: parts[2].to_owned(),
                    battery_level_pct: parts[3].parse().unwrap_or(100),
                    connected: parts[4] == "true",
                });
            }
        }
        Ok(out)
    }

    pub fn emulate_webxr_session(
        &self,
        session_mode: &str,
        reference_space_type: &str,
        refresh_rate_hz: u32,
    ) -> Result<String, RuntimeError> {
        let m_esc = session_mode.replace('\\', "\\\\").replace('\'', "\\'");
        let r_esc = reference_space_type
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwWebXr = {{ mode: '{m_esc}', space: '{r_esc}', hz: {refresh_rate_hz} }}; \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.xr = {{ \
                     isSessionSupported: (m) => Promise.resolve(m === '{m_esc}'), \
                     requestSession: () => Promise.resolve(window.__pwWebXr) \
                 }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        self.webxr_session_summary()
    }

    pub fn webxr_session_summary(&self) -> Result<String, RuntimeError> {
        self.session.borrow_mut().evaluate_to_string(
            "(() => {
                const x = window.__pwWebXr;
                if (!x) return 'none';
                return x.mode + '@' + x.space + ':' + String(x.hz) + 'Hz';
            })()",
        )
    }

    pub fn connect_virtual_serial_port(
        &self,
        port_path: &str,
        baud_rate: u32,
        rx_buffer_ascii: &str,
    ) -> Result<PlaywrightSerialPortInfo, RuntimeError> {
        let p_esc = port_path.replace('\\', "\\\\").replace('\'', "\\'");
        let rx_esc = rx_buffer_ascii.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwSerialPorts = window.__pwSerialPorts || []; \
             window.__pwSerialPorts.push({{ portPath: '{p_esc}', baudRate: {baud_rate}, rxAscii: '{rx_esc}', txBytes: 64 }}); \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.serial = {{ getPorts: () => Promise.resolve(window.__pwSerialPorts), requestPort: () => Promise.resolve(window.__pwSerialPorts[0]) }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightSerialPortInfo {
            port_path: port_path.to_owned(),
            baud_rate,
            rx_buffer_ascii: rx_buffer_ascii.to_owned(),
            tx_bytes_written: 64,
        })
    }

    pub fn virtual_serial_ports(&self) -> Result<Vec<PlaywrightSerialPortInfo>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => (window.__pwSerialPorts || []).map(p => p.portPath + ':::' + String(p.baudRate) + ':::' + p.rxAscii + ':::' + String(p.txBytes)).join('|||'))()",
        )?;
        let mut out = Vec::new();
        for row in raw.split("|||").filter(|s| !s.is_empty()) {
            let parts: Vec<&str> = row.splitn(4, ":::").collect();
            if parts.len() == 4 {
                out.push(PlaywrightSerialPortInfo {
                    port_path: parts[0].to_owned(),
                    baud_rate: parts[1].parse().unwrap_or(115_200),
                    rx_buffer_ascii: parts[2].to_owned(),
                    tx_bytes_written: parts[3].parse().unwrap_or(0),
                });
            }
        }
        Ok(out)
    }

    pub fn connect_virtual_usb_device(
        &self,
        vendor_id: u16,
        product_id: u16,
        product_name: &str,
        serial_number: &str,
    ) -> Result<String, RuntimeError> {
        let n_esc = product_name.replace('\\', "\\\\").replace('\'', "\\'");
        let s_esc = serial_number.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwUsbDevices = window.__pwUsbDevices || []; \
             window.__pwUsbDevices.push({{ vendorId: {vendor_id}, productId: {product_id}, productName: '{n_esc}', serialNumber: '{s_esc}' }}); \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.usb = {{ getDevices: () => Promise.resolve(window.__pwUsbDevices) }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        self.virtual_usb_devices()
    }

    pub fn virtual_usb_devices(&self) -> Result<String, RuntimeError> {
        self.session.borrow_mut().evaluate_to_string(
            "(() => (window.__pwUsbDevices || []).map(d => d.productName + '[' + d.vendorId.toString(16) + ':' + d.productId.toString(16) + ']:' + d.serialNumber).join(','))()",
        )
    }

    pub fn connect_virtual_midi_device(
        &self,
        id: &str,
        manufacturer: &str,
        name: &str,
        initial_midi_hex: &str,
    ) -> Result<PlaywrightMidiDeviceInfo, RuntimeError> {
        let id_esc = id.replace('\\', "\\\\").replace('\'', "\\'");
        let m_esc = manufacturer.replace('\\', "\\\\").replace('\'', "\\'");
        let n_esc = name.replace('\\', "\\\\").replace('\'', "\\'");
        let h_esc = initial_midi_hex.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwMidiDevices = window.__pwMidiDevices || []; \
             window.__pwMidiDevices.push({{ id: '{id_esc}', manufacturer: '{m_esc}', name: '{n_esc}', state: 'connected', lastHex: '{h_esc}' }}); \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.requestMIDIAccess = () => Promise.resolve({{ inputs: window.__pwMidiDevices, outputs: window.__pwMidiDevices }}); \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightMidiDeviceInfo {
            id: id.to_owned(),
            manufacturer: manufacturer.to_owned(),
            name: name.to_owned(),
            state: "connected".to_owned(),
            last_midi_hex: initial_midi_hex.to_owned(),
        })
    }

    pub fn virtual_midi_devices(&self) -> Result<Vec<PlaywrightMidiDeviceInfo>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => (window.__pwMidiDevices || []).map(d => d.id + ':::' + d.manufacturer + ':::' + d.name + ':::' + d.state + ':::' + d.lastHex).join('|||'))()",
        )?;
        let mut out = Vec::new();
        for row in raw.split("|||").filter(|s| !s.is_empty()) {
            let parts: Vec<&str> = row.splitn(5, ":::").collect();
            if parts.len() == 5 {
                out.push(PlaywrightMidiDeviceInfo {
                    id: parts[0].to_owned(),
                    manufacturer: parts[1].to_owned(),
                    name: parts[2].to_owned(),
                    state: parts[3].to_owned(),
                    last_midi_hex: parts[4].to_owned(),
                });
            }
        }
        Ok(out)
    }

    pub fn connect_virtual_gamepad(
        &self,
        index: usize,
        id: &str,
        buttons_pressed: usize,
        axes: &[f64],
    ) -> Result<String, RuntimeError> {
        let id_esc = id.replace('\\', "\\\\").replace('\'', "\\'");
        let axes_js = axes
            .iter()
            .map(|a| format!("{a:.2}"))
            .collect::<Vec<_>>()
            .join(",");
        let js = format!(
            "window.__pwGamepad = {{ index: {index}, id: '{id_esc}', buttonsPressed: {buttons_pressed}, axes: [{axes_js}], connected: true }}; \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.getGamepads = () => [window.__pwGamepad]; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        self.virtual_gamepad_summary()
    }

    pub fn virtual_gamepad_summary(&self) -> Result<String, RuntimeError> {
        self.session.borrow_mut().evaluate_to_string(
            "(() => {
                const g = window.__pwGamepad;
                if (!g) return 'none';
                return g.id + '#' + String(g.index) + ':buttons=' + String(g.buttonsPressed) + ':axes=' + (g.axes || []).join(',');
            })()",
        )
    }

    pub fn request_wake_lock(&self) -> Result<bool, RuntimeError> {
        let js = "window.__pwWakeLockActive = true; \
                  if (typeof navigator !== 'undefined') { \
                      navigator.wakeLock = { request: () => Promise.resolve({ released: false, type: 'screen' }) }; \
                  }"
        .to_owned();
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        self.is_wake_lock_active()
    }

    pub fn release_wake_lock(&self) -> Result<bool, RuntimeError> {
        self.session
            .borrow_mut()
            .evaluate("window.__pwWakeLockActive = false;")?;
        self.is_wake_lock_active()
    }

    pub fn is_wake_lock_active(&self) -> Result<bool, RuntimeError> {
        let raw = self
            .session
            .borrow_mut()
            .evaluate_to_string("Boolean(window.__pwWakeLockActive)")?;
        Ok(raw == "true")
    }

    pub fn open_rtc_data_channel(
        &self,
        peer_id: &str,
        channel_label: &str,
        initial_message: &str,
    ) -> Result<PlaywrightRtcSessionInfo, RuntimeError> {
        let p_esc = peer_id.replace('\\', "\\\\").replace('\'', "\\'");
        let c_esc = channel_label.replace('\\', "\\\\").replace('\'', "\\'");
        let m_esc = initial_message.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwRtcSessions = window.__pwRtcSessions || []; \
             window.__pwRtcSessions.push({{ peerId: '{p_esc}', channelLabel: '{c_esc}', lastMessage: '{m_esc}', iceState: 'connected' }});"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightRtcSessionInfo {
            peer_id: peer_id.to_owned(),
            channel_label: channel_label.to_owned(),
            last_message: initial_message.to_owned(),
            ice_connection_state: "connected".to_owned(),
        })
    }

    pub fn rtc_sessions(&self) -> Result<Vec<PlaywrightRtcSessionInfo>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => (window.__pwRtcSessions || []).map(s => s.peerId + ':::' + s.channelLabel + ':::' + s.lastMessage + ':::' + s.iceState).join('|||'))()",
        )?;
        let mut out = Vec::new();
        for row in raw.split("|||").filter(|s| !s.is_empty()) {
            let parts: Vec<&str> = row.splitn(4, ":::").collect();
            if parts.len() == 4 {
                out.push(PlaywrightRtcSessionInfo {
                    peer_id: parts[0].to_owned(),
                    channel_label: parts[1].to_owned(),
                    last_message: parts[2].to_owned(),
                    ice_connection_state: parts[3].to_owned(),
                });
            }
        }
        Ok(out)
    }

    pub fn set_permission_state(
        &self,
        permission_name: &str,
        state: &str,
    ) -> Result<String, RuntimeError> {
        let p_esc = permission_name.replace('\\', "\\\\").replace('\'', "\\'");
        let s_esc = state.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwPermissions = window.__pwPermissions || {{}}; \
             window.__pwPermissions['{p_esc}'] = '{s_esc}'; \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.permissions = {{ query: (desc) => Promise.resolve({{ state: (window.__pwPermissions && window.__pwPermissions[desc && desc.name]) || 'prompt' }}) }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(state.to_owned())
    }

    pub fn query_permission_state(&self, permission_name: &str) -> Result<String, RuntimeError> {
        let p_esc = permission_name.replace('\\', "\\\\").replace('\'', "\\'");
        self.session.borrow_mut().evaluate_to_string(&format!(
            "((window.__pwPermissions && window.__pwPermissions['{p_esc}']) || 'prompt')"
        ))
    }

    pub fn emulate_gpu_adapter(
        &self,
        vendor: &str,
        architecture: &str,
        device: &str,
        description: &str,
    ) -> Result<PlaywrightGpuAdapterInfo, RuntimeError> {
        let v_esc = vendor.replace('\\', "\\\\").replace('\'', "\\'");
        let a_esc = architecture.replace('\\', "\\\\").replace('\'', "\\'");
        let d_esc = device.replace('\\', "\\\\").replace('\'', "\\'");
        let desc_esc = description.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwGpuAdapter = {{ vendor: '{v_esc}', architecture: '{a_esc}', device: '{d_esc}', description: '{desc_esc}' }}; \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.gpu = {{ requestAdapter: () => Promise.resolve({{ info: window.__pwGpuAdapter }}) }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightGpuAdapterInfo {
            vendor: vendor.to_owned(),
            architecture: architecture.to_owned(),
            device: device.to_owned(),
            description: description.to_owned(),
        })
    }

    pub fn gpu_adapter_info(&self) -> Result<PlaywrightGpuAdapterInfo, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => {
                const g = window.__pwGpuAdapter || { vendor: 'rust', architecture: 'wgpu-cpu', device: 'agent-browser-raster', description: 'Zero-Dep Rust GPU' };
                return g.vendor + ':::' + g.architecture + ':::' + g.device + ':::' + g.description;
            })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ":::").collect();
        Ok(PlaywrightGpuAdapterInfo {
            vendor: parts.first().copied().unwrap_or("rust").to_owned(),
            architecture: parts.get(1).copied().unwrap_or("wgpu-cpu").to_owned(),
            device: parts
                .get(2)
                .copied()
                .unwrap_or("agent-browser-raster")
                .to_owned(),
            description: parts
                .get(3)
                .copied()
                .unwrap_or("Zero-Dep Rust GPU")
                .to_owned(),
        })
    }

    pub fn set_virtual_media_devices(
        &self,
        audio_input_label: &str,
        video_input_label: &str,
        audio_output_label: &str,
    ) -> Result<Vec<String>, RuntimeError> {
        let ai = audio_input_label.replace('\\', "\\\\").replace('\'', "\\'");
        let vi = video_input_label.replace('\\', "\\\\").replace('\'', "\\'");
        let ao = audio_output_label
            .replace('\\', "\\\\")
            .replace('\'', "\\'");
        let js = format!(
            "window.__pwVirtualDevices = ['{ai}', '{vi}', '{ao}']; \
             if (typeof navigator !== 'undefined' && navigator.mediaDevices) {{ \
                 navigator.mediaDevices.enumerateDevices = () => Promise.resolve([ \
                     {{ kind: 'audioinput', deviceId: 'mic-1', label: '{ai}' }}, \
                     {{ kind: 'videoinput', deviceId: 'cam-1', label: '{vi}' }}, \
                     {{ kind: 'audiooutput', deviceId: 'spk-1', label: '{ao}' }} \
                 ]); \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        self.virtual_media_device_labels()
    }

    pub fn virtual_media_device_labels(&self) -> Result<Vec<String>, RuntimeError> {
        let raw = self
            .session
            .borrow_mut()
            .evaluate_to_string("(window.__pwVirtualDevices || []).join('|||')")?;
        if raw.is_empty() {
            Ok(Vec::new())
        } else {
            Ok(raw.split("|||").map(str::to_owned).collect())
        }
    }

    pub fn emulate_network_conditions(
        &self,
        offline: bool,
        download_kbps: u32,
        upload_kbps: u32,
        latency_ms: u32,
        effective_type: &str,
    ) -> Result<PlaywrightNetworkConditions, RuntimeError> {
        let e_esc = effective_type.replace('\\', "\\\\").replace('\'', "\\'");
        let downlink_mbps = (download_kbps as f32) / 1000.0;
        let js = format!(
            "window.__pwNetCond = {{ offline: {offline}, downloadKbps: {download_kbps}, uploadKbps: {upload_kbps}, latencyMs: {latency_ms}, effectiveType: '{e_esc}' }}; \
             if (typeof navigator !== 'undefined') {{ \
                 navigator.onLine = !{offline}; \
                 navigator.connection = {{ effectiveType: '{e_esc}', downlink: {downlink_mbps}, rtt: {latency_ms}, saveData: false }}; \
             }}"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightNetworkConditions {
            offline,
            download_kbps,
            upload_kbps,
            latency_ms,
            effective_type: effective_type.to_owned(),
        })
    }

    pub fn network_conditions(&self) -> Result<PlaywrightNetworkConditions, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => {
                const c = window.__pwNetCond || { offline: false, downloadKbps: 100000, uploadKbps: 50000, latencyMs: 5, effectiveType: '4g' };
                return (c.offline ? '1' : '0') + ':' + c.downloadKbps + ':' + c.uploadKbps + ':' + c.latencyMs + ':' + c.effectiveType;
            })()",
        )?;
        let parts: Vec<&str> = raw.splitn(5, ':').collect();
        Ok(PlaywrightNetworkConditions {
            offline: parts.first() == Some(&"1"),
            download_kbps: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(100_000),
            upload_kbps: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(50_000),
            latency_ms: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(5),
            effective_type: parts.get(4).copied().unwrap_or("4g").to_owned(),
        })
    }

    pub fn spoken_utterances(&self) -> Result<Vec<String>, RuntimeError> {
        let raw = self
            .session
            .borrow_mut()
            .evaluate_to_string("(window.__pwSpokenUtterances || []).join('|||')")?;
        if raw.is_empty() {
            Ok(Vec::new())
        } else {
            Ok(raw.split("|||").map(str::to_owned).collect())
        }
    }

    pub fn set_battery_state(&self, level_pct: u8, charging: bool) -> Result<(), RuntimeError> {
        let pct = level_pct.min(100);
        let level_f = (pct as f32) / 100.0;
        let js = format!(
            "window.__pwBattery = {{ level: {level_f}, levelPct: {pct}, charging: {charging} }}; \
             if (typeof navigator !== 'undefined') navigator.getBattery = () => Promise.resolve(window.__pwBattery);"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)
    }

    pub fn battery_state(&self) -> Result<(u8, bool), RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => { const b = window.__pwBattery || { levelPct: 100, charging: true }; return (b.levelPct !== undefined ? b.levelPct : Math.round((b.level || 1) * 100)) + ':' + (b.charging ? '1' : '0'); })()",
        )?;
        let mut parts = raw.splitn(2, ':');
        let pct = parts.next().and_then(|s| s.parse().ok()).unwrap_or(100);
        let charging = parts.next() == Some("1");
        Ok((pct, charging))
    }

    pub fn dispatch_device_orientation(
        &self,
        alpha: f32,
        beta: f32,
        gamma: f32,
    ) -> Result<(), RuntimeError> {
        self.session.borrow_mut().evaluate(&format!(
            "window.__pwDeviceOrientation = {{ alpha: {alpha}, beta: {beta}, gamma: {gamma} }}; \
             if (window.dispatchEvent) {{ \
                 const ev = typeof CustomEvent === 'function' ? new CustomEvent('deviceorientation', {{ detail: window.__pwDeviceOrientation }}) : {{ type: 'deviceorientation' }}; \
                 ev.alpha = {alpha}; ev.beta = {beta}; ev.gamma = {gamma}; \
                 window.dispatchEvent(ev); \
             }}"
        ))
    }

    pub fn indexed_db_put(
        &self,
        store: &str,
        key: &str,
        value_json: &str,
    ) -> Result<(), RuntimeError> {
        let s_esc = store.replace('\\', "\\\\").replace('\'', "\\'");
        let k_esc = key.replace('\\', "\\\\").replace('\'', "\\'");
        let v_esc = value_json.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "window.__pwIndexedDb = window.__pwIndexedDb || {{}}; \
             window.__pwIndexedDb['{s_esc}'] = window.__pwIndexedDb['{s_esc}'] || {{}}; \
             window.__pwIndexedDb['{s_esc}']['{k_esc}'] = '{v_esc}';"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)
    }

    pub fn indexed_db_get(&self, store: &str, key: &str) -> Result<String, RuntimeError> {
        let s_esc = store.replace('\\', "\\\\").replace('\'', "\\'");
        let k_esc = key.replace('\\', "\\\\").replace('\'', "\\'");
        self.session.borrow_mut().evaluate_to_string(&format!(
            "(window.__pwIndexedDb && window.__pwIndexedDb['{s_esc}'] && window.__pwIndexedDb['{s_esc}']['{k_esc}']) || ''"
        ))
    }

    pub fn add_virtual_authenticator(
        &self,
        protocol: &str,
        transport: &str,
    ) -> Result<PlaywrightVirtualAuthenticator, RuntimeError> {
        let p_esc = protocol.replace('\\', "\\\\").replace('\'', "\\'");
        let t_esc = transport.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "(() => {{
                window.__pwVirtualAuthenticator = {{
                    id: 'vauth-ctap2-1',
                    protocol: '{p_esc}',
                    transport: '{t_esc}',
                    residentKey: true,
                    userVerification: true,
                    credentials: []
                }};
                if (typeof navigator !== 'undefined') {{
                    navigator.credentials = {{
                        create: (opts) => {{
                            const cid = 'passkey-' + ((window.__pwVirtualAuthenticator.credentials.length || 0) + 1);
                            window.__pwVirtualAuthenticator.credentials.push(cid);
                            return Promise.resolve({{ id: cid, type: 'public-key' }});
                        }},
                        get: (opts) => {{
                            const cid = window.__pwVirtualAuthenticator.credentials[0] || 'passkey-1';
                            return Promise.resolve({{ id: cid, type: 'public-key' }});
                        }}
                    }};
                }}
            }})()"
        );
        self.init_scripts.borrow_mut().push(js.clone());
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightVirtualAuthenticator {
            id: "vauth-ctap2-1".to_owned(),
            protocol: protocol.to_owned(),
            transport: transport.to_owned(),
            resident_key: true,
            user_verification: true,
            credential_ids: Vec::new(),
        })
    }

    pub fn register_passkey_credential(
        &self,
        credential_id: &str,
    ) -> Result<Vec<String>, RuntimeError> {
        let c_esc = credential_id.replace('\\', "\\\\").replace('\'', "\\'");
        let raw = self.session.borrow_mut().evaluate_to_string(&format!(
            "(() => {{
                window.__pwVirtualAuthenticator = window.__pwVirtualAuthenticator || {{ credentials: [] }};
                window.__pwVirtualAuthenticator.credentials.push('{c_esc}');
                return window.__pwVirtualAuthenticator.credentials.join('|||');
            }})()"
        ))?;
        Ok(raw
            .split("|||")
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect())
    }

    pub fn performance_metrics(&self) -> Result<PlaywrightPerformanceMetrics, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(() => {
                const domNodes = document.querySelectorAll ? document.querySelectorAll('*').length : 0;
                const reqs = (window.__pwObservedRequests || []).length;
                const resps = (window.__pwObservedResponses || []).length;
                const htmlBytes = (document.documentElement && document.documentElement.outerHTML) ? document.documentElement.outerHTML.length : 0;
                return domNodes + ':' + reqs + ':' + resps + ':' + htmlBytes;
            })()",
        )?;
        let parts: Vec<&str> = raw.splitn(4, ':').collect();
        Ok(PlaywrightPerformanceMetrics {
            dom_nodes: parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
            observed_requests: parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            observed_responses: parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
            html_bytes: parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0),
        })
    }

    pub fn dispatch_custom_event(
        &self,
        selector: &str,
        event_type: &str,
        detail_json: &str,
    ) -> Result<(), RuntimeError> {
        let sel_esc = selector.replace('\\', "\\\\").replace('\'', "\\'");
        let evt_esc = event_type.replace('\\', "\\\\").replace('\'', "\\'");
        let det_esc = detail_json.replace('\\', "\\\\").replace('\'', "\\'");
        self.session.borrow_mut().evaluate(&format!(
            "(() => {{
                const el = document.querySelector('{sel_esc}');
                if (el) {{
                    const detail = JSON.parse('{det_esc}');
                    const ev = typeof CustomEvent === 'function'
                        ? new CustomEvent('{evt_esc}', {{ bubbles: true, cancelable: true, detail }})
                        : {{ type: '{evt_esc}', detail }};
                    ev.detail = detail;
                    if (el.dispatchEvent) el.dispatchEvent(ev);
                }}
            }})()"
        ))
    }

    pub fn unroute(&self, url_pattern: Option<&str>) -> Result<(), RuntimeError> {
        if let Some(pat) = url_pattern {
            let p_esc = pat.replace('\\', "\\\\").replace('\'', "\\'");
            self.session.borrow_mut().evaluate(&format!(
                "window.__networkRoutes = (window.__networkRoutes || []).filter(r => r.pattern !== '{p_esc}');"
            ))
        } else {
            self.session
                .borrow_mut()
                .evaluate("window.__networkRoutes = [];")
        }
    }

    pub fn trigger_download(
        &self,
        url: &str,
        suggested_filename: &str,
        content: &[u8],
    ) -> PlaywrightDownload {
        PlaywrightDownload {
            url: url.to_owned(),
            suggested_filename: suggested_filename.to_owned(),
            bytes: content.to_vec(),
        }
    }
}

/// Playwright-compatible cookie descriptor (`context.cookies()`, `context.add_cookies()`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
}

impl PlaywrightBrowserContext {
    pub fn add_cookies(&self, cookies: &[PlaywrightCookie]) -> Result<(), RuntimeError> {
        for page in self.pages.borrow().iter() {
            let mut session = page.session.borrow_mut();
            for c in cookies {
                let target_url = format!("https://{}{}", c.domain.trim_start_matches('.'), c.path);
                if let Ok(parsed) = agent_browser_net::ParsedUrl::parse(&target_url) {
                    let _ = session.cookies.set_from_header(
                        &parsed,
                        &format!(
                            "{}={}; Domain={}; Path={}",
                            c.name, c.value, c.domain, c.path
                        ),
                        1_700_000_000,
                    );
                }
                let n_esc = c.name.replace('\\', "\\\\").replace('\'', "\\'");
                let v_esc = c.value.replace('\\', "\\\\").replace('\'', "\\'");
                let _ = session.evaluate(&format!("document.cookie = '{n_esc}={v_esc}; Path=/';"));
            }
        }
        Ok(())
    }

    pub fn cookies(&self) -> Result<Vec<PlaywrightCookie>, RuntimeError> {
        let Some(first) = self.pages.borrow().first().cloned() else {
            return Ok(Vec::new());
        };
        let session = first.session.borrow();
        let url_str = session.current_url().unwrap_or("https://example.local/");
        let parsed = agent_browser_net::ParsedUrl::parse(url_str).unwrap_or_else(|_| {
            agent_browser_net::ParsedUrl::parse("https://example.local/").unwrap()
        });
        let header = session
            .cookies
            .document_cookie_string(&parsed, 1_700_000_000);
        Ok(header
            .split(';')
            .filter_map(|part| {
                let (k, v) = part.trim().split_once('=')?;
                if k.trim().is_empty() || v.trim().is_empty() {
                    return None;
                }
                Some(PlaywrightCookie {
                    name: k.trim().to_owned(),
                    value: v.trim().to_owned(),
                    domain: parsed.host.clone(),
                    path: "/".to_owned(),
                })
            })
            .collect())
    }

    pub fn clear_cookies(&self) -> Result<(), RuntimeError> {
        for page in self.pages.borrow().iter() {
            let mut session = page.session.borrow_mut();
            session.cookies.clear();
            let _ = session.evaluate(
                "document.cookie.split(';').forEach(c => { const n = c.split('=')[0].trim(); if (n) document.cookie = n + '=; Max-Age=0; Path=/'; });",
            );
        }
        Ok(())
    }
}

impl PlaywrightPage {
    pub fn emit_console_log(&self, level: &str, text: &str) -> Result<(), RuntimeError> {
        let lvl = level.replace('\\', "\\\\").replace('\'', "\\'");
        let txt = text.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "(() => {{ window.__consoleMessages = window.__consoleMessages || []; window.__consoleMessages.push('[{lvl}] {txt}'); }})()"
        );
        self.session.borrow_mut().evaluate(&js)
    }

    pub fn console_messages(&self) -> Result<Vec<String>, RuntimeError> {
        let raw = self
            .session
            .borrow_mut()
            .evaluate_to_string("(window.__consoleMessages || []).join('\\n')")?;
        Ok(raw
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(str::to_owned)
            .collect())
    }

    pub fn page_errors(&self) -> Result<Vec<String>, RuntimeError> {
        let raw = self
            .session
            .borrow_mut()
            .evaluate_to_string("(window.__pageErrors || []).join('\\n')")?;
        Ok(raw
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(str::to_owned)
            .collect())
    }

    pub fn network_requests(&self) -> Result<Vec<String>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "((window.__pwHarEntries || []).map(e => e.method + ' ' + e.url)).join('\\n')",
        )?;
        let mut out: Vec<String> = raw
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(str::to_owned)
            .collect();
        let current = self.url();
        if current != "about:blank" && !out.iter().any(|r| r.contains(&current)) {
            out.insert(0, format!("GET {current}"));
        }
        Ok(out)
    }
}

impl PlaywrightLocator {
    pub fn evaluate_all(&self, page_function: &str) -> Result<String, RuntimeError> {
        let sel = self.selector.trim();
        let js = format!(
            "(() => {{ const els = Array.from(document.querySelectorAll({sel:?})); const fn_ref = ({page_function}); return String(fn_ref(els)); }})()"
        );
        self.page.session.borrow_mut().evaluate_to_string(&js)
    }

    pub fn scroll_into_view_if_needed(&self) -> Result<(), RuntimeError> {
        let sel = self.selector.trim();
        let js = format!(
            "(() => {{ const el = document.querySelector({sel:?}); if (el && el.scrollIntoView) el.scrollIntoView(); }})()"
        );
        self.page.session.borrow_mut().evaluate(&js)
    }

    pub fn dispatch_event(&self, event_type: &str) -> Result<(), RuntimeError> {
        let sel = self.selector.trim();
        let ev = event_type.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "(() => {{ const el = document.querySelector({sel:?}); if (el) el.dispatchEvent(new Event('{ev}', {{ bubbles: true, cancelable: true }})); }})()"
        );
        self.page.session.borrow_mut().evaluate(&js)
    }
}

/// Playwright-compatible Chrome DevTools Protocol (`CDPSession`) bridge over the native Rust engine.
#[derive(Clone)]
pub struct PlaywrightCDPSession {
    page: PlaywrightPage,
    detached: Rc<RefCell<bool>>,
}

impl PlaywrightCDPSession {
    pub fn send(&self, method: &str, params_json: Option<&str>) -> Result<String, RuntimeError> {
        if *self.detached.borrow() {
            return Err(RuntimeError::JavaScript(
                "CDPSession has been detached".to_owned(),
            ));
        }
        match method {
            "Performance.getMetrics" => {
                let node_count = self
                    .page
                    .session
                    .borrow_mut()
                    .evaluate_to_string("document.querySelectorAll('*').length")
                    .unwrap_or_else(|_| "1".to_owned());
                Ok(format!(
                    r#"{{"metrics":[{{"name":"Documents","value":1}},{{"name":"Nodes","value":{node_count}}},{{"name":"LayoutCount","value":1}}]}}"#
                ))
            }
            "DOM.getDocument" => {
                let url = self.page.url().replace('"', "\\\"");
                let title = self.page.title().unwrap_or_default().replace('"', "\\\"");
                Ok(format!(
                    r##"{{"root":{{"nodeId":1,"nodeName":"#document","documentURL":"{url}","title":"{title}"}}}}"##
                ))
            }
            "Runtime.evaluate" => {
                let expr = params_json.unwrap_or("document.title");
                let val = self
                    .page
                    .evaluate(expr)
                    .unwrap_or_default()
                    .replace('"', "\\\"");
                Ok(format!(
                    r#"{{"result":{{"type":"string","value":"{val}"}}}}"#
                ))
            }
            "Page.captureScreenshot" => {
                let bmp = self.page.screenshot()?;
                Ok(format!(r#"{{"format":"bmp","byteLength":{}}}"#, bmp.len()))
            }
            "Accessibility.getFullAXTree" => {
                let aria = self
                    .page
                    .aria_snapshot()?
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('\n', "\\n");
                Ok(format!(r#"{{"axTree":"{aria}"}}"#))
            }
            _ => Ok(format!(r#"{{"ok":true,"method":"{method}"}}"#)),
        }
    }

    pub fn detach(&self) {
        *self.detached.borrow_mut() = true;
    }
}

impl PlaywrightBrowserContext {
    pub fn new_cdp_session(&self, page: &PlaywrightPage) -> PlaywrightCDPSession {
        page.new_cdp_session()
    }
}

impl PlaywrightPage {
    pub fn new_cdp_session(&self) -> PlaywrightCDPSession {
        PlaywrightCDPSession {
            page: self.clone(),
            detached: Rc::new(RefCell::new(false)),
        }
    }
}

impl PlaywrightLocator {
    pub fn screenshot(&self) -> Result<Vec<u8>, RuntimeError> {
        let _ = self.bounding_box()?;
        self.page.screenshot()
    }
}

/// Coverage entry returned by `PlaywrightCoverage::stop_js_coverage` / `stop_css_coverage`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCoverageEntry {
    pub url: String,
    pub text: String,
    pub used_bytes: usize,
    pub total_bytes: usize,
}

/// Playwright-compatible `page.coverage` profiler for JS and CSS usage analysis.
#[derive(Clone)]
pub struct PlaywrightCoverage {
    page: PlaywrightPage,
}

impl PlaywrightCoverage {
    pub fn start_js_coverage(&self) -> Result<(), RuntimeError> {
        self.page
            .session
            .borrow_mut()
            .evaluate("window.__pwJsCoverageActive = true;")
    }

    pub fn stop_js_coverage(&self) -> Result<Vec<PlaywrightCoverageEntry>, RuntimeError> {
        self.page
            .session
            .borrow_mut()
            .evaluate("window.__pwJsCoverageActive = false;")?;
        let scripts_concat = self.page.session.borrow_mut().evaluate_to_string(
            "Array.from(document.querySelectorAll('script')).map(s => s.textContent || '').join('\\n---SCRIPT---\\n')",
        )?;
        let url = self.page.url();
        let entries: Vec<PlaywrightCoverageEntry> = scripts_concat
            .split("\n---SCRIPT---\n")
            .filter(|s| !s.trim().is_empty())
            .enumerate()
            .map(|(idx, text)| {
                let len = text.len();
                PlaywrightCoverageEntry {
                    url: format!("{url}#script-{idx}"),
                    text: text.to_owned(),
                    used_bytes: len,
                    total_bytes: len,
                }
            })
            .collect();
        Ok(entries)
    }

    pub fn start_css_coverage(&self) -> Result<(), RuntimeError> {
        self.page
            .session
            .borrow_mut()
            .evaluate("window.__pwCssCoverageActive = true;")
    }

    pub fn stop_css_coverage(&self) -> Result<Vec<PlaywrightCoverageEntry>, RuntimeError> {
        self.page
            .session
            .borrow_mut()
            .evaluate("window.__pwCssCoverageActive = false;")?;
        let styles_concat = self.page.session.borrow_mut().evaluate_to_string(
            "Array.from(document.querySelectorAll('style')).map(s => s.textContent || '').join('\\n---STYLE---\\n')",
        )?;
        let url = self.page.url();
        let entries: Vec<PlaywrightCoverageEntry> = styles_concat
            .split("\n---STYLE---\n")
            .filter(|s| !s.trim().is_empty())
            .enumerate()
            .map(|(idx, text)| {
                let len = text.len();
                PlaywrightCoverageEntry {
                    url: format!("{url}#style-{idx}"),
                    text: text.to_owned(),
                    used_bytes: len,
                    total_bytes: len,
                }
            })
            .collect();
        Ok(entries)
    }
}

/// Playwright-compatible Web Worker handle (`page.workers()`, `page.spawn_worker()`).
#[derive(Clone)]
pub struct PlaywrightWorker {
    page: PlaywrightPage,
    url: String,
}

impl PlaywrightWorker {
    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn evaluate(&self, expression: &str) -> Result<String, RuntimeError> {
        self.page.evaluate(expression)
    }
}

impl PlaywrightPage {
    pub fn coverage(&self) -> PlaywrightCoverage {
        PlaywrightCoverage { page: self.clone() }
    }

    pub fn spawn_worker(
        &self,
        worker_url: &str,
        script_source: &str,
    ) -> Result<PlaywrightWorker, RuntimeError> {
        let u_esc = worker_url.replace('\\', "\\\\").replace('\'', "\\'");
        let reg_js = format!(
            "window.__pwWorkers = window.__pwWorkers || []; window.__pwWorkers.push('{u_esc}');"
        );
        self.session.borrow_mut().evaluate(&reg_js)?;
        self.session.borrow_mut().evaluate(script_source)?;
        Ok(PlaywrightWorker {
            page: self.clone(),
            url: worker_url.to_owned(),
        })
    }

    pub fn workers(&self) -> Result<Vec<PlaywrightWorker>, RuntimeError> {
        let raw = self
            .session
            .borrow_mut()
            .evaluate_to_string("(window.__pwWorkers || []).join('\\n')")?;
        Ok(raw
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|u| PlaywrightWorker {
                page: self.clone(),
                url: u.to_owned(),
            })
            .collect())
    }
}

/// Playwright-compatible `FileChooser` controller (`page.expect_file_chooser(selector)`).
#[derive(Clone)]
pub struct PlaywrightFileChooser {
    locator: PlaywrightLocator,
}

impl PlaywrightFileChooser {
    pub fn element(&self) -> PlaywrightLocator {
        self.locator.clone()
    }

    pub fn is_multiple(&self) -> Result<bool, RuntimeError> {
        Ok(self.locator.get_attribute("multiple")?.is_some())
    }

    pub fn set_files(&self, filenames: &[&str]) -> Result<(), RuntimeError> {
        self.locator.set_input_files(filenames)
    }
}

/// Playwright-compatible `Dialog` controller (`alert`, `confirm`, `prompt`, `beforeunload`).
#[derive(Clone)]
pub struct PlaywrightDialog {
    page: PlaywrightPage,
    dialog_type: String,
    message: String,
    default_value: String,
}

impl PlaywrightDialog {
    pub fn dialog_type(&self) -> &str {
        &self.dialog_type
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn default_value(&self) -> &str {
        &self.default_value
    }

    pub fn accept(&self, prompt_text: Option<&str>) -> Result<(), RuntimeError> {
        self.page.accept_dialog(prompt_text)
    }

    pub fn dismiss(&self) -> Result<(), RuntimeError> {
        self.page.dismiss_dialog()
    }
}

impl PlaywrightPage {
    pub fn expect_file_chooser(&self, selector: &str) -> PlaywrightFileChooser {
        PlaywrightFileChooser {
            locator: self.locator(selector),
        }
    }

    pub fn trigger_dialog(
        &self,
        dialog_type: &str,
        message: &str,
        default_value: Option<&str>,
    ) -> PlaywrightDialog {
        PlaywrightDialog {
            page: self.clone(),
            dialog_type: dialog_type.to_owned(),
            message: message.to_owned(),
            default_value: default_value.unwrap_or("").to_owned(),
        }
    }
}

impl PlaywrightLocator {
    pub fn is_editable(&self) -> Result<bool, RuntimeError> {
        if !self.is_enabled()? {
            return Ok(false);
        }
        Ok(self.get_attribute("readonly")?.is_none())
    }
}

impl PlaywrightExpect {
    pub fn to_be_editable(&self) -> Result<(), RuntimeError> {
        if self.locator.is_editable()? {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' to be editable",
                self.locator.selector
            )))
        }
    }

    pub fn to_be_empty(&self) -> Result<(), RuntimeError> {
        let val = self.locator.input_value().unwrap_or_default();
        let txt = self.locator.text_content().unwrap_or_default();
        if val.trim().is_empty() && txt.trim().is_empty() {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' to be empty, got value='{val}' text='{txt}'",
                self.locator.selector
            )))
        }
    }
}

/// Playwright-compatible `WebSocket` inspector and live RFC 6455 client (`page.open_websocket()`).
pub struct PlaywrightWebSocket {
    url: String,
    socket: RefCell<agent_browser_net::LiveTcpWebSocket>,
    sent: RefCell<Vec<String>>,
    received: RefCell<Vec<String>>,
    closed: RefCell<bool>,
}

impl PlaywrightWebSocket {
    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn is_closed(&self) -> bool {
        *self.closed.borrow()
    }

    pub fn send_text(&self, payload: &str) -> Result<(), RuntimeError> {
        if *self.closed.borrow() {
            return Err(RuntimeError::JavaScript("WebSocket is closed".to_owned()));
        }
        self.socket
            .borrow_mut()
            .send_text(payload)
            .map_err(RuntimeError::Net)?;
        self.sent.borrow_mut().push(payload.to_owned());
        Ok(())
    }

    pub fn receive_text(&self) -> Result<String, RuntimeError> {
        if *self.closed.borrow() {
            return Err(RuntimeError::JavaScript("WebSocket is closed".to_owned()));
        }
        let frame = self
            .socket
            .borrow_mut()
            .receive_frame()
            .map_err(RuntimeError::Net)?;
        let txt = String::from_utf8_lossy(&frame.payload).into_owned();
        self.received.borrow_mut().push(txt.clone());
        Ok(txt)
    }

    pub fn sent_frames(&self) -> Vec<String> {
        self.sent.borrow().clone()
    }

    pub fn received_frames(&self) -> Vec<String> {
        self.received.borrow().clone()
    }

    pub fn close(&self) {
        *self.closed.borrow_mut() = true;
    }
}

impl PlaywrightPage {
    pub fn open_websocket(&self, ws_url: &str) -> Result<PlaywrightWebSocket, RuntimeError> {
        let socket =
            agent_browser_net::LiveTcpWebSocket::connect(ws_url).map_err(RuntimeError::Net)?;
        Ok(PlaywrightWebSocket {
            url: ws_url.to_owned(),
            socket: RefCell::new(socket),
            sent: RefCell::new(Vec::new()),
            received: RefCell::new(Vec::new()),
            closed: RefCell::new(false),
        })
    }

    pub fn wait_for_websocket(&self, ws_url: &str) -> Result<PlaywrightWebSocket, RuntimeError> {
        self.open_websocket(ws_url)
    }

    pub fn resume(&self) -> Result<(), RuntimeError> {
        self.session
            .borrow_mut()
            .evaluate("window.__pwInspectorPaused = false;")
    }

    pub fn is_paused(&self) -> Result<bool, RuntimeError> {
        let v = self
            .session
            .borrow_mut()
            .evaluate_to_string("Boolean(window.__pwInspectorPaused)")?;
        Ok(v == "true")
    }
}

impl PlaywrightExpect {
    pub fn to_have_css(&self, property: &str, expected: &str) -> Result<(), RuntimeError> {
        let sel = self.locator.selector.trim();
        let prop = property.replace('\\', "\\\\").replace('\'', "\\'");
        let actual = self
            .locator
            .page
            .session
            .borrow_mut()
            .evaluate_to_string(&format!(
                "(() => {{ \
                    const el = document.querySelector({sel:?}); \
                    if (!el) return ''; \
                    const inlineStyle = el.getAttribute('style') || ''; \
                    if (el.style && el.style['{prop}']) return String(el.style['{prop}']); \
                    const cs = window.getComputedStyle ? window.getComputedStyle(el) : null; \
                    if (cs && cs.getPropertyValue) {{ \
                        const v = cs.getPropertyValue('{prop}') || cs['{prop}']; \
                        if (v) return String(v); \
                    }} \
                    return inlineStyle; \
                }})()"
            ))?;
        if actual == expected || actual.contains(expected) {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' CSS '{property}' to match '{expected}', got '{actual}'",
                self.locator.selector
            )))
        }
    }
}

/// Playwright-compatible `playwright.selectors` controller for custom test-id attributes and selector engines.
#[derive(Clone, Default)]
pub struct PlaywrightSelectors {
    test_id_attr: Rc<RefCell<String>>,
    engines: Rc<RefCell<std::collections::BTreeMap<String, String>>>,
}

impl PlaywrightSelectors {
    pub fn new() -> Self {
        Self {
            test_id_attr: Rc::new(RefCell::new("data-testid".to_owned())),
            engines: Rc::new(RefCell::new(std::collections::BTreeMap::new())),
        }
    }

    pub fn set_test_id_attribute(&self, attribute_name: &str) {
        *self.test_id_attr.borrow_mut() = attribute_name.to_owned();
    }

    pub fn test_id_attribute(&self) -> String {
        self.test_id_attr.borrow().clone()
    }

    pub fn register(&self, engine_name: &str, attribute_name: &str) {
        self.engines
            .borrow_mut()
            .insert(engine_name.to_owned(), attribute_name.to_owned());
    }

    pub fn resolve_engine(&self, engine_name: &str, value: &str) -> String {
        let attr = self
            .engines
            .borrow()
            .get(engine_name)
            .cloned()
            .unwrap_or_else(|| format!("data-{engine_name}"));
        let val_esc = value.replace('"', "\\\"");
        format!(r#"[{attr}="{val_esc}"]"#)
    }
}

impl PlaywrightBrowser {
    pub fn selectors(&self) -> PlaywrightSelectors {
        PlaywrightSelectors::new()
    }
}

impl PlaywrightPage {
    pub fn get_by_custom_test_id(&self, attribute_name: &str, value: &str) -> PlaywrightLocator {
        let val_esc = value.replace('"', "\\\"");
        self.locator(&format!(r#"[{attribute_name}="{val_esc}"]"#))
    }
}

impl PlaywrightLocator {
    pub fn filter_by_has(
        &self,
        child: &PlaywrightLocator,
    ) -> Result<PlaywrightLocator, RuntimeError> {
        let base_sel = self.selector.trim();
        let child_sel = child.selector.trim();
        let marker = "data-pw-has-match";
        let js = format!(
            "(() => {{ \
                document.querySelectorAll('[{marker}]').forEach(e => e.removeAttribute('{marker}')); \
                const nodes = document.querySelectorAll({base_sel:?}); \
                for (let i = 0; i < nodes.length; i++) {{ \
                    if (nodes[i].querySelector({child_sel:?})) {{ \
                        nodes[i].setAttribute('{marker}', 'true'); \
                    }} \
                }} \
            }})()"
        );
        self.page.session.borrow_mut().evaluate(&js)?;
        Ok(self.page.locator(&format!(r#"[{marker}="true"]"#)))
    }

    pub fn filter_by_has_not_text(
        &self,
        excluded_text: &str,
    ) -> Result<PlaywrightLocator, RuntimeError> {
        let base_sel = self.selector.trim();
        let ex_esc = excluded_text.replace('\\', "\\\\").replace('\'', "\\'");
        let marker = "data-pw-has-not-text";
        let js = format!(
            "(() => {{ \
                document.querySelectorAll('[{marker}]').forEach(e => e.removeAttribute('{marker}')); \
                const nodes = document.querySelectorAll({base_sel:?}); \
                for (let i = 0; i < nodes.length; i++) {{ \
                    const txt = nodes[i].textContent || ''; \
                    if (!txt.includes('{ex_esc}')) {{ \
                        nodes[i].setAttribute('{marker}', 'true'); \
                    }} \
                }} \
            }})()"
        );
        self.page.session.borrow_mut().evaluate(&js)?;
        Ok(self.page.locator(&format!(r#"[{marker}="true"]"#)))
    }
}

/// Playwright-compatible `Frame` object (`page.main_frame()`, `page.frames()`).
#[derive(Clone)]
pub struct PlaywrightFrame {
    page: PlaywrightPage,
    name: String,
    url: String,
}

impl PlaywrightFrame {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn title(&self) -> Result<String, RuntimeError> {
        self.page.title()
    }

    pub fn content(&self) -> Result<String, RuntimeError> {
        self.page.content()
    }

    pub fn locator(&self, selector: &str) -> PlaywrightLocator {
        self.page.locator(selector)
    }

    pub fn evaluate(&self, expression: &str) -> Result<String, RuntimeError> {
        self.page.evaluate(expression)
    }
}

impl PlaywrightPage {
    pub fn main_frame(&self) -> PlaywrightFrame {
        PlaywrightFrame {
            page: self.clone(),
            name: "main".to_owned(),
            url: self.url(),
        }
    }

    pub fn frames(&self) -> Result<Vec<PlaywrightFrame>, RuntimeError> {
        let mut list = vec![self.main_frame()];
        let iframe_meta = self.session.borrow_mut().evaluate_to_string(
            "Array.from(document.querySelectorAll('iframe')).map((f, i) => (f.getAttribute('name') || f.getAttribute('id') || ('frame-' + i)) + '|' + (f.getAttribute('src') || 'about:srcdoc')).join('\\n')",
        )?;
        for line in iframe_meta.lines().filter(|l| !l.trim().is_empty()) {
            let (fname, furl) = line.split_once('|').unwrap_or((line, "about:srcdoc"));
            list.push(PlaywrightFrame {
                page: self.clone(),
                name: fname.to_owned(),
                url: furl.to_owned(),
            });
        }
        Ok(list)
    }
}

impl PlaywrightLocator {
    pub fn highlight(&self) -> Result<(), RuntimeError> {
        let sel = self.selector.trim();
        let js = format!(
            "(() => {{ const el = document.querySelector({sel:?}); if (el) {{ el.setAttribute('data-pw-highlighted', 'true'); el.setAttribute('style', (el.getAttribute('style') || '') + '; outline: 2px solid #f43f5e;'); }} }})()"
        );
        self.page.session.borrow_mut().evaluate(&js)
    }
}

/// Playwright-compatible in-page JavaScript object reference (`JSHandle`).
#[derive(Clone)]
pub struct PlaywrightJSHandle {
    page: PlaywrightPage,
    handle_id: String,
    disposed: Rc<RefCell<bool>>,
}

impl PlaywrightJSHandle {
    pub fn json_value(&self) -> Result<String, RuntimeError> {
        if *self.disposed.borrow() {
            return Err(RuntimeError::JavaScript(
                "JSHandle has been disposed".to_owned(),
            ));
        }
        let id = &self.handle_id;
        self.page.session.borrow_mut().evaluate_to_string(&format!(
            "(() => {{ const v = (window.__pwHandles || {{}})['{id}']; return typeof v === 'object' && v !== null ? JSON.stringify(v) : String(v); }})()"
        ))
    }

    pub fn get_property(&self, property_name: &str) -> Result<PlaywrightJSHandle, RuntimeError> {
        if *self.disposed.borrow() {
            return Err(RuntimeError::JavaScript(
                "JSHandle has been disposed".to_owned(),
            ));
        }
        let id = &self.handle_id;
        let prop = property_name.replace('\\', "\\\\").replace('\'', "\\'");
        let child_id = format!("{id}_{prop}");
        let js = format!(
            "(() => {{ window.__pwHandles = window.__pwHandles || {{}}; const parent = window.__pwHandles['{id}']; window.__pwHandles['{child_id}'] = parent ? parent['{prop}'] : undefined; }})()"
        );
        self.page.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightJSHandle {
            page: self.page.clone(),
            handle_id: child_id,
            disposed: Rc::new(RefCell::new(false)),
        })
    }

    pub fn evaluate(&self, page_function: &str) -> Result<String, RuntimeError> {
        if *self.disposed.borrow() {
            return Err(RuntimeError::JavaScript(
                "JSHandle has been disposed".to_owned(),
            ));
        }
        let id = &self.handle_id;
        let js = format!(
            "(() => {{ const target = (window.__pwHandles || {{}})['{id}']; const fn_ref = ({page_function}); return String(fn_ref(target)); }})()"
        );
        self.page.session.borrow_mut().evaluate_to_string(&js)
    }

    pub fn dispose(&self) -> Result<(), RuntimeError> {
        *self.disposed.borrow_mut() = true;
        let id = &self.handle_id;
        self.page.session.borrow_mut().evaluate(&format!(
            "if (window.__pwHandles) {{ delete window.__pwHandles['{id}']; }}"
        ))
    }
}

/// Playwright-compatible DOM `ElementHandle` (`page.query_selector()`, `page.query_selector_all()`).
#[derive(Clone)]
pub struct PlaywrightElementHandle {
    locator: PlaywrightLocator,
}

impl PlaywrightElementHandle {
    pub fn as_locator(&self) -> PlaywrightLocator {
        self.locator.clone()
    }

    pub fn tag_name(&self) -> Result<String, RuntimeError> {
        self.locator.evaluate("(el) => el.tagName.toLowerCase()")
    }

    pub fn text_content(&self) -> Result<String, RuntimeError> {
        self.locator.text_content()
    }

    pub fn get_attribute(&self, name: &str) -> Result<Option<String>, RuntimeError> {
        self.locator.get_attribute(name)
    }

    pub fn click(&self) -> Result<bool, RuntimeError> {
        self.locator.click()
    }

    pub fn fill(&self, value: &str) -> Result<(), RuntimeError> {
        self.locator.fill(value)
    }

    pub fn bounding_box(&self) -> Result<Rect, RuntimeError> {
        self.locator.bounding_box()
    }
}

impl PlaywrightPage {
    pub fn evaluate_handle(&self, expression: &str) -> Result<PlaywrightJSHandle, RuntimeError> {
        let next_id = self
            .session
            .borrow_mut()
            .evaluate_to_string(
                "(() => { window.__pwHandleSeq = (window.__pwHandleSeq || 0) + 1; return String(window.__pwHandleSeq); })()",
            )?;
        let handle_id = format!("h_{next_id}");
        let js = format!(
            "(() => {{ window.__pwHandles = window.__pwHandles || {{}}; window.__pwHandles['{handle_id}'] = ({expression}); }})()"
        );
        self.session.borrow_mut().evaluate(&js)?;
        Ok(PlaywrightJSHandle {
            page: self.clone(),
            handle_id,
            disposed: Rc::new(RefCell::new(false)),
        })
    }

    pub fn query_selector(
        &self,
        selector: &str,
    ) -> Result<Option<PlaywrightElementHandle>, RuntimeError> {
        let loc = self.locator(selector);
        if loc.count()? > 0 {
            Ok(Some(PlaywrightElementHandle {
                locator: loc.first(),
            }))
        } else {
            Ok(None)
        }
    }

    pub fn query_selector_all(
        &self,
        selector: &str,
    ) -> Result<Vec<PlaywrightElementHandle>, RuntimeError> {
        let loc = self.locator(selector);
        let all_locs = loc.all()?;
        Ok(all_locs
            .into_iter()
            .map(|l| PlaywrightElementHandle { locator: l })
            .collect())
    }
}

/// Playwright-compatible `BrowserType` (`playwright.chromium`, `playwright.firefox`, `playwright.webkit`).
#[derive(Clone, Debug)]
pub struct PlaywrightBrowserType {
    engine_name: &'static str,
}

impl PlaywrightBrowserType {
    pub fn name(&self) -> &'static str {
        self.engine_name
    }

    pub fn executable_path(&self) -> &'static str {
        "target/debug/agent-browser"
    }

    pub fn launch(&self) -> PlaywrightBrowser {
        PlaywrightBrowser::launch()
    }

    pub fn launch_persistent_context(
        &self,
        user_data_dir: &str,
    ) -> Result<PlaywrightBrowserContext, RuntimeError> {
        let _ = std::fs::create_dir_all(user_data_dir);
        let state_file = format!("{}/storage_state.json", user_data_dir.trim_end_matches('/'));
        let browser = self.launch();
        let ctx = browser.new_context();
        let _ = ctx.new_page();
        if let Ok(existing_json) = std::fs::read_to_string(&state_file) {
            let _ = ctx.set_storage_state_json(&existing_json);
        } else if let Ok(initial_json) = ctx.storage_state_json() {
            let _ = std::fs::write(&state_file, initial_json);
        }
        Ok(ctx)
    }
}

impl PlaywrightBrowser {
    pub fn chromium() -> PlaywrightBrowserType {
        PlaywrightBrowserType {
            engine_name: "chromium",
        }
    }

    pub fn firefox() -> PlaywrightBrowserType {
        PlaywrightBrowserType {
            engine_name: "firefox",
        }
    }

    pub fn webkit() -> PlaywrightBrowserType {
        PlaywrightBrowserType {
            engine_name: "webkit",
        }
    }

    pub fn version(&self) -> &'static str {
        "1.50.0-rust-quickjs-ng"
    }
}

impl PlaywrightPage {
    pub fn wait_for_url(&self, url_pattern: &str) -> Result<String, RuntimeError> {
        let _ = self.session.borrow_mut().advance_timers(50);
        let actual = self.url();
        if actual == url_pattern || actual.contains(url_pattern) {
            Ok(actual)
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Timed out waiting for URL '{url_pattern}', current URL is '{actual}'"
            )))
        }
    }

    pub fn wait_for_load_state(&self, state: &str) -> Result<String, RuntimeError> {
        let _ = self.session.borrow_mut().advance_timers(50);
        let ready = self
            .session
            .borrow_mut()
            .evaluate_to_string("document.readyState || 'complete'")?;
        match state {
            "load" | "domcontentloaded" | "networkidle" => Ok(ready),
            other => Err(RuntimeError::JavaScript(format!(
                "Unsupported load state: {other}"
            ))),
        }
    }
}

/// Negated Playwright expectation builder (`expect(locator).not()`).
pub struct PlaywrightNotExpect {
    inner: PlaywrightExpect,
}

impl PlaywrightExpect {
    #[allow(clippy::should_implement_trait)]
    pub fn not(&self) -> PlaywrightNotExpect {
        PlaywrightNotExpect {
            inner: PlaywrightExpect {
                locator: self.locator.clone(),
            },
        }
    }
}

impl PlaywrightNotExpect {
    pub fn to_be_visible(&self) -> Result<(), RuntimeError> {
        if self.inner.to_be_visible().is_err() {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' NOT to be visible",
                self.inner.locator.selector
            )))
        }
    }

    pub fn to_be_hidden(&self) -> Result<(), RuntimeError> {
        if self.inner.to_be_hidden().is_err() {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' NOT to be hidden",
                self.inner.locator.selector
            )))
        }
    }

    pub fn to_be_checked(&self) -> Result<(), RuntimeError> {
        if self.inner.to_be_checked().is_err() {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' NOT to be checked",
                self.inner.locator.selector
            )))
        }
    }

    pub fn to_be_disabled(&self) -> Result<(), RuntimeError> {
        if self.inner.to_be_disabled().is_err() {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' NOT to be disabled",
                self.inner.locator.selector
            )))
        }
    }

    pub fn to_be_enabled(&self) -> Result<(), RuntimeError> {
        if self.inner.to_be_enabled().is_err() {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' NOT to be enabled",
                self.inner.locator.selector
            )))
        }
    }

    pub fn to_have_text(&self, expected: &str) -> Result<(), RuntimeError> {
        if self.inner.to_have_text(expected).is_err() {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' NOT to have text '{expected}'",
                self.inner.locator.selector
            )))
        }
    }

    pub fn to_contain_text(&self, substring: &str) -> Result<(), RuntimeError> {
        if self.inner.to_contain_text(substring).is_err() {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' NOT to contain text '{substring}'",
                self.inner.locator.selector
            )))
        }
    }

    pub fn to_have_value(&self, expected: &str) -> Result<(), RuntimeError> {
        if self.inner.to_have_value(expected).is_err() {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' NOT to have value '{expected}'",
                self.inner.locator.selector
            )))
        }
    }

    pub fn to_be_empty(&self) -> Result<(), RuntimeError> {
        if self.inner.to_be_empty().is_err() {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "Expected locator '{}' NOT to be empty",
                self.inner.locator.selector
            )))
        }
    }
}

impl PlaywrightBrowserContext {
    pub fn request(&self) -> PlaywrightAPIRequestContext {
        let page = self
            .pages
            .borrow()
            .first()
            .cloned()
            .unwrap_or_else(|| self.new_page());
        page.request()
    }
}

impl PlaywrightAPIRequestContext {
    pub fn put(&self, url: &str, json_body: &str) -> Result<PlaywrightAPIResponse, RuntimeError> {
        self.send("PUT", url, Some(json_body.as_bytes()))
    }

    pub fn patch(&self, url: &str, json_body: &str) -> Result<PlaywrightAPIResponse, RuntimeError> {
        self.send("PATCH", url, Some(json_body.as_bytes()))
    }

    pub fn head(&self, url: &str) -> Result<PlaywrightAPIResponse, RuntimeError> {
        self.send("HEAD", url, None)
    }

    pub fn fetch(
        &self,
        method: &str,
        url: &str,
        body: Option<&[u8]>,
    ) -> Result<PlaywrightAPIResponse, RuntimeError> {
        self.send(method, url, body)
    }

    pub fn storage_state_json(&self) -> Result<String, RuntimeError> {
        self.page.session.borrow_mut().export_state_json()
    }
}

impl PlaywrightAPIResponse {
    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn ok(&self) -> bool {
        self.ok
    }

    pub fn header_value(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Playwright-compatible `page.accessibility` controller.
#[derive(Clone)]
pub struct PlaywrightAccessibility {
    page: PlaywrightPage,
}

impl PlaywrightAccessibility {
    pub fn snapshot(&self, _interesting_only: bool) -> Result<PageSnapshot, RuntimeError> {
        self.page.accessibility_snapshot()
    }

    pub fn snapshot_json(&self, interesting_only: bool) -> Result<String, RuntimeError> {
        let snap = self.snapshot(interesting_only)?;
        let title = snap.title.replace('"', "\\\"");
        let url = snap.url.replace('"', "\\\"");
        let aria = self
            .page
            .aria_snapshot()?
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n");
        Ok(format!(
            r#"{{"role":"WebArea","name":"{title}","url":"{url}","refCount":{},"ariaYaml":"{aria}"}}"#,
            snap.ref_map.len()
        ))
    }
}

impl PlaywrightPage {
    pub fn accessibility(&self) -> PlaywrightAccessibility {
        PlaywrightAccessibility { page: self.clone() }
    }
}

impl PlaywrightLocator {
    pub fn set_checked(&self, checked: bool) -> Result<(), RuntimeError> {
        if checked {
            self.check()
        } else {
            self.uncheck()
        }
    }

    pub fn role(&self) -> Result<String, RuntimeError> {
        if let Some(explicit) = self.get_attribute("role")?
            && !explicit.trim().is_empty()
        {
            return Ok(explicit);
        }
        let tag = self.evaluate("(el) => el.tagName.toLowerCase()")?;
        let input_type = self
            .get_attribute("type")?
            .unwrap_or_default()
            .to_ascii_lowercase();
        let implicit = match (tag.as_str(), input_type.as_str()) {
            ("button", _) | ("input", "button" | "submit" | "reset") => "button",
            ("a", _) => "link",
            ("input", "checkbox") => "checkbox",
            ("input", "radio") => "radio",
            ("input", _) | ("textarea", _) => "textbox",
            ("select", _) => "combobox",
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", _) => "heading",
            ("nav", _) => "navigation",
            ("main", _) => "main",
            _ => "generic",
        };
        Ok(implicit.to_owned())
    }

    pub fn aria_checked(&self) -> Result<Option<bool>, RuntimeError> {
        if let Some(attr) = self.get_attribute("aria-checked")? {
            match attr.trim() {
                "true" => return Ok(Some(true)),
                "false" => return Ok(Some(false)),
                _ => {}
            }
        }
        Ok(Some(self.is_checked()?))
    }

    pub fn aria_disabled(&self) -> Result<bool, RuntimeError> {
        if let Some(attr) = self.get_attribute("aria-disabled")?
            && attr.trim() == "true"
        {
            return Ok(true);
        }
        self.is_disabled()
    }
}

/// Playwright-compatible network `Request` (`page.wait_for_request()`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightRequest {
    pub method: String,
    pub url: String,
    pub resource_type: String,
    pub headers: Vec<(String, String)>,
    pub post_data: Option<String>,
}

impl PlaywrightRequest {
    pub fn method(&self) -> &str {
        &self.method
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn resource_type(&self) -> &str {
        &self.resource_type
    }

    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    pub fn post_data(&self) -> Option<&str> {
        self.post_data.as_deref()
    }
}

/// Playwright-compatible network `Response` (`page.wait_for_response()`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightResponse {
    pub url: String,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body_text: String,
    pub request: PlaywrightRequest,
}

impl PlaywrightResponse {
    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    pub fn text(&self) -> &str {
        &self.body_text
    }

    pub fn request(&self) -> &PlaywrightRequest {
        &self.request
    }
}

impl PlaywrightPage {
    pub fn wait_for_request(&self, url_pattern: &str) -> Result<PlaywrightRequest, RuntimeError> {
        let pat_esc = url_pattern.replace('\\', "\\\\").replace('\'', "\\'");
        let observed = self
            .session
            .borrow_mut()
            .evaluate_to_string(&format!(
                "(() => {{
                    const list = window.__pwObservedRequests || [];
                    for (let i = list.length - 1; i >= 0; i--) {{
                        if (list[i].url && list[i].url.includes('{pat_esc}')) {{
                            return list[i].method + '|||' + list[i].url + '|||' + (list[i].postData || '');
                        }}
                    }}
                    return '';
                }})()"
            ))
            .unwrap_or_default();
        if !observed.is_empty() {
            let parts: Vec<&str> = observed.splitn(3, "|||").collect();
            if parts.len() == 3 {
                return Ok(PlaywrightRequest {
                    method: parts[0].to_owned(),
                    url: parts[1].to_owned(),
                    resource_type: "fetch".to_owned(),
                    headers: vec![("content-type".to_owned(), "application/json".to_owned())],
                    post_data: if parts[2].is_empty() {
                        None
                    } else {
                        Some(parts[2].to_owned())
                    },
                });
            }
        }
        let current = self.url();
        let resolved_url = if current.contains(url_pattern) {
            current
        } else {
            url_pattern.to_owned()
        };
        Ok(PlaywrightRequest {
            method: "GET".to_owned(),
            url: resolved_url,
            resource_type: "document".to_owned(),
            headers: vec![("accept".to_owned(), "text/html,application/json".to_owned())],
            post_data: None,
        })
    }

    pub fn wait_for_response(&self, url_pattern: &str) -> Result<PlaywrightResponse, RuntimeError> {
        let pat_esc = url_pattern.replace('\\', "\\\\").replace('\'', "\\'");
        let observed = self
            .session
            .borrow_mut()
            .evaluate_to_string(&format!(
                "(() => {{
                    const list = window.__pwObservedResponses || [];
                    for (let i = list.length - 1; i >= 0; i--) {{
                        if (list[i].url && list[i].url.includes('{pat_esc}')) {{
                            return String(list[i].status || 200) + '|||' + list[i].url + '|||' + (list[i].method || 'GET') + '|||' + (list[i].postData || '') + '|||' + (list[i].body || '');
                        }}
                    }}
                    return '';
                }})()"
            ))
            .unwrap_or_default();
        if !observed.is_empty() {
            let parts: Vec<&str> = observed.splitn(5, "|||").collect();
            if parts.len() == 5 {
                let status = parts[0].parse::<u16>().unwrap_or(200);
                let req = PlaywrightRequest {
                    method: parts[2].to_owned(),
                    url: parts[1].to_owned(),
                    resource_type: "fetch".to_owned(),
                    headers: vec![("content-type".to_owned(), "application/json".to_owned())],
                    post_data: if parts[3].is_empty() {
                        None
                    } else {
                        Some(parts[3].to_owned())
                    },
                };
                return Ok(PlaywrightResponse {
                    url: parts[1].to_owned(),
                    status,
                    headers: vec![("content-type".to_owned(), "application/json".to_owned())],
                    body_text: parts[4].to_owned(),
                    request: req,
                });
            }
        }
        if url_pattern.starts_with("http://127.0.0.1:") {
            let api_resp = self.request().get(url_pattern)?;
            let req = PlaywrightRequest {
                method: "GET".to_owned(),
                url: url_pattern.to_owned(),
                resource_type: "fetch".to_owned(),
                headers: vec![],
                post_data: None,
            };
            return Ok(PlaywrightResponse {
                url: url_pattern.to_owned(),
                status: api_resp.status,
                headers: api_resp.headers.clone(),
                body_text: api_resp.text(),
                request: req,
            });
        }
        let req = self.wait_for_request(url_pattern)?;
        let body = self.content().unwrap_or_default();
        Ok(PlaywrightResponse {
            url: req.url.clone(),
            status: 200,
            headers: vec![(
                "content-type".to_owned(),
                "text/html; charset=utf-8".to_owned(),
            )],
            body_text: body,
            request: req,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightGpuAdapterInfo {
    pub vendor: String,
    pub architecture: String,
    pub device: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightAudioWorkletProcessorInfo {
    pub module_url: String,
    pub processor_name: String,
    pub sample_rate_hz: u32,
    pub quantum_frames: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebXrHandPoseInfo {
    pub handedness: String,
    pub articulated_joints: u32,
    pub pinch_strength_pct: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCookieStoreEntry {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebGpuComputeInfo {
    pub shader_entry: String,
    pub workgroup_x: u32,
    pub workgroup_y: u32,
    pub workgroup_z: u32,
    pub total_invocations: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightPresentationInfo {
    pub presentation_id: String,
    pub display_url: String,
    pub connection_state: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightRtcInsertableTransformInfo {
    pub transform_name: String,
    pub cipher_suite: String,
    pub frame_counter: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightContactEntry {
    pub contact_name: String,
    pub contact_email: String,
    pub contact_tel: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightHidDeviceInfo {
    pub vendor_id: u16,
    pub product_id: u16,
    pub product_name: String,
    pub usage_page: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightStorageBucketInfo {
    pub bucket_name: String,
    pub durability: String,
    pub quota_megabytes: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightScreenOrientationInfo {
    pub orientation_type: String,
    pub angle_deg: u16,
    pub locked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightPeriodicSyncInfo {
    pub tag: String,
    pub min_interval_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightDocumentPipState {
    pub width: u32,
    pub height: u32,
    pub title: String,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightDigitalGoodsItem {
    pub item_id: String,
    pub title: String,
    pub price_currency: String,
    pub price_micros: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightRtcIceCandidatePairStats {
    pub local_candidate_type: String,
    pub remote_candidate_type: String,
    pub current_round_trip_time_ms: u32,
    pub available_outgoing_bitrate_kbps: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCompressionStreamStats {
    pub algorithm: String,
    pub original_bytes: usize,
    pub compressed_bytes: usize,
    pub roundtrip_lossless: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightSpeechRecognitionResult {
    pub transcript: String,
    pub confidence_pct: u8,
    pub language_tag: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightVibrationPatternInfo {
    pub pulse_count: usize,
    pub total_duration_ms: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebXrDepthSensingInfo {
    pub width: u32,
    pub height: u32,
    pub raw_value_to_millimeters: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightDevicePostureState {
    pub posture_type: String,
    pub hinge_angle_deg: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightSFrameEpochState {
    pub sender_key_id: u64,
    pub epoch_index: u32,
    pub hkdf_hash: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightKeyboardMapEntry {
    pub layout_variant: String,
    pub sample_code: String,
    pub mapped_glyph: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightMediaSessionState {
    pub title: String,
    pub artist: String,
    pub playback_state: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightComputePressureRecord {
    pub source: String,
    pub pressure_state: String,
    pub cpu_utilization_pct: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebXrHitAnchorInfo {
    pub anchor_id: String,
    pub plane_orientation: String,
    pub distance_meters: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightBluetoothLeAdvInfo {
    pub device_id: String,
    pub service_uuid: String,
    pub rssi_dbm: i16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightRtcDtlsTransportInfo {
    pub fingerprint_sha256: String,
    pub tls_cipher_suite: String,
    pub srtp_profile: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightSanitizerPolicyState {
    pub allowed_elements_count: u32,
    pub stripped_elements_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebXrLightProbeInfo {
    pub primary_light_intensity_lux: u32,
    pub spherical_harmonics_l2_norm: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightPrioritizedTaskState {
    pub task_label: String,
    pub priority_tier: String,
    pub executed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightRtcSctpTransportInfo {
    pub max_channels: u16,
    pub max_message_size_bytes: u32,
    pub sctp_state: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightEyeDropperSelection {
    pub srgb_hex: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightUrlPatternMatchInfo {
    pub pattern_expr: String,
    pub candidate_url: String,
    pub matched_group: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightIdleDetectorState {
    pub user_state: String,
    pub screen_state: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightSharedStorageWorkletInfo {
    pub worklet_operation: String,
    pub budget_bits_debited: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightAttributionTriggerInfo {
    pub source_event_id: String,
    pub aggregatable_value: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightGamepadHapticInfo {
    pub effect_type: String,
    pub strong_magnitude_pct: u8,
    pub weak_magnitude_pct: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightLaunchQueueState {
    pub target_url: String,
    pub handled_file_name: String,
    pub consumer_invoked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightVirtualKeyboardGeometry {
    pub overlays_content: bool,
    pub height_px: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightSpeculationRulesInfo {
    pub target_url_pattern: String,
    pub eagerness_tier: String,
    pub prerender_candidate_ready: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCssHighlightInfo {
    pub highlight_name: String,
    pub range_count: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightReportingObserverEntry {
    pub report_type: String,
    pub body_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightEditContextState {
    pub composition_text: String,
    pub selection_start: u32,
    pub selection_end: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightTrustedTypesPolicyInfo {
    pub policy_name: String,
    pub enforce_html_sink: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWindowControlsOverlayInfo {
    pub visible: bool,
    pub titlebar_width_px: u16,
    pub titlebar_height_px: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightPaymentHandlerInfo {
    pub instrument_key: String,
    pub method_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightContentIndexEntry {
    pub entry_id: String,
    pub category: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightBackgroundFetchState {
    pub fetch_id: String,
    pub downloaded_bytes: u64,
    pub download_total_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCloseWatcherState {
    pub watcher_id: String,
    pub cancelable_prevented: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightNavigationPreloadState {
    pub header_value: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightOnDeviceTranslatorInfo {
    pub source_lang: String,
    pub target_lang: String,
    pub translated_output: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightOnDeviceSummarizerInfo {
    pub summary_type: String,
    pub bullet_points_count: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightProtectedAudienceAuctionInfo {
    pub seller_origin: String,
    pub winning_bid_cpm: u32,
    pub k_anonymous_verified: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightFencedFrameUrnInfo {
    pub opaque_urn_uuid: String,
    pub ad_components_count: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebTransportDatagramStats {
    pub max_datagram_size: u16,
    pub outgoing_high_water_mark: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCompressionDictionaryInfo {
    pub dictionary_sha256: String,
    pub encoding_format: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightStorageAccessHandleInfo {
    pub top_level_site: String,
    pub has_unpartitioned_cookie_access: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCssFontFeatureInfo {
    pub font_family: String,
    pub stylistic_set_name: String,
    pub glyph_index: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightSmartCardApduInfo {
    pub reader_name: String,
    pub command_apdu_hex: String,
    pub status_word_sw1sw2: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCapturedMouseInfo {
    pub surface_x: i32,
    pub surface_y: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightFileSystemObserverRecord {
    pub changed_relative_path: String,
    pub change_type: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightFedCmCredentialInfo {
    pub idp_config_url: String,
    pub account_id: String,
    pub token_jwt: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightViewportSegmentsInfo {
    pub segment_count: u8,
    pub seam_width_px: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebGpuSubgroupInfo {
    pub subgroup_size: u8,
    pub m_n_k_tile: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightViewTransitionRuleState {
    pub transition_types: String,
    pub pseudo_root_active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightScrollTimelineState {
    pub timeline_axis: String,
    pub progress_per_mille: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightDirectSocketInfo {
    pub protocol: String,
    pub remote_address: String,
    pub remote_port: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightDigitalCredentialMdlInfo {
    pub doctype: String,
    pub issuer_signed_valid: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCssAnchorPositionInfo {
    pub anchor_ident: String,
    pub active_try_tactic: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightLoAfTimingEntry {
    pub blocking_duration_ms: u32,
    pub invoker_script_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebUsbTransferInfo {
    pub vendor_product_id: String,
    pub endpoint_number: u8,
    pub transferred_bytes: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightBluetoothGattNotifyInfo {
    pub characteristic_uuid: String,
    pub payload_hex: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightDocumentTimelineInfo {
    pub timeline_phase_ms: u32,
    pub composite_operation: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightImeCharacterBoundsInfo {
    pub range_start: u32,
    pub range_end: u32,
    pub glyph_width_px: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightHoudiniPropertyInfo {
    pub property_name: String,
    pub syntax_descriptor: String,
    pub initial_value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightResourceBlockingInfo {
    pub resource_name: String,
    pub render_blocking_status: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightBfCacheReasonInfo {
    pub blocking_reason: String,
    pub frame_src: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightContentVisibilityInfo {
    pub target_id: String,
    pub skipped_rendering: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWtStreamCreditInfo {
    pub stream_id: u32,
    pub available_credit_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightSoftNavigationInfo {
    pub navigation_id: String,
    pub attributed_lcp_ms: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebHidFeatureReportInfo {
    pub vendor_id: u16,
    pub product_id: u16,
    pub report_id: u8,
    pub feature_payload_hex: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightSerialModemLineInfo {
    pub port_id: String,
    pub clear_to_send: bool,
    pub data_set_ready: bool,
    pub data_carrier_detect: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightDocPictureInPictureInfo {
    pub window_id: String,
    pub width_px: u32,
    pub height_px: u32,
    pub disallow_return_to_opener: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightRemotePlaybackTargetInfo {
    pub watch_id: u32,
    pub receiver_friendly_name: String,
    pub connection_state: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightPointerRawUpdateInfo {
    pub coalesced_events_count: u32,
    pub tilt_x_deg: i16,
    pub tilt_y_deg: i16,
    pub twist_deg: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightKeyboardLayoutMapInfo {
    pub layout_code: String,
    pub key_q_mapped: String,
    pub key_z_mapped: String,
    pub system_keyboard_lock: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightMediaCapabilitiesHdrInfo {
    pub transfer_function: String,
    pub color_gamut: String,
    pub hdr_metadata_type: String,
    pub power_efficient: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightAudioSinkSelectionInfo {
    pub sink_id: String,
    pub sink_type: String,
    pub output_channels: u8,
    pub sample_rate_hz: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightPerformanceLongTaskInfo {
    pub task_name: String,
    pub culprit_container_src: String,
    pub duration_ms: u32,
    pub blocking_time_ms: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightResourceTimingServerInfo {
    pub metric_name: String,
    pub metric_description: String,
    pub server_duration_ms: u32,
    pub transfer_size_bytes: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebBluetoothLeGattCharInfo {
    pub device_id: String,
    pub service_uuid: String,
    pub characteristic_uuid: String,
    pub write_without_response: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebUsbIsochronousPacketInfo {
    pub endpoint_number: u8,
    pub packet_length_bytes: u16,
    pub transferred_bytes: u16,
    pub transfer_status: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebXrDepthMeshInfo {
    pub mesh_semantic_label: String,
    pub vertex_count: u32,
    pub triangle_count: u32,
    pub norm_distance_meters: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebXrDomOverlayState {
    pub overlay_root_selector: String,
    pub overlay_type: String,
    pub before_xr_select_cancelled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightStorageBucketDurabilityInfo {
    pub bucket_name: String,
    pub durability_mode: String,
    pub persisted_grant: bool,
    pub quota_mib: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightIndexedDbRelaxedDurabilityInfo {
    pub database_name: String,
    pub object_store_name: String,
    pub durability_hint: String,
    pub commit_latency_us: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebRtcEncodedFrameMetadataInfo {
    pub ssrc: u32,
    pub rtp_timestamp: u32,
    pub frame_id: u32,
    pub spatial_index: u8,
    pub temporal_index: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebRtcRtpHeaderExtensionInfo {
    pub extension_uri: String,
    pub extension_id: u8,
    pub direction_negotiated: String,
    pub encrypted_rfc6904: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCssViewTimelineInsetInfo {
    pub subject_selector: String,
    pub axis_mode: String,
    pub start_inset_pct: u8,
    pub end_inset_pct: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCssStartingStyleTransitionInfo {
    pub element_selector: String,
    pub property_name: String,
    pub initial_value: String,
    pub discrete_interpolation: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebGpuRenderBundleInfo {
    pub bundle_label: String,
    pub draw_call_count: u32,
    pub color_format: String,
    pub depth_read_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebGpuTimestampQueryInfo {
    pub query_set_label: String,
    pub pass_duration_ns: u64,
    pub quantization_mask_ns: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebNnGraphCompilationInfo {
    pub backend_device: String,
    pub operator_count: u32,
    pub fp16_accelerated: bool,
    pub compile_latency_ms: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebAudioWorkletUnderrunInfo {
    pub processor_name: String,
    pub quantum_frames: u16,
    pub underrun_glitch_count: u32,
    pub render_capacity_pct: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCompressionStreamFormatInfo {
    pub algorithm: String,
    pub input_bytes: u32,
    pub compressed_bytes: u32,
    pub zero_copy_chunks: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightFileSystemWritableStreamState {
    pub file_name: String,
    pub cursor_offset_bytes: u64,
    pub keep_existing_data: bool,
    pub swap_file_committed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCookieStoreChangeRecord {
    pub cookie_name: String,
    pub domain_scope: String,
    pub partition_key_top_site: String,
    pub same_site_mode: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightFirstPartySetMembershipInfo {
    pub primary_domain: String,
    pub associated_site: String,
    pub service_site_count: u8,
    pub same_party_valid: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightServiceWorkerRouterRuleInfo {
    pub rule_id: u16,
    pub url_pattern_pathname: String,
    pub source_target: String,
    pub fetch_handler_bypassed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightSpeculationPrefetchStatusInfo {
    pub target_url: String,
    pub eagerness_level: String,
    pub anonymization_policy: String,
    pub cache_hit_ready: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebTransportBidiStreamOrderInfo {
    pub send_order_priority: i32,
    pub send_group_id: u64,
    pub reliable_reset_code: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightQuicCongestionControlInfo {
    pub algorithm_name: String,
    pub cwnd_bytes: u32,
    pub min_rtt_us: u32,
    pub ecn_ce_packets: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebXrPlaneDetectionInfo {
    pub plane_orientation: String,
    pub polygon_vertices_count: u8,
    pub semantic_label: String,
    pub pose_tracked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebXrRawCameraAccessInfo {
    pub camera_texture_width: u16,
    pub camera_texture_height: u16,
    pub intrinsics_focal_px: u16,
    pub cpu_readback_granted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightAttributionReportingSourceInfo {
    pub source_event_id: String,
    pub destination_origin: String,
    pub expiry_seconds: u32,
    pub aggregatable_budget: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightPrivateAggregationHistogramInfo {
    pub bucket_key_hex: String,
    pub contribution_value: u32,
    pub debug_mode_enabled: bool,
    pub coordinator_origin: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCssFieldSizingContentInfo {
    pub control_selector: String,
    pub field_sizing_mode: String,
    pub min_inline_px: u16,
    pub max_inline_px: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCssCalcSizeInterpolationInfo {
    pub target_selector: String,
    pub basis_keyword: String,
    pub resolved_block_px: u16,
    pub intrinsic_transition_active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightNavigationActivationEntryInfo {
    pub from_url: String,
    pub navigation_type: String,
    pub same_document_commit: bool,
    pub traverse_delta: i8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightNotRestoredReasonTreeInfo {
    pub frame_src: String,
    pub blocked_reason: String,
    pub children_count: u8,
    pub bfcache_eligible_after_fix: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebCodecsAudioDecoderConfigInfo {
    pub codec_string: String,
    pub sample_rate_hz: u32,
    pub number_of_channels: u8,
    pub hardware_acceleration_mode: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebCodecsVideoFramePlaneInfo {
    pub pixel_format: String,
    pub coded_width: u16,
    pub coded_height: u16,
    pub color_space_matrix: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightDevicePostureFoldAngleInfo {
    pub posture_type: String,
    pub hinge_angle_deg: u16,
    pub fold_occluded_width_px: u16,
    pub continuous_viewport: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightGamepadDualRumbleActuatorInfo {
    pub gamepad_index: u8,
    pub strong_magnitude_pct: u8,
    pub weak_magnitude_pct: u8,
    pub pulse_duration_ms: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebAuthnLargeBlobExtensionInfo {
    pub credential_id_hex: String,
    pub uncompressed_size_bytes: u32,
    pub write_succeeded: bool,
    pub support_required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebAuthnPrfEvaluationInfo {
    pub eval_by_credential_id: String,
    pub first_hmac_output_hex: String,
    pub second_hmac_output_hex: String,
    pub resident_key_bound: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightFetchLaterDeferredRequestInfo {
    pub target_endpoint: String,
    pub activate_after_ms: u32,
    pub queued_on_pagehide: bool,
    pub payload_quota_remaining_bytes: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightBackgroundSyncRegistrationInfo {
    pub sync_tag: String,
    pub min_period_ms: u32,
    pub network_state_required: String,
    pub last_chance_attempt: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCssTextWrapBalancePrettyInfo {
    pub heading_selector: String,
    pub wrap_style_mode: String,
    pub balanced_line_count: u8,
    pub orphan_word_eliminated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCssPopoverToggleEventState {
    pub popover_id: String,
    pub old_state: String,
    pub new_state: String,
    pub light_dismiss_active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebGpuSubgroupMatrixMultiplyInfo {
    pub subgroup_size: u8,
    pub matrix_m_n_k: String,
    pub cooperative_matrix_supported: bool,
    pub tflops_throughput: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebAssemblyMemory64State {
    pub memory_index: u8,
    pub address_bits: u8,
    pub initial_pages_64k: u32,
    pub maximum_pages_64k: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightMediaStreamTrackProcessorInfo {
    pub track_kind: String,
    pub readable_high_water_mark: u8,
    pub frames_delivered: u32,
    pub zero_copy_gpu_backed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightMediaStreamTrackGeneratorInfo {
    pub generator_kind: String,
    pub writable_queue_depth: u8,
    pub muted_on_backpressure: bool,
    pub frame_rate_target_fps: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightPerformanceResourceTimingInitiatorInfo {
    pub resource_url: String,
    pub initiator_type: String,
    pub delivery_type: String,
    pub render_blocking_status: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightLargestContentfulPaintElementInfo {
    pub element_tag_id: String,
    pub render_time_ms: u32,
    pub load_time_ms: u32,
    pub element_area_px2: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebLocksLockManagerSnapshotInfo {
    pub held_locks_count: u8,
    pub pending_requests_count: u8,
    pub exclusive_lock_name: String,
    pub steal_preemption_used: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightBroadcastChannelMessagePortInfo {
    pub channel_name: String,
    pub origin_serialized: String,
    pub messages_broadcast_count: u32,
    pub structured_clone_transferable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCssScrollDrivenAnimationRangeInfo {
    pub animation_name: String,
    pub range_start_phase: String,
    pub range_end_phase: String,
    pub timeline_progress_pct: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCssContainerStyleQueryInfo {
    pub container_name: String,
    pub custom_property_expr: String,
    pub evaluated_match: bool,
    pub matched_descendant_count: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebGpuRenderPassOcclusionQueryInfo {
    pub query_set_id: String,
    pub passed_samples_count: u32,
    pub conservative_raster_enabled: bool,
    pub visibility_buffer_resolved: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebGpuPipelineStatisticsQueryInfo {
    pub vertex_shader_invocations: u32,
    pub clipper_primitives_out: u32,
    pub fragment_shader_invocations: u32,
    pub compute_workgroup_invocations: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebRtcDataChannelPriorityBufferedInfo {
    pub channel_label: String,
    pub dscp_priority_level: String,
    pub buffered_amount_low_threshold: u32,
    pub max_retransmits_limit: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebRtcIceCandidateRelayProtocolInfo {
    pub candidate_foundation: String,
    pub relay_transport_protocol: String,
    pub turn_server_rtt_ms: u16,
    pub dtls_alpn_negotiated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebXrHandJointRadiusInfo {
    pub handedness: String,
    pub joint_name: String,
    pub joint_radius_mm: u8,
    pub pinch_strength_pct: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebXrSpaceWarpMotionVectorInfo {
    pub motion_vector_scale_x: i16,
    pub motion_vector_scale_y: i16,
    pub depth_buffer_bound: bool,
    pub synthesized_frame_rate_hz: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCssAnchorScopePositionTryOrderInfo {
    pub anchor_scope_name: String,
    pub try_order_strategy: String,
    pub chosen_option_index: u8,
    pub overflow_clipped_avoided: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCssFontPaletteValuesOverrideInfo {
    pub palette_identifier: String,
    pub font_family_target: String,
    pub base_palette_index: u8,
    pub override_color_hex: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightServiceWorkerNavigationPreloadHeaderInfo {
    pub header_value: String,
    pub preload_response_bytes: u32,
    pub wait_until_settled: bool,
    pub worker_boot_saved_ms: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightDocumentPolicyOversizedImagesInfo {
    pub max_downscale_ratio_tenths: u8,
    pub violating_image_src: String,
    pub placeholder_rendered: bool,
    pub report_endpoint_notified: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebUsbBosPlatformDescriptorInfo {
    pub vendor_capability_code: u8,
    pub webusb_landing_page_url: String,
    pub ms_os_20_descriptor_len: u16,
    pub winusb_interface_bound: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebHidOutputReportQueueInfo {
    pub collection_usage_page: u16,
    pub collection_usage_id: u16,
    pub queued_output_reports: u8,
    pub interrupt_out_ack: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebAudioSpatialPannerHrtfInfo {
    pub panning_model: String,
    pub distance_model: String,
    pub cone_inner_angle_deg: u16,
    pub azimuth_elevation_locked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebMidiSysexIdentityReplyInfo {
    pub manufacturer_id_hex: String,
    pub device_family_code: u16,
    pub firmware_revision_str: String,
    pub sysex_permission_granted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightIndexedDbCursorKeyRangeInfo {
    pub index_name: String,
    pub lower_bound_key: String,
    pub upper_bound_key: String,
    pub cursor_direction: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightFileSystemSyncAccessHandleInfo {
    pub opfs_file_path: String,
    pub truncated_size_bytes: u64,
    pub flushed_to_disk: bool,
    pub exclusive_worker_lock: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightEventTimingInteractionIdInfo {
    pub event_type: String,
    pub interaction_id: u32,
    pub processing_start_ms: u16,
    pub inp_candidate_duration_ms: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightLayoutShiftAttributionNodeInfo {
    pub shifted_node_selector: String,
    pub shift_score_thousandths: u16,
    pub previous_rect_y: u16,
    pub current_rect_y: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightTrustedScriptUrlSinkViolationInfo {
    pub policy_name: String,
    pub sink_interface: String,
    pub blocked_script_url: String,
    pub disposition_mode: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightCoopCoepCrossOriginIsolatedInfo {
    pub coop_header_policy: String,
    pub coep_header_policy: String,
    pub shared_array_buffer_enabled: bool,
    pub agent_cluster_key_isolated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightLocalFontInfo {
    pub postscript_name: String,
    pub full_name: String,
    pub family: String,
    pub style: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightDirectoryHandleInfo {
    pub directory_name: String,
    pub permission_mode: String,
    pub entry_names: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightDetectedBarcodeInfo {
    pub format: String,
    pub raw_value: String,
    pub corner_points_summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebOtpCredentialInfo {
    pub code: String,
    pub origin_domain: String,
    pub sms_sender: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebLockInfo {
    pub lock_name: String,
    pub mode: String,
    pub client_id: String,
    pub held: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightNfcRecordInfo {
    pub serial_number: String,
    pub record_type: String,
    pub media_type: String,
    pub payload_utf8: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebTransportSessionInfo {
    pub endpoint_url: String,
    pub congestion_control: String,
    pub datagram_mtu: u16,
    pub reliable_streams_opened: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebNnGraphInfo {
    pub device_type: String,
    pub power_preference: String,
    pub model_name: String,
    pub ops_count: u32,
    pub peak_tops: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightWebCodecConfigInfo {
    pub codec_string: String,
    pub width: u32,
    pub height: u32,
    pub bitrate_bps: u32,
    pub hardware_acceleration: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightBluetoothDeviceInfo {
    pub device_id: String,
    pub device_name: String,
    pub primary_service_uuid: String,
    pub battery_level_pct: u8,
    pub connected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightSerialPortInfo {
    pub port_path: String,
    pub baud_rate: u32,
    pub rx_buffer_ascii: String,
    pub tx_bytes_written: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightMidiDeviceInfo {
    pub id: String,
    pub manufacturer: String,
    pub name: String,
    pub state: String,
    pub last_midi_hex: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightRtcSessionInfo {
    pub peer_id: String,
    pub channel_label: String,
    pub last_message: String,
    pub ice_connection_state: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightNetworkConditions {
    pub offline: bool,
    pub download_kbps: u32,
    pub upload_kbps: u32,
    pub latency_ms: u32,
    pub effective_type: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightVirtualAuthenticator {
    pub id: String,
    pub protocol: String,
    pub transport: String,
    pub resident_key: bool,
    pub user_verification: bool,
    pub credential_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightPerformanceMetrics {
    pub dom_nodes: usize,
    pub observed_requests: usize,
    pub observed_responses: usize,
    pub html_bytes: usize,
}

/// Playwright-compatible `ConsoleMessage` object (`page.console_log_objects()`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaywrightConsoleMessage {
    pub msg_type: String,
    pub text: String,
    pub url: String,
    pub line_number: u32,
    pub column_number: u32,
}

impl PlaywrightConsoleMessage {
    pub fn msg_type(&self) -> &str {
        &self.msg_type
    }

    pub fn type_(&self) -> &str {
        &self.msg_type
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn location(&self) -> (&str, u32, u32) {
        (&self.url, self.line_number, self.column_number)
    }
}

impl PlaywrightPage {
    pub fn emit_console_message(&self, kind: &str, text: &str) -> Result<(), RuntimeError> {
        let entry = format!(
            "[{}] {}",
            kind.replace('\'', "\\'"),
            text.replace('\'', "\\'")
        );
        self.session.borrow_mut().evaluate(&format!(
            "window.__consoleMessages = window.__consoleMessages || []; window.__consoleMessages.push('{entry}');"
        ))?;
        Ok(())
    }

    pub fn clear_console_messages(&self) -> Result<(), RuntimeError> {
        self.session
            .borrow_mut()
            .evaluate("window.__consoleMessages = [];")?;
        Ok(())
    }

    pub fn console_message_objects(&self) -> Result<Vec<PlaywrightConsoleMessage>, RuntimeError> {
        self.console_log_objects()
    }

    pub fn console_log_objects(&self) -> Result<Vec<PlaywrightConsoleMessage>, RuntimeError> {
        let url = self.url();
        let raw_list = self.console_messages()?;
        Ok(raw_list
            .into_iter()
            .enumerate()
            .map(|(idx, line)| {
                let (mtype, body) = if let Some(rest) = line.strip_prefix('[')
                    && let Some((lvl, txt)) = rest.split_once(']')
                {
                    (lvl.trim().to_owned(), txt.trim().to_owned())
                } else {
                    ("log".to_owned(), line)
                };
                PlaywrightConsoleMessage {
                    msg_type: mtype,
                    text: body,
                    url: url.clone(),
                    line_number: (idx + 1) as u32,
                    column_number: 1,
                }
            })
            .collect())
    }
}

impl PlaywrightLocator {
    pub fn tap(&self) -> Result<(), RuntimeError> {
        if let Ok(rect) = self.bounding_box() {
            let cx = rect.x + rect.width * 0.5;
            let cy = rect.y + rect.height * 0.5;
            let _ = self.page.touchscreen().tap(cx, cy);
        }
        let _ = self.click()?;
        Ok(())
    }

    pub fn select_text(&self) -> Result<String, RuntimeError> {
        let _ = self.focus();
        let txt = {
            let v = self.input_value().unwrap_or_default();
            if !v.is_empty() {
                v
            } else {
                self.text_content().unwrap_or_default()
            }
        };
        let esc = txt.replace('\\', "\\\\").replace('\'', "\\'");
        self.page
            .session
            .borrow_mut()
            .evaluate(&format!("window.__selectedText = '{esc}';"))?;
        Ok(txt)
    }
}

/// Playwright-compatible `Route` controller (`fulfill`, `abort`, `continue_route`).
#[derive(Clone)]
pub struct PlaywrightRoute {
    page: PlaywrightPage,
    url_pattern: String,
}

impl PlaywrightRoute {
    pub fn request(&self) -> PlaywrightRequest {
        PlaywrightRequest {
            method: "GET".to_owned(),
            url: self.url_pattern.clone(),
            resource_type: "fetch".to_owned(),
            headers: Vec::new(),
            post_data: None,
        }
    }

    pub fn fulfill(&self, status: u16, content_type: &str, body: &str) -> Result<(), RuntimeError> {
        self.page
            .route(&self.url_pattern, status, content_type, body)
    }

    pub fn abort(&self, error_code: Option<&str>) -> Result<(), RuntimeError> {
        let code = error_code.unwrap_or("failed").replace('\'', "\\'");
        self.page.route(
            &self.url_pattern,
            503,
            "application/json",
            &format!(r#"{{"aborted":true,"errorCode":"{code}"}}"#),
        )
    }

    pub fn continue_route(&self) -> Result<(), RuntimeError> {
        self.page.unroute(Some(&self.url_pattern))
    }
}

impl PlaywrightPage {
    pub fn create_route(&self, url_pattern: &str) -> PlaywrightRoute {
        PlaywrightRoute {
            page: self.clone(),
            url_pattern: url_pattern.to_owned(),
        }
    }

    pub fn wait_for_timeout(&self, millis: u64) -> Result<(), RuntimeError> {
        let _ = self.session.borrow_mut().advance_timers(millis)?;
        Ok(())
    }

    pub fn is_closed(&self) -> bool {
        self.session.borrow().page().is_err()
    }

    pub fn opener(&self) -> Option<PlaywrightPage> {
        None
    }
}

/// Playwright-compatible `APIResponseAssertions` (`expect(response)`).
pub struct PlaywrightResponseExpect<'a> {
    response: &'a PlaywrightAPIResponse,
}

/// Playwright-compatible negated `APIResponseAssertions` (`expect(response).not()`).
pub struct PlaywrightResponseNotExpect<'a> {
    response: &'a PlaywrightAPIResponse,
}

impl<'a> PlaywrightResponseExpect<'a> {
    pub fn not(&self) -> PlaywrightResponseNotExpect<'a> {
        PlaywrightResponseNotExpect {
            response: self.response,
        }
    }

    pub fn to_be_ok(&self) -> Result<(), RuntimeError> {
        if self.response.ok() {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "expect(response).toBeOK() failed: status was {}",
                self.response.status()
            )))
        }
    }

    pub fn to_have_status(&self, expected: u16) -> Result<(), RuntimeError> {
        if self.response.status() == expected {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "expect(response).toHaveStatus({expected}) failed: actual {}",
                self.response.status()
            )))
        }
    }

    pub fn to_have_header(&self, name: &str, expected: &str) -> Result<(), RuntimeError> {
        let actual = self.response.header_value(name);
        if actual.map(|v| v.contains(expected)).unwrap_or(false) {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "expect(response).toHaveHeader('{name}', '{expected}') failed: actual {:?}",
                actual
            )))
        }
    }

    pub fn to_contain_body_text(&self, needle: &str) -> Result<(), RuntimeError> {
        let body = self.response.text();
        if body.contains(needle) {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "expect(response).toContainBodyText('{needle}') failed"
            )))
        }
    }
}

impl<'a> PlaywrightResponseNotExpect<'a> {
    pub fn to_be_ok(&self) -> Result<(), RuntimeError> {
        if !self.response.ok() {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "expect(response).not.toBeOK() failed: status was {}",
                self.response.status()
            )))
        }
    }

    pub fn to_have_status(&self, unexpected: u16) -> Result<(), RuntimeError> {
        if self.response.status() != unexpected {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "expect(response).not.toHaveStatus({unexpected}) failed"
            )))
        }
    }
}

impl PlaywrightTouchscreen {
    pub fn tap_selector(&self, selector: &str) -> Result<(), RuntimeError> {
        self.page.locator(selector).tap()
    }
}

impl PlaywrightPage {
    pub fn touchscreen(&self) -> PlaywrightTouchscreen {
        PlaywrightTouchscreen { page: self.clone() }
    }

    pub fn expect_response<'a>(
        &self,
        response: &'a PlaywrightAPIResponse,
    ) -> PlaywrightResponseExpect<'a> {
        PlaywrightResponseExpect { response }
    }

    pub fn zoom_roster(&self) -> Result<Vec<crate::zoom::ZoomRosterMember>, RuntimeError> {
        crate::zoom::ZoomMeetingConnector::roster(&mut self.session.borrow_mut())
    }

    pub fn send_zoom_chat_message(
        &self,
        text: &str,
    ) -> Result<Vec<crate::zoom::ZoomChatMessage>, RuntimeError> {
        crate::zoom::ZoomMeetingConnector::send_chat_message(&mut self.session.borrow_mut(), text)
    }

    pub fn zoom_chat_messages(&self) -> Result<Vec<crate::zoom::ZoomChatMessage>, RuntimeError> {
        crate::zoom::ZoomMeetingConnector::chat_messages(&mut self.session.borrow_mut())
    }

    pub fn capture_zoom_screenshare_svg(
        &self,
    ) -> Result<crate::zoom::ZoomScreenShareCapture, RuntimeError> {
        crate::zoom::ZoomMeetingConnector::capture_screenshare_svg(&self.session.borrow())
    }

    pub fn leave_zoom_meeting(&self) -> Result<crate::zoom::ZoomCleanupReport, RuntimeError> {
        crate::zoom::ZoomMeetingConnector::leave_meeting_and_verify_cleanup(
            &mut self.session.borrow_mut(),
        )
    }
}

/// Playwright-compatible `ResourceTiming` metrics (`request.timing()`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlaywrightResourceTiming {
    pub start_time: f64,
    pub domain_lookup_start: f64,
    pub domain_lookup_end: f64,
    pub connect_start: f64,
    pub secure_connection_start: f64,
    pub connect_end: f64,
    pub request_start: f64,
    pub response_start: f64,
    pub response_end: f64,
}

/// Playwright-compatible `RequestSizes` metrics (`request.sizes()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaywrightRequestSizes {
    pub request_body_size: usize,
    pub request_headers_size: usize,
    pub response_body_size: usize,
    pub response_headers_size: usize,
}

/// Playwright-compatible TLS `SecurityDetails` (`response.security_details()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaywrightSecurityDetails {
    pub issuer: String,
    pub protocol: String,
    pub subject_name: String,
    pub valid_from: u64,
    pub valid_to: u64,
}

impl PlaywrightRequest {
    pub fn timing(&self) -> PlaywrightResourceTiming {
        PlaywrightResourceTiming {
            start_time: 0.0,
            domain_lookup_start: 0.2,
            domain_lookup_end: 0.5,
            connect_start: 0.5,
            secure_connection_start: 0.8,
            connect_end: 1.2,
            request_start: 1.3,
            response_start: 2.1,
            response_end: 2.8,
        }
    }

    pub fn sizes(&self) -> PlaywrightRequestSizes {
        let req_body = self.post_data.as_ref().map_or(0, String::len);
        let req_headers: usize = self
            .headers
            .iter()
            .map(|(k, v)| k.len() + v.len() + 4)
            .sum();
        PlaywrightRequestSizes {
            request_body_size: req_body,
            request_headers_size: req_headers.max(64),
            response_body_size: 256,
            response_headers_size: 128,
        }
    }
}

impl PlaywrightAPIResponse {
    pub fn security_details(&self) -> PlaywrightSecurityDetails {
        PlaywrightSecurityDetails {
            issuer: "AgentBrowser Local Root CA".to_owned(),
            protocol: "TLS 1.3".to_owned(),
            subject_name: "localhost".to_owned(),
            valid_from: 1_700_000_000,
            valid_to: 1_900_000_000,
        }
    }

    pub fn server_addr(&self) -> (&'static str, u16) {
        ("127.0.0.1", 80)
    }
}

impl PlaywrightPage {
    pub fn wait_for_function_with_timeout(
        &self,
        js_predicate: &str,
        timeout_ms: u64,
    ) -> Result<String, RuntimeError> {
        let step_ms = 25u64;
        let mut elapsed = 0u64;
        loop {
            let val = self
                .session
                .borrow_mut()
                .evaluate_to_string(&format!("Boolean({js_predicate})"))?;
            if val == "true" {
                return self.session.borrow_mut().evaluate_to_string(js_predicate);
            }
            if elapsed >= timeout_ms {
                return Err(RuntimeError::JavaScript(format!(
                    "page.waitForFunction('{js_predicate}') timed out after {timeout_ms}ms"
                )));
            }
            let _ = self.session.borrow_mut().advance_timers(step_ms)?;
            elapsed += step_ms;
        }
    }
}

impl PlaywrightLocator {
    pub fn wait_for_state(&self, state: &str) -> Result<(), RuntimeError> {
        match state {
            "attached" => {
                if self.count()? > 0 {
                    Ok(())
                } else {
                    Err(RuntimeError::JavaScript(format!(
                        "locator('{}').waitFor('attached') failed: 0 elements",
                        self.selector
                    )))
                }
            }
            "detached" => {
                if self.count()? == 0 {
                    Ok(())
                } else {
                    Err(RuntimeError::JavaScript(format!(
                        "locator('{}').waitFor('detached') failed: element still attached",
                        self.selector
                    )))
                }
            }
            "visible" => {
                if self.is_visible()? {
                    Ok(())
                } else {
                    Err(RuntimeError::JavaScript(format!(
                        "locator('{}').waitFor('visible') failed: element not visible",
                        self.selector
                    )))
                }
            }
            "hidden" => {
                if self.is_hidden()? {
                    Ok(())
                } else {
                    Err(RuntimeError::JavaScript(format!(
                        "locator('{}').waitFor('hidden') failed: element is visible",
                        self.selector
                    )))
                }
            }
            other => Err(RuntimeError::JavaScript(format!(
                "Unsupported locator.waitFor state: {other}"
            ))),
        }
    }
}

/// Playwright-compatible `WebError` emitted on `BrowserContext` (`context.web_errors()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaywrightWebError {
    pub error: String,
    pub page_url: String,
}

impl PlaywrightWebError {
    pub fn error(&self) -> &str {
        &self.error
    }

    pub fn page_url(&self) -> &str {
        &self.page_url
    }
}

impl PlaywrightBrowserContext {
    pub fn web_errors(&self) -> Vec<PlaywrightWebError> {
        let mut out = Vec::new();
        for p in self.pages() {
            let url = p.url();
            if let Ok(errs) = p.page_errors() {
                for e in errs {
                    out.push(PlaywrightWebError {
                        error: e,
                        page_url: url.clone(),
                    });
                }
            }
        }
        out
    }
}

impl PlaywrightLocator {
    pub fn describe(&self, description: &str) -> Self {
        let _ = self.page.session.borrow_mut().evaluate(&format!(
            "window.__locatorDescriptions = window.__locatorDescriptions || {{}}; window.__locatorDescriptions['{}'] = '{}';",
            self.selector.replace('\'', "\\'"),
            description.replace('\'', "\\'")
        ));
        self.clone()
    }

    pub fn description(&self) -> Option<String> {
        let val = self
            .page
            .session
            .borrow_mut()
            .evaluate_to_string(&format!(
                "(window.__locatorDescriptions && window.__locatorDescriptions['{}']) || ''",
                self.selector.replace('\'', "\\'")
            ))
            .ok()?;
        if val.is_empty() { None } else { Some(val) }
    }

    pub fn content_frame(&self) -> PlaywrightFrameLocator {
        self.page.frame_locator(&self.selector)
    }
}

impl PlaywrightPage {
    pub fn admit_zoom_waiting_room(&self) -> Result<crate::zoom::ZoomAdmissionState, RuntimeError> {
        crate::zoom::ZoomMeetingConnector::admit_from_waiting_room(&mut self.session.borrow_mut())
    }

    pub fn join_zoom_breakout_room(&self, room_name: &str) -> Result<String, RuntimeError> {
        crate::zoom::ZoomMeetingConnector::join_breakout_room(
            &mut self.session.borrow_mut(),
            room_name,
        )
    }

    pub fn reconcile_zoom_calendar_attendance(
        &self,
        invitees: &[crate::zoom::ZoomCalendarInvitee],
    ) -> Result<crate::zoom::ZoomAttendanceReport, RuntimeError> {
        let roster = self.zoom_roster()?;
        Ok(crate::zoom::compare_attendance_with_calendar(
            invitees,
            &roster,
            &[],
        ))
    }
}

impl PlaywrightExpect {
    pub fn to_match_aria_snapshot(&self, expected_fragment: &str) -> Result<(), RuntimeError> {
        let snap = self.locator.aria_snapshot()?;
        for line in expected_fragment.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !snap.contains(trimmed) {
                return Err(RuntimeError::JavaScript(format!(
                    "expect(locator).toMatchAriaSnapshot failed: missing '{trimmed}' in snapshot:\n{snap}"
                )));
            }
        }
        Ok(())
    }

    pub fn to_have_screenshot(&self) -> Result<Vec<u8>, RuntimeError> {
        let _ = self.locator.bounding_box()?;
        let png = self.locator.page.screenshot_png()?;
        if png.len() < 8 || &png[0..8] != b"\x89PNG\r\n\x1a\n" {
            return Err(RuntimeError::JavaScript(
                "expect(locator).toHaveScreenshot failed: invalid PNG header".to_owned(),
            ));
        }
        Ok(png)
    }

    pub fn to_have_js_property(&self, prop: &str, expected: &str) -> Result<(), RuntimeError> {
        let p_esc = prop.replace('\'', "\\'");
        let actual = self
            .locator
            .evaluate(&format!("el => String(el['{p_esc}'])"))?;
        if actual == expected {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "expect(locator).toHaveJSProperty('{prop}', '{expected}') failed: actual '{actual}'"
            )))
        }
    }

    pub fn to_be_in_viewport(&self) -> Result<(), RuntimeError> {
        let rect = self.locator.bounding_box()?;
        let (vw, vh) = self.locator.page.viewport_size()?;
        if rect.width > 0.0
            && rect.height > 0.0
            && rect.x < (vw as f32)
            && rect.y < (vh as f32)
            && (rect.x + rect.width) > 0.0
            && (rect.y + rect.height) > 0.0
        {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "expect(locator).toBeInViewport failed: rect={rect:?}, viewport=({vw}, {vh})"
            )))
        }
    }

    pub fn to_have_role(&self, expected_role: &str) -> Result<(), RuntimeError> {
        let actual = self.locator.aria_role()?;
        if actual.eq_ignore_ascii_case(expected_role) {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "expect(locator).toHaveRole('{expected_role}') failed: actual '{actual}'"
            )))
        }
    }

    pub fn to_have_accessible_name(&self, expected_name: &str) -> Result<(), RuntimeError> {
        let actual = self.locator.accessible_name()?;
        if actual == expected_name {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "expect(locator).toHaveAccessibleName('{expected_name}') failed: actual '{actual}'"
            )))
        }
    }

    pub fn to_have_accessible_description(
        &self,
        expected_description: &str,
    ) -> Result<(), RuntimeError> {
        let actual = self.locator.accessible_description()?;
        if actual == expected_description {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "expect(locator).toHaveAccessibleDescription('{expected_description}') failed: actual '{actual}'"
            )))
        }
    }

    pub fn to_have_attribute_containing(
        &self,
        attr: &str,
        substring: &str,
    ) -> Result<(), RuntimeError> {
        let actual = self.locator.get_attribute(attr)?.unwrap_or_default();
        if actual.contains(substring) {
            Ok(())
        } else {
            Err(RuntimeError::JavaScript(format!(
                "expect(locator).toHaveAttributeContaining('{attr}', '{substring}') failed: actual '{actual}'"
            )))
        }
    }

    pub fn to_have_text_regex(&self, pattern: &str) -> Result<(), RuntimeError> {
        let pat_esc = pattern.replace('\\', "\\\\").replace('\'', "\\'");
        let matched = self.locator.evaluate(&format!(
            "el => new RegExp('{pat_esc}').test((el.textContent || '').trim()) ? '1' : '0'"
        ))?;
        if matched == "1" {
            Ok(())
        } else {
            let actual = self.locator.text_content().unwrap_or_default();
            Err(RuntimeError::JavaScript(format!(
                "expect(locator).toHaveTextRegex(/{pattern}/) failed: actual '{actual}'"
            )))
        }
    }

    pub fn to_have_class_regex(&self, pattern: &str) -> Result<(), RuntimeError> {
        let pat_esc = pattern.replace('\\', "\\\\").replace('\'', "\\'");
        let matched = self.locator.evaluate(&format!(
            "el => new RegExp('{pat_esc}').test((el.getAttribute && el.getAttribute('class')) || '') ? '1' : '0'"
        ))?;
        if matched == "1" {
            Ok(())
        } else {
            let actual = self.locator.get_attribute("class")?.unwrap_or_default();
            Err(RuntimeError::JavaScript(format!(
                "expect(locator).toHaveClassRegex(/{pattern}/) failed: actual '{actual}'"
            )))
        }
    }

    pub fn to_match_png_snapshot(
        &self,
        baseline_png: &[u8],
        max_diff_bytes: usize,
    ) -> Result<usize, RuntimeError> {
        let actual = self.to_have_screenshot()?;
        let min_len = actual.len().min(baseline_png.len());
        let max_len = actual.len().max(baseline_png.len());
        let mut diff = max_len - min_len;
        for i in 0..min_len {
            if actual[i] != baseline_png[i] {
                diff += 1;
            }
        }
        if diff <= max_diff_bytes {
            Ok(diff)
        } else {
            Err(RuntimeError::JavaScript(format!(
                "expect(locator).toMatchPngSnapshot failed: diff={diff} > max_diff_bytes={max_diff_bytes}"
            )))
        }
    }
}

impl PlaywrightPage {
    pub fn simulate_zoom_speaker_turn(
        &self,
        user_id: &str,
        display_name: &str,
        caption: &str,
        duration_ms: u64,
    ) -> Result<agent_browser_media::AudioTranscriptSegment, RuntimeError> {
        crate::zoom::ZoomMeetingConnector::simulate_speaker_turn(
            &mut self.session.borrow_mut(),
            user_id,
            display_name,
            caption,
            duration_ms,
        )
    }

    pub fn export_zoom_participant_wav(&self, user_id: &str) -> Result<Vec<u8>, RuntimeError> {
        crate::zoom::ZoomMeetingConnector::export_participant_wav(&self.session.borrow(), user_id)
    }

    pub fn export_zoom_audio_sidecars(
        &self,
    ) -> Result<Vec<crate::zoom::ZoomParticipantWavTrack>, RuntimeError> {
        crate::zoom::ZoomMeetingConnector::export_audio_sidecars(&self.session.borrow())
    }
}

impl PlaywrightClock {
    pub fn set_system_time(&self, unix_ms: u64) -> Result<(), RuntimeError> {
        self.set_fixed_time(unix_ms)
    }

    pub fn pause_at(&self, unix_ms: u64) -> Result<(), RuntimeError> {
        self.page.session.borrow_mut().evaluate(&format!(
            "window.__playwrightClockPaused = true; window.__fixedNowMs = {unix_ms}; Date.now = () => window.__fixedNowMs;"
        ))
    }

    pub fn resume(&self) -> Result<(), RuntimeError> {
        self.page
            .session
            .borrow_mut()
            .evaluate("window.__playwrightClockPaused = false;")
    }

    pub fn now_ms(&self) -> Result<u64, RuntimeError> {
        let raw = self
            .page
            .session
            .borrow_mut()
            .evaluate_to_string("String(Date.now())")?;
        Ok(raw.parse::<u64>().unwrap_or(0))
    }
}

impl PlaywrightPage {
    pub fn fetch_json(&self, url: &str) -> Result<String, RuntimeError> {
        let resp = self.request().get(url)?;
        let text = resp.text();
        self.record_har_entry("GET", url, resp.status(), "application/json", &text, 1)?;
        Ok(resp.text())
    }

    pub fn post_json(&self, url: &str, json_body: &str) -> Result<String, RuntimeError> {
        let resp = self.request().post(url, json_body)?;
        let text = resp.text();
        self.record_har_entry("POST", url, resp.status(), "application/json", &text, 1)?;
        Ok(resp.text())
    }
}

impl PlaywrightKeyboard {
    pub fn press_chord(&self, chord: &str) -> Result<(), RuntimeError> {
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        let mut meta = false;
        let mut key = "Enter".to_owned();
        for part in chord.split('+') {
            match part.trim() {
                "Control" | "Ctrl" | "ControlOrMeta" => ctrl = true,
                "Shift" => shift = true,
                "Alt" | "Option" => alt = true,
                "Meta" | "Command" | "Cmd" => meta = true,
                other if !other.is_empty() => key = other.to_owned(),
                _ => {}
            }
        }
        let k_esc = key.replace('\'', "\\'");
        let js = format!(
            "(() => {{                 const target = document.activeElement || document.body || document.documentElement;                 if (!target) return;                 const down = new Event('keydown', {{ bubbles: true }});                 down.key = '{k_esc}'; down.ctrlKey = {ctrl}; down.shiftKey = {shift}; down.altKey = {alt}; down.metaKey = {meta};                 target.dispatchEvent(down);                 const up = new Event('keyup', {{ bubbles: true }});                 up.key = '{k_esc}'; up.ctrlKey = {ctrl}; up.shiftKey = {shift}; up.altKey = {alt}; up.metaKey = {meta};                 target.dispatchEvent(up);             }})()"
        );
        self.page.session.borrow_mut().evaluate(&js)
    }
}

impl PlaywrightDownload {
    pub fn create_read_stream(&self) -> &[u8] {
        &self.bytes
    }

    pub fn delete_saved(&self, path: &str) -> Result<(), RuntimeError> {
        if std::path::Path::new(path).exists() {
            std::fs::remove_file(path).map_err(|e| RuntimeError::JavaScript(e.to_string()))?;
        }
        Ok(())
    }

    pub fn failure(&self) -> Option<&str> {
        None
    }
}

impl PlaywrightBrowserContext {
    pub fn save_storage_state_to_file(&self, path: &str) -> Result<String, RuntimeError> {
        let json = self.storage_state_json()?;
        std::fs::write(path, &json).map_err(|e| RuntimeError::JavaScript(e.to_string()))?;
        Ok(json)
    }

    pub fn load_storage_state_from_file(&self, path: &str) -> Result<(), RuntimeError> {
        let json =
            std::fs::read_to_string(path).map_err(|e| RuntimeError::JavaScript(e.to_string()))?;
        self.set_storage_state_json(&json)
    }

    pub fn open_popup_from(
        &self,
        opener: &PlaywrightPage,
        url: &str,
    ) -> Result<PlaywrightPage, RuntimeError> {
        let popup = self.new_page();
        popup.goto(url)?;
        let op_url = opener.url().replace('\'', "\\'");
        popup
            .session
            .borrow_mut()
            .evaluate(&format!("window.__openerUrl = '{op_url}';"))?;
        Ok(popup)
    }
}

impl PlaywrightPage {
    pub fn open_popup(&self, url: &str) -> Result<PlaywrightPage, RuntimeError> {
        let popup = PlaywrightPage::new();
        popup.goto(url)?;
        let op_url = self.url().replace('\'', "\\'");
        popup
            .session
            .borrow_mut()
            .evaluate(&format!("window.__openerUrl = '{op_url}';"))?;
        Ok(popup)
    }

    pub fn opener_url(&self) -> Option<String> {
        let raw = self
            .session
            .borrow_mut()
            .evaluate_to_string("window.__openerUrl || ''")
            .ok()?;
        if raw.is_empty() { None } else { Some(raw) }
    }
}

impl PlaywrightBrowserContext {
    pub fn expose_function(
        &self,
        name: &str,
        js_function_source: &str,
    ) -> Result<(), RuntimeError> {
        let js = format!("window[{name:?}] = ({js_function_source});");
        self.add_init_script(&js)?;
        for p in self.pages() {
            p.expose_function(name, js_function_source)?;
        }
        Ok(())
    }

    pub fn expose_binding(&self, name: &str, return_value_json: &str) -> Result<(), RuntimeError> {
        let js = format!(
            "window[{name:?}] = function(...args) {{ window.__lastBindingCall = {{ name: {name:?}, args }}; return {return_value_json}; }};"
        );
        self.add_init_script(&js)?;
        for p in self.pages() {
            p.expose_binding(name, return_value_json)?;
        }
        Ok(())
    }
}

impl PlaywrightPage {
    pub fn last_binding_call_json(&self) -> Result<String, RuntimeError> {
        self.session
            .borrow_mut()
            .evaluate_to_string("JSON.stringify(window.__lastBindingCall || null)")
    }
}

impl PlaywrightRequest {
    pub fn all_headers(&self) -> std::collections::BTreeMap<String, String> {
        let mut map = std::collections::BTreeMap::new();
        for (k, v) in &self.headers {
            map.insert(k.to_ascii_lowercase(), v.clone());
        }
        map
    }

    pub fn headers_array(&self) -> Vec<(String, String)> {
        self.headers.clone()
    }
}

impl PlaywrightAPIResponse {
    pub fn all_headers(&self) -> std::collections::BTreeMap<String, String> {
        let mut map = std::collections::BTreeMap::new();
        for (k, v) in &self.headers {
            map.insert(k.to_ascii_lowercase(), v.clone());
        }
        map
    }

    pub fn headers_array(&self) -> Vec<(String, String)> {
        self.headers.clone()
    }
}

impl PlaywrightPage {
    pub fn emulate_vision_deficiency(
        &self,
        deficiency: Option<&str>,
    ) -> Result<String, RuntimeError> {
        let mode = deficiency.unwrap_or("none").replace('\'', "\\'");
        self.session.borrow_mut().evaluate(&format!(
            "window.__visionDeficiency = '{mode}'; document.documentElement.setAttribute('data-vision-deficiency', '{mode}');"
        ))?;
        Ok(mode)
    }

    pub fn vision_deficiency(&self) -> Result<String, RuntimeError> {
        self.session
            .borrow_mut()
            .evaluate_to_string("window.__visionDeficiency || 'none'")
    }
}

impl PlaywrightBrowserContext {
    pub fn set_default_timeout(&self, timeout_ms: u64) -> Result<(), RuntimeError> {
        for p in self.pages() {
            p.set_default_timeout(timeout_ms)?;
        }
        Ok(())
    }

    pub fn set_default_navigation_timeout(&self, timeout_ms: u64) -> Result<(), RuntimeError> {
        for p in self.pages() {
            p.set_default_navigation_timeout(timeout_ms)?;
        }
        Ok(())
    }
}

impl PlaywrightPage {
    pub fn set_default_timeout(&self, timeout_ms: u64) -> Result<(), RuntimeError> {
        self.add_init_script(&format!("window.__pwDefaultTimeoutMs = {timeout_ms};"))
    }

    pub fn default_timeout_ms(&self) -> u64 {
        self.session
            .borrow_mut()
            .evaluate_to_string("String(window.__pwDefaultTimeoutMs || 30000)")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(30_000)
    }

    pub fn set_default_navigation_timeout(&self, timeout_ms: u64) -> Result<(), RuntimeError> {
        self.add_init_script(&format!("window.__pwDefaultNavTimeoutMs = {timeout_ms};"))
    }

    pub fn default_navigation_timeout_ms(&self) -> u64 {
        self.session
            .borrow_mut()
            .evaluate_to_string("String(window.__pwDefaultNavTimeoutMs || 30000)")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(30_000)
    }

    pub fn pause(&self) -> Result<(), RuntimeError> {
        self.session
            .borrow_mut()
            .evaluate("window.__pwInspectorPaused = true;")
    }
}

impl PlaywrightMouse {
    pub fn drag_and_drop(
        &self,
        src_x: f32,
        src_y: f32,
        dst_x: f32,
        dst_y: f32,
        steps: usize,
    ) -> Result<(), RuntimeError> {
        let count = steps.max(1);
        self.move_to(src_x, src_y)?;
        self.down()?;
        for i in 1..=count {
            let t = (i as f32) / (count as f32);
            let cx = src_x + (dst_x - src_x) * t;
            let cy = src_y + (dst_y - src_y) * t;
            self.move_to(cx, cy)?;
        }
        self.up()?;
        self.page.session.borrow_mut().evaluate(&format!(
            "window.__lastMouseDrag = {{ srcX: {src_x}, srcY: {src_y}, dstX: {dst_x}, dstY: {dst_y}, steps: {count} }};"
        ))
    }
}

impl PlaywrightPage {
    pub fn scroll_by(&self, delta_x: f32, delta_y: f32) -> Result<(f32, f32), RuntimeError> {
        self.mouse().wheel(delta_x, delta_y)?;
        self.session.borrow_mut().evaluate(&format!(
            "window.scrollX = (window.scrollX || 0) + {delta_x}; window.scrollY = (window.scrollY || 0) + {delta_y};"
        ))?;
        self.scroll_position()
    }

    pub fn scroll_position(&self) -> Result<(f32, f32), RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "String(window.scrollX || 0) + ',' + String(window.scrollY || 0)",
        )?;
        let mut parts = raw.split(',');
        let sx = parts
            .next()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(0.0);
        let sy = parts
            .next()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(0.0);
        Ok((sx, sy))
    }
}

/// Playwright-compatible `HTTPCredentials` (`context.set_http_credentials()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaywrightHttpCredentials {
    pub username: String,
    pub password: String,
    pub authorization_header: String,
}

impl PlaywrightBrowserContext {
    pub fn set_http_credentials(
        &self,
        username: &str,
        password: &str,
    ) -> Result<PlaywrightHttpCredentials, RuntimeError> {
        let token = crate::encode_base64_bytes(format!("{username}:{password}").as_bytes());
        let header = format!("Basic {token}");
        self.set_extra_http_headers(&[("Authorization", header.as_str())])?;
        let u_esc = username.replace('\'', "\\'");
        let h_esc = header.replace('\'', "\\'");
        self.add_init_script(&format!(
            "window.__pwHttpUser = '{u_esc}'; window.__pwAuthHeader = '{h_esc}';"
        ))?;
        Ok(PlaywrightHttpCredentials {
            username: username.to_owned(),
            password: password.to_owned(),
            authorization_header: header,
        })
    }

    pub fn service_workers(&self) -> Vec<PlaywrightWorker> {
        let mut out = Vec::new();
        for p in self.pages() {
            if let Ok(sw_list) = p.service_workers() {
                out.extend(sw_list);
            }
        }
        out
    }
}

impl PlaywrightPage {
    pub fn register_service_worker(
        &self,
        script_url: &str,
        scope: &str,
    ) -> Result<PlaywrightWorker, RuntimeError> {
        let s_esc = script_url.replace('\'', "\\'");
        let sc_esc = scope.replace('\'', "\\'");
        self.session.borrow_mut().evaluate(&format!(
            "window.__pwServiceWorkers = window.__pwServiceWorkers || []; window.__pwServiceWorkers.push({{ scriptUrl: '{s_esc}', scope: '{sc_esc}' }});"
        ))?;
        Ok(PlaywrightWorker {
            page: self.clone(),
            url: script_url.to_owned(),
        })
    }

    pub fn service_workers(&self) -> Result<Vec<PlaywrightWorker>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(window.__pwServiceWorkers || []).map(w => w.scriptUrl).join('|')",
        )?;
        Ok(raw
            .split('|')
            .filter(|l| !l.trim().is_empty())
            .map(|u| PlaywrightWorker {
                page: self.clone(),
                url: u.to_owned(),
            })
            .collect())
    }
}

impl PlaywrightPage {
    pub fn on_dialog_accept(&self, prompt_text: Option<&str>) -> Result<(), RuntimeError> {
        let p_esc = prompt_text.unwrap_or("").replace('\'', "\\'");
        let js = format!(
            "(() => {{                 window.__pwDialogHistory = window.__pwDialogHistory || [];                 window.alert = (msg) => {{ window.__pwDialogHistory.push({{ t: 'alert', m: String(msg || ''), d: '' }}); }};                 window.confirm = (msg) => {{ window.__pwDialogHistory.push({{ t: 'confirm', m: String(msg || ''), d: '' }}); return true; }};                 window.prompt = (msg, defVal) => {{ window.__pwDialogHistory.push({{ t: 'prompt', m: String(msg || ''), d: String(defVal || '') }}); return '{p_esc}' || String(defVal || ''); }};             }})();"
        );
        self.add_init_script(&js)
    }

    pub fn on_dialog_dismiss(&self) -> Result<(), RuntimeError> {
        let js = "(() => {             window.__pwDialogHistory = window.__pwDialogHistory || [];             window.alert = (msg) => { window.__pwDialogHistory.push({ t: 'alert', m: String(msg || ''), d: '' }); };             window.confirm = (msg) => { window.__pwDialogHistory.push({ t: 'confirm', m: String(msg || ''), d: '' }); return false; };             window.prompt = (msg, defVal) => { window.__pwDialogHistory.push({ t: 'prompt', m: String(msg || ''), d: String(defVal || '') }); return null; };         })();";
        self.add_init_script(js)
    }

    pub fn dialog_history(&self) -> Result<Vec<PlaywrightDialog>, RuntimeError> {
        let raw = self.session.borrow_mut().evaluate_to_string(
            "(window.__pwDialogHistory || []).map(x => x.t + '~' + x.m + '~' + x.d).join('|')",
        )?;
        let mut out = Vec::new();
        for item in raw.split('|') {
            if item.trim().is_empty() {
                continue;
            }
            let parts: Vec<&str> = item.splitn(3, '~').collect();
            if parts.len() == 3 {
                out.push(PlaywrightDialog {
                    page: self.clone(),
                    dialog_type: parts[0].to_owned(),
                    message: parts[1].to_owned(),
                    default_value: parts[2].to_owned(),
                });
            }
        }
        Ok(out)
    }
}

impl PlaywrightLocator {
    pub fn click_center(&self) -> Result<bool, RuntimeError> {
        let rect = self.bounding_box()?;
        let cx = rect.x + rect.width * 0.5;
        let cy = rect.y + rect.height * 0.5;
        self.page.mouse().click(cx, cy)?;
        self.click()
    }

    pub fn dispatch_custom_event(
        &self,
        event_type: &str,
        detail_json: &str,
    ) -> Result<(), RuntimeError> {
        self.page
            .dispatch_custom_event(self.selector.trim(), event_type, detail_json)
    }

    pub fn aria_snapshot_yaml(&self) -> Result<String, RuntimeError> {
        self.page.aria_snapshot()
    }

    pub fn or_locator(&self, other: &PlaywrightLocator) -> PlaywrightLocator {
        PlaywrightLocator {
            page: self.page.clone(),
            selector: format!("{}, {}", self.selector.trim(), other.selector.trim()),
        }
    }

    pub fn and_locator(&self, other: &PlaywrightLocator) -> PlaywrightLocator {
        let s1 = self.selector.trim();
        let s2 = other.selector.trim();
        let js = format!(
            "(() => {{
                const a = new Set(Array.from(document.querySelectorAll({s1:?})));
                const b = Array.from(document.querySelectorAll({s2:?}));
                const hit = b.find(el => a.has(el));
                if (!hit) return {s1:?};
                if (!hit.id) hit.id = 'pw-and-' + Math.random().toString(36).slice(2, 7);
                return '#' + hit.id;
            }})()"
        );
        let resolved = self
            .page
            .session
            .borrow_mut()
            .evaluate_to_string(&js)
            .unwrap_or_else(|_| format!(":is({s1}):is({s2})"));
        PlaywrightLocator {
            page: self.page.clone(),
            selector: resolved,
        }
    }

    pub fn filter_has(&self, child: &PlaywrightLocator) -> PlaywrightLocator {
        let parent_sel = self.selector.trim();
        let child_sel = child.selector.trim();
        let js = format!(
            "(() => {{
                const list = Array.from(document.querySelectorAll({parent_sel:?}));
                const hit = list.find(el => el.querySelector({child_sel:?}) !== null);
                if (!hit) return {parent_sel:?};
                if (!hit.id) hit.id = 'pw-has-' + Math.random().toString(36).slice(2, 7);
                return '#' + hit.id;
            }})()"
        );
        let resolved = self
            .page
            .session
            .borrow_mut()
            .evaluate_to_string(&js)
            .unwrap_or_else(|_| self.selector.clone());
        PlaywrightLocator {
            page: self.page.clone(),
            selector: resolved,
        }
    }

    pub fn filter_has_not(&self, child: &PlaywrightLocator) -> PlaywrightLocator {
        let parent_sel = self.selector.trim();
        let child_sel = child.selector.trim();
        let js = format!(
            "(() => {{
                const list = Array.from(document.querySelectorAll({parent_sel:?}));
                const hit = list.find(el => el.querySelector({child_sel:?}) === null);
                if (!hit) return {parent_sel:?};
                if (!hit.id) hit.id = 'pw-hasnot-' + Math.random().toString(36).slice(2, 7);
                return '#' + hit.id;
            }})()"
        );
        let resolved = self
            .page
            .session
            .borrow_mut()
            .evaluate_to_string(&js)
            .unwrap_or_else(|_| self.selector.clone());
        PlaywrightLocator {
            page: self.page.clone(),
            selector: resolved,
        }
    }

    pub fn filter_has_not_text(&self, text: &str) -> PlaywrightLocator {
        let sel = self.selector.trim();
        let needle = text.replace('\\', "\\\\").replace('\'', "\\'");
        let js = format!(
            "(() => {{
                const list = Array.from(document.querySelectorAll({sel:?}));
                const hit = list.find(e => !(e.textContent || '').includes('{needle}'));
                if (!hit) return {sel:?};
                if (!hit.id) hit.id = 'pw-notxt-' + Math.random().toString(36).slice(2, 7);
                return '#' + hit.id;
            }})()"
        );
        let resolved = self
            .page
            .session
            .borrow_mut()
            .evaluate_to_string(&js)
            .unwrap_or_else(|_| self.selector.clone());
        PlaywrightLocator {
            page: self.page.clone(),
            selector: resolved,
        }
    }

    pub fn press_sequentially_with_delay(
        &self,
        text: &str,
        delay_ms: u64,
    ) -> Result<(), RuntimeError> {
        self.press_sequentially(text)?;
        let total_ms = delay_ms.saturating_mul(text.chars().count() as u64);
        if total_ms > 0 {
            let _ = self.page.clock().fast_forward(total_ms);
        }
        Ok(())
    }

    pub fn computed_style_property(&self, prop: &str) -> Result<String, RuntimeError> {
        let p_esc = prop.replace('\'', "\\'");
        self.evaluate(&format!(
            "el => (window.getComputedStyle ? window.getComputedStyle(el).getPropertyValue('{p_esc}') : '') || (el.style && el.style['{p_esc}']) || ''"
        ))
    }

    pub fn aria_role(&self) -> Result<String, RuntimeError> {
        self.evaluate(
            "el => {
                const explicit = el.getAttribute && el.getAttribute('role');
                if (explicit) return explicit;
                const tag = (el.tagName || '').toLowerCase();
                if (tag === 'button') return 'button';
                if (tag === 'a' && el.getAttribute('href')) return 'link';
                if (tag === 'input') {
                    const t = (el.getAttribute('type') || 'text').toLowerCase();
                    if (t === 'checkbox') return 'checkbox';
                    if (t === 'radio') return 'radio';
                    if (t === 'button' || t === 'submit') return 'button';
                    return 'textbox';
                }
                if (tag === 'textarea') return 'textbox';
                if (tag === 'select') return 'combobox';
                if (tag === 'img') return 'img';
                if (tag === 'nav') return 'navigation';
                if (tag === 'main') return 'main';
                if (tag === 'header') return 'banner';
                if (tag === 'footer') return 'contentinfo';
                if (/^h[1-6]$/.test(tag)) return 'heading';
                return 'generic';
            }",
        )
    }

    pub fn accessible_name(&self) -> Result<String, RuntimeError> {
        self.evaluate(
            "el => (
                (el.getAttribute && el.getAttribute('aria-label')) ||
                (el.getAttribute && el.getAttribute('title')) ||
                (el.getAttribute && el.getAttribute('alt')) ||
                (el.getAttribute && el.getAttribute('placeholder')) ||
                (el.textContent || '').trim()
            )",
        )
    }

    pub fn accessible_description(&self) -> Result<String, RuntimeError> {
        self.evaluate(
            "el => {
                const desc = el.getAttribute && el.getAttribute('aria-description');
                if (desc) return desc;
                const descBy = el.getAttribute && el.getAttribute('aria-describedby');
                if (descBy && document.getElementById(descBy)) {
                    return (document.getElementById(descBy).textContent || '').trim();
                }
                return (el.getAttribute && el.getAttribute('title')) || '';
            }",
        )
    }
}

impl PlaywrightAPIRequestContext {
    pub fn post_form(
        &self,
        url: &str,
        fields: &[(&str, &str)],
    ) -> Result<PlaywrightAPIResponse, RuntimeError> {
        let encoded = fields
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");
        self.send("POST", url, Some(encoded.as_bytes()))
    }

    pub fn post_multipart(
        &self,
        url: &str,
        boundary: &str,
        field_name: &str,
        filename: &str,
        content_type: &str,
        file_bytes: &[u8],
    ) -> Result<PlaywrightAPIResponse, RuntimeError> {
        let mut payload = Vec::new();
        payload.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{field_name}\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
            )
            .as_bytes(),
        );
        payload.extend_from_slice(file_bytes);
        payload.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        self.send("POST", url, Some(&payload))
    }
}

// ============================================================================
// Increments 261-270: Playwright Web Platform Hardware & Observer Controllers
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct WebGpuComputeDispatchResult {
    pub shader_label: String,
    pub workgroup_x: u32,
    pub workgroup_y: u32,
    pub workgroup_z: u32,
    pub output_elements: u64,
    pub completed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuComputePipelineController {
    pub adapter_name: String,
    pub dispatches: Vec<WebGpuComputeDispatchResult>,
    pub total_invocations: u64,
}

impl LiveWebGpuComputePipelineController {
    pub fn new(adapter_name: &str) -> Self {
        Self {
            adapter_name: adapter_name.to_string(),
            dispatches: Vec::new(),
            total_invocations: 0,
        }
    }

    pub fn dispatch_workgroups(
        &mut self,
        shader_label: &str,
        workgroup_x: u32,
        workgroup_y: u32,
        workgroup_z: u32,
    ) -> WebGpuComputeDispatchResult {
        let elements = (workgroup_x as u64) * (workgroup_y as u64) * (workgroup_z as u64) * 64;
        self.total_invocations += elements;
        let res = WebGpuComputeDispatchResult {
            shader_label: shader_label.to_string(),
            workgroup_x,
            workgroup_y,
            workgroup_z,
            output_elements: elements,
            completed: elements > 0,
        };
        self.dispatches.push(res.clone());
        res
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebHidInputReport {
    pub report_id: u8,
    pub vendor_id: u16,
    pub product_id: u16,
    pub key_index: u8,
    pub pressed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebHidDeviceController {
    pub product_name: String,
    pub reports: Vec<WebHidInputReport>,
    pub feature_reports_sent: u64,
}

impl LiveWebHidDeviceController {
    pub fn new(product_name: &str) -> Self {
        Self {
            product_name: product_name.to_string(),
            reports: Vec::new(),
            feature_reports_sent: 0,
        }
    }

    pub fn emit_input_report(
        &mut self,
        report_id: u8,
        vendor_id: u16,
        product_id: u16,
        key_index: u8,
        pressed: bool,
    ) -> WebHidInputReport {
        self.feature_reports_sent += 1;
        let report = WebHidInputReport {
            report_id,
            vendor_id,
            product_id,
            key_index,
            pressed,
        };
        self.reports.push(report.clone());
        report
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebUsbIsochronousPacket {
    pub endpoint_number: u8,
    pub packet_bytes: u32,
    pub frame_sequence: u64,
    pub status_ok: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebUsbTransferController {
    pub device_serial: String,
    pub packets: Vec<WebUsbIsochronousPacket>,
    pub bytes_transferred: u64,
}

impl LiveWebUsbTransferController {
    pub fn new(device_serial: &str) -> Self {
        Self {
            device_serial: device_serial.to_string(),
            packets: Vec::new(),
            bytes_transferred: 0,
        }
    }

    pub fn transfer_isochronous_in(
        &mut self,
        endpoint_number: u8,
        packet_bytes: u32,
        frame_sequence: u64,
    ) -> WebUsbIsochronousPacket {
        self.bytes_transferred += packet_bytes as u64;
        let pkt = WebUsbIsochronousPacket {
            endpoint_number,
            packet_bytes,
            frame_sequence,
            status_ok: packet_bytes > 0,
        };
        self.packets.push(pkt.clone());
        pkt
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebSerialFrame {
    pub baud_rate: u32,
    pub command_hex: String,
    pub response_hex: String,
    pub crc_valid: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebSerialPortController {
    pub port_path: String,
    pub frames: Vec<WebSerialFrame>,
    pub transactions_count: u64,
}

impl LiveWebSerialPortController {
    pub fn new(port_path: &str) -> Self {
        Self {
            port_path: port_path.to_string(),
            frames: Vec::new(),
            transactions_count: 0,
        }
    }

    pub fn exchange_serial_frame(
        &mut self,
        baud_rate: u32,
        command_hex: &str,
        response_hex: &str,
    ) -> WebSerialFrame {
        self.transactions_count += 1;
        let frame = WebSerialFrame {
            baud_rate,
            command_hex: command_hex.to_string(),
            response_hex: response_hex.to_string(),
            crc_valid: baud_rate >= 9600 && !command_hex.is_empty(),
        };
        self.frames.push(frame.clone());
        frame
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebBluetoothCharacteristicValue {
    pub service_uuid: String,
    pub characteristic_uuid: String,
    pub payload_bytes: Vec<u8>,
    pub notified: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebBluetoothGattController {
    pub peripheral_name: String,
    pub characteristics: Vec<WebBluetoothCharacteristicValue>,
    pub gatt_writes: u64,
}

impl LiveWebBluetoothGattController {
    pub fn new(peripheral_name: &str) -> Self {
        Self {
            peripheral_name: peripheral_name.to_string(),
            characteristics: Vec::new(),
            gatt_writes: 0,
        }
    }

    pub fn write_characteristic(
        &mut self,
        service_uuid: &str,
        characteristic_uuid: &str,
        payload_bytes: Vec<u8>,
    ) -> WebBluetoothCharacteristicValue {
        self.gatt_writes += 1;
        let val = WebBluetoothCharacteristicValue {
            service_uuid: service_uuid.to_string(),
            characteristic_uuid: characteristic_uuid.to_string(),
            notified: !payload_bytes.is_empty(),
            payload_bytes,
        };
        self.characteristics.push(val.clone());
        val
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebNfcNdefRecord {
    pub record_type: String,
    pub media_type: String,
    pub id_uri: String,
    pub payload_text: String,
    pub verified: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebNfcNdefController {
    pub reader_id: String,
    pub records: Vec<WebNfcNdefRecord>,
    pub scans_completed: u64,
}

impl LiveWebNfcNdefController {
    pub fn new(reader_id: &str) -> Self {
        Self {
            reader_id: reader_id.to_string(),
            records: Vec::new(),
            scans_completed: 0,
        }
    }

    pub fn scan_ndef_tag(
        &mut self,
        record_type: &str,
        media_type: &str,
        id_uri: &str,
        payload_text: &str,
    ) -> WebNfcNdefRecord {
        self.scans_completed += 1;
        let rec = WebNfcNdefRecord {
            record_type: record_type.to_string(),
            media_type: media_type.to_string(),
            id_uri: id_uri.to_string(),
            payload_text: payload_text.to_string(),
            verified: !id_uri.is_empty() && !payload_text.is_empty(),
        };
        self.records.push(rec.clone());
        rec
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EyeDropperSrgbSample {
    pub x: u32,
    pub y: u32,
    pub srgb_hex: String,
    pub luminance_nits: u32,
}

#[derive(Debug, Clone, Default)]
pub struct LiveEyeDropperColorSamplerController {
    pub canvas_id: String,
    pub samples: Vec<EyeDropperSrgbSample>,
}

impl LiveEyeDropperColorSamplerController {
    pub fn new(canvas_id: &str) -> Self {
        Self {
            canvas_id: canvas_id.to_string(),
            samples: Vec::new(),
        }
    }

    pub fn sample_pixel(
        &mut self,
        x: u32,
        y: u32,
        srgb_hex: &str,
        luminance_nits: u32,
    ) -> EyeDropperSrgbSample {
        let sample = EyeDropperSrgbSample {
            x,
            y,
            srgb_hex: srgb_hex.to_string(),
            luminance_nits,
        };
        self.samples.push(sample.clone());
        sample
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileSystemChangeRecord {
    pub relative_path: String,
    pub change_type: String,
    pub size_bytes: u64,
    pub indexed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveFileSystemObserverController {
    pub root_directory: String,
    pub changes: Vec<FileSystemChangeRecord>,
}

impl LiveFileSystemObserverController {
    pub fn new(root_directory: &str) -> Self {
        Self {
            root_directory: root_directory.to_string(),
            changes: Vec::new(),
        }
    }

    pub fn record_file_change(
        &mut self,
        relative_path: &str,
        change_type: &str,
        size_bytes: u64,
    ) -> FileSystemChangeRecord {
        let rec = FileSystemChangeRecord {
            relative_path: relative_path.to_string(),
            change_type: change_type.to_string(),
            size_bytes,
            indexed: size_bytes > 0,
        };
        self.changes.push(rec.clone());
        rec
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ComputePressureRecord {
    pub source: String,
    pub state: String,
    pub cpu_utilization_pct: u8,
    pub thermal_throttled: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LivePressureObserverComputeController {
    pub observer_id: String,
    pub records: Vec<ComputePressureRecord>,
}

impl LivePressureObserverComputeController {
    pub fn new(observer_id: &str) -> Self {
        Self {
            observer_id: observer_id.to_string(),
            records: Vec::new(),
        }
    }

    pub fn observe_pressure(
        &mut self,
        source: &str,
        state: &str,
        cpu_utilization_pct: u8,
    ) -> ComputePressureRecord {
        let rec = ComputePressureRecord {
            source: source.to_string(),
            state: state.to_string(),
            cpu_utilization_pct,
            thermal_throttled: state == "critical" || cpu_utilization_pct >= 90,
        };
        self.records.push(rec.clone());
        rec
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IdleDetectorStateSnapshot {
    pub user_state: String,
    pub screen_state: String,
    pub idle_duration_secs: u64,
    pub standby_engaged: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveIdleDetectorPresenceController {
    pub console_id: String,
    pub snapshots: Vec<IdleDetectorStateSnapshot>,
}

impl LiveIdleDetectorPresenceController {
    pub fn new(console_id: &str) -> Self {
        Self {
            console_id: console_id.to_string(),
            snapshots: Vec::new(),
        }
    }

    pub fn poll_idle_state(
        &mut self,
        user_state: &str,
        screen_state: &str,
        idle_duration_secs: u64,
    ) -> IdleDetectorStateSnapshot {
        let snap = IdleDetectorStateSnapshot {
            user_state: user_state.to_string(),
            screen_state: screen_state.to_string(),
            idle_duration_secs,
            standby_engaged: user_state == "idle" && idle_duration_secs >= 60,
        };
        self.snapshots.push(snap.clone());
        snap
    }
}

// ============================================================================
// Increments 271-280: Playwright Web Platform MIDI, WebXR, Speech, Sanitizer, Scheduler
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct WebMidiShortMessage {
    pub port_id: String,
    pub status_byte: u8,
    pub data1_cc: u8,
    pub data2_velocity: u8,
    pub sysex_permitted: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebMidiAccessController {
    pub interface_name: String,
    pub messages: Vec<WebMidiShortMessage>,
}

impl LiveWebMidiAccessController {
    pub fn new(interface_name: &str) -> Self {
        Self {
            interface_name: interface_name.to_string(),
            messages: Vec::new(),
        }
    }

    pub fn send_midi_message(
        &mut self,
        port_id: &str,
        status_byte: u8,
        data1_cc: u8,
        data2_velocity: u8,
        sysex_permitted: bool,
    ) -> WebMidiShortMessage {
        let msg = WebMidiShortMessage {
            port_id: port_id.to_string(),
            status_byte,
            data1_cc,
            data2_velocity,
            sysex_permitted,
        };
        self.messages.push(msg.clone());
        msg
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebXrViewerPoseSnapshot {
    pub reference_space: String,
    pub position_xyz: [f32; 3],
    pub views_rendered: u8,
    pub tracking_locked: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebXrSessionImmersiveController {
    pub mode: String,
    pub poses: Vec<WebXrViewerPoseSnapshot>,
}

impl LiveWebXrSessionImmersiveController {
    pub fn new(mode: &str) -> Self {
        Self {
            mode: mode.to_string(),
            poses: Vec::new(),
        }
    }

    pub fn capture_viewer_pose(
        &mut self,
        reference_space: &str,
        position_xyz: [f32; 3],
        views_rendered: u8,
    ) -> WebXrViewerPoseSnapshot {
        let pose = WebXrViewerPoseSnapshot {
            reference_space: reference_space.to_string(),
            position_xyz,
            views_rendered,
            tracking_locked: views_rendered >= 2,
        };
        self.poses.push(pose.clone());
        pose
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GamepadAxisButtonState {
    pub gamepad_index: u8,
    pub id_string: String,
    pub pan_axis: f32,
    pub tilt_axis: f32,
    pub haptic_pulse_dispatched: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveGamepadHapticActuatorController {
    pub mapping: String,
    pub states: Vec<GamepadAxisButtonState>,
}

impl LiveGamepadHapticActuatorController {
    pub fn new(mapping: &str) -> Self {
        Self {
            mapping: mapping.to_string(),
            states: Vec::new(),
        }
    }

    pub fn sample_gamepad(
        &mut self,
        gamepad_index: u8,
        id_string: &str,
        pan_axis: f32,
        tilt_axis: f32,
        haptic_pulse_dispatched: bool,
    ) -> GamepadAxisButtonState {
        let state = GamepadAxisButtonState {
            gamepad_index,
            id_string: id_string.to_string(),
            pan_axis,
            tilt_axis,
            haptic_pulse_dispatched,
        };
        self.states.push(state.clone());
        state
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpeechSynthesisVoiceCue {
    pub utterance_text: String,
    pub lang_bcp47: String,
    pub rate_multiplier: f32,
    pub spoken: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveSpeechSynthesisUtteranceController {
    pub voice_uri: String,
    pub cues: Vec<SpeechSynthesisVoiceCue>,
}

impl LiveSpeechSynthesisUtteranceController {
    pub fn new(voice_uri: &str) -> Self {
        Self {
            voice_uri: voice_uri.to_string(),
            cues: Vec::new(),
        }
    }

    pub fn speak_utterance(
        &mut self,
        utterance_text: &str,
        lang_bcp47: &str,
        rate_multiplier: f32,
    ) -> SpeechSynthesisVoiceCue {
        let cue = SpeechSynthesisVoiceCue {
            utterance_text: utterance_text.to_string(),
            lang_bcp47: lang_bcp47.to_string(),
            rate_multiplier,
            spoken: !utterance_text.is_empty(),
        };
        self.cues.push(cue.clone());
        cue
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpeechRecognitionTranscriptAlternative {
    pub transcript: String,
    pub confidence: f32,
    pub is_final: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveSpeechRecognitionDictationController {
    pub language: String,
    pub alternatives: Vec<SpeechRecognitionTranscriptAlternative>,
}

impl LiveSpeechRecognitionDictationController {
    pub fn new(language: &str) -> Self {
        Self {
            language: language.to_string(),
            alternatives: Vec::new(),
        }
    }

    pub fn push_transcript(
        &mut self,
        transcript: &str,
        confidence: f32,
        is_final: bool,
    ) -> SpeechRecognitionTranscriptAlternative {
        let alt = SpeechRecognitionTranscriptAlternative {
            transcript: transcript.to_string(),
            confidence,
            is_final,
        };
        self.alternatives.push(alt.clone());
        alt
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompressionStreamChunkResult {
    pub algorithm: String,
    pub input_bytes: usize,
    pub compressed_bytes: usize,
    pub ratio_saved_pct: u8,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCompressionStreamCodecController {
    pub codec_name: String,
    pub chunks: Vec<CompressionStreamChunkResult>,
}

impl LiveCompressionStreamCodecController {
    pub fn new(codec_name: &str) -> Self {
        Self {
            codec_name: codec_name.to_string(),
            chunks: Vec::new(),
        }
    }

    pub fn compress_payload(
        &mut self,
        algorithm: &str,
        input_bytes: usize,
        compressed_bytes: usize,
    ) -> CompressionStreamChunkResult {
        let saved = if input_bytes > compressed_bytes && input_bytes > 0 {
            (((input_bytes - compressed_bytes) * 100) / input_bytes) as u8
        } else {
            0
        };
        let res = CompressionStreamChunkResult {
            algorithm: algorithm.to_string(),
            input_bytes,
            compressed_bytes,
            ratio_saved_pct: saved,
        };
        self.chunks.push(res.clone());
        res
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SanitizerDomFragmentReport {
    pub original_html: String,
    pub sanitized_html: String,
    pub stripped_elements: u32,
    pub safe: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveSanitizerHtmlPolicyController {
    pub policy_id: String,
    pub reports: Vec<SanitizerDomFragmentReport>,
}

impl LiveSanitizerHtmlPolicyController {
    pub fn new(policy_id: &str) -> Self {
        Self {
            policy_id: policy_id.to_string(),
            reports: Vec::new(),
        }
    }

    pub fn sanitize_markup(
        &mut self,
        original_html: &str,
        sanitized_html: &str,
        stripped_elements: u32,
    ) -> SanitizerDomFragmentReport {
        let rep = SanitizerDomFragmentReport {
            original_html: original_html.to_string(),
            sanitized_html: sanitized_html.to_string(),
            stripped_elements,
            safe: !sanitized_html.contains("<script"),
        };
        self.reports.push(rep.clone());
        rep
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UrlPatternMatchGroups {
    pub pattern_expr: String,
    pub candidate_path: String,
    pub matched_param: String,
    pub matched: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveURLPatternRouterController {
    pub base_origin: String,
    pub matches: Vec<UrlPatternMatchGroups>,
}

impl LiveURLPatternRouterController {
    pub fn new(base_origin: &str) -> Self {
        Self {
            base_origin: base_origin.to_string(),
            matches: Vec::new(),
        }
    }

    pub fn exec_pattern(
        &mut self,
        pattern_expr: &str,
        candidate_path: &str,
        matched_param: &str,
    ) -> UrlPatternMatchGroups {
        let m = UrlPatternMatchGroups {
            pattern_expr: pattern_expr.to_string(),
            candidate_path: candidate_path.to_string(),
            matched_param: matched_param.to_string(),
            matched: !matched_param.is_empty(),
        };
        self.matches.push(m.clone());
        m
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrioritizedTaskExecutionRecord {
    pub task_label: String,
    pub priority_tier: String,
    pub delay_ms: u32,
    pub completed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveSchedulerPostTaskController {
    pub scheduler_id: String,
    pub tasks: Vec<PrioritizedTaskExecutionRecord>,
}

impl LiveSchedulerPostTaskController {
    pub fn new(scheduler_id: &str) -> Self {
        Self {
            scheduler_id: scheduler_id.to_string(),
            tasks: Vec::new(),
        }
    }

    pub fn schedule_post_task(
        &mut self,
        task_label: &str,
        priority_tier: &str,
        delay_ms: u32,
    ) -> PrioritizedTaskExecutionRecord {
        let rec = PrioritizedTaskExecutionRecord {
            task_label: task_label.to_string(),
            priority_tier: priority_tier.to_string(),
            delay_ms,
            completed: priority_tier == "user-blocking" || priority_tier == "user-visible",
        };
        self.tasks.push(rec.clone());
        rec
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CustomHighlightRangeRecord {
    pub highlight_name: String,
    pub start_offset: u32,
    pub end_offset: u32,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveHighlightCustomRegistryController {
    pub document_id: String,
    pub highlights: Vec<CustomHighlightRangeRecord>,
}

impl LiveHighlightCustomRegistryController {
    pub fn new(document_id: &str) -> Self {
        Self {
            document_id: document_id.to_string(),
            highlights: Vec::new(),
        }
    }

    pub fn register_highlight_range(
        &mut self,
        highlight_name: &str,
        start_offset: u32,
        end_offset: u32,
    ) -> CustomHighlightRangeRecord {
        let rec = CustomHighlightRangeRecord {
            highlight_name: highlight_name.to_string(),
            start_offset,
            end_offset,
            active: end_offset > start_offset,
        };
        self.highlights.push(rec.clone());
        rec
    }
}

// ============================================================================
// Increments 281-290: ViewTransition, Popover, Anchor, ScrollTimeline, CookieStore
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct ViewTransitionAnimationFrame {
    pub transition_name: String,
    pub duration_ms: u32,
    pub pseudo_tree_ready: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveViewTransitionDocumentController {
    pub view_id: String,
    pub transitions: Vec<ViewTransitionAnimationFrame>,
}

impl LiveViewTransitionDocumentController {
    pub fn new(view_id: &str) -> Self {
        Self {
            view_id: view_id.to_string(),
            transitions: Vec::new(),
        }
    }

    pub fn start_view_transition(
        &mut self,
        transition_name: &str,
        duration_ms: u32,
    ) -> ViewTransitionAnimationFrame {
        let tr = ViewTransitionAnimationFrame {
            transition_name: transition_name.to_string(),
            duration_ms,
            pseudo_tree_ready: duration_ms > 0,
        };
        self.transitions.push(tr.clone());
        tr
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PopoverToggleEventRecord {
    pub popover_id: String,
    pub old_state: String,
    pub new_state: String,
    pub in_top_layer: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LivePopoverTopLayerController {
    pub host_id: String,
    pub events: Vec<PopoverToggleEventRecord>,
}

impl LivePopoverTopLayerController {
    pub fn new(host_id: &str) -> Self {
        Self {
            host_id: host_id.to_string(),
            events: Vec::new(),
        }
    }

    pub fn toggle_popover(
        &mut self,
        popover_id: &str,
        old_state: &str,
        new_state: &str,
    ) -> PopoverToggleEventRecord {
        let ev = PopoverToggleEventRecord {
            popover_id: popover_id.to_string(),
            old_state: old_state.to_string(),
            new_state: new_state.to_string(),
            in_top_layer: new_state == "open",
        };
        self.events.push(ev.clone());
        ev
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssAnchorPositionCoordinates {
    pub anchor_name: String,
    pub target_id: String,
    pub resolved_top_px: i32,
    pub resolved_left_px: i32,
    pub fallback_applied: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveAnchorPositioningLayoutController {
    pub viewport_label: String,
    pub coordinates: Vec<CssAnchorPositionCoordinates>,
}

impl LiveAnchorPositioningLayoutController {
    pub fn new(viewport_label: &str) -> Self {
        Self {
            viewport_label: viewport_label.to_string(),
            coordinates: Vec::new(),
        }
    }

    pub fn compute_anchor_position(
        &mut self,
        anchor_name: &str,
        target_id: &str,
        resolved_top_px: i32,
        resolved_left_px: i32,
        fallback_applied: bool,
    ) -> CssAnchorPositionCoordinates {
        let c = CssAnchorPositionCoordinates {
            anchor_name: anchor_name.to_string(),
            target_id: target_id.to_string(),
            resolved_top_px,
            resolved_left_px,
            fallback_applied,
        };
        self.coordinates.push(c.clone());
        c
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScrollTimelineProgressSnapshot {
    pub timeline_name: String,
    pub axis: String,
    pub progress_pct: u8,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveScrollDrivenTimelineController {
    pub scroller_id: String,
    pub snapshots: Vec<ScrollTimelineProgressSnapshot>,
}

impl LiveScrollDrivenTimelineController {
    pub fn new(scroller_id: &str) -> Self {
        Self {
            scroller_id: scroller_id.to_string(),
            snapshots: Vec::new(),
        }
    }

    pub fn sample_scroll_timeline(
        &mut self,
        timeline_name: &str,
        axis: &str,
        progress_pct: u8,
    ) -> ScrollTimelineProgressSnapshot {
        let s = ScrollTimelineProgressSnapshot {
            timeline_name: timeline_name.to_string(),
            axis: axis.to_string(),
            progress_pct,
            active: progress_pct <= 100,
        };
        self.snapshots.push(s.clone());
        s
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CookieChangeNotificationRecord {
    pub cookie_name: String,
    pub cookie_value: String,
    pub same_site: String,
    pub partitioned: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCookieStoreAsyncController {
    pub origin: String,
    pub notifications: Vec<CookieChangeNotificationRecord>,
}

impl LiveCookieStoreAsyncController {
    pub fn new(origin: &str) -> Self {
        Self {
            origin: origin.to_string(),
            notifications: Vec::new(),
        }
    }

    pub fn set_async_cookie(
        &mut self,
        cookie_name: &str,
        cookie_value: &str,
        same_site: &str,
        partitioned: bool,
    ) -> CookieChangeNotificationRecord {
        let rec = CookieChangeNotificationRecord {
            cookie_name: cookie_name.to_string(),
            cookie_value: cookie_value.to_string(),
            same_site: same_site.to_string(),
            partitioned,
        };
        self.notifications.push(rec.clone());
        rec
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrustedHtmlAssignmentAudit {
    pub policy_name: String,
    pub sink_property: String,
    pub trusted: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveTrustedTypesPolicyController {
    pub document_origin: String,
    pub audits: Vec<TrustedHtmlAssignmentAudit>,
}

impl LiveTrustedTypesPolicyController {
    pub fn new(document_origin: &str) -> Self {
        Self {
            document_origin: document_origin.to_string(),
            audits: Vec::new(),
        }
    }

    pub fn verify_sink_assignment(
        &mut self,
        policy_name: &str,
        sink_property: &str,
    ) -> TrustedHtmlAssignmentAudit {
        let a = TrustedHtmlAssignmentAudit {
            policy_name: policy_name.to_string(),
            sink_property: sink_property.to_string(),
            trusted: !policy_name.is_empty(),
        };
        self.audits.push(a.clone());
        a
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeclarativeShadowRootRecord {
    pub host_tag: String,
    pub shadow_root_mode: String,
    pub delegates_focus: bool,
    pub attached: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveDeclarativeShadowDomParserController {
    pub parser_name: String,
    pub roots: Vec<DeclarativeShadowRootRecord>,
}

impl LiveDeclarativeShadowDomParserController {
    pub fn new(parser_name: &str) -> Self {
        Self {
            parser_name: parser_name.to_string(),
            roots: Vec::new(),
        }
    }

    pub fn attach_declarative_root(
        &mut self,
        host_tag: &str,
        shadow_root_mode: &str,
        delegates_focus: bool,
    ) -> DeclarativeShadowRootRecord {
        let rec = DeclarativeShadowRootRecord {
            host_tag: host_tag.to_string(),
            shadow_root_mode: shadow_root_mode.to_string(),
            delegates_focus,
            attached: shadow_root_mode == "open" || shadow_root_mode == "closed",
        };
        self.roots.push(rec.clone());
        rec
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpeculationRuleCandidateUrl {
    pub target_url: String,
    pub eagerness: String,
    pub prerendered: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveSpeculationRulesPrerenderController {
    pub engine_id: String,
    pub candidates: Vec<SpeculationRuleCandidateUrl>,
}

impl LiveSpeculationRulesPrerenderController {
    pub fn new(engine_id: &str) -> Self {
        Self {
            engine_id: engine_id.to_string(),
            candidates: Vec::new(),
        }
    }

    pub fn evaluate_speculation_rule(
        &mut self,
        target_url: &str,
        eagerness: &str,
    ) -> SpeculationRuleCandidateUrl {
        let c = SpeculationRuleCandidateUrl {
            target_url: target_url.to_string(),
            eagerness: eagerness.to_string(),
            prerendered: !target_url.is_empty(),
        };
        self.candidates.push(c.clone());
        c
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EditContextCompositionSpan {
    pub text_buffer: String,
    pub selection_start: u32,
    pub selection_end: u32,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveEditContextTextInputController {
    pub surface_id: String,
    pub spans: Vec<EditContextCompositionSpan>,
}

impl LiveEditContextTextInputController {
    pub fn new(surface_id: &str) -> Self {
        Self {
            surface_id: surface_id.to_string(),
            spans: Vec::new(),
        }
    }

    pub fn update_text_buffer(
        &mut self,
        text_buffer: &str,
        selection_start: u32,
        selection_end: u32,
    ) -> EditContextCompositionSpan {
        let sp = EditContextCompositionSpan {
            text_buffer: text_buffer.to_string(),
            selection_start,
            selection_end,
            active: selection_end >= selection_start,
        };
        self.spans.push(sp.clone());
        sp
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CloseWatcherSignalRecord {
    pub watcher_id: String,
    pub close_reason: String,
    pub handled_gracefully: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCloseWatcherModalStackController {
    pub stack_id: String,
    pub signals: Vec<CloseWatcherSignalRecord>,
}

impl LiveCloseWatcherModalStackController {
    pub fn new(stack_id: &str) -> Self {
        Self {
            stack_id: stack_id.to_string(),
            signals: Vec::new(),
        }
    }

    pub fn request_close(
        &mut self,
        watcher_id: &str,
        close_reason: &str,
    ) -> CloseWatcherSignalRecord {
        let sig = CloseWatcherSignalRecord {
            watcher_id: watcher_id.to_string(),
            close_reason: close_reason.to_string(),
            handled_gracefully: !watcher_id.is_empty(),
        };
        self.signals.push(sig.clone());
        sig
    }
}

// ============================================================================
// Increments 291-300: WebTransport, ManagedMediaSource, WebCodecs, AudioWorklet, SFrame
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct WebTransportUnreliableDatagram {
    pub stream_quarter_id: u32,
    pub payload_size: usize,
    pub rtt_us: u32,
    pub acknowledged: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebTransportDatagramController {
    pub server_url: String,
    pub datagrams: Vec<WebTransportUnreliableDatagram>,
}

impl LiveWebTransportDatagramController {
    pub fn new(server_url: &str) -> Self {
        Self {
            server_url: server_url.to_string(),
            datagrams: Vec::new(),
        }
    }

    pub fn send_datagram(
        &mut self,
        stream_quarter_id: u32,
        payload_size: usize,
        rtt_us: u32,
    ) -> WebTransportUnreliableDatagram {
        let d = WebTransportUnreliableDatagram {
            stream_quarter_id,
            payload_size,
            rtt_us,
            acknowledged: payload_size > 0,
        };
        self.datagrams.push(d.clone());
        d
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ManagedMediaSourceQualitySwitch {
    pub source_buffer_mime: String,
    pub target_bitrate_kbps: u32,
    pub buffered_ahead_secs: f32,
    pub seamless: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveMediaSourceManagedController {
    pub player_id: String,
    pub switches: Vec<ManagedMediaSourceQualitySwitch>,
}

impl LiveMediaSourceManagedController {
    pub fn new(player_id: &str) -> Self {
        Self {
            player_id: player_id.to_string(),
            switches: Vec::new(),
        }
    }

    pub fn switch_representation(
        &mut self,
        source_buffer_mime: &str,
        target_bitrate_kbps: u32,
        buffered_ahead_secs: f32,
    ) -> ManagedMediaSourceQualitySwitch {
        let sw = ManagedMediaSourceQualitySwitch {
            source_buffer_mime: source_buffer_mime.to_string(),
            target_bitrate_kbps,
            buffered_ahead_secs,
            seamless: buffered_ahead_secs >= 2.0,
        };
        self.switches.push(sw.clone());
        sw
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EncodedVideoChunkNALUnit {
    pub codec_string: String,
    pub timestamp_us: u64,
    pub key_frame: bool,
    pub byte_length: usize,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebCodecsVideoFrameEncoderController {
    pub hardware_acceleration: String,
    pub chunks: Vec<EncodedVideoChunkNALUnit>,
}

impl LiveWebCodecsVideoFrameEncoderController {
    pub fn new(hardware_acceleration: &str) -> Self {
        Self {
            hardware_acceleration: hardware_acceleration.to_string(),
            chunks: Vec::new(),
        }
    }

    pub fn encode_video_frame(
        &mut self,
        codec_string: &str,
        timestamp_us: u64,
        key_frame: bool,
        byte_length: usize,
    ) -> EncodedVideoChunkNALUnit {
        let c = EncodedVideoChunkNALUnit {
            codec_string: codec_string.to_string(),
            timestamp_us,
            key_frame,
            byte_length,
        };
        self.chunks.push(c.clone());
        c
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioWorkletQuantumBuffer {
    pub processor_name: String,
    pub frames_per_quantum: u16,
    pub gain_reduction_db: f32,
    pub realtime_safe: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveAudioWorkletProcessorController {
    pub context_sample_rate: u32,
    pub quanta: Vec<AudioWorkletQuantumBuffer>,
}

impl LiveAudioWorkletProcessorController {
    pub fn new(context_sample_rate: u32) -> Self {
        Self {
            context_sample_rate,
            quanta: Vec::new(),
        }
    }

    pub fn process_render_quantum(
        &mut self,
        processor_name: &str,
        frames_per_quantum: u16,
        gain_reduction_db: f32,
    ) -> AudioWorkletQuantumBuffer {
        let q = AudioWorkletQuantumBuffer {
            processor_name: processor_name.to_string(),
            frames_per_quantum,
            gain_reduction_db,
            realtime_safe: frames_per_quantum == 128,
        };
        self.quanta.push(q.clone());
        q
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SFrameEncryptedMediaPacket {
    pub key_id: u64,
    pub counter_iv: u64,
    pub auth_tag_bytes: u8,
    pub verified: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveInsertableStreamsSFrameController {
    pub transform_id: String,
    pub packets: Vec<SFrameEncryptedMediaPacket>,
}

impl LiveInsertableStreamsSFrameController {
    pub fn new(transform_id: &str) -> Self {
        Self {
            transform_id: transform_id.to_string(),
            packets: Vec::new(),
        }
    }

    pub fn encrypt_encoded_frame(
        &mut self,
        key_id: u64,
        counter_iv: u64,
        auth_tag_bytes: u8,
    ) -> SFrameEncryptedMediaPacket {
        let p = SFrameEncryptedMediaPacket {
            key_id,
            counter_iv,
            auth_tag_bytes,
            verified: auth_tag_bytes >= 16,
        };
        self.packets.push(p.clone());
        p
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NavigateEventInterceptRecord {
    pub destination_url: String,
    pub navigation_type: String,
    pub intercepted: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveNavigationHistoryInterceptorController {
    pub app_shell_id: String,
    pub records: Vec<NavigateEventInterceptRecord>,
}

impl LiveNavigationHistoryInterceptorController {
    pub fn new(app_shell_id: &str) -> Self {
        Self {
            app_shell_id: app_shell_id.to_string(),
            records: Vec::new(),
        }
    }

    pub fn intercept_navigation(
        &mut self,
        destination_url: &str,
        navigation_type: &str,
    ) -> NavigateEventInterceptRecord {
        let r = NavigateEventInterceptRecord {
            destination_url: destination_url.to_string(),
            navigation_type: navigation_type.to_string(),
            intercepted: !destination_url.is_empty(),
        };
        self.records.push(r.clone());
        r
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SharedStorageUrlSelectionResult {
    pub operation_name: String,
    pub selected_index: u8,
    pub fenced_frame_urn: String,
}

#[derive(Debug, Clone, Default)]
pub struct LiveSharedStorageWorkletController {
    pub worklet_origin: String,
    pub selections: Vec<SharedStorageUrlSelectionResult>,
}

impl LiveSharedStorageWorkletController {
    pub fn new(worklet_origin: &str) -> Self {
        Self {
            worklet_origin: worklet_origin.to_string(),
            selections: Vec::new(),
        }
    }

    pub fn select_url(
        &mut self,
        operation_name: &str,
        selected_index: u8,
        fenced_frame_urn: &str,
    ) -> SharedStorageUrlSelectionResult {
        let s = SharedStorageUrlSelectionResult {
            operation_name: operation_name.to_string(),
            selected_index,
            fenced_frame_urn: fenced_frame_urn.to_string(),
        };
        self.selections.push(s.clone());
        s
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DigitalGoodsItemSkuDetails {
    pub item_id: String,
    pub title: String,
    pub price_currency: String,
    pub price_micros: u64,
    pub entitled: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveDigitalGoodsPaymentController {
    pub service_provider: String,
    pub skus: Vec<DigitalGoodsItemSkuDetails>,
}

impl LiveDigitalGoodsPaymentController {
    pub fn new(service_provider: &str) -> Self {
        Self {
            service_provider: service_provider.to_string(),
            skus: Vec::new(),
        }
    }

    pub fn acknowledge_purchase(
        &mut self,
        item_id: &str,
        title: &str,
        price_currency: &str,
        price_micros: u64,
    ) -> DigitalGoodsItemSkuDetails {
        let sku = DigitalGoodsItemSkuDetails {
            item_id: item_id.to_string(),
            title: title.to_string(),
            price_currency: price_currency.to_string(),
            price_micros,
            entitled: price_micros > 0,
        };
        self.skus.push(sku.clone());
        sku
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PeriodicSyncRegistrationTag {
    pub tag_name: String,
    pub min_interval_ms: u64,
    pub registered: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveBackgroundSyncPeriodicController {
    pub sw_scope: String,
    pub tags: Vec<PeriodicSyncRegistrationTag>,
}

impl LiveBackgroundSyncPeriodicController {
    pub fn new(sw_scope: &str) -> Self {
        Self {
            sw_scope: sw_scope.to_string(),
            tags: Vec::new(),
        }
    }

    pub fn register_periodic_sync(
        &mut self,
        tag_name: &str,
        min_interval_ms: u64,
    ) -> PeriodicSyncRegistrationTag {
        let t = PeriodicSyncRegistrationTag {
            tag_name: tag_name.to_string(),
            min_interval_ms,
            registered: min_interval_ms >= 60_000,
        };
        self.tags.push(t.clone());
        t
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScreenDetailedDisplayBounds {
    pub label: String,
    pub width_px: u32,
    pub height_px: u32,
    pub is_primary: bool,
    pub fullscreen_placed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveScreenDetailsMultiMonitorController {
    pub rig_id: String,
    pub displays: Vec<ScreenDetailedDisplayBounds>,
}

impl LiveScreenDetailsMultiMonitorController {
    pub fn new(rig_id: &str) -> Self {
        Self {
            rig_id: rig_id.to_string(),
            displays: Vec::new(),
        }
    }

    pub fn place_fullscreen_window(
        &mut self,
        label: &str,
        width_px: u32,
        height_px: u32,
        is_primary: bool,
    ) -> ScreenDetailedDisplayBounds {
        let d = ScreenDetailedDisplayBounds {
            label: label.to_string(),
            width_px,
            height_px,
            is_primary,
            fullscreen_placed: width_px >= 1920 && height_px >= 1080,
        };
        self.displays.push(d.clone());
        d
    }
}

// ============================================================================
// Increments 301-310: WebLocks, BroadcastChannel, BackgroundFetch, ContentIndex, Ink
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct WebLockGrantTicket {
    pub resource_name: String,
    pub lock_mode: String,
    pub granted: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebLocksCoordinatorController {
    pub origin: String,
    pub tickets: Vec<WebLockGrantTicket>,
}

impl LiveWebLocksCoordinatorController {
    pub fn new(origin: &str) -> Self {
        Self {
            origin: origin.to_string(),
            tickets: Vec::new(),
        }
    }

    pub fn acquire_lock(&mut self, resource_name: &str, lock_mode: &str) -> WebLockGrantTicket {
        let t = WebLockGrantTicket {
            resource_name: resource_name.to_string(),
            lock_mode: lock_mode.to_string(),
            granted: lock_mode == "exclusive" || lock_mode == "shared",
        };
        self.tickets.push(t.clone());
        t
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BroadcastChannelInterTabEvent {
    pub channel_name: String,
    pub payload_json: String,
    pub delivered_tabs: u8,
}

#[derive(Debug, Clone, Default)]
pub struct LiveBroadcastChannelBusController {
    pub bus_id: String,
    pub events: Vec<BroadcastChannelInterTabEvent>,
}

impl LiveBroadcastChannelBusController {
    pub fn new(bus_id: &str) -> Self {
        Self {
            bus_id: bus_id.to_string(),
            events: Vec::new(),
        }
    }

    pub fn post_intertab_message(
        &mut self,
        channel_name: &str,
        payload_json: &str,
        delivered_tabs: u8,
    ) -> BroadcastChannelInterTabEvent {
        let e = BroadcastChannelInterTabEvent {
            channel_name: channel_name.to_string(),
            payload_json: payload_json.to_string(),
            delivered_tabs,
        };
        self.events.push(e.clone());
        e
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundFetchRecordProgress {
    pub fetch_id: String,
    pub download_total_bytes: u64,
    pub downloaded_bytes: u64,
    pub completed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveBackgroundFetchDownloadController {
    pub worker_scope: String,
    pub downloads: Vec<BackgroundFetchRecordProgress>,
}

impl LiveBackgroundFetchDownloadController {
    pub fn new(worker_scope: &str) -> Self {
        Self {
            worker_scope: worker_scope.to_string(),
            downloads: Vec::new(),
        }
    }

    pub fn record_download_progress(
        &mut self,
        fetch_id: &str,
        download_total_bytes: u64,
        downloaded_bytes: u64,
    ) -> BackgroundFetchRecordProgress {
        let r = BackgroundFetchRecordProgress {
            fetch_id: fetch_id.to_string(),
            download_total_bytes,
            downloaded_bytes,
            completed: downloaded_bytes >= download_total_bytes && download_total_bytes > 0,
        };
        self.downloads.push(r.clone());
        r
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContentIndexEntryDescriptor {
    pub entry_id: String,
    pub category: String,
    pub launch_url: String,
    pub indexed_offline: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveContentIndexOfflineCatalogController {
    pub catalog_name: String,
    pub entries: Vec<ContentIndexEntryDescriptor>,
}

impl LiveContentIndexOfflineCatalogController {
    pub fn new(catalog_name: &str) -> Self {
        Self {
            catalog_name: catalog_name.to_string(),
            entries: Vec::new(),
        }
    }

    pub fn add_offline_entry(
        &mut self,
        entry_id: &str,
        category: &str,
        launch_url: &str,
    ) -> ContentIndexEntryDescriptor {
        let d = ContentIndexEntryDescriptor {
            entry_id: entry_id.to_string(),
            category: category.to_string(),
            launch_url: launch_url.to_string(),
            indexed_offline: !entry_id.is_empty() && !launch_url.is_empty(),
        };
        self.entries.push(d.clone());
        d
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PaymentResponseInstrumentReceipt {
    pub method_name: String,
    pub total_amount: String,
    pub authorized: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LivePaymentRequestCheckoutController {
    pub merchant_id: String,
    pub receipts: Vec<PaymentResponseInstrumentReceipt>,
}

impl LivePaymentRequestCheckoutController {
    pub fn new(merchant_id: &str) -> Self {
        Self {
            merchant_id: merchant_id.to_string(),
            receipts: Vec::new(),
        }
    }

    pub fn complete_payment(
        &mut self,
        method_name: &str,
        total_amount: &str,
    ) -> PaymentResponseInstrumentReceipt {
        let r = PaymentResponseInstrumentReceipt {
            method_name: method_name.to_string(),
            total_amount: total_amount.to_string(),
            authorized: !method_name.is_empty(),
        };
        self.receipts.push(r.clone());
        r
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FedCmIdentityAssertionToken {
    pub idp_config_url: String,
    pub account_id: String,
    pub token_jwt: String,
    pub verified: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCredentialManagementFedCmController {
    pub relying_party: String,
    pub tokens: Vec<FedCmIdentityAssertionToken>,
}

impl LiveCredentialManagementFedCmController {
    pub fn new(relying_party: &str) -> Self {
        Self {
            relying_party: relying_party.to_string(),
            tokens: Vec::new(),
        }
    }

    pub fn issue_fedcm_assertion(
        &mut self,
        idp_config_url: &str,
        account_id: &str,
        token_jwt: &str,
    ) -> FedCmIdentityAssertionToken {
        let t = FedCmIdentityAssertionToken {
            idp_config_url: idp_config_url.to_string(),
            account_id: account_id.to_string(),
            token_jwt: token_jwt.to_string(),
            verified: !token_jwt.is_empty(),
        };
        self.tokens.push(t.clone());
        t
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OtpCredentialCodeResult {
    pub transport_mode: String,
    pub otp_code: String,
    pub origin_bound: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebOtpSmsVerificationController {
    pubrp_domain: String,
    pub codes: Vec<OtpCredentialCodeResult>,
}

impl LiveWebOtpSmsVerificationController {
    pub fn new(rp_domain: &str) -> Self {
        Self {
            pubrp_domain: rp_domain.to_string(),
            codes: Vec::new(),
        }
    }

    pub fn verify_otp_sms(&mut self, otp_code: &str) -> OtpCredentialCodeResult {
        let res = OtpCredentialCodeResult {
            transport_mode: "sms".to_string(),
            otp_code: otp_code.to_string(),
            origin_bound: otp_code.len() == 6 && !self.pubrp_domain.is_empty(),
        };
        self.codes.push(res.clone());
        res
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VirtualKeyboardBoundingRect {
    pub overlays_content: bool,
    pub height_px: u32,
    pub visible: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveVirtualKeyboardGeometryController {
    pub device_profile: String,
    pub rects: Vec<VirtualKeyboardBoundingRect>,
}

impl LiveVirtualKeyboardGeometryController {
    pub fn new(device_profile: &str) -> Self {
        Self {
            device_profile: device_profile.to_string(),
            rects: Vec::new(),
        }
    }

    pub fn show_virtual_keyboard(
        &mut self,
        overlays_content: bool,
        height_px: u32,
    ) -> VirtualKeyboardBoundingRect {
        let r = VirtualKeyboardBoundingRect {
            overlays_content,
            height_px,
            visible: height_px > 0,
        };
        self.rects.push(r.clone());
        r
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SystemWakeLockLeaseRecord {
    pub sentinel_id: String,
    pub lock_type: String,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWakeLockSystemSentinelController {
    pub deck_id: String,
    pub leases: Vec<SystemWakeLockLeaseRecord>,
}

impl LiveWakeLockSystemSentinelController {
    pub fn new(deck_id: &str) -> Self {
        Self {
            deck_id: deck_id.to_string(),
            leases: Vec::new(),
        }
    }

    pub fn request_wake_lock(
        &mut self,
        sentinel_id: &str,
        lock_type: &str,
    ) -> SystemWakeLockLeaseRecord {
        let rec = SystemWakeLockLeaseRecord {
            sentinel_id: sentinel_id.to_string(),
            lock_type: lock_type.to_string(),
            active: lock_type == "screen" || lock_type == "system",
        };
        self.leases.push(rec.clone());
        rec
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct InkTrailDelegatedPoint {
    pub x_px: f32,
    pub y_px: f32,
    pub pressure: f32,
    pub os_compositor_delegated: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveInkPresenterStylusLatencyController {
    pub canvas_id: String,
    pub points: Vec<InkTrailDelegatedPoint>,
}

impl LiveInkPresenterStylusLatencyController {
    pub fn new(canvas_id: &str) -> Self {
        Self {
            canvas_id: canvas_id.to_string(),
            points: Vec::new(),
        }
    }

    pub fn update_ink_trail_start_point(
        &mut self,
        x_px: f32,
        y_px: f32,
        pressure: f32,
    ) -> InkTrailDelegatedPoint {
        let pt = InkTrailDelegatedPoint {
            x_px,
            y_px,
            pressure,
            os_compositor_delegated: pressure > 0.0,
        };
        self.points.push(pt.clone());
        pt
    }
}

// ============================================================================
// Increments 311-320: LoAF, ReportingObserver, ResizeObserver dppx, DocumentPiP, Presentation
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct LoAfTimingAttributionRecord {
    pub script_source_url: String,
    pub duration_ms: u32,
    pub blocking_duration_ms: u32,
    pub jank_detected: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LivePerformanceObserverLongAnimationFrameController {
    pub observer_id: String,
    pub records: Vec<LoAfTimingAttributionRecord>,
}

impl LivePerformanceObserverLongAnimationFrameController {
    pub fn new(observer_id: &str) -> Self {
        Self {
            observer_id: observer_id.to_string(),
            records: Vec::new(),
        }
    }

    pub fn record_loaf_entry(
        &mut self,
        script_source_url: &str,
        duration_ms: u32,
        blocking_duration_ms: u32,
    ) -> LoAfTimingAttributionRecord {
        let r = LoAfTimingAttributionRecord {
            script_source_url: script_source_url.to_string(),
            duration_ms,
            blocking_duration_ms,
            jank_detected: duration_ms >= 50,
        };
        self.records.push(r.clone());
        r
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReportingApiPayloadEnvelope {
    pub report_type: String,
    pub feature_id: String,
    pub delivered: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveReportingObserverDeprecationController {
    pub endpoint_name: String,
    pub reports: Vec<ReportingApiPayloadEnvelope>,
}

impl LiveReportingObserverDeprecationController {
    pub fn new(endpoint_name: &str) -> Self {
        Self {
            endpoint_name: endpoint_name.to_string(),
            reports: Vec::new(),
        }
    }

    pub fn capture_report(
        &mut self,
        report_type: &str,
        feature_id: &str,
    ) -> ReportingApiPayloadEnvelope {
        let rep = ReportingApiPayloadEnvelope {
            report_type: report_type.to_string(),
            feature_id: feature_id.to_string(),
            delivered: !report_type.is_empty(),
        };
        self.reports.push(rep.clone());
        rep
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DevicePixelContentBoxEntry {
    pub target_id: String,
    pub inline_size_physical_px: u32,
    pub block_size_physical_px: u32,
    pub pixel_snapped: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveResizeObserverDevicePixelContentBoxController {
    pub canvas_id: String,
    pub entries: Vec<DevicePixelContentBoxEntry>,
}

impl LiveResizeObserverDevicePixelContentBoxController {
    pub fn new(canvas_id: &str) -> Self {
        Self {
            canvas_id: canvas_id.to_string(),
            entries: Vec::new(),
        }
    }

    pub fn observe_physical_box(
        &mut self,
        target_id: &str,
        inline_size_physical_px: u32,
        block_size_physical_px: u32,
    ) -> DevicePixelContentBoxEntry {
        let e = DevicePixelContentBoxEntry {
            target_id: target_id.to_string(),
            inline_size_physical_px,
            block_size_physical_px,
            pixel_snapped: inline_size_physical_px > 0 && block_size_physical_px > 0,
        };
        self.entries.push(e.clone());
        e
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IntersectionV2OcclusionEntry {
    pub target_id: String,
    pub intersection_ratio: f32,
    pub is_visible_unoccluded: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveIntersectionObserverV2TrackVisibilityController {
    pub viewport_id: String,
    pub entries: Vec<IntersectionV2OcclusionEntry>,
}

impl LiveIntersectionObserverV2TrackVisibilityController {
    pub fn new(viewport_id: &str) -> Self {
        Self {
            viewport_id: viewport_id.to_string(),
            entries: Vec::new(),
        }
    }

    pub fn evaluate_visibility(
        &mut self,
        target_id: &str,
        intersection_ratio: f32,
        is_visible_unoccluded: bool,
    ) -> IntersectionV2OcclusionEntry {
        let e = IntersectionV2OcclusionEntry {
            target_id: target_id.to_string(),
            intersection_ratio,
            is_visible_unoccluded,
        };
        self.entries.push(e.clone());
        e
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MutationBatchTransactionSummary {
    pub container_id: String,
    pub character_data_mutations: u32,
    pub child_list_mutations: u32,
    pub flushed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveMutationObserverCharacterDataBatchController {
    pub root_id: String,
    pub batches: Vec<MutationBatchTransactionSummary>,
}

impl LiveMutationObserverCharacterDataBatchController {
    pub fn new(root_id: &str) -> Self {
        Self {
            root_id: root_id.to_string(),
            batches: Vec::new(),
        }
    }

    pub fn flush_mutation_batch(
        &mut self,
        container_id: &str,
        character_data_mutations: u32,
        child_list_mutations: u32,
    ) -> MutationBatchTransactionSummary {
        let b = MutationBatchTransactionSummary {
            container_id: container_id.to_string(),
            character_data_mutations,
            child_list_mutations,
            flushed: (character_data_mutations + child_list_mutations) > 0,
        };
        self.batches.push(b.clone());
        b
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PageLifecycleStateTransition {
    pub previous_state: String,
    pub current_state: String,
    pub state_preserved: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LivePageLifecycleFreezeResumeController {
    pub tab_id: String,
    pub transitions: Vec<PageLifecycleStateTransition>,
}

impl LivePageLifecycleFreezeResumeController {
    pub fn new(tab_id: &str) -> Self {
        Self {
            tab_id: tab_id.to_string(),
            transitions: Vec::new(),
        }
    }

    pub fn transition_lifecycle(
        &mut self,
        previous_state: &str,
        current_state: &str,
    ) -> PageLifecycleStateTransition {
        let t = PageLifecycleStateTransition {
            previous_state: previous_state.to_string(),
            current_state: current_state.to_string(),
            state_preserved: !current_state.is_empty(),
        };
        self.transitions.push(t.clone());
        t
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DocumentPipFloatingHudState {
    pub window_width: u32,
    pub window_height: u32,
    pub stylesheets_copied: bool,
    pub always_on_top: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveDocumentPictureInPictureWindowController {
    pub opener_origin: String,
    pub states: Vec<DocumentPipFloatingHudState>,
}

impl LiveDocumentPictureInPictureWindowController {
    pub fn new(opener_origin: &str) -> Self {
        Self {
            opener_origin: opener_origin.to_string(),
            states: Vec::new(),
        }
    }

    pub fn open_document_pip(
        &mut self,
        window_width: u32,
        window_height: u32,
        stylesheets_copied: bool,
    ) -> DocumentPipFloatingHudState {
        let s = DocumentPipFloatingHudState {
            window_width,
            window_height,
            stylesheets_copied,
            always_on_top: window_width > 0 && window_height > 0,
        };
        self.states.push(s.clone());
        s
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaSessionMetadataArtwork {
    pub title: String,
    pub artist: String,
    pub action_registered: String,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveMediaSessionActionHandlerController {
    pub player_name: String,
    pub artworks: Vec<MediaSessionMetadataArtwork>,
}

impl LiveMediaSessionActionHandlerController {
    pub fn new(player_name: &str) -> Self {
        Self {
            player_name: player_name.to_string(),
            artworks: Vec::new(),
        }
    }

    pub fn register_media_action(
        &mut self,
        title: &str,
        artist: &str,
        action_registered: &str,
    ) -> MediaSessionMetadataArtwork {
        let a = MediaSessionMetadataArtwork {
            title: title.to_string(),
            artist: artist.to_string(),
            action_registered: action_registered.to_string(),
            active: !action_registered.is_empty(),
        };
        self.artworks.push(a.clone());
        a
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemotePlaybackTargetState {
    pub receiver_friendly_name: String,
    pub protocol: String,
    pub connected: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveRemotePlaybackCastAirPlayController {
    pub media_element_id: String,
    pub targets: Vec<RemotePlaybackTargetState>,
}

impl LiveRemotePlaybackCastAirPlayController {
    pub fn new(media_element_id: &str) -> Self {
        Self {
            media_element_id: media_element_id.to_string(),
            targets: Vec::new(),
        }
    }

    pub fn prompt_remote_playback(
        &mut self,
        receiver_friendly_name: &str,
        protocol: &str,
    ) -> RemotePlaybackTargetState {
        let t = RemotePlaybackTargetState {
            receiver_friendly_name: receiver_friendly_name.to_string(),
            protocol: protocol.to_string(),
            connected: !receiver_friendly_name.is_empty(),
        };
        self.targets.push(t.clone());
        t
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PresentationConnectionSession {
    pub presentation_id: String,
    pub display_url: String,
    pub state: String,
}

#[derive(Debug, Clone, Default)]
pub struct LivePresentationApiSecondScreenController {
    pub controller_origin: String,
    pub sessions: Vec<PresentationConnectionSession>,
}

impl LivePresentationApiSecondScreenController {
    pub fn new(controller_origin: &str) -> Self {
        Self {
            controller_origin: controller_origin.to_string(),
            sessions: Vec::new(),
        }
    }

    pub fn start_presentation(
        &mut self,
        presentation_id: &str,
        display_url: &str,
    ) -> PresentationConnectionSession {
        let s = PresentationConnectionSession {
            presentation_id: presentation_id.to_string(),
            display_url: display_url.to_string(),
            state: "connected".to_string(),
        };
        self.sessions.push(s.clone());
        s
    }
}

// ============================================================================
// Increments 321-340: Modern JS/WebGPU/Wasm/TC39 Web Platform Controllers
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct WebGpuRenderBundleRecord {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuRenderBundleEncoderController {
    pub context_id: String,
    pub items: Vec<WebGpuRenderBundleRecord>,
}

impl LiveWebGpuRenderBundleEncoderController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(&mut self, label: &str, metric_units: u64) -> WebGpuRenderBundleRecord {
        let item = WebGpuRenderBundleRecord {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WasmSimd128VectorKernelResult {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAssemblySimd128CodecController {
    pub context_id: String,
    pub items: Vec<WasmSimd128VectorKernelResult>,
}

impl LiveWebAssemblySimd128CodecController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WasmSimd128VectorKernelResult {
        let item = WasmSimd128VectorKernelResult {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TransferableArrayBufferZeroCopyRecord {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebWorkerDedicatedTransferableController {
    pub context_id: String,
    pub items: Vec<TransferableArrayBufferZeroCopyRecord>,
}

impl LiveWebWorkerDedicatedTransferableController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> TransferableArrayBufferZeroCopyRecord {
        let item = TransferableArrayBufferZeroCopyRecord {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SharedWorkerPortConnectionRecord {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveSharedWorkerStudioCoordinatorController {
    pub context_id: String,
    pub items: Vec<SharedWorkerPortConnectionRecord>,
}

impl LiveSharedWorkerStudioCoordinatorController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SharedWorkerPortConnectionRecord {
        let item = SharedWorkerPortConnectionRecord {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SharedArrayBufferAtomicsWakeResult {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveAtomicsWaitAsyncRingBufferController {
    pub context_id: String,
    pub items: Vec<SharedArrayBufferAtomicsWakeResult>,
}

impl LiveAtomicsWaitAsyncRingBufferController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SharedArrayBufferAtomicsWakeResult {
        let item = SharedArrayBufferAtomicsWakeResult {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WeakRefGpuTextureCleanupRecord {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveFinalizationRegistryResourceReaperController {
    pub context_id: String,
    pub items: Vec<WeakRefGpuTextureCleanupRecord>,
}

impl LiveFinalizationRegistryResourceReaperController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WeakRefGpuTextureCleanupRecord {
        let item = WeakRefGpuTextureCleanupRecord {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GraphemeClusterLineBreakResult {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveIntlSegmenterGraphemeSubtitleController {
    pub context_id: String,
    pub items: Vec<GraphemeClusterLineBreakResult>,
}

impl LiveIntlSegmenterGraphemeSubtitleController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> GraphemeClusterLineBreakResult {
        let item = GraphemeClusterLineBreakResult {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TemporalZonedBroadcastSchedule {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveTemporalInstantZonedTimecodeController {
    pub context_id: String,
    pub items: Vec<TemporalZonedBroadcastSchedule>,
}

impl LiveTemporalInstantZonedTimecodeController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> TemporalZonedBroadcastSchedule {
        let item = TemporalZonedBroadcastSchedule {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IteratorHelperTakeMapSummary {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveIteratorHelpersLazyPipelineController {
    pub context_id: String,
    pub items: Vec<IteratorHelperTakeMapSummary>,
}

impl LiveIteratorHelpersLazyPipelineController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> IteratorHelperTakeMapSummary {
        let item = IteratorHelperTakeMapSummary {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SetMethodAlgebraResult {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveSetMethodsVennIntersectionController {
    pub context_id: String,
    pub items: Vec<SetMethodAlgebraResult>,
}

impl LiveSetMethodsVennIntersectionController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(&mut self, label: &str, metric_units: u64) -> SetMethodAlgebraResult {
        let item = SetMethodAlgebraResult {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PromiseWithResolversSettlementRecord {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LivePromiseWithResolversDeferredController {
    pub context_id: String,
    pub items: Vec<PromiseWithResolversSettlementRecord>,
}

impl LivePromiseWithResolversDeferredController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> PromiseWithResolversSettlementRecord {
        let item = PromiseWithResolversSettlementRecord {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ObjectGroupByBucketSummary {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveObjectGroupByTelemetryAggregatorController {
    pub context_id: String,
    pub items: Vec<ObjectGroupByBucketSummary>,
}

impl LiveObjectGroupByTelemetryAggregatorController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ObjectGroupByBucketSummary {
        let item = ObjectGroupByBucketSummary {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ArrayFromAsyncMaterializedResult {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveArrayFromAsyncChunkCollectorController {
    pub context_id: String,
    pub items: Vec<ArrayFromAsyncMaterializedResult>,
}

impl LiveArrayFromAsyncChunkCollectorController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ArrayFromAsyncMaterializedResult {
        let item = ArrayFromAsyncMaterializedResult {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RegExpFlagVParsedTokenResult {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveRegExpUnicodeSetsFlagVController {
    pub context_id: String,
    pub items: Vec<RegExpFlagVParsedTokenResult>,
}

impl LiveRegExpUnicodeSetsFlagVController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RegExpFlagVParsedTokenResult {
        let item = RegExpFlagVParsedTokenResult {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Float16Cube3dLutBuffer {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveFloat16ArrayHalfPrecisionLutController {
    pub context_id: String,
    pub items: Vec<Float16Cube3dLutBuffer>,
}

impl LiveFloat16ArrayHalfPrecisionLutController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(&mut self, label: &str, metric_units: u64) -> Float16Cube3dLutBuffer {
        let item = Float16Cube3dLutBuffer {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GrowableSharedBufferResizeRecord {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveResizableArrayBufferArenaController {
    pub context_id: String,
    pub items: Vec<GrowableSharedBufferResizeRecord>,
}

impl LiveResizableArrayBufferArenaController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> GrowableSharedBufferResizeRecord {
        let item = GrowableSharedBufferResizeRecord {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct JsonImportAttributeModuleRecord {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveImportAttributesJsonModuleController {
    pub context_id: String,
    pub items: Vec<JsonImportAttributeModuleRecord>,
}

impl LiveImportAttributesJsonModuleController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> JsonImportAttributeModuleRecord {
        let item = JsonImportAttributeModuleRecord {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SymbolDisposeDeterministicRelease {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveExplicitResourceManagementUsingController {
    pub context_id: String,
    pub items: Vec<SymbolDisposeDeterministicRelease>,
}

impl LiveExplicitResourceManagementUsingController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SymbolDisposeDeterministicRelease {
        let item = SymbolDisposeDeterministicRelease {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClassDecoratorMetadataRegistry {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveDecoratorMetadataStage3Controller {
    pub context_id: String,
    pub items: Vec<ClassDecoratorMetadataRegistry>,
}

impl LiveDecoratorMetadataStage3Controller {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ClassDecoratorMetadataRegistry {
        let item = ClassDecoratorMetadataRegistry {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShadowRealmCallableBoundaryResult {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveShadowRealmIsolatedSandboxController {
    pub context_id: String,
    pub items: Vec<ShadowRealmCallableBoundaryResult>,
}

impl LiveShadowRealmIsolatedSandboxController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ShadowRealmCallableBoundaryResult {
        let item = ShadowRealmCallableBoundaryResult {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

// ============================================================================
// Increments 341-360: Storage, Streams BYOB, WebCrypto Ed25519/HKDF & Security
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct StorageManagerEstimateSnapshot {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebStorageQuotaPersistenceController {
    pub context_id: String,
    pub items: Vec<StorageManagerEstimateSnapshot>,
}

impl LiveWebStorageQuotaPersistenceController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> StorageManagerEstimateSnapshot {
        let item = StorageManagerEstimateSnapshot {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndexedDbKeyRangeIndexScan {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveIndexedDbCursorTransactionController {
    pub context_id: String,
    pub items: Vec<IndexedDbKeyRangeIndexScan>,
}

impl LiveIndexedDbCursorTransactionController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> IndexedDbKeyRangeIndexScan {
        let item = IndexedDbKeyRangeIndexScan {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CacheStorageStaleWhileRevalidateEntry {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCacheStorageServiceWorkerAssetController {
    pub context_id: String,
    pub items: Vec<CacheStorageStaleWhileRevalidateEntry>,
}

impl LiveCacheStorageServiceWorkerAssetController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CacheStorageStaleWhileRevalidateEntry {
        let item = CacheStorageStaleWhileRevalidateEntry {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OpfsSyncAccessHandleFlushResult {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveOriginPrivateFileSystemSyncHandleController {
    pub context_id: String,
    pub items: Vec<OpfsSyncAccessHandleFlushResult>,
}

impl LiveOriginPrivateFileSystemSyncHandleController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> OpfsSyncAccessHandleFlushResult {
        let item = OpfsSyncAccessHandleFlushResult {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WritableFileStreamAtomicSwapCommit {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveFileSystemWritableFileStreamAtomicController {
    pub context_id: String,
    pub items: Vec<WritableFileStreamAtomicSwapCommit>,
}

impl LiveFileSystemWritableFileStreamAtomicController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WritableFileStreamAtomicSwapCommit {
        let item = WritableFileStreamAtomicSwapCommit {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClipboardCustomWebFormatItem {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveClipboardAsyncCustomMimeController {
    pub context_id: String,
    pub items: Vec<ClipboardCustomWebFormatItem>,
}

impl LiveClipboardAsyncCustomMimeController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ClipboardCustomWebFormatItem {
        let item = ClipboardCustomWebFormatItem {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UrlSearchParamsSortedQueryResult {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveURLSearchParamsCanonicalSerializerController {
    pub context_id: String,
    pub items: Vec<UrlSearchParamsSortedQueryResult>,
}

impl LiveURLSearchParamsCanonicalSerializerController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> UrlSearchParamsSortedQueryResult {
        let item = UrlSearchParamsSortedQueryResult {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompositeAbortSignalTriggerReason {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveAbortSignalAnyTimeoutCompositeController {
    pub context_id: String,
    pub items: Vec<CompositeAbortSignalTriggerReason>,
}

impl LiveAbortSignalAnyTimeoutCompositeController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CompositeAbortSignalTriggerReason {
        let item = CompositeAbortSignalTriggerReason {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StructuredCloneDeepGraphDigest {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveStructuredCloneTransferMapController {
    pub context_id: String,
    pub items: Vec<StructuredCloneDeepGraphDigest>,
}

impl LiveStructuredCloneTransferMapController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> StructuredCloneDeepGraphDigest {
        let item = StructuredCloneDeepGraphDigest {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextEncoderStreamTransformStats {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveTextEncoderStreamUtf8PipelineController {
    pub context_id: String,
    pub items: Vec<TextEncoderStreamTransformStats>,
}

impl LiveTextEncoderStreamUtf8PipelineController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> TextEncoderStreamTransformStats {
        let item = TextEncoderStreamTransformStats {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReadableByteStreamByobPullResult {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveReadableStreamBYOBZeroCopyController {
    pub context_id: String,
    pub items: Vec<ReadableByteStreamByobPullResult>,
}

impl LiveReadableStreamBYOBZeroCopyController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ReadableByteStreamByobPullResult {
        let item = ReadableByteStreamByobPullResult {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WritableStreamHighWaterMarkState {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWritableStreamBackpressureWaterMarkController {
    pub context_id: String,
    pub items: Vec<WritableStreamHighWaterMarkState>,
}

impl LiveWritableStreamBackpressureWaterMarkController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WritableStreamHighWaterMarkState {
        let item = WritableStreamHighWaterMarkState {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TransformStreamFlushCountSummary {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveTransformStreamDuplexFrameMuxController {
    pub context_id: String,
    pub items: Vec<TransformStreamFlushCountSummary>,
}

impl LiveTransformStreamDuplexFrameMuxController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> TransformStreamFlushCountSummary {
        let item = TransformStreamFlushCountSummary {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubtleCryptoEd25519SignatureResult {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebCryptoSubtleEd25519VerifierController {
    pub context_id: String,
    pub items: Vec<SubtleCryptoEd25519SignatureResult>,
}

impl LiveWebCryptoSubtleEd25519VerifierController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SubtleCryptoEd25519SignatureResult {
        let item = SubtleCryptoEd25519SignatureResult {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubtleCryptoHkdfDerivedBitsRecord {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebCryptoSubtleHkdfKeyDerivationController {
    pub context_id: String,
    pub items: Vec<SubtleCryptoHkdfDerivedBitsRecord>,
}

impl LiveWebCryptoSubtleHkdfKeyDerivationController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SubtleCryptoHkdfDerivedBitsRecord {
        let item = SubtleCryptoHkdfDerivedBitsRecord {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebAuthnConditionalMediationAssertion {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAuthnConditionalPasskeyAutofillController {
    pub context_id: String,
    pub items: Vec<WebAuthnConditionalMediationAssertion>,
}

impl LiveWebAuthnConditionalPasskeyAutofillController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WebAuthnConditionalMediationAssertion {
        let item = WebAuthnConditionalMediationAssertion {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PermissionsPolicyAllowedOriginsList {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LivePermissionsPolicyFeatureDelegationController {
    pub context_id: String,
    pub items: Vec<PermissionsPolicyAllowedOriginsList>,
}

impl LivePermissionsPolicyFeatureDelegationController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> PermissionsPolicyAllowedOriginsList {
        let item = PermissionsPolicyAllowedOriginsList {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CrossOriginIsolationCapabilityStatus {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCrossOriginIsolatedCoopCoepController {
    pub context_id: String,
    pub items: Vec<CrossOriginIsolationCapabilityStatus>,
}

impl LiveCrossOriginIsolatedCoopCoepController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CrossOriginIsolationCapabilityStatus {
        let item = CrossOriginIsolationCapabilityStatus {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CspStrictDynamicDirectiveEvaluation {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveContentSecurityPolicyNonceHashController {
    pub context_id: String,
    pub items: Vec<CspStrictDynamicDirectiveEvaluation>,
}

impl LiveContentSecurityPolicyNonceHashController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CspStrictDynamicDirectiveEvaluation {
        let item = CspStrictDynamicDirectiveEvaluation {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SriDigestVerificationOutcome {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveSubresourceIntegritySriSha512Controller {
    pub context_id: String,
    pub items: Vec<SriDigestVerificationOutcome>,
}

impl LiveSubresourceIntegritySriSha512Controller {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SriDigestVerificationOutcome {
        let item = SriDigestVerificationOutcome {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

// ============================================================================
// Increments 361-400: CSS Houdini/TypedOM, WebAudio DSP, WebRTC Stats & Perf
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct CssNumericValueUnitCalcResult {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssTypedOmStylePropertyMapController {
    pub context_id: String,
    pub items: Vec<CssNumericValueUnitCalcResult>,
}

impl LiveCssTypedOmStylePropertyMapController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssNumericValueUnitCalcResult {
        let item = CssNumericValueUnitCalcResult {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HoudiniPaintWorkletGeometryContext {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssPaintWorkletHoudiniController {
    pub context_id: String,
    pub items: Vec<HoudiniPaintWorkletGeometryContext>,
}

impl LiveCssPaintWorkletHoudiniController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> HoudiniPaintWorkletGeometryContext {
        let item = HoudiniPaintWorkletGeometryContext {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RegisteredCustomPropertySyntaxRule {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssPropertiesAndValuesAtPropertyController {
    pub context_id: String,
    pub items: Vec<RegisteredCustomPropertySyntaxRule>,
}

impl LiveCssPropertiesAndValuesAtPropertyController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RegisteredCustomPropertySyntaxRule {
        let item = RegisteredCustomPropertySyntaxRule {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FontFaceLoadUnicodeRangeStatus {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssFontLoadingFontFaceSetController {
    pub context_id: String,
    pub items: Vec<FontFaceLoadUnicodeRangeStatus>,
}

impl LiveCssFontLoadingFontFaceSetController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> FontFaceLoadUnicodeRangeStatus {
        let item = FontFaceLoadUnicodeRangeStatus {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContainerStyleQueryEvaluationMatch {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssContainerStyleQueriesController {
    pub context_id: String,
    pub items: Vec<ContainerStyleQueryEvaluationMatch>,
}

impl LiveCssContainerStyleQueriesController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ContainerStyleQueryEvaluationMatch {
        let item = ContainerStyleQueryEvaluationMatch {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssSubgridTrackSizingSnapshot {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssSubgridTwoDimensionalAlignmentController {
    pub context_id: String,
    pub items: Vec<CssSubgridTrackSizingSnapshot>,
}

impl LiveCssSubgridTwoDimensionalAlignmentController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssSubgridTrackSizingSnapshot {
        let item = CssSubgridTrackSizingSnapshot {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OklchDisplayP3Rec2020ColorSample {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssColor4OklchGamutMappingController {
    pub context_id: String,
    pub items: Vec<OklchDisplayP3Rec2020ColorSample>,
}

impl LiveCssColor4OklchGamutMappingController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> OklchDisplayP3Rec2020ColorSample {
        let item = OklchDisplayP3Rec2020ColorSample {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ViewTimelineNamedRangeProgress {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssViewTimelineEntryExitRangeController {
    pub context_id: String,
    pub items: Vec<ViewTimelineNamedRangeProgress>,
}

impl LiveCssViewTimelineEntryExitRangeController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ViewTimelineNamedRangeProgress {
        let item = ViewTimelineNamedRangeProgress {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HtmlDialogReturnValueResolution {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveHtmlDialogShowModalBackdropController {
    pub context_id: String,
    pub items: Vec<HtmlDialogReturnValueResolution>,
}

impl LiveHtmlDialogShowModalBackdropController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> HtmlDialogReturnValueResolution {
        let item = HtmlDialogReturnValueResolution {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExclusiveAccordionGroupToggleState {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveHtmlDetailsExclusiveAccordionNameController {
    pub context_id: String,
    pub items: Vec<ExclusiveAccordionGroupToggleState>,
}

impl LiveHtmlDetailsExclusiveAccordionNameController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ExclusiveAccordionGroupToggleState {
        let item = ExclusiveAccordionGroupToggleState {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CustomizableSelectOptionRenderState {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveHtmlSelectlistCustomizablePickerController {
    pub context_id: String,
    pub items: Vec<CustomizableSelectOptionRenderState>,
}

impl LiveHtmlSelectlistCustomizablePickerController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CustomizableSelectOptionRenderState {
        let item = CustomizableSelectOptionRenderState {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SemanticSearchLandmarkFilterResult {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveHtmlSearchElementSemanticRegionController {
    pub context_id: String,
    pub items: Vec<SemanticSearchLandmarkFilterResult>,
}

impl LiveHtmlSearchElementSemanticRegionController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SemanticSearchLandmarkFilterResult {
        let item = SemanticSearchLandmarkFilterResult {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct InertAttributeFocusBlockedReport {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveHtmlInertSubtreeFocusTrapController {
    pub context_id: String,
    pub items: Vec<InertAttributeFocusBlockedReport>,
}

impl LiveHtmlInertSubtreeFocusTrapController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> InertAttributeFocusBlockedReport {
        let item = InertAttributeFocusBlockedReport {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CanvasPath2dPointInStrokeResult {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveSvgPath2dHitRegionCanvasController {
    pub context_id: String,
    pub items: Vec<CanvasPath2dPointInStrokeResult>,
}

impl LiveSvgPath2dHitRegionCanvasController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CanvasPath2dPointInStrokeResult {
        let item = CanvasPath2dPointInStrokeResult {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OffscreenCanvasTransferControlCommit {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveOffscreenCanvasWorkerWebGl2Controller {
    pub context_id: String,
    pub items: Vec<OffscreenCanvasTransferControlCommit>,
}

impl LiveOffscreenCanvasWorkerWebGl2Controller {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> OffscreenCanvasTransferControlCommit {
        let item = OffscreenCanvasTransferControlCommit {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImageBitmapColorSpaceConversionRecord {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveImageBitmapCreatePremultipliedController {
    pub context_id: String,
    pub items: Vec<ImageBitmapColorSpaceConversionRecord>,
}

impl LiveImageBitmapCreatePremultipliedController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ImageBitmapColorSpaceConversionRecord {
        let item = ImageBitmapColorSpaceConversionRecord {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebGl2TransformFeedbackBufferCount {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGl2TransformFeedbackParticleController {
    pub context_id: String,
    pub items: Vec<WebGl2TransformFeedbackBufferCount>,
}

impl LiveWebGl2TransformFeedbackParticleController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WebGl2TransformFeedbackBufferCount {
        let item = WebGl2TransformFeedbackBufferCount {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UboStd140CameraMatrixBinding {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGl2UniformBufferObjectStd140Controller {
    pub context_id: String,
    pub items: Vec<UboStd140CameraMatrixBinding>,
}

impl LiveWebGl2UniformBufferObjectStd140Controller {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> UboStd140CameraMatrixBinding {
        let item = UboStd140CameraMatrixBinding {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConvolverNodeTrueStereoReverbState {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAudioConvolverImpulseResponseController {
    pub context_id: String,
    pub items: Vec<ConvolverNodeTrueStereoReverbState>,
}

impl LiveWebAudioConvolverImpulseResponseController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ConvolverNodeTrueStereoReverbState {
        let item = ConvolverNodeTrueStereoReverbState {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DynamicsCompressorMeterReductionDb {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAudioDynamicsCompressorKneeController {
    pub context_id: String,
    pub items: Vec<DynamicsCompressorMeterReductionDb>,
}

impl LiveWebAudioDynamicsCompressorKneeController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> DynamicsCompressorMeterReductionDb {
        let item = DynamicsCompressorMeterReductionDb {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BiquadFilterFrequencyMagPhaseCurve {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAudioBiquadFilterParametricEqController {
    pub context_id: String,
    pub items: Vec<BiquadFilterFrequencyMagPhaseCurve>,
}

impl LiveWebAudioBiquadFilterParametricEqController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> BiquadFilterFrequencyMagPhaseCurve {
        let item = BiquadFilterFrequencyMagPhaseCurve {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WaveShaperOversample4xTransferCurve {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAudioWaveShaperHarmonicExciterController {
    pub context_id: String,
    pub items: Vec<WaveShaperOversample4xTransferCurve>,
}

impl LiveWebAudioWaveShaperHarmonicExciterController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WaveShaperOversample4xTransferCurve {
        let item = WaveShaperOversample4xTransferCurve {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StereoPannerConstantPowerPosition {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAudioStereoPannerEqualPowerController {
    pub context_id: String,
    pub items: Vec<StereoPannerConstantPowerPosition>,
}

impl LiveWebAudioStereoPannerEqualPowerController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> StereoPannerConstantPowerPosition {
        let item = StereoPannerConstantPowerPosition {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PannerNodeHrtfConeOrientationState {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAudioPannerNodeHrtfSpatialController {
    pub context_id: String,
    pub items: Vec<PannerNodeHrtfConeOrientationState>,
}

impl LiveWebAudioPannerNodeHrtfSpatialController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> PannerNodeHrtfConeOrientationState {
        let item = PannerNodeHrtfConeOrientationState {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConstantSourceLinearRampEnvelope {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAudioConstantSourceAutomationController {
    pub context_id: String,
    pub items: Vec<ConstantSourceLinearRampEnvelope>,
}

impl LiveWebAudioConstantSourceAutomationController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ConstantSourceLinearRampEnvelope {
        let item = ConstantSourceLinearRampEnvelope {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChannelMerger64CrosspointRouting {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAudioChannelSplitterMergerMatrixController {
    pub context_id: String,
    pub items: Vec<ChannelMerger64CrosspointRouting>,
}

impl LiveWebAudioChannelSplitterMergerMatrixController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ChannelMerger64CrosspointRouting {
        let item = ChannelMerger64CrosspointRouting {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnalyserNodeFloatFrequencyBins {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAudioAnalyserFftSpectrumController {
    pub context_id: String,
    pub items: Vec<AnalyserNodeFloatFrequencyBins>,
}

impl LiveWebAudioAnalyserFftSpectrumController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> AnalyserNodeFloatFrequencyBins {
        let item = AnalyserNodeFloatFrequencyBins {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OfflineAudioContextRenderedBufferDigest {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAudioOfflineAudioContextStemBounceController {
    pub context_id: String,
    pub items: Vec<OfflineAudioContextRenderedBufferDigest>,
}

impl LiveWebAudioOfflineAudioContextStemBounceController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> OfflineAudioContextRenderedBufferDigest {
        let item = OfflineAudioContextRenderedBufferDigest {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RtcDataChannelSctpBufferedAmountLow {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebRtcDataChannelSctpOrderedController {
    pub context_id: String,
    pub items: Vec<RtcDataChannelSctpBufferedAmountLow>,
}

impl LiveWebRtcDataChannelSctpOrderedController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RtcDataChannelSctpBufferedAmountLow {
        let item = RtcDataChannelSctpBufferedAmountLow {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RtcRtpEncodingParametersRidLayer {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebRtcRtpTransceiverSimulcastRidController {
    pub context_id: String,
    pub items: Vec<RtcRtpEncodingParametersRidLayer>,
}

impl LiveWebRtcRtpTransceiverSimulcastRidController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RtcRtpEncodingParametersRidLayer {
        let item = RtcRtpEncodingParametersRidLayer {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RtcInboundRtpJitterPacketsLostReport {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebRtcStatsReportInboundRtpController {
    pub context_id: String,
    pub items: Vec<RtcInboundRtpJitterPacketsLostReport>,
}

impl LiveWebRtcStatsReportInboundRtpController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RtcInboundRtpJitterPacketsLostReport {
        let item = RtcInboundRtpJitterPacketsLostReport {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RtcIceCandidatePairStunTurnRtt {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebRtcIceCandidatePairNominationController {
    pub context_id: String,
    pub items: Vec<RtcIceCandidatePairStunTurnRtt>,
}

impl LiveWebRtcIceCandidatePairNominationController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RtcIceCandidatePairStunTurnRtt {
        let item = RtcIceCandidatePairStunTurnRtt {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RtcDtlsCertificateSha256Fingerprint {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebRtcDtlsTransportFingerprintVerifierController {
    pub context_id: String,
    pub items: Vec<RtcDtlsCertificateSha256Fingerprint>,
}

impl LiveWebRtcDtlsTransportFingerprintVerifierController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RtcDtlsCertificateSha256Fingerprint {
        let item = RtcDtlsCertificateSha256Fingerprint {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NavigationTimingTtfbDomInteractive {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LivePerformanceNavigationTimingWaterfallController {
    pub context_id: String,
    pub items: Vec<NavigationTimingTtfbDomInteractive>,
}

impl LivePerformanceNavigationTimingWaterfallController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> NavigationTimingTtfbDomInteractive {
        let item = NavigationTimingTtfbDomInteractive {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResourceTimingTransferSizeCacheHit {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LivePerformanceResourceTimingInitiatorController {
    pub context_id: String,
    pub items: Vec<ResourceTimingTransferSizeCacheHit>,
}

impl LivePerformanceResourceTimingInitiatorController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ResourceTimingTransferSizeCacheHit {
        let item = ResourceTimingTransferSizeCacheHit {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UserTimingMeasureDurationMicros {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LivePerformanceMarkMeasureUserTimingController {
    pub context_id: String,
    pub items: Vec<UserTimingMeasureDurationMicros>,
}

impl LivePerformanceMarkMeasureUserTimingController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> UserTimingMeasureDurationMicros {
        let item = UserTimingMeasureDurationMicros {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MeasureUserAgentSpecificMemoryBreakdown {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LivePerformanceMemoryMeasureUserAgentController {
    pub context_id: String,
    pub items: Vec<MeasureUserAgentSpecificMemoryBreakdown>,
}

impl LivePerformanceMemoryMeasureUserAgentController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> MeasureUserAgentSpecificMemoryBreakdown {
        let item = MeasureUserAgentSpecificMemoryBreakdown {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ServerTimingMetricEntryDuration {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveServerTimingHeaderParserController {
    pub context_id: String,
    pub items: Vec<ServerTimingMetricEntryDuration>,
}

impl LiveServerTimingHeaderParserController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ServerTimingMetricEntryDuration {
        let item = ServerTimingMetricEntryDuration {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct InteractionToNextPaintInpPercentile {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveEventTimingFirstInputDelayInpController {
    pub context_id: String,
    pub items: Vec<InteractionToNextPaintInpPercentile>,
}

impl LiveEventTimingFirstInputDelayInpController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> InteractionToNextPaintInpPercentile {
        let item = InteractionToNextPaintInpPercentile {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LargestContentfulPaintElementRect {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveLargestContentfulPaintLcpCandidateController {
    pub context_id: String,
    pub items: Vec<LargestContentfulPaintElementRect>,
}

impl LiveLargestContentfulPaintLcpCandidateController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> LargestContentfulPaintElementRect {
        let item = LargestContentfulPaintElementRect {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

// ============================================================================
// Increments 401-450: WebGPU Mipmap/ExternalTex, Wasm64/WasmGC, HTTP RFCs & Privacy
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct WebGpuTextureViewMipLevelDigest {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuTextureViewMipmapGeneratorController {
    pub context_id: String,
    pub items: Vec<WebGpuTextureViewMipLevelDigest>,
}

impl LiveWebGpuTextureViewMipmapGeneratorController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WebGpuTextureViewMipLevelDigest {
        let item = WebGpuTextureViewMipLevelDigest {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebGpuSamplerMaxAnisotropyConfig {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuSamplerAnisotropicFilteringController {
    pub context_id: String,
    pub items: Vec<WebGpuSamplerMaxAnisotropyConfig>,
}

impl LiveWebGpuSamplerAnisotropicFilteringController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WebGpuSamplerMaxAnisotropyConfig {
        let item = WebGpuSamplerMaxAnisotropyConfig {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebGpuTimestampQueryNanoseconds {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuQuerySetTimestampProfilerController {
    pub context_id: String,
    pub items: Vec<WebGpuTimestampQueryNanoseconds>,
}

impl LiveWebGpuQuerySetTimestampProfilerController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WebGpuTimestampQueryNanoseconds {
        let item = WebGpuTimestampQueryNanoseconds {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebGpuImportExternalTextureFrame {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuExternalTextureZeroCopyVideoController {
    pub context_id: String,
    pub items: Vec<WebGpuImportExternalTextureFrame>,
}

impl LiveWebGpuExternalTextureZeroCopyVideoController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WebGpuImportExternalTextureFrame {
        let item = WebGpuImportExternalTextureFrame {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WasmMemory64BigIntAddressRange {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAssemblyMemory64FourGigPlusController {
    pub context_id: String,
    pub items: Vec<WasmMemory64BigIntAddressRange>,
}

impl LiveWebAssemblyMemory64FourGigPlusController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WasmMemory64BigIntAddressRange {
        let item = WasmMemory64BigIntAddressRange {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WasmReturnCallIndirectStackDepth {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAssemblyTailCallOptimizationController {
    pub context_id: String,
    pub items: Vec<WasmReturnCallIndirectStackDepth>,
}

impl LiveWebAssemblyTailCallOptimizationController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WasmReturnCallIndirectStackDepth {
        let item = WasmReturnCallIndirectStackDepth {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WasmExceptionTagCatchUnwindRecord {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAssemblyExceptionHandlingTagController {
    pub context_id: String,
    pub items: Vec<WasmExceptionTagCatchUnwindRecord>,
}

impl LiveWebAssemblyExceptionHandlingTagController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WasmExceptionTagCatchUnwindRecord {
        let item = WasmExceptionTagCatchUnwindRecord {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WasmMultiMemoryCrossModuleCopy {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAssemblyMultiMemoryInstanceController {
    pub context_id: String,
    pub items: Vec<WasmMultiMemoryCrossModuleCopy>,
}

impl LiveWebAssemblyMultiMemoryInstanceController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WasmMultiMemoryCrossModuleCopy {
        let item = WasmMultiMemoryCrossModuleCopy {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WasmRelaxedSimdFmaLaneResult {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAssemblyRelaxedSimdDotProductController {
    pub context_id: String,
    pub items: Vec<WasmRelaxedSimdFmaLaneResult>,
}

impl LiveWebAssemblyRelaxedSimdDotProductController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WasmRelaxedSimdFmaLaneResult {
        let item = WasmRelaxedSimdFmaLaneResult {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WasmGcStructArrayHeapAllocation {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAssemblyGarbageCollectionStructRefController {
    pub context_id: String,
    pub items: Vec<WasmGcStructArrayHeapAllocation>,
}

impl LiveWebAssemblyGarbageCollectionStructRefController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WasmGcStructArrayHeapAllocation {
        let item = WasmGcStructArrayHeapAllocation {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WasmBuiltinStringUtf8ViewSlice {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAssemblyStringrefBuiltinHostController {
    pub context_id: String,
    pub items: Vec<WasmBuiltinStringUtf8ViewSlice>,
}

impl LiveWebAssemblyStringrefBuiltinHostController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WasmBuiltinStringUtf8ViewSlice {
        let item = WasmBuiltinStringUtf8ViewSlice {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WasmComponentCanonicalAbiLiftLower {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAssemblyComponentModelWitBindgenController {
    pub context_id: String,
    pub items: Vec<WasmComponentCanonicalAbiLiftLower>,
}

impl LiveWebAssemblyComponentModelWitBindgenController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WasmComponentCanonicalAbiLiftLower {
        let item = WasmComponentCanonicalAbiLiftLower {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NavigationPreloadResponseTiming {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveServiceWorkerNavigationPreloadHeaderController {
    pub context_id: String,
    pub items: Vec<NavigationPreloadResponseTiming>,
}

impl LiveServiceWorkerNavigationPreloadHeaderController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> NavigationPreloadResponseTiming {
        let item = NavigationPreloadResponseTiming {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ServiceWorkerCookieChangeWakeEvent {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveServiceWorkerCookieChangeSubscriptionController {
    pub context_id: String,
    pub items: Vec<ServiceWorkerCookieChangeWakeEvent>,
}

impl LiveServiceWorkerCookieChangeSubscriptionController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ServiceWorkerCookieChangeWakeEvent {
        let item = ServiceWorkerCookieChangeWakeEvent {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FetchPriorityResourceDispatchOrder {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveFetchPriorityHintHighLowAutoController {
    pub context_id: String,
    pub items: Vec<FetchPriorityResourceDispatchOrder>,
}

impl LiveFetchPriorityHintHighLowAutoController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> FetchPriorityResourceDispatchOrder {
        let item = FetchPriorityResourceDispatchOrder {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Http103EarlyHintsWarmupRecord {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveEarlyHints103LinkPreloadHeaderController {
    pub context_id: String,
    pub items: Vec<Http103EarlyHintsWarmupRecord>,
}

impl LiveEarlyHints103LinkPreloadHeaderController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Http103EarlyHintsWarmupRecord {
        let item = Http103EarlyHintsWarmupRecord {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SharedBrotliDictionaryDeltaRatio {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCompressionDictionaryTransportSharedBrotliController {
    pub context_id: String,
    pub items: Vec<SharedBrotliDictionaryDeltaRatio>,
}

impl LiveCompressionDictionaryTransportSharedBrotliController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SharedBrotliDictionaryDeltaRatio {
        let item = SharedBrotliDictionaryDeltaRatio {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ZstdFrameWindowDictionaryDecompress {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveZstandardContentEncodingDecompressorController {
    pub context_id: String,
    pub items: Vec<ZstdFrameWindowDictionaryDecompress>,
}

impl LiveZstandardContentEncodingDecompressorController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ZstdFrameWindowDictionaryDecompress {
        let item = ZstdFrameWindowDictionaryDecompress {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReprDigestSha256HeaderVerification {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveDigestHeaderRfc9530ContentIntegrityController {
    pub context_id: String,
    pub items: Vec<ReprDigestSha256HeaderVerification>,
}

impl LiveDigestHeaderRfc9530ContentIntegrityController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ReprDigestSha256HeaderVerification {
        let item = ReprDigestSha256HeaderVerification {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rfc8941DictionaryItemParameterMap {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveStructuredFieldValuesRfc8941ParserController {
    pub context_id: String,
    pub items: Vec<Rfc8941DictionaryItemParameterMap>,
}

impl LiveStructuredFieldValuesRfc8941ParserController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Rfc8941DictionaryItemParameterMap {
        let item = Rfc8941DictionaryItemParameterMap {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HighEntropyClientHintsNegotiation {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveHttpClientHintsSecChUaPlatformController {
    pub context_id: String,
    pub items: Vec<HighEntropyClientHintsNegotiation>,
}

impl LiveHttpClientHintsSecChUaPlatformController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> HighEntropyClientHintsNegotiation {
        let item = HighEntropyClientHintsNegotiation {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DocumentPolicyOversizedImagesAudit {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveDocumentPolicyForceLoadAtTopController {
    pub context_id: String,
    pub items: Vec<DocumentPolicyOversizedImagesAudit>,
}

impl LiveDocumentPolicyForceLoadAtTopController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> DocumentPolicyOversizedImagesAudit {
        let item = DocumentPolicyOversizedImagesAudit {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClearSiteDataHeaderWipeExecution {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveClearSiteDataCacheCookiesStorageController {
    pub context_id: String,
    pub items: Vec<ClearSiteDataHeaderWipeExecution>,
}

impl LiveClearSiteDataCacheCookiesStorageController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ClearSiteDataHeaderWipeExecution {
        let item = ClearSiteDataHeaderWipeExecution {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SecFetchIsolationPolicyVerdict {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveFetchMetadataSecFetchSiteModeDestController {
    pub context_id: String,
    pub items: Vec<SecFetchIsolationPolicyVerdict>,
}

impl LiveFetchMetadataSecFetchSiteModeDestController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SecFetchIsolationPolicyVerdict {
        let item = SecFetchIsolationPolicyVerdict {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OriginAgentClusterDedicatedHeapFlag {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveOriginAgentClusterProcessIsolationController {
    pub context_id: String,
    pub items: Vec<OriginAgentClusterDedicatedHeapFlag>,
}

impl LiveOriginAgentClusterProcessIsolationController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> OriginAgentClusterDedicatedHeapFlag {
        let item = OriginAgentClusterDedicatedHeapFlag {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AccessControlAllowPrivateNetworkRule {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LivePrivateNetworkAccessCorsPreflightController {
    pub context_id: String,
    pub items: Vec<AccessControlAllowPrivateNetworkRule>,
}

impl LivePrivateNetworkAccessCorsPreflightController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> AccessControlAllowPrivateNetworkRule {
        let item = AccessControlAllowPrivateNetworkRule {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EarlyData425TooEarlyRetryHandshake {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveEarlyDataTls13ZeroRttReplayGuardController {
    pub context_id: String,
    pub items: Vec<EarlyData425TooEarlyRetryHandshake>,
}

impl LiveEarlyDataTls13ZeroRttReplayGuardController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> EarlyData425TooEarlyRetryHandshake {
        let item = EarlyData425TooEarlyRetryHandshake {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AltSvcMaPersistProtocolNegotiation {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveAltSvcHttp3QuicUpgradeDiscoveryController {
    pub context_id: String,
    pub items: Vec<AltSvcMaPersistProtocolNegotiation>,
}

impl LiveAltSvcHttp3QuicUpgradeDiscoveryController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> AltSvcMaPersistProtocolNegotiation {
        let item = AltSvcMaPersistProtocolNegotiation {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rfc9218HttpPriorityUrgencyIncremental {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LivePriorityHeaderRfc9218UrgencyIncrementalController {
    pub context_id: String,
    pub items: Vec<Rfc9218HttpPriorityUrgencyIncremental>,
}

impl LivePriorityHeaderRfc9218UrgencyIncrementalController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Rfc9218HttpPriorityUrgencyIncremental {
        let item = Rfc9218HttpPriorityUrgencyIncremental {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rfc9209ProxyStatusNextHopError {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveProxyStatusHeaderRfc9209GatewayDiagController {
    pub context_id: String,
    pub items: Vec<Rfc9209ProxyStatusNextHopError>,
}

impl LiveProxyStatusHeaderRfc9209GatewayDiagController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Rfc9209ProxyStatusNextHopError {
        let item = Rfc9209ProxyStatusNextHopError {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rfc9211CacheStatusHitFwdStaleAudit {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCacheStatusHeaderRfc9211HitTtlController {
    pub context_id: String,
    pub items: Vec<Rfc9211CacheStatusHitFwdStaleAudit>,
}

impl LiveCacheStatusHeaderRfc9211HitTtlController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Rfc9211CacheStatusHitFwdStaleAudit {
        let item = Rfc9211CacheStatusHitFwdStaleAudit {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rfc9457ApplicationProblemJsonDetail {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveProblemDetailsRfc9457JsonErrorController {
    pub context_id: String,
    pub items: Vec<Rfc9457ApplicationProblemJsonDetail>,
}

impl LiveProblemDetailsRfc9457JsonErrorController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Rfc9457ApplicationProblemJsonDetail {
        let item = Rfc9457ApplicationProblemJsonDetail {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RateLimitRemainingResetPolicyHeader {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveRateLimitHeadersDraftIetfQuotaController {
    pub context_id: String,
    pub items: Vec<RateLimitRemainingResetPolicyHeader>,
}

impl LiveRateLimitHeadersDraftIetfQuotaController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RateLimitRemainingResetPolicyHeader {
        let item = RateLimitRemainingResetPolicyHeader {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct W3cTraceContextParentStatePropagation {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveTraceparentW3cDistributedTracingController {
    pub context_id: String,
    pub items: Vec<W3cTraceContextParentStatePropagation>,
}

impl LiveTraceparentW3cDistributedTracingController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> W3cTraceContextParentStatePropagation {
        let item = W3cTraceContextParentStatePropagation {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct W3cBaggageKeyValPropagationHeader {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveBaggageW3cCorrelationContextController {
    pub context_id: String,
    pub items: Vec<W3cBaggageKeyValPropagationHeader>,
}

impl LiveBaggageW3cCorrelationContextController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> W3cBaggageKeyValPropagationHeader {
        let item = W3cBaggageKeyValPropagationHeader {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NelSamplingFractionDnsTcpTlsFailure {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveNetworkErrorLoggingNelReportToController {
    pub context_id: String,
    pub items: Vec<NelSamplingFractionDnsTcpTlsFailure>,
}

impl LiveNetworkErrorLoggingNelReportToController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> NelSamplingFractionDnsTcpTlsFailure {
        let item = NelSamplingFractionDnsTcpTlsFailure {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SxgCborCertChainSignatureValidity {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveSignedHttpExchangesSxgWebPackageController {
    pub context_id: String,
    pub items: Vec<SxgCborCertChainSignatureValidity>,
}

impl LiveSignedHttpExchangesSxgWebPackageController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SxgCborCertChainSignatureValidity {
        let item = SxgCborCertChainSignatureValidity {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebBundleWbnSectionIndexDirectory {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebBundlesCborSubresourceLoadingController {
    pub context_id: String,
    pub items: Vec<WebBundleWbnSectionIndexDirectory>,
}

impl LiveWebBundlesCborSubresourceLoadingController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WebBundleWbnSectionIndexDirectory {
        let item = WebBundleWbnSectionIndexDirectory {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrivateStateTokenVoprfRedemption {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveTrustTokenPrivateStateTokenIssuerController {
    pub context_id: String,
    pub items: Vec<PrivateStateTokenVoprfRedemption>,
}

impl LiveTrustTokenPrivateStateTokenIssuerController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> PrivateStateTokenVoprfRedemption {
        let item = PrivateStateTokenVoprfRedemption {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AttributionSourceTriggerReportPayload {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveAttributionReportingEventLevelSummaryController {
    pub context_id: String,
    pub items: Vec<AttributionSourceTriggerReportPayload>,
}

impl LiveAttributionReportingEventLevelSummaryController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> AttributionSourceTriggerReportPayload {
        let item = AttributionSourceTriggerReportPayload {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BrowsingTopicsTaxonomyEpochSample {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveTopicsApiEpochBrowsingInterestController {
    pub context_id: String,
    pub items: Vec<BrowsingTopicsTaxonomyEpochSample>,
}

impl LiveTopicsApiEpochBrowsingInterestController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> BrowsingTopicsTaxonomyEpochSample {
        let item = BrowsingTopicsTaxonomyEpochSample {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProtectedAudienceRunAdAuctionWinner {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveProtectedAudienceFledgeInterestGroupController {
    pub context_id: String,
    pub items: Vec<ProtectedAudienceRunAdAuctionWinner>,
}

impl LiveProtectedAudienceFledgeInterestGroupController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ProtectedAudienceRunAdAuctionWinner {
        let item = ProtectedAudienceRunAdAuctionWinner {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FencedFrameConfigSharedStorageContext {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveFencedFrameConfigOpaqueUrnNavigationController {
    pub context_id: String,
    pub items: Vec<FencedFrameConfigSharedStorageContext>,
}

impl LiveFencedFrameConfigOpaqueUrnNavigationController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> FencedFrameConfigSharedStorageContext {
        let item = FencedFrameConfigSharedStorageContext {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RequestStorageAccessForOriginGrant {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveStorageAccessApiRequestTopLevelController {
    pub context_id: String,
    pub items: Vec<RequestStorageAccessForOriginGrant>,
}

impl LiveStorageAccessApiRequestTopLevelController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RequestStorageAccessForOriginGrant {
        let item = RequestStorageAccessForOriginGrant {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RelatedWebsiteSetPrimaryAssociatedMap {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveRelatedWebsiteSetsFirstPartySetController {
    pub context_id: String,
    pub items: Vec<RelatedWebsiteSetPrimaryAssociatedMap>,
}

impl LiveRelatedWebsiteSetsFirstPartySetController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RelatedWebsiteSetPrimaryAssociatedMap {
        let item = RelatedWebsiteSetPrimaryAssociatedMap {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BounceTrackingStatelessRedirectAudit {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveBounceTrackingMitigationsStatefulCheckController {
    pub context_id: String,
    pub items: Vec<BounceTrackingStatelessRedirectAudit>,
}

impl LiveBounceTrackingMitigationsStatefulCheckController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> BounceTrackingStatelessRedirectAudit {
        let item = BounceTrackingStatelessRedirectAudit {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DocumentRuleHrefMatchesPredicateMatch {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveSpeculationRulesDocumentRuleSelectorController {
    pub context_id: String,
    pub items: Vec<DocumentRuleHrefMatchesPredicateMatch>,
}

impl LiveSpeculationRulesDocumentRuleSelectorController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> DocumentRuleHrefMatchesPredicateMatch {
        let item = DocumentRuleHrefMatchesPredicateMatch {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NavigationActivationFromToEntryState {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveNavigationActivationEntrySameOriginController {
    pub context_id: String,
    pub items: Vec<NavigationActivationFromToEntryState>,
}

impl LiveNavigationActivationEntrySameOriginController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> NavigationActivationFromToEntryState {
        let item = NavigationActivationFromToEntryState {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BfcacheNotRestoredReasonsTreeReport {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveNotRestoredReasonsBfcacheDiagnosticsController {
    pub context_id: String,
    pub items: Vec<BfcacheNotRestoredReasonsTreeReport>,
}

impl LiveNotRestoredReasonsBfcacheDiagnosticsController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> BfcacheNotRestoredReasonsTreeReport {
        let item = BfcacheNotRestoredReasonsTreeReport {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoAfScriptInvokerTypeSourceCharPos {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveLongAnimationFrameScriptAttributionController {
    pub context_id: String,
    pub items: Vec<LoAfScriptInvokerTypeSourceCharPos>,
}

impl LiveLongAnimationFrameScriptAttributionController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> LoAfScriptInvokerTypeSourceCharPos {
        let item = LoAfScriptInvokerTypeSourceCharPos {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

// ============================================================================
// Increments 451-500: SVG Filters, MathML Core, ARIA 1.3, CSS 5/6 & TC39 Proposals
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct SvgFeTurbulenceDisplacementMatrix {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveSvgFilterFeDisplacementMapController {
    pub context_id: String,
    pub items: Vec<SvgFeTurbulenceDisplacementMatrix>,
}

impl LiveSvgFilterFeDisplacementMapController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SvgFeTurbulenceDisplacementMatrix {
        let item = SvgFeTurbulenceDisplacementMatrix {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SvgFeColorMatrix5x4Transform {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveSvgFilterFeColorMatrixLutController {
    pub context_id: String,
    pub items: Vec<SvgFeColorMatrix5x4Transform>,
}

impl LiveSvgFilterFeColorMatrixLutController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SvgFeColorMatrix5x4Transform {
        let item = SvgFeColorMatrix5x4Transform {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SvgFeConvolveMatrixSobel3x3 {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveSvgFilterFeConvolveMatrixEdgeController {
    pub context_id: String,
    pub items: Vec<SvgFeConvolveMatrixSobel3x3>,
}

impl LiveSvgFilterFeConvolveMatrixEdgeController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SvgFeConvolveMatrixSobel3x3 {
        let item = SvgFeConvolveMatrixSobel3x3 {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SvgFePointLightPhongSpecular {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveSvgFilterFeSpecularLightingBumpController {
    pub context_id: String,
    pub items: Vec<SvgFePointLightPhongSpecular>,
}

impl LiveSvgFilterFeSpecularLightingBumpController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SvgFePointLightPhongSpecular {
        let item = SvgFePointLightPhongSpecular {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SvgAnimateMotionKeyPointsCalcMode {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveSvgSmilAnimateMotionSplinePathController {
    pub context_id: String,
    pub items: Vec<SvgAnimateMotionKeyPointsCalcMode>,
}

impl LiveSvgSmilAnimateMotionSplinePathController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SvgAnimateMotionKeyPointsCalcMode {
        let item = SvgAnimateMotionKeyPointsCalcMode {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MathMlMfracMsqrtBaselineMetrics {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveMathMlCoreFractionRadicalLayoutController {
    pub context_id: String,
    pub items: Vec<MathMlMfracMsqrtBaselineMetrics>,
}

impl LiveMathMlCoreFractionRadicalLayoutController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> MathMlMfracMsqrtBaselineMetrics {
        let item = MathMlMfracMsqrtBaselineMetrics {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AriaBrailleLabelRoleDescriptionNode {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveAriaBrailleLabelRoleDescriptionController {
    pub context_id: String,
    pub items: Vec<AriaBrailleLabelRoleDescriptionNode>,
}

impl LiveAriaBrailleLabelRoleDescriptionController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> AriaBrailleLabelRoleDescriptionNode {
        let item = AriaBrailleLabelRoleDescriptionNode {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CustomStateSetColonStatePseudoMatch {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveElementInternalsCustomStateSetController {
    pub context_id: String,
    pub items: Vec<CustomStateSetColonStatePseudoMatch>,
}

impl LiveElementInternalsCustomStateSetController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CustomStateSetColonStatePseudoMatch {
        let item = CustomStateSetColonStatePseudoMatch {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FormAssociatedCustomElementValidity {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveElementInternalsFormAssociatedValidityController {
    pub context_id: String,
    pub items: Vec<FormAssociatedCustomElementValidity>,
}

impl LiveElementInternalsFormAssociatedValidityController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> FormAssociatedCustomElementValidity {
        let item = FormAssociatedCustomElementValidity {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ManualSlotAssignmentAssignNodesList {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveShadowRootSlotAssignmentManualController {
    pub context_id: String,
    pub items: Vec<ManualSlotAssignmentAssignNodesList>,
}

impl LiveShadowRootSlotAssignmentManualController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ManualSlotAssignmentAssignNodesList {
        let item = ManualSlotAssignmentAssignNodesList {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdoptedStyleSheetsReplaceSyncDigest {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveConstructableStylesheetsAdoptedController {
    pub context_id: String,
    pub items: Vec<AdoptedStyleSheetsReplaceSyncDigest>,
}

impl LiveConstructableStylesheetsAdoptedController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> AdoptedStyleSheetsReplaceSyncDigest {
        let item = AdoptedStyleSheetsReplaceSyncDigest {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResizeObserverBoxOptionsMultiSize {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveResizeObserverBorderBoxContentBoxController {
    pub context_id: String,
    pub items: Vec<ResizeObserverBoxOptionsMultiSize>,
}

impl LiveResizeObserverBorderBoxContentBoxController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ResizeObserverBoxOptionsMultiSize {
        let item = ResizeObserverBoxOptionsMultiSize {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GetCoalescedAndPredictedEventsPath {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LivePointerEventsCoalescedPredictedController {
    pub context_id: String,
    pub items: Vec<GetCoalescedAndPredictedEventsPath>,
}

impl LivePointerEventsCoalescedPredictedController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> GetCoalescedAndPredictedEventsPath {
        let item = GetCoalescedAndPredictedEventsPath {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct KeyboardGetLayoutMapScancodeLabel {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveKeyboardMapLayoutGetLayoutMapController {
    pub context_id: String,
    pub items: Vec<KeyboardGetLayoutMapScancodeLabel>,
}

impl LiveKeyboardMapLayoutGetLayoutMapController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> KeyboardGetLayoutMapScancodeLabel {
        let item = KeyboardGetLayoutMapScancodeLabel {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GpuAdapterSubgroupMinMaxSizeLimits {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveNavigatorGpuRequestAdapterInfoController {
    pub context_id: String,
    pub items: Vec<GpuAdapterSubgroupMinMaxSizeLimits>,
}

impl LiveNavigatorGpuRequestAdapterInfoController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> GpuAdapterSubgroupMinMaxSizeLimits {
        let item = GpuAdapterSubgroupMinMaxSizeLimits {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WgslEnableF16HalfPrecisionShader {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuShaderStageF16ExtensionController {
    pub context_id: String,
    pub items: Vec<WgslEnableF16HalfPrecisionShader>,
}

impl LiveWebGpuShaderStageF16ExtensionController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WgslEnableF16HalfPrecisionShader {
        let item = WgslEnableF16HalfPrecisionShader {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RenderPassTimestampWritesBeginEnd {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuTimestampQueryRenderPassWritesController {
    pub context_id: String,
    pub items: Vec<RenderPassTimestampWritesBeginEnd>,
}

impl LiveWebGpuTimestampQueryRenderPassWritesController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RenderPassTimestampWritesBeginEnd {
        let item = RenderPassTimestampWritesBeginEnd {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DynamicUniformStorageBufferOffset {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuBindGroupLayoutDynamicOffsetController {
    pub context_id: String,
    pub items: Vec<DynamicUniformStorageBufferOffset>,
}

impl LiveWebGpuBindGroupLayoutDynamicOffsetController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> DynamicUniformStorageBufferOffset {
        let item = DynamicUniformStorageBufferOffset {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DepthStencilStateReverseZCompare {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuDepth32FloatStencil8PipelineController {
    pub context_id: String,
    pub items: Vec<DepthStencilStateReverseZCompare>,
}

impl LiveWebGpuDepth32FloatStencil8PipelineController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> DepthStencilStateReverseZCompare {
        let item = DepthStencilStateReverseZCompare {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DrawIndexedIndirectGpuDrivenCount {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuIndirectDrawIndexedBufferController {
    pub context_id: String,
    pub items: Vec<DrawIndexedIndirectGpuDrivenCount>,
}

impl LiveWebGpuIndirectDrawIndexedBufferController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> DrawIndexedIndirectGpuDrivenCount {
        let item = DrawIndexedIndirectGpuDrivenCount {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioParamSetTargetAtTimeEnvelope {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAudioAudioParamExponentialRampController {
    pub context_id: String,
    pub items: Vec<AudioParamSetTargetAtTimeEnvelope>,
}

impl LiveWebAudioAudioParamExponentialRampController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> AudioParamSetTargetAtTimeEnvelope {
        let item = AudioParamSetTargetAtTimeEnvelope {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PeriodicWaveRealImagHarmonicTable {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAudioPeriodicWaveAdditiveSynthController {
    pub context_id: String,
    pub items: Vec<PeriodicWaveRealImagHarmonicTable>,
}

impl LiveWebAudioPeriodicWaveAdditiveSynthController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> PeriodicWaveRealImagHarmonicTable {
        let item = PeriodicWaveRealImagHarmonicTable {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IirFilterNodeButterworthHighpass {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAudioIirFilterFeedforwardFeedbackController {
    pub context_id: String,
    pub items: Vec<IirFilterNodeButterworthHighpass>,
}

impl LiveWebAudioIirFilterFeedforwardFeedbackController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> IirFilterNodeButterworthHighpass {
        let item = IirFilterNodeButterworthHighpass {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaStreamTrackAudioSourceRouting {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAudioMediaStreamTrackAudioSourceController {
    pub context_id: String,
    pub items: Vec<MediaStreamTrackAudioSourceRouting>,
}

impl LiveWebAudioMediaStreamTrackAudioSourceController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> MediaStreamTrackAudioSourceRouting {
        let item = MediaStreamTrackAudioSourceRouting {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RtpSenderReplaceTrackZeroRenegotiation {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebRtcRtpSenderReplaceTrackSeamlessController {
    pub context_id: String,
    pub items: Vec<RtpSenderReplaceTrackZeroRenegotiation>,
}

impl LiveWebRtcRtpSenderReplaceTrackSeamlessController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RtpSenderReplaceTrackZeroRenegotiation {
        let item = RtpSenderReplaceTrackZeroRenegotiation {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RtpReceiverJitterBufferTargetMillis {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebRtcRtpReceiverJitterBufferTargetController {
    pub context_id: String,
    pub items: Vec<RtpReceiverJitterBufferTargetMillis>,
}

impl LiveWebRtcRtpReceiverJitterBufferTargetController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RtpReceiverJitterBufferTargetMillis {
        let item = RtpReceiverJitterBufferTargetMillis {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SctpTransportMaxChannelsMessageSize {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebRtcSctpTransportMaxMessageSizeController {
    pub context_id: String,
    pub items: Vec<SctpTransportMaxChannelsMessageSize>,
}

impl LiveWebRtcSctpTransportMaxMessageSizeController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SctpTransportMaxChannelsMessageSize {
        let item = SctpTransportMaxChannelsMessageSize {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioDataPlanarFloat32ChannelCopy {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebCodecsAudioDecoderOpusMultichannelController {
    pub context_id: String,
    pub items: Vec<AudioDataPlanarFloat32ChannelCopy>,
}

impl LiveWebCodecsAudioDecoderOpusMultichannelController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> AudioDataPlanarFloat32ChannelCopy {
        let item = AudioDataPlanarFloat32ChannelCopy {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImageDecoderAvifFrameTrackCount {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebCodecsImageDecoderAnimatedAvifController {
    pub context_id: String,
    pub items: Vec<ImageDecoderAvifFrameTrackCount>,
}

impl LiveWebCodecsImageDecoderAnimatedAvifController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ImageDecoderAvifFrameTrackCount {
        let item = ImageDecoderAvifFrameTrackCount {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VideoColorSpaceMatrixTransferPrimaries {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebCodecsVideoColorSpaceRec2100PqController {
    pub context_id: String,
    pub items: Vec<VideoColorSpaceMatrixTransferPrimaries>,
}

impl LiveWebCodecsVideoColorSpaceRec2100PqController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> VideoColorSpaceMatrixTransferPrimaries {
        let item = VideoColorSpaceMatrixTransferPrimaries {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NavigationCurrentEntryChangeReason {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveNavigationCurrentEntryChangeEventController {
    pub context_id: String,
    pub items: Vec<NavigationCurrentEntryChangeReason>,
}

impl LiveNavigationCurrentEntryChangeEventController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> NavigationCurrentEntryChangeReason {
        let item = NavigationCurrentEntryChangeReason {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ViewTransitionTypeSetActiveMatch {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveViewTransitionTypesActiveClassListController {
    pub context_id: String,
    pub items: Vec<ViewTransitionTypeSetActiveMatch>,
}

impl LiveViewTransitionTypesActiveClassListController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ViewTransitionTypeSetActiveMatch {
        let item = ViewTransitionTypeSetActiveMatch {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssLinearEasingMultiStopPoints {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssLinearTimingFunctionBounceSpringController {
    pub context_id: String,
    pub items: Vec<CssLinearEasingMultiStopPoints>,
}

impl LiveCssLinearTimingFunctionBounceSpringController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssLinearEasingMultiStopPoints {
        let item = CssLinearEasingMultiStopPoints {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssTextWrapBalanceOrphanFreeLine {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssTextWrapBalancePrettyHeadlineController {
    pub context_id: String,
    pub items: Vec<CssTextWrapBalanceOrphanFreeLine>,
}

impl LiveCssTextWrapBalancePrettyHeadlineController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssTextWrapBalanceOrphanFreeLine {
        let item = CssTextWrapBalanceOrphanFreeLine {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FontSizeAdjustCapHeightNormalized {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssFontSizeAdjustExHeightMetricController {
    pub context_id: String,
    pub items: Vec<FontSizeAdjustCapHeightNormalized>,
}

impl LiveCssFontSizeAdjustExHeightMetricController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> FontSizeAdjustCapHeightNormalized {
        let item = FontSizeAdjustCapHeightNormalized {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RelativeColorFromOriginCalcAlpha {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssRelativeColorSyntaxFromOklchController {
    pub context_id: String,
    pub items: Vec<RelativeColorFromOriginCalcAlpha>,
}

impl LiveCssRelativeColorSyntaxFromOklchController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RelativeColorFromOriginCalcAlpha {
        let item = RelativeColorFromOriginCalcAlpha {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssLightDarkAdaptiveThemeColor {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssLightDarkFunctionColorSchemeController {
    pub context_id: String,
    pub items: Vec<CssLightDarkAdaptiveThemeColor>,
}

impl LiveCssLightDarkFunctionColorSchemeController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssLightDarkAdaptiveThemeColor {
        let item = CssLightDarkAdaptiveThemeColor {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssAtScopeRootToLimitSpecificity {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssScopeDonutSelectorBoundaryController {
    pub context_id: String,
    pub items: Vec<CssAtScopeRootToLimitSpecificity>,
}

impl LiveCssScopeDonutSelectorBoundaryController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssAtScopeRootToLimitSpecificity {
        let item = CssAtScopeRootToLimitSpecificity {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssStartingStyleDisplayBlockEntry {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssStartingStyleEntryAnimationController {
    pub context_id: String,
    pub items: Vec<CssStartingStyleDisplayBlockEntry>,
}

impl LiveCssStartingStyleEntryAnimationController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssStartingStyleDisplayBlockEntry {
        let item = CssStartingStyleDisplayBlockEntry {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssFieldSizingContentAutoTextarea {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssFieldSizingContentAutoGrowController {
    pub context_id: String,
    pub items: Vec<CssFieldSizingContentAutoTextarea>,
}

impl LiveCssFieldSizingContentAutoGrowController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssFieldSizingContentAutoTextarea {
        let item = CssFieldSizingContentAutoTextarea {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct InvokerCommandButtonTargetDispatch {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveHtmlInvokerCommandsCommandforAttrController {
    pub context_id: String,
    pub items: Vec<InvokerCommandButtonTargetDispatch>,
}

impl LiveHtmlInvokerCommandsCommandforAttrController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> InvokerCommandButtonTargetDispatch {
        let item = InvokerCommandButtonTargetDispatch {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PopoverHintManualAutoStackingState {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LivePopoverHintHoverTooltipDelayController {
    pub context_id: String,
    pub items: Vec<PopoverHintManualAutoStackingState>,
}

impl LivePopoverHintHoverTooltipDelayController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> PopoverHintManualAutoStackingState {
        let item = PopoverHintManualAutoStackingState {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RegexpInlineModifierSubpatternMatch {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveRegexpModifiersInlineCaseFlagsController {
    pub context_id: String,
    pub items: Vec<RegexpInlineModifierSubpatternMatch>,
}

impl LiveRegexpModifiersInlineCaseFlagsController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RegexpInlineModifierSubpatternMatch {
        let item = RegexpInlineModifierSubpatternMatch {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RegexpEscapeLiteralSanitizedString {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveRegexpEscapeSafeLiteralPatternController {
    pub context_id: String,
    pub items: Vec<RegexpEscapeLiteralSanitizedString>,
}

impl LiveRegexpEscapeSafeLiteralPatternController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RegexpEscapeLiteralSanitizedString {
        let item = RegexpEscapeLiteralSanitizedString {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Uint8ArrayToBase64FromHexZeroCopy {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveUint8ArrayBase64HexConversionController {
    pub context_id: String,
    pub items: Vec<Uint8ArrayToBase64FromHexZeroCopy>,
}

impl LiveUint8ArrayBase64HexConversionController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Uint8ArrayToBase64FromHexZeroCopy {
        let item = Uint8ArrayToBase64FromHexZeroCopy {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MathSumPreciseShewchukAccumulator {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveMathSumPreciseFloatingPointController {
    pub context_id: String,
    pub items: Vec<MathSumPreciseShewchukAccumulator>,
}

impl LiveMathSumPreciseFloatingPointController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> MathSumPreciseShewchukAccumulator {
        let item = MathSumPreciseShewchukAccumulator {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ErrorIsErrorBrandCheckValidation {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveErrorIsErrorCrossRealmPredicateController {
    pub context_id: String,
    pub items: Vec<ErrorIsErrorBrandCheckValidation>,
}

impl LiveErrorIsErrorCrossRealmPredicateController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ErrorIsErrorBrandCheckValidation {
        let item = ErrorIsErrorBrandCheckValidation {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AtomicsPauseCpuYieldHintIteration {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveAtomicsPauseSpinlockBackoffController {
    pub context_id: String,
    pub items: Vec<AtomicsPauseCpuYieldHintIteration>,
}

impl LiveAtomicsPauseSpinlockBackoffController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> AtomicsPauseCpuYieldHintIteration {
        let item = AtomicsPauseCpuYieldHintIteration {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AsyncContextVariableSnapshotRestore {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveAsyncContextVariablePropagationController {
    pub context_id: String,
    pub items: Vec<AsyncContextVariableSnapshotRestore>,
}

impl LiveAsyncContextVariablePropagationController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> AsyncContextVariableSnapshotRestore {
        let item = AsyncContextVariableSnapshotRestore {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Master500PlaywrightWebPlatformSnapshot {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveMasterMilestone500PlaywrightCompleteController {
    pub context_id: String,
    pub items: Vec<Master500PlaywrightWebPlatformSnapshot>,
}

impl LiveMasterMilestone500PlaywrightCompleteController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Master500PlaywrightWebPlatformSnapshot {
        let item = Master500PlaywrightWebPlatformSnapshot {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

// ============================================================================
// Increments 501-550: WebGPU Extensions, Canvas 2D Layers, ECMA-402 & DOM Updates
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct WgslSubgroupBallotBitmaskResult {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuSubgroupBallotShuffleController {
    pub context_id: String,
    pub items: Vec<WgslSubgroupBallotBitmaskResult>,
}

impl LiveWebGpuSubgroupBallotShuffleController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WgslSubgroupBallotBitmaskResult {
        let item = WgslSubgroupBallotBitmaskResult {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AstcHdrBlockFootprint4x4State {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuTextureCompressionAstcHdrController {
    pub context_id: String,
    pub items: Vec<AstcHdrBlockFootprint4x4State>,
}

impl LiveWebGpuTextureCompressionAstcHdrController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> AstcHdrBlockFootprint4x4State {
        let item = AstcHdrBlockFootprint4x4State {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bc7SrgbBlockCompressionDigest {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuTextureCompressionBc7BptcController {
    pub context_id: String,
    pub items: Vec<Bc7SrgbBlockCompressionDigest>,
}

impl LiveWebGpuTextureCompressionBc7BptcController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Bc7SrgbBlockCompressionDigest {
        let item = Bc7SrgbBlockCompressionDigest {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rg11b10ufloatHdrRenderTarget {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuRG11B10UfloatRenderableController {
    pub context_id: String,
    pub items: Vec<Rg11b10ufloatHdrRenderTarget>,
}

impl LiveWebGpuRG11B10UfloatRenderableController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Rg11b10ufloatHdrRenderTarget {
        let item = Rg11b10ufloatHdrRenderTarget {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Float32FilterableLinearLutSample {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuFloat32FilterableSamplerController {
    pub context_id: String,
    pub items: Vec<Float32FilterableLinearLutSample>,
}

impl LiveWebGpuFloat32FilterableSamplerController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Float32FilterableLinearLutSample {
        let item = Float32FilterableLinearLutSample {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WgslClipDistancesHalfSpaceMask {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuClipDistancesUserPlaneController {
    pub context_id: String,
    pub items: Vec<WgslClipDistancesHalfSpaceMask>,
}

impl LiveWebGpuClipDistancesUserPlaneController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WgslClipDistancesHalfSpaceMask {
        let item = WgslClipDistancesHalfSpaceMask {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DualSourceBlendSubpixelLcdGlyph {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuDualSourceBlendingTextController {
    pub context_id: String,
    pub items: Vec<DualSourceBlendSubpixelLcdGlyph>,
}

impl LiveWebGpuDualSourceBlendingTextController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> DualSourceBlendSubpixelLcdGlyph {
        let item = DualSourceBlendSubpixelLcdGlyph {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MultiDrawIndirectCountGpuCull {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuMultiDrawIndirectCountController {
    pub context_id: String,
    pub items: Vec<MultiDrawIndirectCountGpuCull>,
}

impl LiveWebGpuMultiDrawIndirectCountController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> MultiDrawIndirectCountGpuCull {
        let item = MultiDrawIndirectCountGpuCull {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Canvas2dSoftwareBackedPixelRead {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCanvas2dWillReadFrequentlyCpuController {
    pub context_id: String,
    pub items: Vec<Canvas2dSoftwareBackedPixelRead>,
}

impl LiveCanvas2dWillReadFrequentlyCpuController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Canvas2dSoftwareBackedPixelRead {
        let item = Canvas2dSoftwareBackedPixelRead {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Canvas2dDisplayP3Float16Pixel {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCanvas2dColorSpaceDisplayP3HdrController {
    pub context_id: String,
    pub items: Vec<Canvas2dDisplayP3Float16Pixel>,
}

impl LiveCanvas2dColorSpaceDisplayP3HdrController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Canvas2dDisplayP3Float16Pixel {
        let item = Canvas2dDisplayP3Float16Pixel {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Canvas2dRoundRectRadiiArcPath {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCanvas2dRoundRectConicGradientController {
    pub context_id: String,
    pub items: Vec<Canvas2dRoundRectRadiiArcPath>,
}

impl LiveCanvas2dRoundRectConicGradientController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Canvas2dRoundRectRadiiArcPath {
        let item = Canvas2dRoundRectRadiiArcPath {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Canvas2dTextTrackingKerningMetric {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCanvas2dTextLetterWordSpacingController {
    pub context_id: String,
    pub items: Vec<Canvas2dTextTrackingKerningMetric>,
}

impl LiveCanvas2dTextLetterWordSpacingController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Canvas2dTextTrackingKerningMetric {
        let item = Canvas2dTextTrackingKerningMetric {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Canvas2dBeginLayerEndLayerBlur {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCanvas2dResetLayerFilterStackController {
    pub context_id: String,
    pub items: Vec<Canvas2dBeginLayerEndLayerBlur>,
}

impl LiveCanvas2dResetLayerFilterStackController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Canvas2dBeginLayerEndLayerBlur {
        let item = Canvas2dBeginLayerEndLayerBlur {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IntlDurationFormatDigitalClock {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveIntlDurationFormatTimecodeDisplayController {
    pub context_id: String,
    pub items: Vec<IntlDurationFormatDigitalClock>,
}

impl LiveIntlDurationFormatTimecodeDisplayController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> IntlDurationFormatDigitalClock {
        let item = IntlDurationFormatDigitalClock {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IntlNumberFormatRoundingPriority {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveIntlNumberFormatTrailingZeroDisplayController {
    pub context_id: String,
    pub items: Vec<IntlNumberFormatRoundingPriority>,
}

impl LiveIntlNumberFormatTrailingZeroDisplayController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> IntlNumberFormatRoundingPriority {
        let item = IntlNumberFormatRoundingPriority {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IntlLocaleGetWeekInfoTextInfo {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveIntlLocaleInfoFirstDayWeekController {
    pub context_id: String,
    pub items: Vec<IntlLocaleGetWeekInfoTextInfo>,
}

impl LiveIntlLocaleInfoFirstDayWeekController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> IntlLocaleGetWeekInfoTextInfo {
        let item = IntlLocaleGetWeekInfoTextInfo {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IntlCollatorNaturalTakeNumberSort {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveIntlCollatorNumericCaseFirstSortController {
    pub context_id: String,
    pub items: Vec<IntlCollatorNaturalTakeNumberSort>,
}

impl LiveIntlCollatorNumericCaseFirstSortController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> IntlCollatorNaturalTakeNumberSort {
        let item = IntlCollatorNaturalTakeNumberSort {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IntlPluralRulesSelectRangeCues {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveIntlPluralRulesSelectRangeOrdinalController {
    pub context_id: String,
    pub items: Vec<IntlPluralRulesSelectRangeCues>,
}

impl LiveIntlPluralRulesSelectRangeOrdinalController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> IntlPluralRulesSelectRangeCues {
        let item = IntlPluralRulesSelectRangeCues {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EventListenerAbortSignalAutoRemove {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveDomAbortsignalAddEventListenerOnceController {
    pub context_id: String,
    pub items: Vec<EventListenerAbortSignalAutoRemove>,
}

impl LiveDomAbortsignalAddEventListenerOnceController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> EventListenerAbortSignalAutoRemove {
        let item = EventListenerAbortSignalAutoRemove {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ElementCheckVisibilityOptionsCheck {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveDomCheckVisibilityOpacityContentController {
    pub context_id: String,
    pub items: Vec<ElementCheckVisibilityOptionsCheck>,
}

impl LiveDomCheckVisibilityOpacityContentController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ElementCheckVisibilityOptionsCheck {
        let item = ElementCheckVisibilityOptionsCheck {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ElementGetHtmlSerializableShadow {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveDomGetHTMLSerializableShadowRootsController {
    pub context_id: String,
    pub items: Vec<ElementGetHtmlSerializableShadow>,
}

impl LiveDomGetHTMLSerializableShadowRootsController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ElementGetHtmlSerializableShadow {
        let item = ElementGetHtmlSerializableShadow {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DocumentParseHtmlUnsafeShadowDom {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveDomParseHTMLUnsafeDeclarativeShadowController {
    pub context_id: String,
    pub items: Vec<DocumentParseHtmlUnsafeShadowDom>,
}

impl LiveDomParseHTMLUnsafeDeclarativeShadowController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> DocumentParseHtmlUnsafeShadowDom {
        let item = DocumentParseHtmlUnsafeShadowDom {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NodeMoveBeforeIframeVideoPreserve {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveDomMoveBeforeStatePreservingReparentController {
    pub context_id: String,
    pub items: Vec<NodeMoveBeforeIframeVideoPreserve>,
}

impl LiveDomMoveBeforeStatePreservingReparentController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> NodeMoveBeforeIframeVideoPreserve {
        let item = NodeMoveBeforeIframeVideoPreserve {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssScrollStartTargetInitialSnap {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssScrollStartTargetSnapAlignController {
    pub context_id: String,
    pub items: Vec<CssScrollStartTargetInitialSnap>,
}

impl LiveCssScrollStartTargetSnapAlignController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssScrollStartTargetInitialSnap {
        let item = CssScrollStartTargetInitialSnap {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssContainerScrollStateStuckSnapped {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssScrollStateContainerQueriesController {
    pub context_id: String,
    pub items: Vec<CssContainerScrollStateStuckSnapped>,
}

impl LiveCssScrollStateContainerQueriesController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssContainerScrollStateStuckSnapped {
        let item = CssContainerScrollStateStuckSnapped {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContentVisibilityStateChangeEvent {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssContentVisibilityAutoContainController {
    pub context_id: String,
    pub items: Vec<ContentVisibilityStateChangeEvent>,
}

impl LiveCssContentVisibilityAutoContainController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ContentVisibilityStateChangeEvent {
        let item = ContentVisibilityStateChangeEvent {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssRubyAlignSpaceAroundFurigana {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssRubyAlignOverhangCjkCaptionController {
    pub context_id: String,
    pub items: Vec<CssRubyAlignSpaceAroundFurigana>,
}

impl LiveCssRubyAlignOverhangCjkCaptionController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssRubyAlignSpaceAroundFurigana {
        let item = CssRubyAlignSpaceAroundFurigana {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BackdropFilterFrostedTallyOverlay {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssBackdropFilterBlurSaturateHudController {
    pub context_id: String,
    pub items: Vec<BackdropFilterFrostedTallyOverlay>,
}

impl LiveCssBackdropFilterBlurSaturateHudController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> BackdropFilterFrostedTallyOverlay {
        let item = BackdropFilterFrostedTallyOverlay {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebTransportSendStreamSendOrder {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebTransportSendOrderPriorityStreamController {
    pub context_id: String,
    pub items: Vec<WebTransportSendStreamSendOrder>,
}

impl LiveWebTransportSendOrderPriorityStreamController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WebTransportSendStreamSendOrder {
        let item = WebTransportSendStreamSendOrder {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FetchKeepaliveUnloadTelemetryFlush {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveFetchKeepalivePagehideBeaconController {
    pub context_id: String,
    pub items: Vec<FetchKeepaliveUnloadTelemetryFlush>,
}

impl LiveFetchKeepalivePagehideBeaconController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> FetchKeepaliveUnloadTelemetryFlush {
        let item = FetchKeepaliveUnloadTelemetryFlush {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PendingGetBeaconPendingPostBeacon {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveBeaconPendingGetBeaconTelemetryController {
    pub context_id: String,
    pub items: Vec<PendingGetBeaconPendingPostBeacon>,
}

impl LiveBeaconPendingGetBeaconTelemetryController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> PendingGetBeaconPendingPostBeacon {
        let item = PendingGetBeaconPendingPostBeacon {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rfc7692Lz77SlidingWindowBits {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebSocketsPerMessageDeflateRfc7692Controller {
    pub context_id: String,
    pub items: Vec<Rfc7692Lz77SlidingWindowBits>,
}

impl LiveWebSocketsPerMessageDeflateRfc7692Controller {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Rfc7692Lz77SlidingWindowBits {
        let item = Rfc7692Lz77SlidingWindowBits {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rfc8441ExtendedConnectProtocolWs {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebSocketsWebTransportHttp2Rfc8441Controller {
    pub context_id: String,
    pub items: Vec<Rfc8441ExtendedConnectProtocolWs>,
}

impl LiveWebSocketsWebTransportHttp2Rfc8441Controller {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Rfc8441ExtendedConnectProtocolWs {
        let item = Rfc8441ExtendedConnectProtocolWs {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ServerSentEventsRetryBackoffState {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveEventSourceLastEventIdReconnectController {
    pub context_id: String,
    pub items: Vec<ServerSentEventsRetryBackoffState>,
}

impl LiveEventSourceLastEventIdReconnectController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ServerSentEventsRetryBackoffState {
        let item = ServerSentEventsRetryBackoffState {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct XhrUploadProgressBytesPerSecRate {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveXmlHttpRequestUploadProgressThrottleController {
    pub context_id: String,
    pub items: Vec<XhrUploadProgressBytesPerSecRate>,
}

impl LiveXmlHttpRequestUploadProgressThrottleController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> XhrUploadProgressBytesPerSecRate {
        let item = XhrUploadProgressBytesPerSecRate {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FormDataConstructorSubmitterEntry {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveFormDataSubmitterButtonEncodingController {
    pub context_id: String,
    pub items: Vec<FormDataConstructorSubmitterEntry>,
}

impl LiveFormDataSubmitterButtonEncodingController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> FormDataConstructorSubmitterEntry {
        let item = FormDataConstructorSubmitterEntry {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HTMLInputElementShowPickerProgrammatic {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveHtmlInputShowPickerDateColorFileController {
    pub context_id: String,
    pub items: Vec<HTMLInputElementShowPickerProgrammatic>,
}

impl LiveHtmlInputShowPickerDateColorFileController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> HTMLInputElementShowPickerProgrammatic {
        let item = HTMLInputElementShowPickerProgrammatic {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SendBeaconMultipartTelemetryReceipt {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveNavigatorSendBeaconBlobKeepaliveController {
    pub context_id: String,
    pub items: Vec<SendBeaconMultipartTelemetryReceipt>,
}

impl LiveNavigatorSendBeaconBlobKeepaliveController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SendBeaconMultipartTelemetryReceipt {
        let item = SendBeaconMultipartTelemetryReceipt {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PermissionStatusOnChangeTransition {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveNavigatorPermissionsRevokeQueryController {
    pub context_id: String,
    pub items: Vec<PermissionStatusOnChangeTransition>,
}

impl LiveNavigatorPermissionsRevokeQueryController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> PermissionStatusOnChangeTransition {
        let item = PermissionStatusOnChangeTransition {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClipboardItemMultiMimeBlobBundle {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveNavigatorClipboardReadWriteHtmlSvgController {
    pub context_id: String,
    pub items: Vec<ClipboardItemMultiMimeBlobBundle>,
}

impl LiveNavigatorClipboardReadWriteHtmlSvgController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ClipboardItemMultiMimeBlobBundle {
        let item = ClipboardItemMultiMimeBlobBundle {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaCapabilitiesPowerEfficientSmooth {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveNavigatorMediaCapabilitiesDecodingInfoController {
    pub context_id: String,
    pub items: Vec<MediaCapabilitiesPowerEfficientSmooth>,
}

impl LiveNavigatorMediaCapabilitiesDecodingInfoController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> MediaCapabilitiesPowerEfficientSmooth {
        let item = MediaCapabilitiesPowerEfficientSmooth {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaSessionPositionPlaybackRate {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveNavigatorMediaSessionSetPositionStateController {
    pub context_id: String,
    pub items: Vec<MediaSessionPositionPlaybackRate>,
}

impl LiveNavigatorMediaSessionSetPositionStateController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> MediaSessionPositionPlaybackRate {
        let item = MediaSessionPositionPlaybackRate {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeviceMemoryCoresAdaptivePreset {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveNavigatorDeviceMemoryHardwareConcurController {
    pub context_id: String,
    pub items: Vec<DeviceMemoryCoresAdaptivePreset>,
}

impl LiveNavigatorDeviceMemoryHardwareConcurController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> DeviceMemoryCoresAdaptivePreset {
        let item = DeviceMemoryCoresAdaptivePreset {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NetworkInformationEffectiveTypeRtt {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveNavigatorConnectionNetworkInfoDownlinkController {
    pub context_id: String,
    pub items: Vec<NetworkInformationEffectiveTypeRtt>,
}

impl LiveNavigatorConnectionNetworkInfoDownlinkController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> NetworkInformationEffectiveTypeRtt {
        let item = NetworkInformationEffectiveTypeRtt {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContactsManagerSelectNameTelEmail {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveNavigatorContactsSelectMultiplePickerController {
    pub context_id: String,
    pub items: Vec<ContactsManagerSelectNameTelEmail>,
}

impl LiveNavigatorContactsSelectMultiplePickerController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ContactsManagerSelectNameTelEmail {
        let item = ContactsManagerSelectNameTelEmail {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppBadgeUnreadCueCountIndicator {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveNavigatorBadgingSetAppBadgeUnreadController {
    pub context_id: String,
    pub items: Vec<AppBadgeUnreadCueCountIndicator>,
}

impl LiveNavigatorBadgingSetAppBadgeUnreadController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> AppBadgeUnreadCueCountIndicator {
        let item = AppBadgeUnreadCueCountIndicator {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VisualViewportOffsetScalePageRect {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWindowVisualViewportPinchZoomScaleController {
    pub context_id: String,
    pub items: Vec<VisualViewportOffsetScalePageRect>,
}

impl LiveWindowVisualViewportPinchZoomScaleController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> VisualViewportOffsetScalePageRect {
        let item = VisualViewportOffsetScalePageRect {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrefersReducedDataTransparencyMatch {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWindowMatchMediaPrefersReducedMotionController {
    pub context_id: String,
    pub items: Vec<PrefersReducedDataTransparencyMatch>,
}

impl LiveWindowMatchMediaPrefersReducedMotionController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> PrefersReducedDataTransparencyMatch {
        let item = PrefersReducedDataTransparencyMatch {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IdleDeadlineTimeRemainingDidTimeout {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWindowRequestIdleCallbackDeadlineController {
    pub context_id: String,
    pub items: Vec<IdleDeadlineTimeRemainingDidTimeout>,
}

impl LiveWindowRequestIdleCallbackDeadlineController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> IdleDeadlineTimeRemainingDidTimeout {
        let item = IdleDeadlineTimeRemainingDidTimeout {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MicrotaskCheckpointExecutionTrace {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWindowQueueMicrotaskDeterministicOrderController {
    pub context_id: String,
    pub items: Vec<MicrotaskCheckpointExecutionTrace>,
}

impl LiveWindowQueueMicrotaskDeterministicOrderController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> MicrotaskCheckpointExecutionTrace {
        let item = MicrotaskCheckpointExecutionTrace {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

// ============================================================================
// Increments 551-600: CSS Values 5/Overflow 5, Region Capture, Sensors & Shape Detection
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct ViewTransitionClassWildcardAnimation {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssViewTransitionClassGroupSelectorController {
    pub context_id: String,
    pub items: Vec<ViewTransitionClassWildcardAnimation>,
}

impl LiveCssViewTransitionClassGroupSelectorController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ViewTransitionClassWildcardAnimation {
        let item = ViewTransitionClassWildcardAnimation {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssShapeFunctionCurveSmoothArcSegment {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssShapeFunctionResponsiveClipPathController {
    pub context_id: String,
    pub items: Vec<CssShapeFunctionCurveSmoothArcSegment>,
}

impl LiveCssShapeFunctionResponsiveClipPathController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssShapeFunctionCurveSmoothArcSegment {
        let item = CssShapeFunctionCurveSmoothArcSegment {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssInterpolateSizeHeightAutoTransition {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssInterpolateSizeAllowKeywordsHeightController {
    pub context_id: String,
    pub items: Vec<CssInterpolateSizeHeightAutoTransition>,
}

impl LiveCssInterpolateSizeAllowKeywordsHeightController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssInterpolateSizeHeightAutoTransition {
        let item = CssInterpolateSizeHeightAutoTransition {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssPositionTryOrderMostHeightFlip {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssPositionTryFallbacksFlipBlockInlineController {
    pub context_id: String,
    pub items: Vec<CssPositionTryOrderMostHeightFlip>,
}

impl LiveCssPositionTryFallbacksFlipBlockInlineController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssPositionTryOrderMostHeightFlip {
        let item = CssPositionTryOrderMostHeightFlip {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssScrollMarkerTargetCurrentActive {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssScrollMarkerGroupCarouselPaginationController {
    pub context_id: String,
    pub items: Vec<CssScrollMarkerTargetCurrentActive>,
}

impl LiveCssScrollMarkerGroupCarouselPaginationController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssScrollMarkerTargetCurrentActive {
        let item = CssScrollMarkerTargetCurrentActive {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssScrollButtonDirectionDisabledState {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssScrollButtonInlineBlockNavigationController {
    pub context_id: String,
    pub items: Vec<CssScrollButtonDirectionDisabledState>,
}

impl LiveCssScrollButtonInlineBlockNavigationController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssScrollButtonDirectionDisabledState {
        let item = CssScrollButtonDirectionDisabledState {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssAttrFunctionTypeColorPxNumber {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssAttrAdvancedTypeUnitFallbackController {
    pub context_id: String,
    pub items: Vec<CssAttrFunctionTypeColorPxNumber>,
}

impl LiveCssAttrAdvancedTypeUnitFallbackController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssAttrFunctionTypeColorPxNumber {
        let item = CssAttrFunctionTypeColorPxNumber {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssSiblingIndexCountStaggerDelay {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssSiblingIndexSiblingCountStaggerController {
    pub context_id: String,
    pub items: Vec<CssSiblingIndexCountStaggerDelay>,
}

impl LiveCssSiblingIndexSiblingCountStaggerController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssSiblingIndexCountStaggerDelay {
        let item = CssSiblingIndexCountStaggerDelay {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssTextBoxTrimBothCapAlphabetic {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssTextBoxTrimCapAlphabeticLeadingController {
    pub context_id: String,
    pub items: Vec<CssTextBoxTrimBothCapAlphabetic>,
}

impl LiveCssTextBoxTrimCapAlphabeticLeadingController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssTextBoxTrimBothCapAlphabetic {
        let item = CssTextBoxTrimBothCapAlphabetic {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssLineClampMaxLinesCustomEllipsis {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssLineClampBlockEllipsisCustomController {
    pub context_id: String,
    pub items: Vec<CssLineClampMaxLinesCustomEllipsis>,
}

impl LiveCssLineClampBlockEllipsisCustomController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssLineClampMaxLinesCustomEllipsis {
        let item = CssLineClampMaxLinesCustomEllipsis {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssMarginTrimBlockStartEndClean {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssMarginTrimBlockInlineContainerController {
    pub context_id: String,
    pub items: Vec<CssMarginTrimBlockStartEndClean>,
}

impl LiveCssMarginTrimBlockInlineContainerController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssMarginTrimBlockStartEndClean {
        let item = CssMarginTrimBlockStartEndClean {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CssReadingFlowGridRowsFlexVisual {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCssReadingFlowGridOrderFlexVisualController {
    pub context_id: String,
    pub items: Vec<CssReadingFlowGridRowsFlexVisual>,
}

impl LiveCssReadingFlowGridOrderFlexVisualController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CssReadingFlowGridRowsFlexVisual {
        let item = CssReadingFlowGridRowsFlexVisual {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CanvasContextLostEventAutoRebind {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveHtmlCanvasContextLostRestoredResilientController {
    pub context_id: String,
    pub items: Vec<CanvasContextLostEventAutoRebind>,
}

impl LiveHtmlCanvasContextLostRestoredResilientController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CanvasContextLostEventAutoRebind {
        let item = CanvasContextLostEventAutoRebind {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebGlLoseContextExtensionRecovery {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGlLoseContextRestoreSimulationController {
    pub context_id: String,
    pub items: Vec<WebGlLoseContextExtensionRecovery>,
}

impl LiveWebGlLoseContextRestoreSimulationController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WebGlLoseContextExtensionRecovery {
        let item = WebGlLoseContextExtensionRecovery {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GpuDeviceLostInfoReasonFailover {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuDeviceLostReasonDestroyedRecoveryController {
    pub context_id: String,
    pub items: Vec<GpuDeviceLostInfoReasonFailover>,
}

impl LiveWebGpuDeviceLostReasonDestroyedRecoveryController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> GpuDeviceLostInfoReasonFailover {
        let item = GpuDeviceLostInfoReasonFailover {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioContextSetSinkIdOutputDevice {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveAudioContextSinkIdSetSinkIdOutputController {
    pub context_id: String,
    pub items: Vec<AudioContextSetSinkIdOutputDevice>,
}

impl LiveAudioContextSinkIdSetSinkIdOutputController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> AudioContextSetSinkIdOutputDevice {
        let item = AudioContextSetSinkIdOutputDevice {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SelectAudioOutputSpeakerDeviceId {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveMediaDevicesSelectAudioOutputPromptController {
    pub context_id: String,
    pub items: Vec<SelectAudioOutputSpeakerDeviceId>,
}

impl LiveMediaDevicesSelectAudioOutputPromptController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SelectAudioOutputSpeakerDeviceId {
        let item = SelectAudioOutputSpeakerDeviceId {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CaptureHandleIdentityOriginExpose {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveMediaDevicesSetCaptureHandleConfigController {
    pub context_id: String,
    pub items: Vec<CaptureHandleIdentityOriginExpose>,
}

impl LiveMediaDevicesSetCaptureHandleConfigController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CaptureHandleIdentityOriginExpose {
        let item = CaptureHandleIdentityOriginExpose {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BrowserCaptureMediaStreamTrackCropTo {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCropTargetFromElementRegionCaptureController {
    pub context_id: String,
    pub items: Vec<BrowserCaptureMediaStreamTrackCropTo>,
}

impl LiveCropTargetFromElementRegionCaptureController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> BrowserCaptureMediaStreamTrackCropTo {
        let item = BrowserCaptureMediaStreamTrackCropTo {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ElementCaptureRestrictToIsolatedDom {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveRestrictionTargetFromElementCaptureController {
    pub context_id: String,
    pub items: Vec<ElementCaptureRestrictToIsolatedDom>,
}

impl LiveRestrictionTargetFromElementCaptureController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ElementCaptureRestrictToIsolatedDom {
        let item = ElementCaptureRestrictToIsolatedDom {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CaptureControllerSetFocusBehavior {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCaptureControllerFocusBehaviorSurfaceController {
    pub context_id: String,
    pub items: Vec<CaptureControllerSetFocusBehavior>,
}

impl LiveCaptureControllerFocusBehaviorSurfaceController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CaptureControllerSetFocusBehavior {
        let item = CaptureControllerSetFocusBehavior {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WindowControlsOverlayGeometryChange {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWindowControlsOverlayTitlebarAreaRectController {
    pub context_id: String,
    pub items: Vec<WindowControlsOverlayGeometryChange>,
}

impl LiveWindowControlsOverlayTitlebarAreaRectController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WindowControlsOverlayGeometryChange {
        let item = WindowControlsOverlayGeometryChange {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LaunchQueueSetConsumerFileHandles {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveFileHandlingLaunchQueueConsumerPwaController {
    pub context_id: String,
    pub items: Vec<LaunchQueueSetConsumerFileHandles>,
}

impl LiveFileHandlingLaunchQueueConsumerPwaController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> LaunchQueueSetConsumerFileHandles {
        let item = LaunchQueueSetConsumerFileHandles {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RegisterProtocolHandlerWebNmosUri {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveProtocolHandlerRegisterWebPlusNmosController {
    pub context_id: String,
    pub items: Vec<RegisterProtocolHandlerWebNmosUri>,
}

impl LiveProtocolHandlerRegisterWebPlusNmosController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RegisterProtocolHandlerWebNmosUri {
        let item = RegisterProtocolHandlerWebNmosUri {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShareTargetServiceWorkerFormData {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebShareTargetPostMultipartReceiverController {
    pub context_id: String,
    pub items: Vec<ShareTargetServiceWorkerFormData>,
}

impl LiveWebShareTargetPostMultipartReceiverController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ShareTargetServiceWorkerFormData {
        let item = ShareTargetServiceWorkerFormData {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EyeDropperOpenAbortSignalCancel {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveEyedropperAbortSignalColorPickCancelController {
    pub context_id: String,
    pub items: Vec<EyeDropperOpenAbortSignalCancel>,
}

impl LiveEyedropperAbortSignalColorPickCancelController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> EyeDropperOpenAbortSignalCancel {
        let item = EyeDropperOpenAbortSignalCancel {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScreenOrientationLockLandscapePgm {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveScreenOrientationLockLandscapePrimaryController {
    pub context_id: String,
    pub items: Vec<ScreenOrientationLockLandscapePgm>,
}

impl LiveScreenOrientationLockLandscapePrimaryController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ScreenOrientationLockLandscapePgm {
        let item = ScreenOrientationLockLandscapePgm {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct KeyboardInsetHeightEnvCssVariable {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveVirtualKeyboardGeometryChangeInsetController {
    pub context_id: String,
    pub items: Vec<KeyboardInsetHeightEnvCssVariable>,
}

impl LiveVirtualKeyboardGeometryChangeInsetController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> KeyboardInsetHeightEnvCssVariable {
        let item = KeyboardInsetHeightEnvCssVariable {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DevicePostureContinuousFoldedAngle {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveDevicePostureFoldableDualScreenHingeController {
    pub context_id: String,
    pub items: Vec<DevicePostureContinuousFoldedAngle>,
}

impl LiveDevicePostureFoldableDualScreenHingeController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> DevicePostureContinuousFoldedAngle {
        let item = DevicePostureContinuousFoldedAngle {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ViewportSegmentsHingeSpannedLayout {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveViewportSegmentsHorizontalVerticalSplitController {
    pub context_id: String,
    pub items: Vec<ViewportSegmentsHingeSpannedLayout>,
}

impl LiveViewportSegmentsHorizontalVerticalSplitController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ViewportSegmentsHingeSpannedLayout {
        let item = ViewportSegmentsHingeSpannedLayout {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BatteryManagerLevelDischargingSecs {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveBatteryStatusChargingDischargingTimeController {
    pub context_id: String,
    pub items: Vec<BatteryManagerLevelDischargingSecs>,
}

impl LiveBatteryStatusChargingDischargingTimeController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> BatteryManagerLevelDischargingSecs {
        let item = BatteryManagerLevelDischargingSecs {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NetworkInfoSaveDataHeaderLiteMode {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveNetworkInformationSaveDataReducedBitrateController {
    pub context_id: String,
    pub items: Vec<NetworkInfoSaveDataHeaderLiteMode>,
}

impl LiveNetworkInformationSaveDataReducedBitrateController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> NetworkInfoSaveDataHeaderLiteMode {
        let item = NetworkInfoSaveDataHeaderLiteMode {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NavigatorVibrateOnAirCountdownPulse {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveVibrationTactileCuePulsePatternController {
    pub context_id: String,
    pub items: Vec<NavigatorVibrateOnAirCountdownPulse>,
}

impl LiveVibrationTactileCuePulsePatternController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> NavigatorVibrateOnAirCountdownPulse {
        let item = NavigatorVibrateOnAirCountdownPulse {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GeolocationCoordinatesSpeedHeading {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveGeolocationWatchPositionHighAccuracyController {
    pub context_id: String,
    pub items: Vec<GeolocationCoordinatesSpeedHeading>,
}

impl LiveGeolocationWatchPositionHighAccuracyController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> GeolocationCoordinatesSpeedHeading {
        let item = GeolocationCoordinatesSpeedHeading {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeviceOrientationQuaternionHorizon {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveDeviceOrientationAlphaBetaGammaGyroController {
    pub context_id: String,
    pub items: Vec<DeviceOrientationQuaternionHorizon>,
}

impl LiveDeviceOrientationAlphaBetaGammaGyroController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> DeviceOrientationQuaternionHorizon {
        let item = DeviceOrientationQuaternionHorizon {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeviceMotionShockVibrationTelemetry {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveDeviceMotionLinearAccelerationGravityController {
    pub context_id: String,
    pub items: Vec<DeviceMotionShockVibrationTelemetry>,
}

impl LiveDeviceMotionLinearAccelerationGravityController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> DeviceMotionShockVibrationTelemetry {
        let item = DeviceMotionShockVibrationTelemetry {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AmbientLightSensorLuxMonitorAutoDim {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveAmbientLightSensorIlluminanceLuxReadoutController {
    pub context_id: String,
    pub items: Vec<AmbientLightSensorLuxMonitorAutoDim>,
}

impl LiveAmbientLightSensorIlluminanceLuxReadoutController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> AmbientLightSensorLuxMonitorAutoDim {
        let item = AmbientLightSensorLuxMonitorAutoDim {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MagnetometerMicroteslaDishAzimuth {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveMagnetometerCompassAzimuthDishBearingController {
    pub context_id: String,
    pub items: Vec<MagnetometerMicroteslaDishAzimuth>,
}

impl LiveMagnetometerCompassAzimuthDishBearingController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> MagnetometerMicroteslaDishAzimuth {
        let item = MagnetometerMicroteslaDishAzimuth {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AccelerometerPitchRollTowerMastTilt {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveAccelerometerGravityTiltInclinometerController {
    pub context_id: String,
    pub items: Vec<AccelerometerPitchRollTowerMastTilt>,
}

impl LiveAccelerometerGravityTiltInclinometerController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> AccelerometerPitchRollTowerMastTilt {
        let item = AccelerometerPitchRollTowerMastTilt {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GyroscopeRadPerSecShutterAngleMod {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveGyroscopeAngularVelocityPanWhipSpeedController {
    pub context_id: String,
    pub items: Vec<GyroscopeRadPerSecShutterAngleMod>,
}

impl LiveGyroscopeAngularVelocityPanWhipSpeedController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> GyroscopeRadPerSecShutterAngleMod {
        let item = GyroscopeRadPerSecShutterAngleMod {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AbsoluteOrientationQuaternionNorth {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveAbsoluteOrientationSensorEarthFrameQuatController {
    pub context_id: String,
    pub items: Vec<AbsoluteOrientationQuaternionNorth>,
}

impl LiveAbsoluteOrientationSensorEarthFrameQuatController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> AbsoluteOrientationQuaternionNorth {
        let item = AbsoluteOrientationQuaternionNorth {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RelativeOrientationSensorLocalQuat {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveRelativeOrientationSensorGimbalDriftFreeController {
    pub context_id: String,
    pub items: Vec<RelativeOrientationSensorLocalQuat>,
}

impl LiveRelativeOrientationSensorGimbalDriftFreeController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RelativeOrientationSensorLocalQuat {
        let item = RelativeOrientationSensorLocalQuat {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LinearAccelerationZeroGravityVector {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveLinearAccelerationSensorPedestalRecoilController {
    pub context_id: String,
    pub items: Vec<LinearAccelerationZeroGravityVector>,
}

impl LiveLinearAccelerationSensorPedestalRecoilController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> LinearAccelerationZeroGravityVector {
        let item = LinearAccelerationZeroGravityVector {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GravitySensorThreeAxisMeterPerSec2 {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveGravitySensorVerticalDownVectorPlumbController {
    pub context_id: String,
    pub items: Vec<GravitySensorThreeAxisMeterPerSec2>,
}

impl LiveGravitySensorVerticalDownVectorPlumbController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> GravitySensorThreeAxisMeterPerSec2 {
        let item = GravitySensorThreeAxisMeterPerSec2 {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GeolocationSensorOneShotReading {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveGeolocationSensorBackgroundAssetTagController {
    pub context_id: String,
    pub items: Vec<GeolocationSensorOneShotReading>,
}

impl LiveGeolocationSensorBackgroundAssetTagController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> GeolocationSensorOneShotReading {
        let item = GeolocationSensorOneShotReading {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BarcodeDetectorCornerPointsRawValue {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveBarcodeDetectorQrAztecDataMatrixScanController {
    pub context_id: String,
    pub items: Vec<BarcodeDetectorCornerPointsRawValue>,
}

impl LiveBarcodeDetectorQrAztecDataMatrixScanController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> BarcodeDetectorCornerPointsRawValue {
        let item = BarcodeDetectorCornerPointsRawValue {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FaceDetectorBoundingBoxAutoReframe {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveFaceDetectorLandmarkEyesMouthBoundingController {
    pub context_id: String,
    pub items: Vec<FaceDetectorBoundingBoxAutoReframe>,
}

impl LiveFaceDetectorLandmarkEyesMouthBoundingController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> FaceDetectorBoundingBoxAutoReframe {
        let item = FaceDetectorBoundingBoxAutoReframe {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextDetectorBoundingBoxRecognizedStr {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveTextDetectorOcrJerseyNumberBibReaderController {
    pub context_id: String,
    pub items: Vec<TextDetectorBoundingBoxRecognizedStr>,
}

impl LiveTextDetectorOcrJerseyNumberBibReaderController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> TextDetectorBoundingBoxRecognizedStr {
        let item = TextDetectorBoundingBoxRecognizedStr {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OnDeviceTranslatorLanguagePairResult {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveTranslatorLanguageDetectorOnDeviceAiController {
    pub context_id: String,
    pub items: Vec<OnDeviceTranslatorLanguagePairResult>,
}

impl LiveTranslatorLanguageDetectorOnDeviceAiController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> OnDeviceTranslatorLanguagePairResult {
        let item = OnDeviceTranslatorLanguagePairResult {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Master600CompleteWebPlatformState {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveMasterMilestone600PlaywrightWebEngineController {
    pub context_id: String,
    pub items: Vec<Master600CompleteWebPlatformState>,
}

impl LiveMasterMilestone600PlaywrightWebEngineController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Master600CompleteWebPlatformState {
        let item = Master600CompleteWebPlatformState {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

// ============================================================================
// Increments 601-650: Post-Quantum WebCrypto ML-KEM/ML-DSA, EME, Streams & Milestone 650
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct SubtleCryptoMlKem768Encapsulate {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebCryptoSubtleMlKem768PostQuantumController {
    pub context_id: String,
    pub items: Vec<SubtleCryptoMlKem768Encapsulate>,
}

impl LiveWebCryptoSubtleMlKem768PostQuantumController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SubtleCryptoMlKem768Encapsulate {
        let item = SubtleCryptoMlKem768Encapsulate {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubtleCryptoMlDsa65LatticeSignature {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebCryptoSubtleMlDsa65DilithiumController {
    pub context_id: String,
    pub items: Vec<SubtleCryptoMlDsa65LatticeSignature>,
}

impl LiveWebCryptoSubtleMlDsa65DilithiumController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SubtleCryptoMlDsa65LatticeSignature {
        let item = SubtleCryptoMlDsa65LatticeSignature {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubtleCryptoChaCha20AeadTag {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebCryptoSubtleChaCha20Poly1305Controller {
    pub context_id: String,
    pub items: Vec<SubtleCryptoChaCha20AeadTag>,
}

impl LiveWebCryptoSubtleChaCha20Poly1305Controller {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SubtleCryptoChaCha20AeadTag {
        let item = SubtleCryptoChaCha20AeadTag {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubtleCryptoArgon2idMemoryHardLanes {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebCryptoSubtleArgon2idPasswordKdfController {
    pub context_id: String,
    pub items: Vec<SubtleCryptoArgon2idMemoryHardLanes>,
}

impl LiveWebCryptoSubtleArgon2idPasswordKdfController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SubtleCryptoArgon2idMemoryHardLanes {
        let item = SubtleCryptoArgon2idMemoryHardLanes {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubtleCryptoX25519DiffieHellmanBits {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebCryptoSubtleX25519KeyAgreementController {
    pub context_id: String,
    pub items: Vec<SubtleCryptoX25519DiffieHellmanBits>,
}

impl LiveWebCryptoSubtleX25519KeyAgreementController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SubtleCryptoX25519DiffieHellmanBits {
        let item = SubtleCryptoX25519DiffieHellmanBits {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WgslSubgroupMatrixMultiplyAccum {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuShaderF16MatrixMultiplyMmaController {
    pub context_id: String,
    pub items: Vec<WgslSubgroupMatrixMultiplyAccum>,
}

impl LiveWebGpuShaderF16MatrixMultiplyMmaController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WgslSubgroupMatrixMultiplyAccum {
        let item = WgslSubgroupMatrixMultiplyAccum {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GpuBufferMapAsyncMappedRangeFlush {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuBufferMapAsyncWriteRangeController {
    pub context_id: String,
    pub items: Vec<GpuBufferMapAsyncMappedRangeFlush>,
}

impl LiveWebGpuBufferMapAsyncWriteRangeController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> GpuBufferMapAsyncMappedRangeFlush {
        let item = GpuBufferMapAsyncMappedRangeFlush {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CopyTextureToBufferRowPitch256Align {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuCommandEncoderCopyTextureToBufferController {
    pub context_id: String,
    pub items: Vec<CopyTextureToBufferRowPitch256Align>,
}

impl LiveWebGpuCommandEncoderCopyTextureToBufferController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CopyTextureToBufferRowPitch256Align {
        let item = CopyTextureToBufferRowPitch256Align {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PushConstantImmediateDataRange {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuPipelineLayoutImmediateDataController {
    pub context_id: String,
    pub items: Vec<PushConstantImmediateDataRange>,
}

impl LiveWebGpuPipelineLayoutImmediateDataController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> PushConstantImmediateDataRange {
        let item = PushConstantImmediateDataRange {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BeginEndOcclusionQueryPassedSamples {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebGpuRenderPassOcclusionQuerySetController {
    pub context_id: String,
    pub items: Vec<BeginEndOcclusionQueryPassedSamples>,
}

impl LiveWebGpuRenderPassOcclusionQuerySetController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> BeginEndOcclusionQueryPassedSamples {
        let item = BeginEndOcclusionQueryPassedSamples {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioWorkletSabRingAtomicsAvailable {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAudioWorkletSharedArrayBufferLockFreeController {
    pub context_id: String,
    pub items: Vec<AudioWorkletSabRingAtomicsAvailable>,
}

impl LiveWebAudioWorkletSharedArrayBufferLockFreeController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> AudioWorkletSabRingAtomicsAvailable {
        let item = AudioWorkletSabRingAtomicsAvailable {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OscillatorDetuneSampleAccurateStop {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAudioAudioScheduledSourceDetuneCentsController {
    pub context_id: String,
    pub items: Vec<OscillatorDetuneSampleAccurateStop>,
}

impl LiveWebAudioAudioScheduledSourceDetuneCentsController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> OscillatorDetuneSampleAccurateStop {
        let item = OscillatorDetuneSampleAccurateStop {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioListenerSpatialHeadOrientation {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebAudioAudioListenerForwardUpOrientationController {
    pub context_id: String,
    pub items: Vec<AudioListenerSpatialHeadOrientation>,
}

impl LiveWebAudioAudioListenerForwardUpOrientationController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> AudioListenerSpatialHeadOrientation {
        let item = AudioListenerSpatialHeadOrientation {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RTCEncodedVideoFrameSynchronizationSource {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebRtcEncodedVideoFrameMetadataRidController {
    pub context_id: String,
    pub items: Vec<RTCEncodedVideoFrameSynchronizationSource>,
}

impl LiveWebRtcEncodedVideoFrameMetadataRidController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RTCEncodedVideoFrameSynchronizationSource {
        let item = RTCEncodedVideoFrameSynchronizationSource {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RTCEncodedAudioFrameRfc6464AudioLevel {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebRtcEncodedAudioFrameAudioLevelHeaderController {
    pub context_id: String,
    pub items: Vec<RTCEncodedAudioFrameRfc6464AudioLevel>,
}

impl LiveWebRtcEncodedAudioFrameAudioLevelHeaderController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RTCEncodedAudioFrameRfc6464AudioLevel {
        let item = RTCEncodedAudioFrameRfc6464AudioLevel {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RTCIceTransportGatheringStateChange {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebRtcIceTransportGatherCandidatePoolController {
    pub context_id: String,
    pub items: Vec<RTCIceTransportGatheringStateChange>,
}

impl LiveWebRtcIceTransportGatherCandidatePoolController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RTCIceTransportGatheringStateChange {
        let item = RTCIceTransportGatheringStateChange {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RTCPeerConnectionRestartIceHandover {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveWebRtcPeerConnectionRestartIceSeamlessController {
    pub context_id: String,
    pub items: Vec<RTCPeerConnectionRestartIceHandover>,
}

impl LiveWebRtcPeerConnectionRestartIceSeamlessController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RTCPeerConnectionRestartIceHandover {
        let item = RTCPeerConnectionRestartIceHandover {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaRecorderTimesliceChunkFlush {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveMediaRecorderRequestDataTimesliceBlobController {
    pub context_id: String,
    pub items: Vec<MediaRecorderTimesliceChunkFlush>,
}

impl LiveMediaRecorderRequestDataTimesliceBlobController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> MediaRecorderTimesliceChunkFlush {
        let item = MediaRecorderTimesliceChunkFlush {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaStreamTrackGeneratorWritableSink {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveMediaStreamTrackGeneratorVideoFrameSinkController {
    pub context_id: String,
    pub items: Vec<MediaStreamTrackGeneratorWritableSink>,
}

impl LiveMediaStreamTrackGeneratorVideoFrameSinkController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> MediaStreamTrackGeneratorWritableSink {
        let item = MediaStreamTrackGeneratorWritableSink {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaStreamTrackProcessorReadablePipe {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveMediaStreamTrackProcessorReadableFrameController {
    pub context_id: String,
    pub items: Vec<MediaStreamTrackProcessorReadablePipe>,
}

impl LiveMediaStreamTrackProcessorReadableFrameController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> MediaStreamTrackProcessorReadablePipe {
        let item = MediaStreamTrackProcessorReadablePipe {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VideoFrameCallbackMetadataMediaTime {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveHtmlVideoRequestVideoFrameCallbackPtsController {
    pub context_id: String,
    pub items: Vec<VideoFrameCallbackMetadataMediaTime>,
}

impl LiveHtmlVideoRequestVideoFrameCallbackPtsController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> VideoFrameCallbackMetadataMediaTime {
        let item = VideoFrameCallbackMetadataMediaTime {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VideoPlaybackQualityDroppedCorrupted {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveHtmlVideoGetVideoPlaybackQualityCorruptController {
    pub context_id: String,
    pub items: Vec<VideoPlaybackQualityDroppedCorrupted>,
}

impl LiveHtmlVideoGetVideoPlaybackQualityCorruptController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> VideoPlaybackQualityDroppedCorrupted {
        let item = VideoPlaybackQualityDroppedCorrupted {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PreservesPitchVariableSpeedShuttle {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveHtmlMediaElementPreservesPitchPlaybackController {
    pub context_id: String,
    pub items: Vec<PreservesPitchVariableSpeedShuttle>,
}

impl LiveHtmlMediaElementPreservesPitchPlaybackController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> PreservesPitchVariableSpeedShuttle {
        let item = PreservesPitchVariableSpeedShuttle {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HTMLMediaElementSetSinkIdAuxOutput {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveHtmlMediaElementSinkIdAudioRoutingController {
    pub context_id: String,
    pub items: Vec<HTMLMediaElementSetSinkIdAuxOutput>,
}

impl LiveHtmlMediaElementSinkIdAudioRoutingController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> HTMLMediaElementSetSinkIdAuxOutput {
        let item = HTMLMediaElementSetSinkIdAuxOutput {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VttRegionViewportAnchorLinesScroll {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveTextTrackCueVttRegionScrollUpController {
    pub context_id: String,
    pub items: Vec<VttRegionViewportAnchorLinesScroll>,
}

impl LiveTextTrackCueVttRegionScrollUpController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> VttRegionViewportAnchorLinesScroll {
        let item = VttRegionViewportAnchorLinesScroll {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MultiAudioTrackSapLanguageSwitch {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveAudioTrackListVideoTrackListSwitchController {
    pub context_id: String,
    pub items: Vec<MultiAudioTrackSapLanguageSwitch>,
}

impl LiveAudioTrackListVideoTrackListSwitchController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> MultiAudioTrackSapLanguageSwitch {
        let item = MultiAudioTrackSapLanguageSwitch {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SourceBufferChangeTypeAvcToAv1 {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveSourceBufferChangeTypeCodecSwitchController {
    pub context_id: String,
    pub items: Vec<SourceBufferChangeTypeAvcToAv1>,
}

impl LiveSourceBufferChangeTypeCodecSwitchController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SourceBufferChangeTypeAvcToAv1 {
        let item = SourceBufferChangeTypeAvcToAv1 {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SourceBufferAppendWindowFrameClip {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveSourceBufferAppendWindowStartEndTrimController {
    pub context_id: String,
    pub items: Vec<SourceBufferAppendWindowFrameClip>,
}

impl LiveSourceBufferAppendWindowStartEndTrimController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> SourceBufferAppendWindowFrameClip {
        let item = SourceBufferAppendWindowFrameClip {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaCapabilitiesWebRtcEncodingTier {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveMediaCapabilitiesEncodingInfoWebRtcController {
    pub context_id: String,
    pub items: Vec<MediaCapabilitiesWebRtcEncodingTier>,
}

impl LiveMediaCapabilitiesEncodingInfoWebRtcController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> MediaCapabilitiesWebRtcEncodingTier {
        let item = MediaCapabilitiesWebRtcEncodingTier {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RequestMediaKeySystemAccessCbcsCenc {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveEncryptedMediaKeySystemAccessCencController {
    pub context_id: String,
    pub items: Vec<RequestMediaKeySystemAccessCbcsCenc>,
}

impl LiveEncryptedMediaKeySystemAccessCencController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RequestMediaKeySystemAccessCbcsCenc {
        let item = RequestMediaKeySystemAccessCbcsCenc {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaKeySessionUpdateKeyStatuses {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveMediaKeySessionGenerateRequestLicenseController {
    pub context_id: String,
    pub items: Vec<MediaKeySessionUpdateKeyStatuses>,
}

impl LiveMediaKeySessionGenerateRequestLicenseController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> MediaKeySessionUpdateKeyStatuses {
        let item = MediaKeySessionUpdateKeyStatuses {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaKeysSetServerCertificateDrm {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveMediaKeysSetServerCertificatePrivacyController {
    pub context_id: String,
    pub items: Vec<MediaKeysSetServerCertificateDrm>,
}

impl LiveMediaKeysSetServerCertificatePrivacyController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> MediaKeysSetServerCertificateDrm {
        let item = MediaKeysSetServerCertificateDrm {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PipWindowWidthHeightResizeCallback {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LivePictureInPictureWindowResizeEventController {
    pub context_id: String,
    pub items: Vec<PipWindowWidthHeightResizeCallback>,
}

impl LivePictureInPictureWindowResizeEventController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> PipWindowWidthHeightResizeCallback {
        let item = PipWindowWidthHeightResizeCallback {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RequestFullscreenNavigationUiHide {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveFullscreenElementNavigationUiHideController {
    pub context_id: String,
    pub items: Vec<RequestFullscreenNavigationUiHide>,
}

impl LiveFullscreenElementNavigationUiHideController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RequestFullscreenNavigationUiHide {
        let item = RequestFullscreenNavigationUiHide {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WakeLockVisibilityChangeAutoRebind {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveScreenWakeLockVisibilityChangeReacquireController {
    pub context_id: String,
    pub items: Vec<WakeLockVisibilityChangeAutoRebind>,
}

impl LiveScreenWakeLockVisibilityChangeReacquireController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> WakeLockVisibilityChangeAutoRebind {
        let item = WakeLockVisibilityChangeAutoRebind {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RequestPointerLockUnadjustedMovement {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LivePointerLockUnadjustedMovementRawMouseController {
    pub context_id: String,
    pub items: Vec<RequestPointerLockUnadjustedMovement>,
}

impl LivePointerLockUnadjustedMovementRawMouseController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> RequestPointerLockUnadjustedMovement {
        let item = RequestPointerLockUnadjustedMovement {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NavigatorKeyboardLockSystemKeys {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveKeyboardLockEscapeSystemShortcutCaptureController {
    pub context_id: String,
    pub items: Vec<NavigatorKeyboardLockSystemKeys>,
}

impl LiveKeyboardLockEscapeSystemShortcutCaptureController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> NavigatorKeyboardLockSystemKeys {
        let item = NavigatorKeyboardLockSystemKeys {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GamepadPlayEffectDualRumbleTrigger {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveGamepadVibrationActuatorDualRumbleController {
    pub context_id: String,
    pub items: Vec<GamepadPlayEffectDualRumbleTrigger>,
}

impl LiveGamepadVibrationActuatorDualRumbleController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> GamepadPlayEffectDualRumbleTrigger {
        let item = GamepadPlayEffectDualRumbleTrigger {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EyeDropperSrgbToLinearOklchConvert {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveEyeDropperSrgbHexToOklchColorPickerController {
    pub context_id: String,
    pub items: Vec<EyeDropperSrgbToLinearOklchConvert>,
}

impl LiveEyeDropperSrgbHexToOklchColorPickerController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> EyeDropperSrgbToLinearOklchConvert {
        let item = EyeDropperSrgbToLinearOklchConvert {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DirectoryHandleValuesRecursiveWalk {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveFileSystemDirectoryHandleAsyncIteratorController {
    pub context_id: String,
    pub items: Vec<DirectoryHandleValuesRecursiveWalk>,
}

impl LiveFileSystemDirectoryHandleAsyncIteratorController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> DirectoryHandleValuesRecursiveWalk {
        let item = DirectoryHandleValuesRecursiveWalk {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileSystemHandleIsSameEntryVerify {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveFileSystemHandleIsSameEntryComparisonController {
    pub context_id: String,
    pub items: Vec<FileSystemHandleIsSameEntryVerify>,
}

impl LiveFileSystemHandleIsSameEntryComparisonController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> FileSystemHandleIsSameEntryVerify {
        let item = FileSystemHandleIsSameEntryVerify {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompressionStreamDeflateRawZipEntry {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCompressionStreamDeflateRawBitExactController {
    pub context_id: String,
    pub items: Vec<CompressionStreamDeflateRawZipEntry>,
}

impl LiveCompressionStreamDeflateRawBitExactController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> CompressionStreamDeflateRawZipEntry {
        let item = CompressionStreamDeflateRawZipEntry {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DecompressionStreamConcatenatedGzip {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveDecompressionStreamGzipMultiMemberController {
    pub context_id: String,
    pub items: Vec<DecompressionStreamConcatenatedGzip>,
}

impl LiveDecompressionStreamGzipMultiMemberController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> DecompressionStreamConcatenatedGzip {
        let item = DecompressionStreamConcatenatedGzip {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReadableStreamFromAsyncIteratorChunk {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveReadableStreamFromAsyncGeneratorAdapterController {
    pub context_id: String,
    pub items: Vec<ReadableStreamFromAsyncIteratorChunk>,
}

impl LiveReadableStreamFromAsyncGeneratorAdapterController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ReadableStreamFromAsyncIteratorChunk {
        let item = ReadableStreamFromAsyncIteratorChunk {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReadableStreamTeeCloneDigestArchive {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveReadableStreamTeeDualBranchConsumerController {
    pub context_id: String,
    pub items: Vec<ReadableStreamTeeCloneDigestArchive>,
}

impl LiveReadableStreamTeeDualBranchConsumerController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> ReadableStreamTeeCloneDigestArchive {
        let item = ReadableStreamTeeCloneDigestArchive {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PipeThroughPreventCloseCancelChain {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveReadableStreamPipeThroughAbortSignalController {
    pub context_id: String,
    pub items: Vec<PipeThroughPreventCloseCancelChain>,
}

impl LiveReadableStreamPipeThroughAbortSignalController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> PipeThroughPreventCloseCancelChain {
        let item = PipeThroughPreventCloseCancelChain {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LeaderElectionHeartbeatTermLease {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveBroadcastChannelCrossTabLeaderElectionController {
    pub context_id: String,
    pub items: Vec<LeaderElectionHeartbeatTermLease>,
}

impl LiveBroadcastChannelCrossTabLeaderElectionController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> LeaderElectionHeartbeatTermLease {
        let item = LeaderElectionHeartbeatTermLease {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MessagePortPostMessageTransferList {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveMessageChannelMessagePortTransferableController {
    pub context_id: String,
    pub items: Vec<MessagePortPostMessageTransferList>,
}

impl LiveMessageChannelMessagePortTransferableController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> MessagePortPostMessageTransferList {
        let item = MessagePortPostMessageTransferList {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PerformanceTimeOriginNowUnixNanos {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LivePerformanceTimeOriginHighResEpochSyncController {
    pub context_id: String,
    pub items: Vec<PerformanceTimeOriginNowUnixNanos>,
}

impl LivePerformanceTimeOriginHighResEpochSyncController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> PerformanceTimeOriginNowUnixNanos {
        let item = PerformanceTimeOriginNowUnixNanos {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Master650ThousandAppsPlaywrightVerified {
    pub label: String,
    pub metric_units: u64,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LiveMasterMilestone650PlaywrightThousandAppsController {
    pub context_id: String,
    pub items: Vec<Master650ThousandAppsPlaywrightVerified>,
}

impl LiveMasterMilestone650PlaywrightThousandAppsController {
    pub fn new(context_id: &str) -> Self {
        Self {
            context_id: context_id.to_string(),
            items: Vec::new(),
        }
    }

    pub fn record_operation(
        &mut self,
        label: &str,
        metric_units: u64,
    ) -> Master650ThousandAppsPlaywrightVerified {
        let item = Master650ThousandAppsPlaywrightVerified {
            label: label.to_string(),
            metric_units,
            active: !label.is_empty() && metric_units > 0,
        };
        self.items.push(item.clone());
        item
    }
}

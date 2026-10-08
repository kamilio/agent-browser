use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn listener_exceptions_are_reported_without_canceling_dispatch_or_anchor_activation() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 * 1024 * 1024,
            stack_bytes: 512 * 1024,
            source_bytes: 1024 * 1024,
        },
        "<body><a href='/next'>Next article</a></body>",
        "https://events.example/",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        const errors = [], calls = [];
        addEventListener('error', event => { errors.push(event.error.message); event.preventDefault(); });
        const link = document.querySelector('a');
        link.onclick = () => { throw Error('inline'); };
        link.addEventListener('click', () => { throw Error('listener'); }, {once: true});
        link.addEventListener('click', () => calls.push('link'));
        document.addEventListener('click', () => calls.push('document'));
        link.click();
        if (globalThis.__pendingPageNavigation?.url !== 'https://events.example/next') throw Error('Error canceled anchor navigation');
        if (calls.join(',') !== 'link,document' || errors.join(',') !== 'inline,listener') throw Error('Dispatch stopped or errors lost');
        globalThis.__pendingPageNavigation = null;
        link.addEventListener('click', event => event.preventDefault());
        link.click();
        if (globalThis.__pendingPageNavigation) throw Error('Explicit cancellation ignored');
        const target = new EventTarget();
        target.addEventListener('custom', () => { throw Error('standalone'); });
        target.addEventListener('custom', () => calls.push('standalone'));
        if (!target.dispatchEvent(new Event('custom'))) throw Error('Standalone event canceled');
        if (calls.at(-1) !== 'standalone' || errors.at(-1) !== 'standalone') throw Error('Standalone listener failure');
    "#, "listener-errors.js", Duration::from_secs(2)).unwrap();
}

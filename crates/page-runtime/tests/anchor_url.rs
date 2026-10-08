use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn anchor_search_mutations_update_href_without_navigating() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 * 1024 * 1024,
            stack_bytes: 512 * 1024,
            source_bytes: 1024 * 1024,
        },
        "<body></body>",
        "https://links.example/current",
        None,
    )
    .unwrap();
    page.evaluate(
        r#"
        for (const tag of ['a', 'area']) {
            const link = document.createElement(tag);
            link.href = '/news/?topic=science&_pjax=main#latest';
            link.search = link.search.replace(/([?&])(_pjax|_)=[^&]*/g, '');
            if (link.href !== 'https://links.example/news/?topic=science#latest')
                throw Error('Internal request parameter persisted: ' + link.href);
            link.search = '';
            if (link.href !== 'https://links.example/news/#latest') throw Error('Query not cleared');
            link.search = 'page=2';
            if (link.getAttribute('href') !== 'https://links.example/news/?page=2#latest')
                throw Error('Updated query not reflected to href');
            link.href = '';
            link.search = '?page=3';
            if (link.href !== 'https://links.example/current?page=3') throw Error('Empty href not resolved');
            link.removeAttribute('href');
            link.search = '?ignored';
            if (link.hasAttribute('href')) throw Error('Missing href unexpectedly created');
        }
        if (location.href !== 'https://links.example/current' || globalThis.__pendingPageNavigation)
            throw Error('Anchor URL editing navigated the document');
        "#,
        "anchor-search.js",
        Duration::from_secs(2),
    )
    .unwrap();
}

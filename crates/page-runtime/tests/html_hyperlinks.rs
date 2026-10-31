use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn relative_hyperlinks_follow_the_first_eligible_base_in_tree_order() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html(
        Limits { memory_bytes: 32 << 20, stack_bytes: 1 << 20, source_bytes: 1 << 20 },
        r##"<head><base href="/one/"><base href="/two/"></head><body><area href="#part"><img src="icon.png"></body>"##,
        "https://site.test/doc",
        None,
        timeout,
    )
    .unwrap();
    page.evaluate(
        r#"
        const [first, second] = document.querySelectorAll('base');
        const area = document.querySelector('area');
        if (area.href !== 'https://site.test/one/#part') throw Error(area.href);
        first.remove();
        if (document.querySelector('img').src !== 'https://site.test/two/icon.png')
            throw Error('image base');
        area.click();
        if (__pendingPageNavigation.url !== 'https://site.test/two/#part') throw Error('area navigation');
        second.href = 'javascript:void(0)';
        if (area.href !== 'https://site.test/doc#part') throw Error(area.href);
        second.removeAttribute('href');
        second.setAttributeNS('urn:example', 'href', '/wrong/');
        if (area.baseURI !== document.URL) throw Error(area.baseURI);
        area.pathname = '/next';
        if (area.getAttribute('href') !== 'https://site.test/next#part') throw Error(area.href);
        "#,
        "hyperlinks.js",
        timeout,
    )
    .unwrap();
}

use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn live_page_keeps_script_created_nodes_when_ssr_controls_are_removed() {
    let mut page = PageRuntime::load_html_with_setup(
        Limits {
            memory_bytes: 32 * 1024 * 1024,
            stack_bytes: 512 * 1024,
            source_bytes: 1024 * 1024,
        },
        r#"<body><a href="/old">Server link</a><script>
            globalThis.oldLink = document.querySelector('a');
            globalThis.content = document.createElement('main');
            content.textContent = 'Client content';
            document.body.replaceChildren(content);
            content.addEventListener('click', () => content.textContent = 'Clicked');
        </script></body>"#,
        "https://identity.example/",
        None,
        Duration::from_secs(2),
        |page| page.set_live_socket_enabled(true),
    )
    .unwrap();
    page.evaluate(
        r#"
        if (content.textContent !== 'Client content') throw Error('Lost client node');
        if (document.querySelector('main') !== content) throw Error('Lost node identity');
        if (document.querySelector('a')) throw Error('Restored removed server controls');
        if (oldLink.isConnected || oldLink.textContent !== 'Server link') throw Error('Lost detached node');
        content.click();
        if (content.textContent !== 'Clicked') throw Error('Lost event handler');
        "#,
        "verify-identity.js",
        Duration::from_secs(2),
    )
    .unwrap();
}

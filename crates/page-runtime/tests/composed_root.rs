use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;
#[test]
fn detached_links_host_property_is_not_a_shadow_host() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 2 << 20,
        },
        "<body><div id='host'></div></body>",
        "https://login.example/",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        for (const tag of ['a','area']) {
            const link=document.createElement(tag);link.href='https://login.example/path';
            if(link.getRootNode({composed:true})!==link)throw Error('detached URL host mistaken for shadow host');
            document.body.append(link);
            if(link.getRootNode({composed:true})!==document)throw Error('connected root');
        }
        const fragment=document.createDocumentFragment();fragment.host=document.body;
        if(fragment.getRootNode({composed:true})!==fragment)throw Error('arbitrary host property');
        const host=document.getElementById('host'), shadow=host.attachShadow({mode:'open'});
        if(shadow.getRootNode()!==shadow || shadow.getRootNode({composed:true})!==document)throw Error('shadow root');
    "#, "jquery-root.js",Duration::from_secs(2)).unwrap();
}

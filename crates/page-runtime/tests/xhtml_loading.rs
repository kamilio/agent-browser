use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn xhtml_loads_linked_css_and_orders_classic_deferred_and_module_scripts() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_document_with_setup(
        Limits { memory_bytes: 32 << 20, stack_bytes: 1 << 20, source_bytes: 2 << 20 },
        r#"<html xmlns="http://www.w3.org/1999/xhtml"><head>
        <link rel="stylesheet" href="/style.css"/></head><body><div>Styled</div>
        <script><![CDATA[globalThis.events = [getComputedStyle(document.querySelector('div')).color]]]></script>
        <script defer="defer" src="/deferred.js"/>
        <script src="/classic.js"/>
        <script xmlns="urn:unrelated">events.push('wrong-namespace')</script>
        <script type="module">import value from '/value.js'; events.push(value)</script>
        </body></html>"#,
        "https://xhtml.example/", "application/xhtml+xml", None, timeout,
        |page| {
            for (path, mime, body) in [
                ("/style.css", "text/css", "div{color:green}"),
                ("/classic.js", "text/javascript", "events.push('classic')"),
                ("/deferred.js", "text/javascript", "events.push('deferred')"),
                ("/value.js", "text/javascript", "export default 'module'"),
            ] {
                page.register_virtual_response_with_headers(path, 200,
                    vec![("content-type".into(), mime.into())], body.as_bytes())?;
            }
            Ok(())
        },
    ).unwrap();
    assert_eq!(
        page.evaluate_to_string("events.join('|')", "result.js", timeout)
            .unwrap(),
        "rgb(0, 128, 0)|classic|deferred|module"
    );
}

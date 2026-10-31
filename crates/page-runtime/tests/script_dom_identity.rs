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

#[test]
fn script_async_tracks_preparation_and_the_null_namespace_attribute() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html(
        Limits {
            memory_bytes: 32 * 1024 * 1024,
            stack_bytes: 512 * 1024,
            source_bytes: 1024 * 1024,
        },
        "<body><script id=empty></script><script id=prepared>void 0</script>\
         <script id=data type=text/plain>data</script><script id=explicit async></script>",
        "https://example.test/",
        None,
        timeout,
    )
    .unwrap();
    page.evaluate(
        r#"
        function check(value, label) { if (!value) throw Error(label); }
        const byId = id => document.getElementById(id);
        check(byId('empty').async === true, 'empty parser script');
        check(byId('data').async === true, 'parser data block');
        check(byId('prepared').async === false, 'prepared parser script');
        byId('explicit').removeAttribute('async');
        check(byId('explicit').async === false, 'removed parser attribute');
        const s = document.createElement('script');
        check(s instanceof HTMLScriptElement && s.async && !s.hasAttribute('async'), 'fresh script');
        const observer = new MutationObserver(() => {});
        observer.observe(s, {attributes: true, attributeOldValue: true});
        s.async = false;
        check(s.async === false && !observer.takeRecords().length, 'flag is not an attribute');
        check(s.cloneNode(false).async === true, 'clone starts with its own flag');
        s.setAttributeNS('urn:example', 'async', 'foreign');
        check(s.async === false, 'namespaced attribute');
        s.async = true;
        check(s.async && s.getAttributeNS(null, 'async') === '', 'reflected attribute added');
        s.setAttributeNS(null, 'async', 'old');
        s.async = true;
        check(s.getAttributeNS(null, 'async') === '', 'boolean setter clears attribute value');
        s.async = false;
        check(!s.async && s.getAttributeNS('urn:example', 'async') === 'foreign', 'attribute removed');
        const container = document.createElement('div');
        container.innerHTML = '<script><\/script>';
        check(container.firstChild.async === false, 'ordinary fragment parser');
        const fragment = document.createRange().createContextualFragment('<script><\/script><script async><\/script>');
        check(fragment.firstChild.async === true, 'Range fragment parser');
        fragment.lastChild.removeAttribute('async');
        check(fragment.lastChild.async === false, 'explicit Range async removed');
        check(!(document.createElementNS('http://www.w3.org/2000/svg', 'script') instanceof HTMLScriptElement), 'SVG script');
        "#,
        "script-async.js",
        timeout,
    )
    .unwrap();
}

#[test]
fn unsupported_script_languages_do_not_request_external_sources() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        r#"<script language="javascript " src="/parser.js"></script>
           <script type="" language="unsupported">
             const script = document.createElement("script");
             script.setAttribute("language", "not-javascript");
             script.src = "/inserted.js";
             document.head.appendChild(script);
             globalThis.inserted = script.isConnected;
           </script>"#,
        "https://example.test/",
        None,
        timeout,
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("String(inserted)", "result.js", timeout)
            .unwrap(),
        "true"
    );
    assert!(page.first_missing_offline_resource().unwrap().is_none());
}

#[test]
fn skipped_classic_scripts_cannot_be_restarted() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        r#"<body><script nomodule src="/parser.js"></script><script>
            globalThis.runs = 0;
            for (const external of [true, false]) {
                const s = document.createElement('script');
                s.noModule = true;
                if (external) s.src = '/inserted.js'; else s.text = 'runs++';
                document.body.append(s);
                s.remove();
                s.noModule = false;
                document.body.append(s);
            }
            const empty = document.createElement('script');
            empty.noModule = true;
            document.body.append(empty);
            empty.noModule = false;
            empty.setAttributeNS('urn:example', 'nomodule', '');
            if (empty.noModule) throw Error('foreign nomodule reflected');
            empty.text = 'runs++';
        </script>"#,
        "https://example.test/",
        None,
        timeout,
    )
    .unwrap();
    page.advance_timers(Duration::ZERO, timeout).unwrap();
    assert_eq!(
        page.evaluate_to_string("runs", "result.js", timeout)
            .unwrap(),
        "1"
    );
    assert!(page.first_missing_offline_resource().unwrap().is_none());
}

#[test]
fn parser_prepares_only_completed_scripts_in_end_tag_order() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html_with_setup(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        r#"<body><script>order.push('html')</script>
           <svg><script>order.push('outer')<script>order.push('inner')</script></script>
             <script href="/preferred.js" xlink:href="/ignored.js"/>
             <script xlink:href="/legacy.js"></script>
           </svg>
           <math><script>order.push('math')</script></math>
           <template><script src="/inert.js"></script></template>
           <script id="open" src="/never.js">still in the DOM"#,
        "https://example.test/",
        None,
        timeout,
        |page| {
            page.register_module("/preferred.js", "order.push('preferred')")?;
            page.register_module("/legacy.js", "order.push('legacy')")?;
            page.evaluate(
                "globalThis.order = []; const s = document.createElement('script');\
                 s.text = \"order.push('setup')\"; document.body.appendChild(s);",
                "setup.js",
                timeout,
            )
        },
    )
    .unwrap();
    page.evaluate(
        "const unfinished = document.getElementById('open');\
         if (unfinished.text !== 'still in the DOM') throw Error('lost text at EOF');\
         unfinished.removeAttribute('src'); unfinished.text = \"order.push('restarted')\";\
         document.body.appendChild(unfinished);",
        "check.js",
        timeout,
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("order.join(',')", "result.js", timeout)
            .unwrap(),
        "setup,html,inner,outer,preferred,legacy"
    );
    assert!(page.first_missing_offline_resource().unwrap().is_none());
}

#[test]
fn dynamic_svg_scripts_use_the_connected_element_and_its_effective_href_once() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html_with_setup(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        r#"<body><svg id="root"></svg><script>
            const svg = root.namespaceURI, xlink = 'http://www.w3.org/1999/xlink';
            const make = () => document.createElementNS(svg, 'script');
            globalThis.log = [];
            const inline = make();
            inline.setAttribute('nomodule', '');
            root.appendChild(inline);
            inline.textContent = "log.push(document.currentScript === inline)";
            root.appendChild(inline);
            const external = make(), href = external.href;
            external.setAttributeNS(xlink, 'p:href', '/old.js');
            href.baseVal = '/new.js';
            log.push(href === external.href && href.animVal === '/new.js' &&
                !external.hasAttributeNS(null, 'href') && external.getAttribute('p:href') === '/new.js');
            external.onload = e => log.push(e.isTrusted);
            root.appendChild(external);
            href.baseVal = '/ignored.js';
            root.appendChild(external.cloneNode(true));
            const foreign = document.createElementNS('urn:other', 'script');
            foreign.textContent = "log.push('foreign')";
            root.appendChild(foreign);
        </script></body>"#,
        "https://example.test/",
        None,
        timeout,
        |page| page.register_module("/new.js", "log.push(document.currentScript === external)"),
    )
    .unwrap();
    page.advance_timers(Duration::ZERO, timeout).unwrap();
    assert_eq!(
        page.evaluate_to_string("log.join(',')", "check.js", timeout)
            .unwrap(),
        "true,true,true,true"
    );
    assert!(page.first_missing_offline_resource().unwrap().is_none());
}

#[test]
fn inserted_modules_snapshot_the_base_and_source_and_finish_before_window_load() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html_with_setup(
        Limits { memory_bytes: 32 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        r#"<base href="/before/"><body><script>
            const events = [], base = document.querySelector('base');
            const s = document.createElementNS('http://www.w3.org/2000/svg', 'script');
            s.type = 'module';
            s.textContent = "import value from './dep.js'; events.push(value, import.meta.url, document.currentScript)";
            s.onload = () => events.push('unexpected inline load');
            document.body.append(s);
            s.remove();
            s.textContent = 'events.push("changed")';
            base.href = '/after/';
            document.body.append(s);
            queueMicrotask(() => events.push('microtask'));
            window.addEventListener('load', () => events.push('window'));
        </script>"#,
        "https://page.test/", None, timeout,
        |page| page.register_module("/before/dep.js", "export default 'original'"),
    ).unwrap();
    assert_eq!(
        page.evaluate_to_string("JSON.stringify(events)", "check.js", timeout)
            .unwrap(),
        r#"["microtask","original","https://page.test/before/",null,"window"]"#
    );
    assert!(page.first_missing_offline_resource().unwrap().is_none());
}

#[test]
fn inserted_module_roots_enforce_cors_mime_integrity_and_utf8() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<body>",
        "https://page.test/",
        None,
    )
    .unwrap();
    for (url, mime, cors) in [
        ("/utf.js", "text/javascript;charset=windows-1252", false),
        ("/bad.js", "text/plain", false),
        ("https://cdn.test/no.js", "text/javascript", false),
        ("https://cdn.test/yes.js", "text/javascript", true),
    ] {
        let mut headers = vec![("Content-Type".into(), mime.into())];
        if cors {
            headers.push(("Access-Control-Allow-Origin".into(), "*".into()));
        }
        page.register_virtual_response_with_headers(url, 200, headers, "events.push('é')")
            .unwrap();
    }
    page.evaluate(
        r#"
        const events = [];
        const add = (src, credentials, integrity) => {
            const s = document.createElement('script');
            s.type = 'module'; s.async = false;
            if (credentials) s.crossOrigin = credentials;
            if (integrity) s.integrity = integrity;
            s.src = src;
            s.onload = e => events.push(e.isTrusted ? 'load' : 'untrusted');
            s.onerror = e => events.push(e.isTrusted ? 'error' : 'untrusted');
            document.body.append(s);
        };
        add('/utf.js'); add('/bad.js'); add('https://cdn.test/no.js');
        add('https://cdn.test/yes.js','use-credentials');
        add('https://cdn.test/yes.js','anonymous');
        add('/utf.js','anonymous','sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=');
        add('/utf.js');
    "#,
        "prepare.js",
        timeout,
    )
    .unwrap();
    page.advance_timers(Duration::ZERO, timeout).unwrap();
    assert_eq!(
        page.evaluate_to_string("events.join(',')", "check.js", timeout)
            .unwrap(),
        "é,load,error,error,error,é,load,error,load"
    );
}

#[test]
fn module_elements_distinguish_static_fetch_failures_from_evaluation_rejections() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html_with_setup(
        Limits { memory_bytes: 32 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        r#"<body><script>
            const log = [];
            window.addEventListener('error', e => { if (e.error) log.push(e.error.name); });
            window.addEventListener('error', e => {
                if (e.target.id === 'capture') e.target.onerror = () => log.push('captured');
            }, true);
            function insert(src) {
                const s = document.createElement('script');
                s.type = 'module'; s.src = src;
                s.onload = () => log.push('load');
                s.onerror = e => log.push(e.isTrusted ? 'error' : 'untrusted');
                document.head.append(s);
            }
        </script>
        <script type="module" src="/entry.js" onload="log.push('wrong load')" onerror="log.push('entry error')"></script>
        <script type="module" onerror="log.push('inline error')">import 'data:text/plain,void%200';</script>
        <script id="capture" type="module">import 'data:text/plain,no';</script>
        <script type="module" src="/await.js" onload="log.push('await load')" onerror="log.push('wrong error')"></script>"#,
        "https://page.test/", None, timeout,
        |page| {
            page.register_module("/entry.js", "import './late.js'; log.push('ran')")?;
            page.register_module("/await.js", "await import('data:text/plain,bad')")
        },
    ).unwrap();
    page.register_module("/late.js", "").unwrap();
    page.evaluate("insert('/entry.js');", "retry.js", timeout)
        .unwrap();
    page.advance_timers(Duration::ZERO, timeout).unwrap();
    assert_eq!(
        page.evaluate_to_string("log.join(',')", "check.js", timeout)
            .unwrap(),
        "entry error,inline error,captured,TypeError,await load,ran,load"
    );
    assert_eq!(
        page.first_missing_offline_resource().unwrap().as_deref(),
        Some("https://page.test/late.js")
    );
}

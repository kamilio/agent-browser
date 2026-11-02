use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn frame_parsing_uses_the_response_type_and_keeps_xml_inert() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html_with_setup(
        Limits {memory_bytes: 32 << 20, stack_bytes: 1 << 20, source_bytes: 1 << 20},
        "<iframe id='xml' src='/xml.html'></iframe><iframe id='html' src='/html.xml'></iframe><iframe id='restricted' sandbox src='/restricted'></iframe><iframe id='external' src='https://other.test/external'></iframe>",
        "https://example.test/page", None, timeout, |page| {
            for (url, mime) in [("/xml.html", "application/example+xml; charset=utf-8"), ("/html.xml", "text/html"), ("/restricted", "text/xml"), ("https://other.test/external", "text/xml")] {
                let body = if mime == "text/html" { "<r></r>" } else { "<R xmlns='urn:test'><script>parent.window.ran = true</script></R>" };
                page.register_virtual_response_with_headers(url,200, vec![("Content-Type".into(), mime.into())], body)?;
            }
            Ok(())
        }
    ).unwrap();
    page.evaluate(r#"
        const frame = document.querySelector('#xml'), doc = frame.contentDocument;
        if (!(doc instanceof XMLDocument) || doc.contentType !== 'application/example+xml' ||
            doc.documentElement.namespaceURI !== 'urn:test' || doc.URL !== 'https://example.test/xml.html' ||
            doc.documentElement.ownerDocument !== doc || doc.defaultView !== frame.contentWindow ||
            doc.location.href !== doc.URL || doc.documentElement.baseURI !== doc.URL || window.ran)
            throw Error('XML frame metadata or script isolation');
        if (document.querySelector('#restricted').contentDocument || document.querySelector('#external').contentDocument)
            throw Error('exposed restricted XML frame');
        if (document.querySelector('#html').contentDocument.querySelector('r').namespaceURI !== 'http://www.w3.org/1999/xhtml')
            throw Error('file extension overrode MIME');
        const parsed = new DOMParser().parseFromString('<r/>','text/xml');
        const cdata = parsed.createCDATASection('<&');
        parsed.documentElement.appendChild(cdata);
        const copy = document.importNode(cdata, true);
        if (!(copy instanceof Text) || !(copy instanceof CDATASection) || copy.nodeType !== 4 || copy.nodeValue !== '<&' ||
            parsed.defaultView !== null || parsed.location !== null || parsed.URL !== document.URL)
            throw Error('CDATA clone or parsed document identity');
    "#, "parsed-documents.js",timeout).unwrap();
}

#[test]
fn parsed_and_active_documents_keep_their_noscript_parsing_modes() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<body><noscript><p>one</p></noscript></body>",
        "https://example.test/",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        const markup = '<p>two</p>';
        const active = document.querySelector('noscript');
        const inert = new DOMParser().parseFromString(document.body.outerHTML, 'text/html').body.firstChild;
        if (!(inert.firstChild instanceof HTMLParagraphElement) || active.firstChild.nodeType !== Node.TEXT_NODE)
            throw Error('document parser scripting mode');
        active.innerHTML = inert.innerHTML = markup;
        if (active.firstChild.data !== markup || inert.firstChild.textContent !== 'two')
            throw Error('fragment parser scripting mode');
        inert.textContent = '<p>';
        if (inert.innerHTML !== '&lt;p&gt;') throw Error('detached noscript serialization');
        const p = document.createElement('p');
        p.align = 'right';
        if (p.getAttribute('align') !== 'right') throw Error('align reflection');
    "#, "noscript-mode.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn head_template_keeps_its_scripts_and_nested_markup_inert() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<!doctype html><head><template id=t><section><script>globalThis.escaped=true</script><template><p>nested</p></template></section></template><title>after</title></head><body><b>page</b></body>",
        "https://example.test/", None, timeout,
    ).unwrap();
    page.evaluate(r#"
        const t = document.querySelector('#t'), f = t.content, owner = f.ownerDocument;
        if (!(t instanceof HTMLTemplateElement) || !(f instanceof DocumentFragment) ||
            f !== t.content || t.firstChild || document.querySelector('section') ||
            globalThis.escaped || document.head.lastElementChild.textContent !== 'after')
            throw Error('template escaped head insertion scope');
        const nested = f.querySelector('template');
        if (owner === document || owner.defaultView || owner.documentElement ||
            owner.createElement('DIV').localName !== 'div' ||
            nested.content.ownerDocument !== owner || nested.content.firstChild.ownerDocument !== owner)
            throw Error('wrong inert owner');
        const parsed = new DOMParser().parseFromString('<template><div>stuff</div></template>', 'text/html');
        const child = parsed.querySelector('template').content.firstChild;
        if (!child || child.ownerDocument === owner || child.ownerDocument === parsed)
            throw Error('parsed template shares wrong owner');
    "#, "template-head.js",timeout).unwrap();
}

#[test]
fn xml_markup_getters_follow_the_owner_document_and_require_well_formed_nodes() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<!doctype html><body></body>", "https://example.test/", None, timeout,
    ).unwrap();
    page.evaluate(r#"
        const xml = new DOMParser().parseFromString('<r xmlns="urn:example"><a/><a/></r>', 'application/xml');
        const r = xml.documentElement;
        if (r.innerHTML !== '<a xmlns="urn:example"/><a xmlns="urn:example"/>') throw Error(r.innerHTML);
        const t = xml.createElementNS('http://www.w3.org/1999/xhtml', 'template');
        t.content.appendChild(xml.createElement('mixed'));
        if (t.innerHTML !== '<mixed/>') throw Error(t.innerHTML);
        for (const n of [xml.createTextNode('\f'), xml.createTextNode('\ud800'), xml.createComment('a--b'),
                         xml.createProcessingInstruction('a:b', 'value')]) {
            r.appendChild(n);
            let name;
            try { r.innerHTML; } catch (e) { name = e.name; }
            if (name !== 'InvalidStateError') throw Error('accepted ill-formed node: ' + n.nodeName);
            new XMLSerializer().serializeToString(r);
            n.remove();
        }
        const br = document.createElement('br');
        xml.adoptNode(br);
        if (br.outerHTML !== '<br xmlns="http://www.w3.org/1999/xhtml" />') throw Error(br.outerHTML);
        document.adoptNode(br);
        if (br.outerHTML !== '<br>') throw Error(br.outerHTML);
    "#, "xml-markup.js", timeout).unwrap();
}

#[test]
fn html_frame_loads_observe_the_current_navigation_and_native_document() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html_with_setup(
        Limits { memory_bytes: 24 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<!doctype html><body></body>", "https://example.test/page", None, timeout, |page| {
            page.register_virtual_response_with_headers("https://other.test/x", 200,
                vec![("Content-Type".into(), "text/html".into())],
                "<script>parent.document.body.id='leaked'</script>")?;
            Ok(())
        },
    ).unwrap();
    page.evaluate(r#"
        const f = document.createElement('iframe'), seen = [];
        f.srcdoc = '<p>discarded</p>';
        if (f.contentDocument !== null) throw Error('detached frame loaded');
        f.onload = e => seen.push([e.target === f, f.contentDocument.body.textContent]);
        document.body.appendChild(f);
        const old = f.contentDocument;
        f.srcdoc = '<p>current</p><template><i>inert</i></template>';
        const d = f.contentWindow.document;
        if (d === old || d !== f.contentDocument || d.URL !== 'about:srcdoc' ||
            d.defaultView !== f.contentWindow || d.body.ownerDocument !== d ||
            d.querySelector('template').content.ownerDocument === d || seen.length)
            throw Error('frame identity or task ordering');
        const frag = document.createDocumentFragment(), section = document.createElement('section');
        const nested = document.createElement('iframe');
        nested.srcdoc = '<p>subtree</p>';
        nested.onload = () => seen.push(nested.contentDocument.body.textContent);
        section.appendChild(nested);
        frag.appendChild(section);
        document.body.appendChild(frag);
        const removed = document.createElement('iframe');
        removed.srcdoc = '<p>pending load</p>';
        removed.onload = () => seen.push('removed');
        document.body.appendChild(removed);
        removed.remove();
        const opaque = document.createElement('iframe');
        opaque.src = 'https://other.test/x';
        document.body.appendChild(opaque);
        if (opaque.contentDocument || document.body.id) throw Error('cross-origin HTML exposed');
        f.setAttribute('sandbox', '');
        if (f.contentDocument !== null) throw Error('opaque sandbox exposed cached document');
        f.removeAttribute('sandbox');
    "#, "frame-load.js", timeout).unwrap();
    page.advance_timers(Duration::from_millis(20), timeout).unwrap();
    page.evaluate(r#"
        if (JSON.stringify(seen) !== '[[true,"current"],"subtree"]') throw Error(JSON.stringify(seen));
    "#, "frame-events.js", timeout).unwrap();
}

#[test]
fn xhr_xml_decoding_errors_and_mime_overrides() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
        "",
        "http://xhr.test/page",
        None,
    )
    .unwrap();
    page.register_virtual_response_with_headers(
        "/xml",
        200,
        vec![("Content-Type".into(), "application/xml".into())],
        b"<?xml version='1.0' encoding='windows-1252'?><parsererror>\xe6\xa9\x9f</parsererror>",
    )
    .unwrap();
    page.evaluate(r#"
        const x = new XMLHttpRequest();
        x.open('GET','/xml',false); x.send();
        const doc = x.responseXML;
        if (doc.documentElement.textContent !== 'æ©Ÿ' || doc.characterSet !== 'windows-1252' ||
            doc !== x.responseXML || doc.defaultView !== null || doc.URL !== 'http://xhr.test/xml' ||
            !x.responseText.endsWith('æ©Ÿ</parsererror>')) throw Error('XML decoding or metadata');
        x.open('GET','data:text/xml,<r><a></r>',false); x.send();
        if (x.responseXML !== null) throw Error('malformed XML exposed');
        x.open('GET','data:text/html,<p>test</p>',false); x.send();
        if (x.responseXML !== null) throw Error('default response type parsed HTML');
        x.open('GET','/xml'); x.responseType='text'; x.send();
        const h = new XMLHttpRequest(); h.open('GET','/xml');
        h.overrideMimeType('text/html;charset=utf-8'); h.responseType='document'; h.send();
    "#, "xhr-document.js", timeout).unwrap();
    page.advance_timers(Duration::from_millis(10), timeout)
        .unwrap();
    page.evaluate(r#"
        if (!x.responseText.endsWith('機</parsererror>')) throw Error('explicit text sniffed XML');
        if (h.response !== h.responseXML || h.response.contentType !== 'text/html' ||
            h.response.body.textContent !== '機' || h.response.characterSet !== 'UTF-8') throw Error('HTML override');
    "#, "xhr-document-done.js",timeout).unwrap();
}

#[test]
fn frame_scripts_require_a_parser_end_tag_and_an_eligible_classic_body() {
    let timeout = Duration::from_secs(2);
    let frame = r#"<body><script>window.runs=['first']</script>
        <script type="text/plain">window.runs.push('data')</script>
        <script type="module">window.runs.push('wrong-realm module')</script>
        <script src="">window.runs.push('src fallback')</script>
        <script nomodule>window.runs.push('nomodule')</script>
        <script for="window" event="onclick">window.runs.push('handler')</script>
        <script for=" WindoW " event=" OnLoad() ">window.runs.push('load')</script>
        <template><script>window.runs.push('template')</script></template>
        <math><script>window.runs.push('math')</script></math>
        <svg><script>window.runs.push('svg')</script></svg>
        <script>window.runs.push('unclosed')"#;
    let mut page = PageRuntime::load_html_with_setup(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<body><iframe src='/frame'></iframe></body>",
        "https://example.test/page",
        None,
        timeout,
        |page| {
            page.register_virtual_response_with_headers(
                "/frame",
                200,
                vec![("Content-Type".into(), "text/html".into())],
                frame,
            )
        },
    )
    .unwrap();
    let script = format!(
        r#"
        Object.defineProperty(Object.prototype, 'scripts', {{configurable:true, get() {{ throw Error('inherited parser state'); }} }});
        try {{
            const sandboxed = document.createElement('iframe');
            sandboxed.setAttribute('sandbox','allow-same-origin');
            sandboxed.srcdoc='<script>parent.window.unexpected=true</script>';
            document.body.appendChild(sandboxed);
            if (!sandboxed.contentDocument || window.unexpected) throw Error('sandbox script');
        }} finally {{ delete Object.prototype.scripts; }}
        const urlFrame = document.querySelector('iframe');
        const srcdocFrame = document.createElement('iframe');
        srcdocFrame.srcdoc = {frame:?}; document.body.appendChild(srcdocFrame);
        for (const f of [urlFrame,srcdocFrame]) {{
            if (String(f.contentWindow.runs) !== 'first,load,svg') throw Error(String(f.contentWindow.runs));
        }}
    "#
    );
    page.evaluate(&script, "frame-scripts.js", timeout).unwrap();
    assert!(page.first_missing_offline_resource().unwrap().is_none());
}

#[test]
fn frame_inline_scripts_use_the_policy_of_their_document() {
    let timeout = Duration::from_secs(2);
    let frame = r#"<script>window.plain = true</script>
        <script nonce="parent">window.parentNonce = true</script>
        <script nonce="child">window.childNonce = true</script>"#;
    let mut page = PageRuntime::load_html_with_setup(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        r#"<script>
               const early = document.createElement('iframe');
               early.srcdoc = '<script>window.ran = true<\/script>';
               document.head.appendChild(early);
               window.beforePolicy = early.contentWindow.ran;
           </script>
           <meta http-equiv="Content-Security-Policy" content="script-src 'nonce-parent'">
           <body><iframe src="/child"></iframe>"#,
        "https://example.test/page",
        None,
        timeout,
        |page| {
            page.register_virtual_response_with_headers(
                "/child",
                200,
                vec![(
                    "Content-Security-Policy".into(),
                    "script-src 'nonce-child'".into(),
                )],
                frame,
            )
        },
    )
    .unwrap();
    page.evaluate(
        &format!(
            r#"
            function srcdoc(doc, html) {{
                const f = doc.createElement('iframe');
                f.srcdoc = html;
                doc.body.appendChild(f);
                return f.contentWindow;
            }}
            function check(w, expected) {{
                if (!w || w.plain || Boolean(w.parentNonce) !== (expected === 'parent') ||
                    Boolean(w.childNonce) !== (expected === 'child'))
                    throw Error('wrong frame policy: expected ' + expected);
            }}
            const html = {frame:?};
            if (!window.beforePolicy) throw Error('later parent meta blocked an earlier frame');
            const fetched = document.querySelector('iframe[src]').contentWindow;
            check(fetched, 'child');
            check(srcdoc(fetched.document, html), 'child');
            const local = srcdoc(document, html);
            check(local, 'parent');
            const tightened = srcdoc(document, html +
                '<meta http-equiv="Content-Security-Policy" content="script-src \'none\'">' +
                '<script nonce=parent>window.afterMeta = true</script>');
            check(tightened, 'parent');
            if (tightened.afterMeta) throw Error('script ran after restrictive frame meta');
            "#
        ),
        "frame-policy.js",
        timeout,
    )
    .unwrap();
}

#[test]
fn inline_script_hashes_match_exact_source_in_pages_and_frames() {
    let timeout = Duration::from_secs(2);
    let html = r#"<meta charset=utf-8>
        <meta http-equiv="Content-Security-Policy" content="script-src 'self' 'SHA384-3NMzV2447zyN7QKcY4KuLsrcpW57veWi7RyHztB5MuqNvOa2_F2YEnGDXN3fzPLw' 'sha512-_NRHrlMOCIopetC8QWjXycK0ujgHlYZrEUANTk5-cVoQsa3OwRgIIfjLfw8fYrTwQNtdIoT-0GpH_pPA_TtdVg==' 'nonce-start'">
        <script>window.hits = (window.hits || 0) + 1; // µ</script>
        <script> window.hits = (window.hits || 0) + 1; // µ</script>
        <script type=module>window.hits = (window.hits || 0) + 1; // µ</script>
        <script type=module> window.hits = (window.hits || 0) + 1; // µ</script>
        <script type=importmap>{"imports":{"ok":"/ok.js"}}</script>
        <script type=importmap>{"imports":{"bad":"/bad.js"}}</script>
        <script type=module nonce=start>
            import 'ok';
            try { import.meta.resolve('bad'); } catch (error) { window.rejectedMap = error instanceof TypeError; }
        </script>
        <body><iframe srcdoc="<script>window.hits = (window.hits || 0) + 1; // µ</script><script> window.hits = (window.hits || 0) + 1; // µ</script>"></iframe>"#;
    let mut page = PageRuntime::load_html_with_setup(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        html,
        "https://example.test/",
        None,
        timeout,
        |page| page.register_module("/ok.js", "window.loaded = true"),
    )
    .unwrap();
    page.evaluate(r#"
        for (const text of ["window.hits = (window.hits || 0) + 1; // µ", " window.hits = (window.hits || 0) + 1; // µ"]) {
            const script = document.createElement('script');
            script.text = text;
            document.body.appendChild(script);
        }
        if (window.hits !== 3 || document.querySelector('iframe').contentWindow.hits !== 1 ||
            !window.loaded || !window.rejectedMap) throw Error("incorrect script or import map authorization");
    "#, "verify.js", timeout).unwrap();
}

#[test]
fn blocked_scripts_queue_one_violation_per_policy_in_the_originating_document() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html(
        Limits { memory_bytes: 32 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        r#"<meta http-equiv=Content-Security-Policy content="script-src 'nonce-ok' 'report-sample'">
           <meta http-equiv=Content-Security-Policy content="default-src 'nonce-ok'"><body>"#,
        "https://example.test/page#private", None, timeout,
    ).unwrap();
    page.evaluate(r#"
        const observed = [], topEvents = [];
        document.addEventListener('securitypolicyviolation', e => topEvents.push(e));
        const f = document.body.appendChild(document.createElement('iframe'));
        f.srcdoc = '<script>window.blocked = true;</script>';
        const d = f.contentDocument, w = f.contentWindow, script = d.querySelector('script');
        w.addEventListener('securitypolicyviolation', e => observed.push([e, e.currentTarget]), {capture:true, once:true});
        d.addEventListener('securitypolicyviolation', e => observed.push([e, e.currentTarget]));
        w.onsecuritypolicyviolation = e => observed.push([e, e.currentTarget]);
        script.remove();
        const topScript = document.createElement('script');
        topScript.text = 'throw Error("blocked");' + 'x'.repeat(80);
        document.body.appendChild(topScript);
        if (w.blocked || observed.length || topEvents.length) throw Error('violation delivered synchronously');
    "#, "listen.js", timeout).unwrap();
    page.advance_timers(Duration::from_millis(10), timeout).unwrap();
    page.evaluate(r#"
        if (observed.length !== 5 || observed.some(([e, t], i) =>
            !(e instanceof w.SecurityPolicyViolationEvent) || !e.isTrusted || !e.bubbles || !e.composed ||
            e.cancelable || e.target !== d || e.blockedURI !== 'inline' ||
            t !== [w,d,w,d,w][i])) throw Error('wrong frame target or propagation');
        if (observed[0][0].sample !== 'window.blocked = true;' || observed[3][0].sample !== '' ||
            observed[0][0].originalPolicy !== "script-src 'nonce-ok' 'report-sample'" ||
            observed[3][0].originalPolicy !== "default-src 'nonce-ok'") throw Error('wrong per-policy data');
        if (topEvents.length !== 2 || topEvents[0].documentURI !== 'https://example.test/page' ||
            topEvents[0].sourceFile !== topEvents[0].documentURI || topEvents[0].target !== topScript ||
            topEvents[0].sample !== topScript.text.slice(0,40) || topEvents[1].sample) throw Error('top event');
    "#, "check.js", timeout).unwrap();
}

#[test]
fn zero_delay_intervals_keep_registration_order_across_windows_and_handler_types() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 24 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<iframe></iframe>",
        "https://example.test/",
        None,
    )
    .unwrap();
    page.evaluate(
        r#"
        const log = [], f = document.querySelector('iframe').contentWindow;
        const a = setInterval("log.push('string'); clearInterval(a)", -1);
        const b = f.setInterval(() => { log.push('frame'); f.clearInterval(b); });
        setTimeout(() => log.push('timeout'), 0);
        const c = setInterval(() => { log.push('interval'); clearInterval(c); }, 0);
        "#,
        "schedule.js",
        timeout,
    ).unwrap();
    page.advance_timers(Duration::ZERO, timeout).unwrap();
    page.evaluate(
        "if (log.join() !== 'string,frame,timeout,interval') throw Error(log)",
        "check.js",
        timeout,
    ).unwrap();
}

#[test]
fn callable_timers_belong_to_the_active_frame_window() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 24 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<body><iframe></iframe><iframe></iframe>",
        "https://example.test/",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        const [first, second] = document.querySelectorAll('iframe');
        const a = first.contentWindow, b = second.contentWindow, log = [];
        const nested = a.document.createElement('iframe');
        a.document.body.appendChild(nested);
        const child = nested.contentWindow, fail = () => log.push('discarded');
        if (typeof window.__agentBrowserRunTimer !== 'undefined') throw Error('timer dispatch exposed');
        const wait = b.setTimeout;
        const handle = wait(function (arg) { log.push(this === b ? arg : 'wrong receiver'); }, 0, 'kept');
        a.clearInterval(handle); clearTimeout(handle);
        const topHandle = setTimeout(() => log.push('top'), 0);
        b.clearTimeout(topHandle);
        const interval = b.setInterval(function () { log.push(this === b ? 'interval' : 'wrong receiver'); b.clearTimeout(interval); }, 1);
        const canceled = b.setInterval(fail, 1);
        const cancel = b.clearTimeout;
        cancel(canceled);
        a.setTimeout(fail, 1); child.setInterval(fail, 1);
        first.remove();
        for (let i = 0; i < 1200; i++) {
            if (!(a.setTimeout(fail, 0) > 0) || !(child.setInterval(fail, 1) > 0)) throw Error('missing handle');
        }
        document.body.appendChild(first);
        const fresh = first.contentWindow;
        if (fresh === a) throw Error('reused discarded window');
        fresh.setTimeout(fail, 1);
        const box = document.body.appendChild(document.createElement('div'));
        box.appendChild(first);
        if (first.contentWindow === fresh) throw Error('moved iframe retained a timer owner');
        first.contentWindow.setTimeout(fail, 1);
        for (let i = 0; i < 700; i++) first.contentWindow.setTimeout(fail, 60000);
        box.textContent = 'removed';
        for (let i = 0; i < 700; i++) b.setTimeout(() => {}, 60000);
        box.appendChild(first);
        first.srcdoc = '<body>replacement';
        first.contentWindow.setTimeout(function(){ log.push(this === first.contentWindow ? 'fresh' : 'wrong receiver'); }, 2);
    "#, "timer-owners.js", timeout).unwrap();
    page.advance_timers(Duration::from_millis(20), timeout)
        .unwrap();
    page.evaluate(
        "if(log.join() !== 'kept,top,interval,fresh') throw Error(log)",
        "check.js",
        timeout,
    )
    .unwrap();
}

#[test]
fn current_window_javascript_urls_run_as_tasks_with_the_active_policy() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<base target='_blank'><body><a></a><iframe></iframe>",
        "https://example.test/page",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        const log = [], main = document, a = document.querySelector('a');
        a.href = "javascript:log.push('wrong window')";
        a.getAttribute = () => '_self';
        a.click();
        a.target = '_self';
        a.href = "javascript:var globalBinding = '%00%25+%E2%82%AC%FF?#'; log.push(globalBinding)";
        a.click();
        location.replace("javascript:log.push(this === window && document === main)");
        const f = document.querySelector('iframe'), child = f.contentDocument.createElement('a');
        child.target = '_self'; child.href = "javascript:log.push('wrong document')"; child.click();
        if (log.length || location.href !== 'https://example.test/page' || globalThis.__pendingPageNavigation)
            throw Error('navigation was synchronous or changed location');
    "#, "start.js", timeout).unwrap();
    page.advance_timers(Duration::from_millis(1), timeout)
        .unwrap();
    page.evaluate(r#"
        if (log.length !== 2 || globalThis.globalBinding !== '\0%+€�?#' || log[1] !== true) throw Error(JSON.stringify(log));
        const seen = [];
        document.addEventListener('securitypolicyviolation', e => seen.push(e));
        location.href = "javascript:log.push('policy changed')";
    "#, "https://example.test/registration.js", timeout).unwrap();
    page.set_csp_header("script-src 'none' 'report-sample'")
        .unwrap();
    page.advance_timers(Duration::from_millis(1), timeout)
        .unwrap();
    page.evaluate(r#"
        if (log.length !== 2 || seen.length !== 1 || seen[0].sourceFile !== 'https://example.test/registration.js' ||
            seen[0].sample !== "javascript:log.push('policy changed')") throw Error('policy at dispatch');
    "#, "check.js", timeout).unwrap();
}

#[test]
fn javascript_navigation_is_canceled_by_document_open_and_respects_script_restrictions() {
    let timeout = Duration::from_secs(2);
    for policy in [
        "",
        "sandbox allow-same-origin",
        "require-trusted-types-for 'script'",
    ] {
        let mut page = PageRuntime::from_html(
            Limits {
                memory_bytes: 24 << 20,
                stack_bytes: 512 << 10,
                source_bytes: 1 << 20,
            },
            "<body>",
            "https://example.test/",
            None,
        )
        .unwrap();
        page.set_csp_header(policy).unwrap();
        page.evaluate(
            "location.href = 'javascript:window.ran = true'",
            "start.js",
            timeout,
        )
        .unwrap();
        if policy.is_empty() {
            page.evaluate(
                "document.open();document.write('<body>replacement');document.close()",
                "replace.js",
                timeout,
            )
            .unwrap();
        }
        page.advance_timers(Duration::from_millis(1), timeout)
            .unwrap();
        page.evaluate(
            "if(window.ran) throw Error('unexpected execution')",
            "check.js",
            timeout,
        )
        .unwrap();
    }
}

#[test]
fn navigation_uses_parsed_urls_before_queuing_side_effects() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 32 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<base href='/assets/'><body><a></a>", "https://example.test/page", None,
    ).unwrap();
    page.set_csp_header("script-src 'none' 'report-sample'").unwrap();
    page.evaluate(r#"
        const a = document.querySelector('a'), samples = [];
        document.addEventListener('securitypolicyviolation', e => samples.push(e.sample));
        a.href = 'javascript://bad:port/test'; a.click();
        try { open(a.href); throw Error('accepted invalid URL') }
        catch (e) { if (!(e instanceof DOMException) || e.name !== 'SyntaxError') throw e; }
        if (globalThis.__cdpOpenedWindowsQueue?.length || globalThis.__pendingPageNavigation)
            throw Error('invalid input queued navigation');
        a.href = 'javascript:void 0;//file.pdf';
        Object.defineProperty(a, 'href', {get(){throw Error('read script-defined href')}});
        a.click();
        if (globalThis.__cdpDownloadsQueue?.length) throw Error('queued a download');
        if (open('child').location.href !== 'https://example.test/assets/child') throw Error('wrong base');
    "#, "navigate.js", timeout).unwrap();
    page.advance_timers(Duration::from_millis(5), timeout).unwrap();
    page.evaluate("if (samples.join() !== 'javascript:void 0;//file.pdf') throw Error(samples)",
                  "check.js", timeout).unwrap();
}

#[test]
fn javascript_navigation_reports_in_the_initiator_and_retains_the_active_document() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html_with_setup(
        Limits { memory_bytes: 32 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<body><iframe id='f' src='/child'></iframe><iframe id='opaque' src='https://other.test/child'></iframe>",
        "https://example.test/page", None, timeout, |page| {
            page.register_virtual_response_with_headers("/child", 200,
                vec![("Content-Type".into(), "text/html".into()), ("Content-Security-Policy".into(), "script-src 'none'".into())],
                "<body>original</body>")
        }
    ).unwrap();
    // This is the upstream hash for "javascript:navigated();". A matching hash
    // without 'unsafe-hashes' cannot authorize URL navigation.
    page.set_csp_header("script-src-elem 'unsafe-hashes' 'sha256-l0Wxf12cHMZT6UQ2zsQ7AcFSb6Y198d37Ki8zWITecM=', default-src 'sha256-l0Wxf12cHMZT6UQ2zsQ7AcFSb6Y198d37Ki8zWITecM=' 'report-sample'").unwrap();
    page.evaluate(
        r#"
        const f = document.getElementById('f'), old = f.contentDocument;
        const opaque = document.getElementById('opaque'), seen = [], wrong = [];
        document.addEventListener('securitypolicyviolation', e => seen.push(e));
        old.addEventListener('securitypolicyviolation', e => wrong.push(e));
        const url = 'javascript:navigated();';
        const initial = document.createElement('iframe');
        initial.src = url;
        document.body.appendChild(initial);
        if (initial.contentDocument.URL !== 'about:blank') throw Error('initial document replaced');
        f.src = 'JaVa\nScRiPt:navigated();';
        f.src = url;
        if (old !== f.contentDocument || f.contentWindow.document !== old ||
            old.body.textContent !== 'original' || old.URL !== 'https://example.test/child')
            throw Error('blocked navigation replaced the active child');
        opaque.src = url;
        if (opaque.contentDocument !== null || opaque.contentWindow !== null)
            throw Error('an opaque target became readable');
        const a = document.createElement('a'); a.href = url;
        a.addEventListener('click', e => e.preventDefault());
        document.body.appendChild(a); a.click();
        location.assign(url);
        if (seen.length || location.href !== 'https://example.test/page')
            throw Error('synchronous event or location change');
    "#,
        "https://example.test/nav.js?private",
        timeout,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(5), timeout)
        .unwrap();
    page.evaluate(r#"
        if (wrong.length || seen.length !== 4 || seen.some((e, i) => !e.isTrusted ||
            e.target !== (i === 0 ? initial : i < 3 ? f : document) || e.blockedURI !== 'inline' ||
            e.effectiveDirective !== 'script-src-elem' || !e.originalPolicy.startsWith('default-src') ||
            e.sample !== url || e.documentURI !== document.URL ||
            e.sourceFile !== 'https://example.test/nav.js' || e.lineNumber <= 0))
            throw Error('incorrect navigation reports: '+JSON.stringify(seen.map(e=>[e.sample,e.sourceFile,e.lineNumber])));
    "#, "check.js", timeout).unwrap();
}

#[test]
fn string_timers_check_policy_at_registration_and_run_as_global_scripts() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<body>",
        "https://example.test/page",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        const frame = document.createElement('iframe');
        frame.srcdoc = `<meta http-equiv="Content-Security-Policy" content="script-src 'report-sample'">`;
        document.body.appendChild(frame);
        const frameEvents = [];
        frame.contentDocument.addEventListener('securitypolicyviolation', e => frameEvents.push(e));
        const frameTimer = frame.contentWindow.setTimeout;
        if (frameTimer('globalThis.frameTimerFired = true') !== 0) throw Error('wrong timer realm');
        const workerScript = "const later = setTimeout; try { later('globalThis.workerTimerFired = true'); } catch {}";
        const worker = new Worker(URL.createObjectURL(new Blob([workerScript], {type:'text/javascript'})));
        const seen = [], errors = [];
        addEventListener('securitypolicyviolation', e => seen.push(e));
        addEventListener('error', e => { errors.push(e.error); e.preventDefault(); });
        let ticks = 0;
        (function() {
            const privateLocal = 1;
            setTimeout("let timerLexical = 23; var scope = typeof privateLocal; globalThis.timerThis = this");
        })();
        const interval = setInterval("if (++ticks === 20) clearTimeout(interval)", 1);
        const canceled = setTimeout("globalThis.unexpected = true");
        clearInterval(canceled);
        setTimeout("if (");
        if (errors.length) throw Error('parsed a timer before dispatch');
    "#, "setup.js", timeout).unwrap();
    page.set_csp_header("script-src 'report-sample', default-src 'none'")
        .unwrap();
    page.evaluate(
        r#"
        if (setTimeout("unexpected = true") !== 0 || seen.length !== 0)
            throw Error('blocked timer or synchronous report');
        setTimeout(() => { globalThis.allowed = true; });
    "#,
        "https://example.test/schedule.js?secret",
        timeout,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(100), timeout)
        .unwrap();
    page.evaluate(r#"
        if (ticks !== 20 || timerLexical !== 23 || scope !== 'undefined' ||
            timerThis !== globalThis || globalThis.frameTimerFired || globalThis.workerTimerFired ||
            globalThis.unexpected || !allowed ||
            errors.length !== 1 || !(errors[0] instanceof SyntaxError))
            throw Error('timer approval, global scope, cancellation or asynchronous parse');
        if (frameEvents.length !== 1 || frameEvents[0].target !== frame.contentDocument ||
            frameEvents[0].sample !== 'globalThis.frameTimerFired = true') throw Error('frame report');
        if (seen.length !== 2 || seen[0].sample !== 'unexpected = true' || seen[1].sample !== '' ||
            seen.some(e => e.target !== document || e.blockedURI !== 'eval' ||
              e.effectiveDirective !== 'script-src' || e.lineNumber !== 2 ||
              e.sourceFile !== 'https://example.test/schedule.js'))
            throw Error('incorrect timer reports: ' + JSON.stringify(seen.map(e=>[e.sample,e.sourceFile,e.lineNumber])));
    "#, "check.js", timeout).unwrap();
}

#[test]
fn eval_checks_current_policy_without_replacing_the_intrinsic() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html_with_setup(
        Limits { memory_bytes: 32 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        r#"<script nonce="n">
            const saved = eval, seen = [], before = (() => { const x = 17; return eval('x') })();
            document.addEventListener('securitypolicyviolation', e => seen.push(e));
        </script>
        <meta http-equiv="Content-Security-Policy" content="default-src 'nonce-n' 'report-sample'">
        <script nonce="n">try { eval('globalThis.leaked = true') } catch (e) { globalThis.first = e }</script>"#,
        "https://example.test/doc", None, timeout,
        |page| page.set_csp_header("script-src 'nonce-n' 'unsafe-eval'"),
    ).unwrap();
    page.set_csp_header("script-src 'none'").unwrap();
    page.evaluate(
        r#"
        if (before !== 17 || !(first instanceof EvalError) || globalThis.leaked || saved !== eval)
            throw Error('parser policy order or direct eval scope');
        const object = {toString(){ throw Error('coerced'); }};
        if (eval(object) !== object || eval() !== undefined) throw Error('non-string eval');
        const initial = seen.length, sample = '😀'.repeat(40);
        for (const run of [src => eval(src), src => eval(...[src]), src => saved(src)]) {
            try { run(sample + 'x'.repeat(1000)); throw Error('eval returned'); }
            catch (e) { if (!(e instanceof EvalError)) throw e; }
        }
        if (seen.length !== initial) throw Error('synchronous report');
    "#,
        "https://example.test/check.js?private#fragment",
        timeout,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(10), timeout)
        .unwrap();
    page.evaluate(r#"
        if (seen.length !== 7 || seen.some(e => !e.isTrusted || e.target !== document ||
            e.effectiveDirective !== 'script-src' || e.violatedDirective !== 'script-src' ||
            e.blockedURI !== 'eval') || seen[0].lineNumber !== 6 || seen[0].sourceFile !== document.URL ||
            seen.slice(1).some((e,i) => e.sourceFile !== 'https://example.test/check.js' ||
                e.sample !== (i%2 ? '' : sample) || e.columnNumber === 0))
            throw Error('wrong eval reports: '+JSON.stringify(seen.map(e=>[e.sample,e.sourceFile,e.lineNumber,e.columnNumber])));
    "#, "verify.js", timeout).unwrap();
}

#[test]
fn handler_attribute_reports_at_assignment_and_stays_blocked_after_adoption() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<body>",
        "https://example.test/page?query#fragment",
        None,
        timeout,
    )
    .unwrap();
    page.evaluate(
        r#"
        const frame = document.createElement('iframe');
        frame.srcdoc = `<meta http-equiv="Content-Security-Policy" content="script-src-attr 'none' 'report-sample'">
            <meta http-equiv="Content-Security-Policy" content="default-src 'none'"><body>`;
        document.body.appendChild(frame);
        const d = frame.contentDocument;
        const seen = [], el = d.createElement('a');
        d.onsecuritypolicyviolation = e => seen.push(e);
        el.setAttributeNS(null, 'onclick', 'void(0)');
        if (el.onclick !== null || el.onclick !== null || seen.length) throw Error('sync report');
        el.removeAttribute('onclick');
        el.setAttribute('onclick', 'globalThis.leaked = true; //\ud800');
        document.body.appendChild(el);
        el.click();
        if (globalThis.leaked || el.onclick !== null) throw Error('adopted handler activated');
    "#,
        "https://example.test/set.js?secret#hash",
        timeout,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(10), timeout)
        .unwrap();
    page.evaluate(r#"
        if (seen.length !== 4 || seen.some(e => e.target !== d || !e.isTrusted ||
            e.effectiveDirective !== 'script-src-attr' || e.violatedDirective !== e.effectiveDirective ||
            e.sourceFile !== 'https://example.test/set.js' || e.lineNumber <= 0) ||
            seen.map(e => e.sample).join('|') !== 'void(0)||globalThis.leaked = true; //\ufffd|') throw Error('invalid violation records');
    "#, "verify.js", timeout).unwrap();
}

#[test]
fn pointer_moves_reach_a_nested_frame_window_once() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        r#"<iframe srcdoc="<iframe></iframe>"></iframe>"#, "https://example.test/",
        None, timeout,
    ).unwrap();
    page.evaluate(r#"
        const outer = document.querySelector('iframe');
        const inner = outer.contentDocument.querySelector('iframe');
        const win = inner.contentWindow;
        const r = inner.getBoundingClientRect();
        let moves = 0;
        win.addEventListener('pointermove', e => {
            if (e.currentTarget === win && e.target === inner.contentDocument.documentElement) moves++;
        }, {once: true});
        for (let i = 0; i < 2; i++)
            __dispatchIframeMouseEvent(outer, 'mouseMoved', r.left + inner.clientLeft + 1, r.top + inner.clientTop + 1, 0, {}, 0);
        if (moves !== 1) throw Error('nested pointer listener fired ' + moves + ' times');
    "#, "frame-pointer.js", timeout).unwrap();
}

#[test]
fn frame_input_hits_the_top_box_without_clicking_the_embedding_document() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        r#"<iframe style="width:250px;height:150px"></iframe>"#, "https://example.test/", None, timeout,
    ).unwrap();
    page.evaluate(r#"
        const frame=document.querySelector('iframe'), doc=frame.contentDocument;
        doc.body.innerHTML='<style>button,section{position:absolute;left:20px;top:20px;width:80px;height:40px} section{z-index:4}</style><button>behind</button><section></section>';
        const events=[];
        document.addEventListener('click',()=>events.push('embedder'));
        doc.addEventListener('click',e=>events.push(e.target.localName));
        const click=(x,y)=>__dispatchIframeMouseEvent(frame,'mouseReleased',x,y,0,{},1);
        click(35,35);
        doc.querySelector('section').style.pointerEvents='none';
        click(35,35);
        click(249,149);
        if (click(251,151) || events.join(',')!=='section,button,html') throw Error('input targets: '+events);
    "#, "frame-target.js", timeout).unwrap();
}

#[test]
fn cloned_documents_keep_metadata_and_own_their_descendants() {
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 16 << 20, stack_bytes: 1 << 20, source_bytes: 1 << 20 },
        "<base href='nested/'><x-count></x-count>",
        "https://example.org/page",
        None,
    ).unwrap();
    page.evaluate(r#"
        let calls = 0;
        customElements.define('x-count', class extends HTMLElement { constructor() { super(); calls++; } });
        const deep = document.cloneNode(true), shallow = document.cloneNode(false);
        if (deep.defaultView !== null || deep.ownerDocument !== null || deep.URL !== document.URL ||
            deep.compatMode !== document.compatMode || deep.contentType !== document.contentType ||
            deep.characterSet !== document.characterSet || deep.querySelector('x-count').ownerDocument !== deep ||
            calls !== 1 || shallow.firstChild) throw Error('detached clone metadata or ownership');
        const iframe = document.createElement('iframe');
        iframe.srcdoc = '<base href="child/">';
        document.body.append(iframe);
        const child = iframe.contentDocument;
        if (child.querySelector('base').href !== 'https://example.org/nested/child/' ||
            child.cloneNode(true).querySelector('base').href !== child.baseURI)
            throw Error('relative base did not inherit the creator URL');
        document.querySelector('base').remove();
        if (deep.baseURI !== 'https://example.org/nested/' || shallow.baseURI !== deep.baseURI ||
            shallow.cloneNode(true).baseURI !== shallow.baseURI) throw Error('clone base URL changed');
    "#, "clone.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn frame_parser_resumes_in_open_elements_after_script_moves_them() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
        "<body></body>",
        "https://example.test/",
        None,
    )
    .unwrap();
    page.evaluate(
        r#"
        const frame = document.createElement('iframe');
        frame.srcdoc = `<script>window.sawBody = !!document.body</script>
          <form id=f><section><script>
            window.container = document.querySelector('section');
            window.future = document.getElementById('later');
            document.body.appendChild(container);
          </script><input id=later></section></form>
          <div><script>window.gone = document.querySelector('div'); gone.remove()</script>
          <b>detached</b></div><i>end</i>`;
        document.body.append(frame);
        const doc = frame.contentDocument, w = frame.contentWindow;
        if (w.sawBody || w.future !== null || w.container !== doc.body.querySelector('section'))
            throw Error('script saw future tokens or lost its open element');
        const input = w.container.querySelector('input');
        if (!input || input.ownerDocument !== doc || input.form !== doc.querySelector('form'))
            throw Error('parser form pointer lost');
        if (w.gone.querySelector('b')?.textContent !== 'detached' || doc.querySelector('b') ||
            doc.body.lastChild.localName !== 'i') throw Error('wrong insertion parent');
    "#,
        "parser-frontier.js",
        Duration::from_secs(2),
    )
    .unwrap();
}

#[test]
fn replacing_a_frame_in_its_parser_script_abandons_the_old_input() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
        "<body></body>",
        "https://example.test/",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        const frame = document.createElement('iframe');
        frame.srcdoc = `<script>
          parent.oldDoc = document;
          parent.document.querySelector('iframe').srcdoc = '<p>replacement</p>';
        </script><div id=never></div><script>parent.ranLater = true</script>`;
        document.body.append(frame);
        if (!window.oldDoc || oldDoc.getElementById('never') || window.ranLater ||
            frame.contentDocument.body.textContent !== 'replacement') throw Error('resumed stale parser');
    "#, "parser-navigation.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn unsafe_html_parsing_keeps_scripts_inert_and_uses_its_interfaces_policy() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html_with_setup(
        Limits { memory_bytes: 32 << 20, stack_bytes: 1 << 20, source_bytes: 1 << 20 },
        "<iframe src='/restricted.xml'></iframe><iframe></iframe>",
        "https://example.test/", None, timeout, |page| {
            page.register_virtual_response_with_headers("/restricted.xml", 200, vec![
                ("Content-Type".into(), "application/xml".into()),
                ("Content-Security-Policy".into(), "require-trusted-types-for 'script'".into()),
            ], "<r/>")
        },
    ).unwrap();
    page.evaluate(r#"
        const [xml, blank] = document.querySelectorAll('iframe');
        if (!(xml.contentDocument instanceof xml.contentWindow.Document) ||
            !(xml.contentDocument instanceof xml.contentWindow.XMLDocument)) throw Error('XML document prototype');
        const restricted = xml.contentWindow.Document.parseHTMLUnsafe;
        const FrameDocument = blank.contentWindow.Document;
        if (FrameDocument === Document || blank.contentDocument.constructor !== FrameDocument ||
            Object.getPrototypeOf(blank.contentDocument) !== FrameDocument.prototype)
            throw Error('blank frame Document identity');
        const parse = FrameDocument.parseHTMLUnsafe;
        const markup = '<div><template shadowrootmode=open>a</template>b</div>';
        const doc = parse(markup + '<script>globalThis.executed = true</script>');
        if (!(doc instanceof FrameDocument) || doc.URL !== 'about:blank' || doc.defaultView ||
            doc.body.firstChild.shadowRoot.textContent !== 'a' || doc.body.firstChild.textContent !== 'b' ||
            !doc.querySelector('script') || globalThis.executed) throw Error('not an inert, opted-in document');
        doc.open(); doc.write(markup); doc.close();
        if (!doc.body.firstChild.shadowRoot) throw Error('lost opt-in on open');
        let blocked = false;
        try { restricted.call(FrameDocument, markup); } catch (e) { blocked = e.name === 'TypeError'; }
        if (!blocked) throw Error('borrowed method escaped XML response policy');
        try {
            const filtered = Document.parseHTMLUnsafe(markup, {sanitizer:{removeElements:['div']}});
            if (filtered.querySelector('div')) throw Error('silently ignored the sanitizer');
        } catch (e) { if (e.name !== 'NotSupportedError') throw e; }
    "#, "unsafe-document.js", timeout).unwrap();
}

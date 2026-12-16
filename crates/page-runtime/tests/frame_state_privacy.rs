use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(2);

fn page() -> PageRuntime {
    PageRuntime::load_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
        "<!doctype html><body><button id=outside>Outside</button>",
        "https://frames.test/",
        None,
        TIMEOUT,
    )
    .unwrap()
}

#[test]
fn page_properties_cannot_observe_or_replace_frame_records() {
    let mut page = page();
    page.evaluate(r#"
        Object.defineProperty(HTMLIFrameElement.prototype, '_frameState', {
            get() { throw Error('read page-owned frame state'); },
            set() { throw Error('wrote page-owned frame state'); }
        });
        Object.defineProperty(HTMLIFrameElement.prototype, '_mockHtml', {
            get() { throw Error('read page-owned markup'); }
        });
        globalThis.__ensureIframeLoaded = () => { throw Error('called page-owned loader'); };
        const f = document.createElement('iframe');
        f.srcdoc = '<script>globalThis.version=1</scr'+'ipt><button id=target>Child</button>';
        document.body.append(f);
        const old = f.contentWindow;
        if (old.version !== 1 || f.contentDocument.defaultView !== old) throw Error('failed to load');
        f.srcdoc = '<script>globalThis.version=2</scr'+'ipt>';
        if (f.contentWindow === old || f.contentWindow.version !== 2) throw Error('navigation ignored');
        f.remove();
        if (f.contentWindow !== null) throw Error('detached frame remained active');
    "#, "state.js", TIMEOUT).unwrap();
}

#[test]
fn frame_records_and_focused_elements_are_not_exposed_as_page_globals() {
    let mut page = page();
    page.evaluate(r#"
        const f = document.createElement('iframe');
        f.srcdoc = '<button style="position:absolute;left:0;top:0;width:100px;height:40px">Child</button>';
        document.body.append(f);
        if (Object.hasOwn(f, '_frameState') || typeof __ensureIframeLoaded !== 'undefined')
            throw Error('frame implementation exposed');
        __dispatchIframeMouseEvent(f, 'mouseReleased', 20, 20, 0, {}, 1);
        if (document.activeElement !== f || f.contentDocument.activeElement.localName !== 'button')
            throw Error('frame input lost focus');
        if (typeof __iframeFocusedElement !== 'undefined' || typeof __iframeFocusedOwner !== 'undefined')
            throw Error('focused frame implementation exposed');
        globalThis.__iframeFocusedOwner = document.getElementById('outside');
        globalThis.__iframeFocusedElement = document.body;
        if (document.activeElement !== f) throw Error('page globals replaced real focus');
        document.getElementById('outside').focus();
        if (document.activeElement.id !== 'outside') throw Error('parent focus did not clear frame focus');
    "#, "focus.js", TIMEOUT).unwrap();
}

#[test]
fn page_frame_expandos_do_not_keep_discarded_documents_or_timers_alive() {
    let mut page = page();
    page.evaluate(
        r#"
        globalThis.trace = [];
        const f = document.createElement('iframe');
        f.srcdoc = '<script>setTimeout(()=>parent.trace.push("old"),1)</scr'+'ipt>';
        document.body.append(f);
        const old = f.contentWindow;
        f._frameState = {fetchOk:true, window:old, document:old.document, owner:document};
        f.srcdoc = '<script>setTimeout(()=>parent.trace.push("new"),1)</scr'+'ipt>';
        old.setTimeout(()=>trace.push('stale'),1);
        const removed = document.createElement('iframe');
        removed.srcdoc = '<script>setTimeout(()=>parent.trace.push("removed"),1)</scr'+'ipt>';
        document.body.append(removed);
        removed._frameState = f._frameState;
        removed.remove();
    "#,
        "discard.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("JSON.stringify(trace)", "check.js", TIMEOUT)
            .unwrap(),
        r#"["new"]"#
    );
}

#[test]
fn document_stream_scripts_use_private_frame_liveness() {
    let mut page = page();
    page.register_virtual_response_with_headers(
        "/written.js",
        200,
        vec![("Content-Type".into(), "text/javascript".into())],
        "document.write('<b id=written>Written</b>');globalThis.ran=true",
    )
    .unwrap();
    page.evaluate(
        r#"
        const f = document.createElement('iframe');document.body.append(f);
        const w = f.contentWindow, d = w.document;
        d.write('<script src="/written.js"></scr'+'ipt><p id=after>After</p>');d.close();
        f._frameState = null;
    "#,
        "stream.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    assert_eq!(page.evaluate_to_string(
        "JSON.stringify([w.ran,!!d.querySelector('#written'),!!d.querySelector('#after'),d.readyState])",
        "check.js", TIMEOUT,
    ).unwrap(), r#"[true,true,true,"complete"]"#);
}

#[test]
fn native_input_tracking_does_not_expose_or_call_a_page_node_lookup() {
    let mut page = page();
    page.evaluate(r#"
        if (typeof __ab_getNodeById !== 'undefined' || typeof __agentBrowserSyncValueTracker !== 'undefined')
            throw Error('native lookup exposed');
        globalThis.__ab_getNodeById = () => { throw Error('page lookup called'); };
        globalThis.__agentBrowserSyncValueTracker = () => { throw Error('page tracker bridge called'); };
        const input = document.createElement('input');input.id='name';document.body.append(input);
        input.value = 'before\"\n\u0000\u2028';
        globalThis.tracking = [];
        input._valueTracker = {setValue(value) { tracking.push([this===input._valueTracker,value]); }};
        input.addEventListener('input',()=>tracking.push(['input',input.value]));
    "#, "tracker.js", TIMEOUT).unwrap();
    let input = page.query_selector("#name").unwrap().unwrap();
    page.set_input_value(input, "after", TIMEOUT).unwrap();
    page.evaluate(r#"
        if (tracking.length!==2 || tracking[0][0]!==true || tracking[0][1]!=='before\"\u0000\u2028' ||
            tracking[1][0]!=='input' || tracking[1][1]!=='after') throw Error('lost previous value or input event: '+JSON.stringify(tracking));
        input._valueTracker.setValue = () => { throw Error('page tracker failed'); };
    "#, "check-tracker.js", TIMEOUT).unwrap();
    page.set_input_value(input, "again", TIMEOUT).unwrap();
    assert_eq!(
        page.evaluate_to_string("input.value", "check.js", TIMEOUT)
            .unwrap(),
        "again"
    );
}

#[test]
fn native_input_tracker_callbacks_keep_the_runtime_deadline() {
    let mut page = page();
    page.evaluate(
        r#"
        const input=document.createElement('input');document.body.append(input);
        input._valueTracker={setValue() { while (true) {} }};
    "#,
        "timeout.js",
        TIMEOUT,
    )
    .unwrap();
    let input = page.query_selector("input").unwrap().unwrap();
    assert!(matches!(
        page.set_input_value(input, "value", Duration::from_millis(20)),
        Err(agent_browser_page_runtime::RuntimeError::TimedOut)
    ));
    assert!(page.is_closed());
}

#[test]
fn page_markup_expandos_cannot_replace_fetched_frame_content() {
    let mut page = page();
    page.register_virtual_response_with_headers(
        "/child.html",
        200,
        vec![("Content-Type".into(), "text/html".into())],
        "<script>globalThis.loaded=true</script><p>Server content</p>",
    )
    .unwrap();
    page.evaluate(r#"
        const f=document.createElement('iframe');
        f._mockHtml='<script>parent.injected=true</scr'+'ipt>';
        f.src='/child.html';document.body.append(f);
        const w=f.contentWindow;
        if (!w.loaded || globalThis.injected || w.document.querySelector('p').textContent!=='Server content')
            throw Error('page expando replaced the response');
        f._mockHtml='<script>parent.reloaded=true</scr'+'ipt>';
        if (f.contentWindow!==w || globalThis.reloaded) throw Error('page expando triggered navigation');
    "#, "markup.js", TIMEOUT).unwrap();
}

#[test]
fn frame_reuse_rechecks_native_ancestor_and_attribute_mutations() {
    let mut page = page();
    page.evaluate(r#"
        const holder = document.createElement('section');holder.id='holder';
        const f = document.createElement('iframe');f.id='frame';holder.append(f);document.body.append(holder);
        const first = f.contentWindow;
        for (let i=0;i<10;i++) if(f.contentWindow!==first)throw Error('unstable frame');
    "#, "warm.js", TIMEOUT).unwrap();
    let holder = page.query_selector("#holder").unwrap().unwrap();
    let frame = page.query_selector("#frame").unwrap().unwrap();
    let body = page.query_selector("body").unwrap().unwrap();
    page.with_tree_mut(|tree| tree.remove(holder))
        .unwrap()
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("String(f.contentWindow === null)", "detached.js", TIMEOUT)
            .unwrap(),
        "true"
    );
    page.with_tree_mut(|tree| tree.append(body, holder))
        .unwrap()
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("String(f.contentWindow !== null)", "reattached.js", TIMEOUT)
            .unwrap(),
        "true"
    );
    // Host-side policy changes must be checked even when page-side frame state
    // has not changed and the same element was just read.
    page.with_tree_mut(|tree| tree.set_attribute(frame, "sandbox", ""))
        .unwrap()
        .unwrap();
    assert_eq!(
        page.evaluate_to_string(
            "String(f.contentDocument === null)",
            "restricted.js",
            TIMEOUT
        )
        .unwrap(),
        "true"
    );
    page.with_tree_mut(|tree| tree.remove_attribute(frame, "sandbox"))
        .unwrap()
        .unwrap();
    assert_eq!(
        page.evaluate_to_string(
            "String(f.contentDocument !== null)",
            "unrestricted.js",
            TIMEOUT
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn frame_reuse_does_not_confuse_different_elements_at_one_revision() {
    let mut page = page();
    page.evaluate(
        r#"
        const frames = [];
        for(let i=0;i<3;i++) {
            const f = document.createElement('iframe');
            f.id='frame-'+i;
            document.body.append(f);frames.push(f);
        }
        const windows = frames.map(f=>f.contentWindow);
        for(let i=0;i<30;i++) {
            const n=i%3;
            if(frames[n].contentWindow!==windows[n])throw Error('frame state crossed elements');
        }
    "#,
        "different-frames.js",
        TIMEOUT,
    )
    .unwrap();
    let restricted = page.query_selector("#frame-1").unwrap().unwrap();
    page.with_tree_mut(|tree| tree.set_attribute(restricted, "sandbox", ""))
        .unwrap()
        .unwrap();
    page.evaluate(r#"
        for(let i=0;i<30;i++) {
            const n=i%3;
            if(n===1) {if(frames[n].contentDocument!==null)throw Error('restricted document exposed');}
            else if(frames[n].contentWindow!==windows[n])throw Error('neighbor frame replaced');
        }
    "#, "different-frames.js", TIMEOUT).unwrap();
}

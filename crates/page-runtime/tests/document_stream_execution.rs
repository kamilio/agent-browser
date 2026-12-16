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
        "<!doctype html><title>stream</title><body><iframe></iframe>",
        "https://example.test/",
        None,
        TIMEOUT,
    )
    .unwrap()
}
#[test]
fn written_frame_scripts_execute_synchronously_in_their_document() {
    let mut page = page();
    page.evaluate(r#"
        const w=document.querySelector('iframe').contentWindow;
        w.document.write('<title>child</title><script>globalThis.ran=[document.title,document.currentScript.localName,globalThis===window]</scr'+'ipt><p id=after>after</p>');
        if(JSON.stringify(w.ran)!=='["child","script",true]' || !w.document.querySelector('#after') || globalThis.ran)
            throw Error('written script did not execute synchronously in its frame: '+JSON.stringify(w.ran));
        if(w.document.currentScript!==null)throw Error('currentScript leaked');
        w.document.close();
    "#,"write.js",TIMEOUT).unwrap();
}
#[test]
fn nested_writes_resume_at_the_current_parser_insertion_point() {
    let mut page = page();
    page.evaluate(r#"
        const w=document.querySelector('iframe').contentWindow;
        w.order=[];
        w.document.write(`<body><script>
            order.push('outer');
            document.write('<b id=nested>nested</b><script>order.push("inner");document.write("<i id=deep>deep</i>")</scr'+'ipt>');
            order.push([!!document.querySelector('#nested'),!!document.querySelector('#deep'),!!document.querySelector('#after')]);
            document.open();document.close();
        </scr`+`ipt><p id=after>after</p><script>order.push('after')</scr`+`ipt>`);
        if(JSON.stringify(w.order)!=='["outer","inner",[true,true,false],"after"]')throw Error('wrong parser order: '+JSON.stringify(w.order));
        if(!w.document.querySelector('#after'))throw Error('outer input discarded');
        w.document.close();
    "#,"nested.js",TIMEOUT).unwrap();
}
#[test]
fn written_scripts_preserve_inherited_csp_and_report_to_the_frame_window() {
    let mut page = page();
    page.set_csp_header("script-src 'self' 'unsafe-inline'")
        .unwrap();
    page.evaluate(r#"
        document.querySelector('iframe').remove();
        const frame=document.createElement('iframe');document.body.append(frame);
        globalThis.messages=[];addEventListener('message',e=>messages.push(e.data));
        frame.contentDocument.write(`<script>
            addEventListener('securitypolicyviolation',e=>parent.postMessage(e.violatedDirective));
            try { eval('parent.postMessage("FAIL","*")') } catch(e) { if(e instanceof EvalError)parent.postMessage('PASS','*'); }
        </scr`+`ipt>`);
        frame.contentDocument.close();
    "#,"policy.js",TIMEOUT).unwrap();
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("JSON.stringify(messages.sort())", "check.js", TIMEOUT)
            .unwrap(),
        r#"["PASS","script-src"]"#
    );
}

#[test]
fn script_tokens_span_writes_and_unfinished_scripts_stay_inert_at_eof() {
    let mut page = page();
    page.evaluate(r#"
        const d=document.querySelector('iframe').contentDocument,w=d.defaultView;
        d.write('<scr');d.write('ipt>globalThis.runs=(globalThis.runs||0)+1;'+ '/*'+ 'x'.repeat(5000)+'*/');
        if(w.runs)throw Error('script ran before its closing token');
        d.write('</scr');if(w.runs)throw Error('partial end tag ran');d.write('ipt>');
        if(w.runs!==1)throw Error('script did not run once at its closing token');
        d.write('<script>globalThis.incomplete=true');d.close();
        if(w.incomplete)throw Error('EOF ran an unfinished script');
    "#, "tokens.js", TIMEOUT).unwrap();
}

#[test]
fn written_policy_metas_apply_before_the_next_script_or_return_to_the_caller() {
    let mut page = page();
    page.evaluate(r#"
        const d=document.querySelector('iframe').contentDocument,w=d.defaultView;
        d.write(`<meta http-equiv="Content-Security-Policy" content="script-src 'unsafe-inline'">`);
        try { w.eval('42');throw Error('written meta did not apply before returning') }catch(e){if(e.name!=='EvalError')throw e;}
        d.write(`<script>try { eval('42') }catch(e){globalThis.denied=e.name}</scr`+`ipt>`);
        if(w.denied!=='EvalError')throw Error('written script escaped CSP');
        d.close();
        if(eval('42')!==42)throw Error('frame policy escaped into parent');
    "#, "meta.js", TIMEOUT).unwrap();
}

#[test]
fn written_scripts_in_detached_documents_stay_inert() {
    let mut page = page();
    page.evaluate(r#"
        const d=document.implementation.createHTMLDocument();
        d.write('<script>globalThis.inertRan=true</scr'+'ipt><b>inert</b>');d.close();
        document.body.append(d.querySelector('script'));
        if(globalThis.inertRan || !d.querySelector('b'))throw Error('detached script ran or markup vanished');
    "#, "inert.js", TIMEOUT).unwrap();
}

#[test]
fn main_document_written_script_errors_do_not_discard_remaining_input() {
    let mut page = page();
    page.evaluate(r#"
        document.open();globalThis.errors=[];
        addEventListener('error',e=>errors.push(e.error.message));
        document.write('<script>globalThis.current=document.currentScript;throw Error("written failure")</scr'+'ipt><script>globalThis.after=true</scr'+'ipt>');
        if(!after || current.localName!=='script' || document.currentScript!==null || JSON.stringify(errors)!=='["written failure"]')
            throw Error('script error lost remaining input or currentScript');
        document.close();
    "#, "errors.js", TIMEOUT).unwrap();
}

#[test]
fn external_written_scripts_suspend_the_parser_and_resume_in_the_owner_realm() {
    let mut page = page();
    page.register_virtual_response_with_headers("/one.js",200,vec![("Content-Type".into(),"text/javascript".into())],
        "order.push(['external',!!document.querySelector('#after'),!!document.querySelector('#second')]);document.write('<i id=nested>nested</i><script>order.push(\"nested\")</scr'+'ipt>')").unwrap();
    page.evaluate(r#"
        const w=document.querySelector('iframe').contentWindow,d=w.document;w.order=[];d.open();
        d.addEventListener('DOMContentLoaded',()=>w.order.push('dcl'));w.addEventListener('load',()=>w.order.push('load'));
        d.write('<p id=before>before</p><script src="/one.js" onload="order.push(\'script-load\')"></scr'+'ipt><p id=after>after</p><script>order.push("inline")</scr'+'ipt>');
        w.order.push(['returned',!!d.querySelector('#after')]);d.write('<b id=second>second</b>');
        w.order.push(['second-write',!!d.querySelector('#second')]);d.close();w.order.push(['closed',d.readyState]);
        if(JSON.stringify(w.order)!=='[["returned",false],["second-write",false],["closed","loading"]]')throw Error('parser did not suspend: '+JSON.stringify(w.order));
    "#,"external.js",TIMEOUT).unwrap();
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("JSON.stringify(w.order)", "check.js", TIMEOUT)
            .unwrap(),
        r#"[["returned",false],["second-write",false],["closed","loading"],["external",false,false],"nested","script-load","inline","dcl","load"]"#
    );
    assert_eq!(
        page.evaluate_to_string(
            "JSON.stringify([...d.body.children].map(n=>n.id||n.localName))",
            "check.js",
            TIMEOUT
        )
        .unwrap(),
        r#"["before","script","nested","script","after","script","second"]"#
    );
}

#[test]
fn nested_external_writes_and_load_handlers_keep_their_insertion_point() {
    let mut page = page();
    for (path, code) in [
        (
            "/a.js",
            r#"order.push('a');document.write('<script src="/b.js" onload="order.push(\'b-load\')"></scr'+'ipt><b id=tail-a></b>');document.write('<i id=more-a></i>');order.push('a-end')"#,
        ),
        (
            "/b.js",
            "order.push('b');document.write('<u id=from-b></u>')",
        ),
    ] {
        page.register_virtual_response_with_headers(
            path,
            200,
            vec![("Content-Type".into(), "text/javascript".into())],
            code,
        )
        .unwrap();
    }
    page.evaluate(r#"
        const w=document.querySelector('iframe').contentWindow,d=w.document;w.order=[];d.open();
        d.addEventListener('DOMContentLoaded',()=>w.order.push('dcl'));
        d.write(`<script src="/a.js" onload="order.push('a-load');document.write('<em id=load-a></em>');document.close()"></scr`+`ipt><p id=outer></p><script>order.push('inline')</scr`+`ipt>`);
        d.close();
    "#,"nested-external.js",TIMEOUT).unwrap();
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("JSON.stringify(w.order)", "check.js", TIMEOUT)
            .unwrap(),
        r#"["a","a-end","a-load","b","b-load","inline","dcl"]"#
    );
    assert_eq!(
        page.evaluate_to_string(
            "JSON.stringify([...d.body.children].map(n=>n.id||n.localName))",
            "check.js",
            TIMEOUT
        )
        .unwrap(),
        r#"["from-b","tail-a","more-a","load-a","outer","script"]"#
    );
}

#[test]
fn written_script_fetch_failures_resume_the_main_document() {
    let mut page = page();
    page.register_virtual_response_with_headers(
        "/missing.js",
        404,
        vec![("Content-Type".into(), "text/javascript".into())],
        "globalThis.escaped=true",
    )
    .unwrap();
    page.evaluate(r#"
        document.open();globalThis.order=[];
        document.addEventListener('DOMContentLoaded',()=>order.push('dcl'));
        document.write('<script src="/missing.js" onerror="order.push(\'error\');document.close()"></scr'+'ipt><script>order.push("after")</scr'+'ipt>');
        if(order.length)throw Error('failure delivered synchronously');document.close();
    "#,"failure.js",TIMEOUT).unwrap();
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string(
            "JSON.stringify([order,typeof escaped,document.readyState])",
            "check.js",
            TIMEOUT
        )
        .unwrap(),
        r#"[["error","after","dcl"],"undefined","complete"]"#
    );
}

#[test]
fn abandoning_a_suspended_stream_cannot_run_or_resume_its_script() {
    let mut page = page();
    page.register_virtual_response_with_headers(
        "/old.js",
        200,
        vec![("Content-Type".into(), "text/javascript".into())],
        "parent.escaped=true",
    )
    .unwrap();
    page.evaluate(
        r#"
        const f=document.querySelector('iframe'),d=f.contentDocument;
        d.write('<script src="/old.js"></scr'+'ipt><b id=old></b>');
        d.open();d.write('<p id=new>new</p>');d.close();
        const removed=document.createElement('iframe');document.body.append(removed);
        removed.contentDocument.write('<script src="/old.js"></scr'+'ipt>');removed.remove();
    "#,
        "abort.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string(
            "JSON.stringify([typeof escaped,!!d.querySelector('#new'),!!d.querySelector('#old')])",
            "check.js",
            TIMEOUT
        )
        .unwrap(),
        r#"["undefined",true,false]"#
    );
}

#[test]
fn written_external_scripts_use_the_frame_base_and_policy() {
    let mut page = PageRuntime::load_html_with_setup(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
        "<iframe src='/child/page.html'></iframe>",
        "https://example.test/parent/page.html",
        None,
        TIMEOUT,
        |page| {
            page.register_virtual_response_with_headers(
                "/child/page.html",
                200,
                vec![("Content-Type".into(), "text/html".into())],
                "<body>child",
            )?;
            page.register_virtual_response_with_headers(
                "/child/one.js",
                200,
                vec![("Content-Type".into(), "text/javascript".into())],
                "globalThis.ran=document.currentScript.src",
            )?;
            Ok(())
        },
    )
    .unwrap();
    page.evaluate(
        r#"
        const w=document.querySelector('iframe').contentWindow,d=w.document;
        d.write('<script src="one.js"></scr'+'ipt>');d.close();
    "#,
        "base.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("w.ran", "check.js", TIMEOUT)
            .unwrap(),
        "https://example.test/child/one.js"
    );
    page.evaluate(r#"
        d.open();w.denied=false;w.ran=false;
        d.write(`<meta http-equiv="Content-Security-Policy" content="script-src 'unsafe-inline'"><script src="one.js" onerror="denied=true"></scr`+`ipt><b id=after></b>`);d.close();
    "#,"policy.js",TIMEOUT).unwrap();
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string(
            "JSON.stringify([w.denied,w.ran,!!d.querySelector('#after')])",
            "check.js",
            TIMEOUT
        )
        .unwrap(),
        "[true,false,true]"
    );
}

#[test]
fn written_external_errors_keep_current_script_and_resume_after_reporting() {
    for frame in [false, true] {
        for muted in [false, true] {
            let mut page = page();
            let url = if muted {
                "https://other.test/failure.js"
            } else {
                "/failure.js"
            };
            page.register_virtual_response_with_headers(
                url,
                200,
                vec![("Content-Type".into(), "text/javascript".into())],
                "throw Error('written failure')",
            )
            .unwrap();
            let window = if frame {
                "document.querySelector('iframe').contentWindow"
            } else {
                "window"
            };
            page.evaluate(&format!(r#"
                const w={window},d=w.document;d.open();w.events=[];
                w.addEventListener('error',e=>{{
                    w.events.push([e.error?.message??e.message,e.error===null,e.error instanceof w.Error,d.currentScript?.id??null]);
                    e.preventDefault();
                }});
                d.write(`<script id=external src="{url}" onload="events.push(['load',document.currentScript?.id??null])"></scr`+`ipt><script>events.push(['after',document.currentScript.id])</scr`+`ipt>`);
                d.close();
            "#), "errors.js", TIMEOUT).unwrap();
            page.advance_timers(Duration::from_millis(10), TIMEOUT)
                .unwrap();
            let expected = if muted {
                r#"[[["Script error.",true,false,"external"],["load",null],["after",""]],"complete",null]"#
            } else {
                r#"[[["written failure",false,true,"external"],["load",null],["after",""]],"complete",null]"#
            };
            assert_eq!(
                page.evaluate_to_string(
                    "JSON.stringify([w.events,d.readyState,d.currentScript])",
                    "check.js",
                    TIMEOUT
                )
                .unwrap(),
                expected,
                "frame={frame}, muted={muted}"
            );
        }
    }
}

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

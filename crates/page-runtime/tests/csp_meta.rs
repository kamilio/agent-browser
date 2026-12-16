use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(2);
const META: &str = r#"
    const m = document.createElement('meta');
    m.setAttribute('http-equiv', 'Content-Security-Policy');
    m.setAttribute('content', "script-src 'none'");
"#;

fn page() -> PageRuntime {
    PageRuntime::load_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
        "<!doctype html><title>Policies</title><body></body>",
        "https://example.test/",
        None,
        TIMEOUT,
    )
    .unwrap()
}

#[test]
fn meta_insertion_and_attribute_changes_match_browser_policy_activation() {
    // Reference-checked using Chromium Runtime.evaluate with
    // allowUnsafeEvalBlockedByCSP:false. Each case needs a fresh document:
    // an applied policy persists after its meta is removed or edited.
    for (mutation, denied) in [
        ("document.head.append(m)", true),
        ("document.body.append(m)", false),
        (
            "m.removeAttribute('content');document.head.append(m);Object.setPrototypeOf(m,HTMLElement.prototype);Element.prototype.setAttribute.call(m,'content',\"script-src 'none'\")",
            true,
        ),
        (
            "const f=document.createElement('iframe');document.body.append(f);const w=f.contentWindow;f.remove();w.document.head.append(m);globalThis.eval=w.eval.bind(w)",
            false,
        ),
        (
            "const d=document.createElement('div');d.append(m);document.head.append(d)",
            true,
        ),
        (
            "const d=document.implementation.createHTMLDocument();d.head.append(m)",
            false,
        ),
        (
            "const h=document.createElement('head');document.body.append(h);h.append(m)",
            true,
        ),
        (
            "const h=document.createElement('head');document.documentElement.append(h);h.append(m)",
            true,
        ),
        (
            "m.removeAttribute('http-equiv');document.head.append(m);m.setAttribute('http-equiv','Content-Security-Policy')",
            true,
        ),
        (
            "m.removeAttribute('content');document.head.append(m);m.setAttribute('content',\"script-src 'none'\")",
            true,
        ),
        (
            "m.setAttribute('content',\"script-src 'unsafe-eval'\");document.head.append(m);m.setAttribute('content',\"script-src 'none'\")",
            true,
        ),
        ("document.head.append(m);m.remove()", true),
        (
            "document.head.append(m);m.content=\"script-src 'unsafe-eval'\"",
            true,
        ),
        (
            "m.content=\"script-src 'unsafe-eval'\";document.head.append(m);m.remove();m.content=\"script-src 'none'\";document.head.append(m)",
            true,
        ),
        (
            "const d=document.createElement('div');document.head.append(d);d.attachShadow({mode:'open'}).append(m)",
            false,
        ),
        ("document.head.innerHTML=m.outerHTML", true),
        (
            "document.head.insertAdjacentHTML('beforeend',m.outerHTML)",
            true,
        ),
        (
            "document.querySelector('title').outerHTML=m.outerHTML",
            true,
        ),
        ("document.head.replaceChildren(m)", true),
        (
            "document.head.replaceChild(m,document.querySelector('title'))",
            true,
        ),
        (
            "document.head.insertBefore(m,document.head.firstChild)",
            true,
        ),
        (
            "const f=document.createDocumentFragment();f.append(m);document.head.append(f)",
            true,
        ),
        (
            "const d=document.implementation.createHTMLDocument();d.head.append(m);document.head.append(m)",
            true,
        ),
        (
            "document.body.append(m);document.head.moveBefore(m,null)",
            false,
        ),
        (
            "m.removeAttribute('content');document.head.append(m);m.setAttributeNS('urn:test','content',\"script-src 'none'\")",
            false,
        ),
        (
            "m.removeAttribute('http-equiv');document.head.append(m);m.setAttributeNS('urn:test','http-equiv','Content-Security-Policy')",
            false,
        ),
        (
            "m.removeAttribute('content');document.head.append(m);m.setAttributeNS(null,'content',\"script-src 'none'\")",
            true,
        ),
        (
            "m.removeAttribute('content');document.head.append(m);const a=document.createAttribute('content');a.value=\"script-src 'none'\";m.setAttributeNode(a)",
            true,
        ),
        (
            "m.content=\"script-src 'unsafe-eval'\";document.head.append(m);m.getAttributeNode('content').value=\"script-src 'none'\"",
            true,
        ),
        (
            "m.removeAttribute('content');m.removeAttribute('http-equiv');document.head.append(m);m.content=\"script-src 'none'\";m.httpEquiv='Content-Security-Policy'",
            true,
        ),
    ] {
        let mut page = page();
        let actual = page
            .evaluate_to_string(
                &format!(
                    "(()=>{{{META}{mutation};try{{return eval('42')}}catch(e){{return e.name}}}})()"
                ),
                "meta.js",
                TIMEOUT,
            )
            .unwrap();
        assert_eq!(
            actual,
            if denied { "EvalError" } else { "42" },
            "{mutation}"
        );
    }
}

#[test]
fn inserted_policies_keep_script_order_and_enforce_all_dynamic_compilers() {
    for (order, expected) in [("s,m", "true"), ("m,s", "false")] {
        let mut page = page();
        assert_eq!(page.evaluate_to_string(&format!(r#"(()=>{{
            {META}
            const f=document.createDocumentFragment(),s=document.createElement('script');
            s.textContent='globalThis.ran=true';f.append({order});document.head.append(f);
            const result=[!!globalThis.ran];
            for (const compile of [()=>eval('42'),()=>Function('return 42')()]) {{
                try {{ result.push(compile()) }} catch(e) {{ result.push(e.name) }}
            }}
            result.push(setTimeout('globalThis.timerRan=true',0));
            const later=document.createElement('script');later.textContent='globalThis.laterRan=true';document.head.append(later);
            result.push(typeof laterRan);
            return JSON.stringify(result);
        }})()"#), "order.js", TIMEOUT).unwrap(),
            format!("[{expected},\"EvalError\",\"EvalError\",0,\"undefined\"]"));
        page.advance_timers(Duration::from_millis(10), TIMEOUT)
            .unwrap();
        assert_eq!(
            page.evaluate_to_string("typeof timerRan", "timer.js", TIMEOUT)
                .unwrap(),
            "undefined"
        );
    }
}

#[test]
fn dynamic_frame_policies_stay_in_their_own_document_and_follow_adoption() {
    let mut page = page();
    page.evaluate(r#"
        const frame=document.createElement('iframe');document.body.append(frame);
        const sibling=document.createElement('iframe');document.body.append(sibling);
        const child=frame.contentWindow, doc=frame.contentDocument;
        globalThis.frameViolations=[];
        doc.addEventListener('securitypolicyviolation',e=>frameViolations.push(e.target===doc && e.blockedURI==='eval'));
        const m=doc.createElement('meta');m.httpEquiv='Content-Security-Policy';m.content="script-src 'none'";
        doc.head.append(m);
        try { child.eval('42'); throw Error('frame eval escaped') } catch(e) { if(e.name!=='EvalError')throw e; }
        try { child.Function('return 42')(); throw Error('frame Function escaped') } catch(e) { if(e.name!=='EvalError')throw e; }
        if(eval('42')!==42 || sibling.contentWindow.eval('42')!==42)throw Error('policy leaked');
        m.remove();
        try { child.eval('42'); throw Error('removal revoked policy') } catch(e) { if(e.name!=='EvalError')throw e; }
        document.head.append(m);
        try { eval('42'); throw Error('adopted policy missing') } catch(e) { if(e.name!=='EvalError')throw e; }
        if(sibling.contentWindow.eval('42')!==42)throw Error('sibling policy changed');
    "#, "frames.js", TIMEOUT).unwrap();
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("JSON.stringify(frameViolations)", "check.js", TIMEOUT)
            .unwrap(),
        "[true,true,true]"
    );
}

#[test]
fn markup_insertion_does_not_reapply_existing_policies_or_report_at_insert_time() {
    let mut page = page();
    page.evaluate(&format!(r#"
        globalThis.violations=[];
        document.addEventListener('securitypolicyviolation',e=>violations.push([e.blockedURI,e.effectiveDirective,e.sample]));
        {META}
        m.content="script-src 'none' 'report-sample'";
        document.head.append(m);
        document.head.insertAdjacentHTML('beforeend','<meta name="description" content="inert">');
        try {{ eval('42'); }} catch(e) {{ if(e.name!=='EvalError')throw e; }}
    "#), "reports.js", TIMEOUT).unwrap();
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("JSON.stringify(violations)", "check.js", TIMEOUT)
            .unwrap(),
        r#"[["eval","script-src","42"]]"#
    );
}

#[test]
fn string_timers_keep_their_realm_registration_policy_and_frame_lifetime() {
    let mut page = page();
    page.evaluate(r#"
        const frame=document.createElement('iframe');document.body.append(frame);
        const child=frame.contentWindow;
        child.runs=0;
        child.interval=child.setInterval('if(++runs===2)clearInterval(interval)',1);
        child.setTimeout("globalThis.owner=document===parent.document?'parent':'child';try{eval('42')}catch(e){globalThis.denial=e.name}",1);
        // The host uses the actual intrinsic and realm, even if page code replaces eval.
        globalThis.eval=()=>{throw Error('parent eval called')};
        const m=child.document.createElement('meta');m.httpEquiv='Content-Security-Policy';m.content="script-src 'none'";
        child.document.head.append(m);
        const detached=document.createElement('iframe');document.body.append(detached);
        detached.contentWindow.setTimeout('parent.escaped=true',1);
        detached.remove();
        setTimeout('globalThis.mainTimer=document===parent.document',1);
    "#, "timers.js", TIMEOUT).unwrap();
    page.advance_timers(Duration::from_millis(1), TIMEOUT)
        .unwrap();
    page.advance_timers(Duration::from_millis(1), TIMEOUT)
        .unwrap();
    assert_eq!(page.evaluate_to_string(
        "JSON.stringify([child.runs,child.owner,child.denial,typeof runs,typeof escaped,mainTimer])",
        "check.js",TIMEOUT).unwrap(),
        r#"[2,"child","EvalError","undefined","undefined",true]"#);
}

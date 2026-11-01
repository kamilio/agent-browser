use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(2);
const LIMITS: Limits = Limits {
    memory_bytes: 24 << 20,
    stack_bytes: 512 << 10,
    source_bytes: 1 << 20,
};

#[test]
fn sheets_apply_in_tree_order_without_exposing_their_source_as_dom_text() {
    let mut page = PageRuntime::load_html_with_setup(LIMITS, r#"<!doctype html>
        <head><base href='/css/'><style>main {width:11px}</style>
        <link id=s rel='STYLESHEET' href='first.css#part'>
        <meta http-equiv='Content-Security-Policy' content="style-src 'none'; style-src-elem 'nonce-good'">
        <link rel=stylesheet href=blocked.css><link rel=stylesheet nonce=good href=next.css media=print>
        </head><body><main></main><script>
        const target = document.querySelector('main'), sheet = document.querySelector('#s');
        if (target.offsetWidth !== 33 || sheet.textContent !== '' || sheet.childNodes.length) throw Error('cascade');
        window.parserWidth = target.offsetWidth;
        </script></body>"#, "https://layout.test/index.html", None, TIMEOUT, |p| {
            for (path, width) in [("rules.css",33),("next.css",55),("blocked.css",99)] {
                p.register_virtual_response_with_headers(&format!("/css/{path}"), 200,
                    vec![("Content-Type".into(), "text/css;charset=UTF-8".into())], format!("main{{width:{width}px}}"))?;
            }
            p.register_virtual_response_with_headers("/css/first.css", 302, vec![("location".into(),"rules.css".into())], "")
        }).unwrap();
    assert_eq!(
        page.evaluate_to_string("parserWidth", "check.js", TIMEOUT)
            .unwrap(),
        "33"
    );
    page.evaluate(r#"
        const printLink=document.querySelector('[media]');
        printLink.media='screen';
        if (target.offsetWidth !== 55) throw Error('media change');
        printLink.remove();
        if (target.offsetWidth !== 33) throw Error('removed stylesheet');
        sheet.remove();
        if (target.offsetWidth !== 11) throw Error('detached link still contributes rules');
        const replacement=document.createElement('link');
        replacement.rel='stylesheet'; replacement.href='next.css'; replacement.setAttribute('nonce','good');
        const events=[];
        replacement.onload=()=>events.push('load:'+target.offsetWidth);
        replacement.onerror=()=>events.push('error');
        document.head.prepend(replacement);
    "#,"mutate.js", TIMEOUT).unwrap();
    page.advance_timers(Duration::ZERO, TIMEOUT).unwrap();
    page.evaluate(
        "if(events.join()!=='load:11') throw Error(events); document.head.appendChild(replacement)",
        "move.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(Duration::ZERO, TIMEOUT).unwrap();
    page.evaluate("if(target.offsetWidth!==55) throw Error('reorder');replacement.setAttributeNS(null,'href','blocked.css');replacement.removeAttribute('nonce')", "policy.js", TIMEOUT).unwrap();
    page.advance_timers(Duration::ZERO, TIMEOUT).unwrap();
    page.evaluate("if(target.offsetWidth!==11 || events.join()!=='load:11,load:55,error') throw Error(events)", "result.js", TIMEOUT).unwrap();
}

#[test]
fn frames_load_their_own_sheets_and_reject_invalid_responses() {
    let mut page = PageRuntime::load_html_with_setup(LIMITS, r#"<!doctype html>
        <style>main {width:7px}</style><main></main>
        <iframe sandbox="allow-same-origin" srcdoc="<link rel=stylesheet href='/child.css'><main></main>"></iframe>
        <iframe srcdoc="<link rel=stylesheet href='data:text/css,main%7Bwidth:70px%7D'><main></main><script>window.w=document.querySelector('main').offsetWidth</script>"></iframe>
        <link rel=stylesheet crossorigin href='https://other.test/x.css'>
        <link rel=stylesheet href='/wrong.css'><link rel=stylesheet href='/status.css'>
        <link rel=stylesheet integrity='sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=' href='/child.css'>"#,
        "https://layout.test/index.html", None, TIMEOUT, |p|{
            for (path,status,mime) in [("/child.css",200,"text/css"),("https://other.test/x.css",200,"text/css"),
                ("/wrong.css",200,"text/plain"),("/status.css",404,"text/css")] {
                p.register_virtual_response_with_headers(path,status,vec![("content-type".into(),mime.into())],"main{width:60px}")?;
            }
            Ok(())
        }).unwrap();
    assert_eq!(page.evaluate_to_string(
        "const fs=document.querySelectorAll('iframe'); [document.querySelector('main').offsetWidth,fs[0].contentDocument.querySelector('main').offsetWidth,fs[1].contentWindow.w].join()",
        "frames.js", TIMEOUT).unwrap(), "7,60,70");
}

#[test]
fn cssom_uses_fetch_origin_across_redirects_and_reloads() {
    let mut page = PageRuntime::load_html_with_setup(
        LIMITS,
        r#"
        <style>main {width:5px}</style>
        <link id="opaque" rel="stylesheet" href="/through-other">
        <link id="cors" rel="stylesheet" crossorigin href="https://cdn.test/public.css">
        <link id="denied" rel="stylesheet" crossorigin href="https://cdn.test/denied.css">
        <link id="dataLink" rel="stylesheet" href="data:text/css,b%7Bwidth:42px%7D">
        <main></main><b></b>
    "#,
        "https://page.test/start",
        None,
        TIMEOUT,
        |p| {
            p.register_virtual_response_with_headers(
                "/through-other",
                302,
                vec![("location".into(), "https://cdn.test/redirect".into())],
                "",
            )?;
            p.register_virtual_response_with_headers(
                "https://cdn.test/redirect",
                302,
                vec![("location".into(), "https://page.test/private.css".into())],
                "",
            )?;
            p.register_virtual_response_with_headers(
                "/private.css",
                200,
                vec![("Content-Type".into(), "text/css".into())],
                "main {width:81px}",
            )?;
            p.register_virtual_response_with_headers(
                "https://cdn.test/denied.css",
                200,
                vec![("Content-Type".into(), "text/css".into())],
                "main {width:12px}",
            )?;
            p.register_virtual_response_with_headers(
                "https://cdn.test/public.css",
                200,
                vec![
                    ("Content-Type".into(), "text/css".into()),
                    (
                        "Access-Control-Allow-Origin".into(),
                        "https://page.test".into(),
                    ),
                ],
                "p {height:20px}",
            )
        },
    )
    .unwrap();
    page.evaluate(r#"
        const target = document.querySelector('main'), dirty = opaque.sheet, readable = cors.sheet;
        const all = document.styleSheets;
        if (!dirty || dirty !== all[1] || dirty.ownerNode !== opaque || dirty.href !== 'https://page.test/through-other' ||
            target.offsetWidth !== 81 || denied.sheet !== null || all.length !== 4) throw Error('link load or identity');
        function assertOpaque(sheet) {
            for (const op of [() => sheet.cssRules, () => sheet.rules, () => sheet.insertRule('x {}', 8),
                    () => sheet.deleteRule(0), () => sheet.addRule('x','color:red'), () => sheet.removeRule()]) {
                let err; try { op() } catch (e) { err=e }
                if (err?.name !== 'SecurityError') throw Error('read or mutation of opaque sheet: '+err);
            }
        }
        assertOpaque(dirty);
        dirty.media = 'print';
        if (target.offsetWidth !== 5 || opaque.hasAttribute('media')) throw Error('opaque sheet media edit');
        assertOpaque(dirty);
        dirty.media.deleteMedium('print');
        if (target.offsetWidth !== 81) throw Error('opaque sheet media not restored');
        dirty.disabled = true;
        if (target.offsetWidth !== 5) throw Error('disabled opaque sheet still applied');
        dirty.disabled = false;
        if (target.offsetWidth !== 81) throw Error('reenabled sheet lost source');
        const unread = dataLink.sheet;
        dataLink.href = 'data:text/css,i%7Bwidth:15px%7D';
        if (readable.cssRules[0].selectorText !== 'p') throw Error('CORS sheet inaccessible');
        readable.insertRule('main {width:96px}', 1);
        if (target.offsetWidth !== 96) throw Error('CORS sheet mutation lost');
        cors.href='/through-other';
        if (cors.sheet !== null || readable.ownerNode !== null || target.offsetWidth !== 81) throw Error('stale owner');
        cors.removeAttribute('crossorigin');
    "#, "check.js", TIMEOUT).unwrap();
    for _ in 0..4 {
        page.advance_timers(Duration::ZERO, TIMEOUT).unwrap();
    }
    page.evaluate(r#"
        if (unread.ownerNode !== null || unread.cssRules[0].selectorText !== 'b' ||
            dataLink.sheet.cssRules[0].selectorText !== 'i') throw Error('retained sheet read replacement source');
        const replacement=cors.sheet;
        if (!replacement || replacement===readable || replacement!==all[2]) throw Error('reload identity');
        assertOpaque(replacement);
        readable.cssRules[1].style.width='101px';
        if (target.offsetWidth!==81) throw Error('old sheet changed replacement');
        opaque.remove(); assertOpaque(dirty);
        if (dirty.ownerNode !== null || all.length!==3) throw Error('removed sheet still associated');
    "#, "reload.js", TIMEOUT).unwrap();
}

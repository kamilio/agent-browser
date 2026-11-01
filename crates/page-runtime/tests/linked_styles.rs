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

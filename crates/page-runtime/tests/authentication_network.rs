use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;
#[test]
fn public_origin_fetch_and_xhr_after_load_use_real_responses() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 2 << 20,
        },
        "<body></body>",
        "https://accounts.vendor.com/login",
        None,
    )
    .unwrap();
    page.register_virtual_response_with_headers(
        "https://accounts.vendor.com/auth",
        401,
        vec![("content-type".into(), "application/json".into())],
        br#"{"step":"password"}"#,
    )
    .unwrap();
    page.evaluate(r#"
        globalThis.__initialPageLoadDone=true;
        globalThis.result='pending';
        fetch('/auth',{method:'POST',body:'fixture'}).then(async r=>result=JSON.stringify([r.status,await r.json()]));
        for(let i=0;i<6;i++) {
            const xhr=new XMLHttpRequest();xhr.open('POST','/auth',false);xhr.send('fixture');
            if(xhr.status!==401 || JSON.parse(xhr.responseText).step!=='password')throw Error('fabricated XHR success');
        }
    "#, "post-load-auth.js",Duration::from_secs(2)).unwrap();
    page.advance_timers(Duration::from_millis(50), Duration::from_secs(2))
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("result", "result.js", Duration::from_secs(2))
            .unwrap(),
        r#"[401,{"step":"password"}]"#
    );
}

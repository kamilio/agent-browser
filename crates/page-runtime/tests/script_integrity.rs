use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;
#[test]
fn inserted_scripts_verify_sha384_sha512_and_reject_a_wrong_stronger_digest() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 2 << 20,
        },
        "<head></head>",
        "https://login.example/",
        None,
    )
    .unwrap();
    page.register_virtual_response_with_headers(
        "https://cdn.example/init.js",
        200,
        vec![
            ("access-control-allow-origin".into(), "*".into()),
            ("content-type".into(), "text/javascript".into()),
        ],
        b"globalThis.booted=(globalThis.booted||0)+1",
    )
    .unwrap();
    let script = r#"globalThis.events=[];
    function add(integrity) {const s=document.createElement('script');s.crossOrigin='anonymous';s.integrity=integrity;s.src='https://cdn.example/init.js';s.onload=()=>events.push('load');s.onerror=()=>events.push('error');document.head.append(s);}
    add('sha256-q18pjLJxR2x91QMWAbFJqa2GnjdwAqKzUOMbmgxvEGg=');
    add('sha384-zz4GhCqZ+oJoTN689qwhOGLd934I+zw/6VE+qYbFcylRxWzX64Dh4nT8rcVavRAu');
    add('sha512-vWaGPczWB3LPAmzO1tR+ubO0Uk+8EUNiZW2expS25ZGD6sBcB/bZsYIbDCP0uBOB6VtdNNIJqpP/5TvBYbyvbA==');
    add('sha256-q18pjLJxR2x91QMWAbFJqa2GnjdwAqKzUOMbmgxvEGg=\tsha512-invalid');
    "#;
    page.evaluate(script, "fixture.js", Duration::from_secs(2))
        .unwrap();
    page.advance_timers(Duration::from_millis(10), Duration::from_secs(2))
        .unwrap();
    assert_eq!(page.evaluate_to_string("JSON.stringify([booted,events.filter(x=>x==='load').length,events.filter(x=>x==='error').length])","result.js",Duration::from_secs(2)).unwrap(),"[3,3,1]");
}

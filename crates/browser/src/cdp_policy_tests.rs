use super::*;

fn rpc(state: &mut CdpEngineState, method: &str, params: &str) -> String {
    let replies = handle_cdp_ws_rpc(
        "/devtools/page/page-1",
        &format!(
            r#"{{"id":42,"method":"{method}","params":{params},"sessionId":"cdp-session-page-1"}}"#
        ),
        "127.0.0.1:0",
        state,
    );
    replies
        .into_iter()
        .find(|r| extract_json_u64_field(r, "id") == Some(42))
        .unwrap()
}

#[test]
fn cdp_evaluation_respects_its_csp_flag_without_losing_trusted_access() {
    let mut state = CdpEngineState::default();
    state.targets.get_mut("page-1").unwrap().session.navigate_html(
        "https://example.test/",
        "<meta http-equiv='Content-Security-Policy' content=\"script-src 'none'\"><title>Protected</title><script>globalThis.untrusted=true</script>",
    ).unwrap();
    for (params, expected) in [
        (
            r#"{"expression":"document.title", "allowUnsafeEvalBlockedByCSP": false}"#,
            r#""value":"Protected""#,
        ),
        (
            r#"{"expression":"typeof untrusted"}"#,
            r#""value":"undefined""#,
        ),
        (
            r#"{"expression":"var debuggerValue=40;debuggerValue+2"}"#,
            r#""value":42"#,
        ),
        (r#"{"expression":"eval('6*7')"}"#, r#""value":42"#),
        (
            r#"{"expression":"Promise.resolve().then(()=>Function('return 42')())"}"#,
            r#""value":42"#,
        ),
        (
            r#"{"expression":"try{eval('42')}catch(e){e.name}","allowUnsafeEvalBlockedByCSP" : false}"#,
            r#""value":"EvalError""#,
        ),
        (
            r#"{"expression":"try{Function('return 42')()}catch(e){e.name}","allowUnsafeEvalBlockedByCSP":false}"#,
            r#""value":"EvalError""#,
        ),
        (
            r#"{"expression":"new Promise(r=>setTimeout(()=>{try{r(eval('42'))}catch(e){r(e.name)}},1))"}"#,
            r#""value":"EvalError""#,
        ),
    ] {
        let response = rpc(&mut state, "Runtime.evaluate", params);
        assert!(!response.contains("exceptionDetails"), "{response}");
        assert!(response.contains(expected), "{params}: {response}");
    }
    let response = rpc(
        &mut state,
        "Runtime.callFunctionOn",
        r#"{"functionDeclaration":"function(){return Function('return 42')()}","objectId":"obj-window"}"#,
    );
    assert!(response.contains(r#""value":42"#), "{response}");
    let response = rpc(
        &mut state,
        "Runtime.evaluate",
        r#"{"expression":"throw Error('inspector failure')"}"#,
    );
    assert!(
        response.contains("exceptionDetails") && response.contains("inspector failure"),
        "{response}"
    );
    let response = rpc(
        &mut state,
        "Runtime.evaluate",
        r#"{"expression":"document.title","allowUnsafeEvalBlockedByCSP":false}"#,
    );
    assert!(response.contains(r#""value":"Protected""#), "{response}");
}

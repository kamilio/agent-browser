use agent_browser_page_runtime::{Limits, PageRuntime, RuntimeError};
use std::time::Duration;

const LIMITS: Limits = Limits {
    memory_bytes: 32 << 20,
    stack_bytes: 512 << 10,
    source_bytes: 1 << 20,
};
const TIMEOUT: Duration = Duration::from_secs(2);
const RECEIVE: &str = "(value, threw) => { globalThis.completion = {value, threw}; }";

fn protected_page() -> PageRuntime {
    PageRuntime::load_html_with_setup(
        LIMITS,
        "<title>Protected</title><script>globalThis.pageRan = true</script>",
        "https://example.test/",
        None,
        TIMEOUT,
        |page| page.set_csp_header("script-src 'none'"),
    )
    .unwrap()
}

#[test]
fn debugger_completion_does_not_use_the_pages_eval() {
    let mut page = protected_page();
    page.evaluate(
        "globalThis.eval = () => { throw Error('page eval called'); };",
        "setup.js",
        TIMEOUT,
    )
    .unwrap();
    for (source, check) in [
        (
            "document.title",
            "completion.value === 'Protected' && !completion.threw",
        ),
        (
            "var inspected = 40; inspected + 2",
            "completion.value === 42 && !completion.threw",
        ),
        (
            "'a\0b'",
            "completion.value.length === 3 && completion.value.charCodeAt(1) === 0",
        ),
        (
            "({answer:42})",
            "completion.value.answer === 42 && !completion.threw",
        ),
        ("throw 17", "completion.value === 17 && completion.threw"),
        (
            "if (",
            "completion.value instanceof SyntaxError && completion.threw",
        ),
    ] {
        page.evaluate_for_inspector(source, RECEIVE, false, TIMEOUT)
            .unwrap();
        assert_eq!(
            page.evaluate_to_string(check, "check.js", TIMEOUT).unwrap(),
            "true",
            "{source}"
        );
    }
    assert_eq!(
        page.evaluate_to_string("typeof pageRan", "check.js", TIMEOUT)
            .unwrap(),
        "undefined"
    );
}

#[test]
fn debugger_eval_override_covers_microtasks_but_not_later_tasks() {
    let mut page = protected_page();
    page.evaluate_for_inspector(
        r#"
        globalThis.microtask = 0;
        Promise.resolve().then(() => { microtask = eval('42'); });
        setTimeout(() => { try { eval('42'); } catch(e) { globalThis.timerError = e.name; } }, 1);
        [eval('21*2'), Function('return 6*7')(), setTimeout('globalThis.stringTimerRan = true', 0)]
    "#,
        RECEIVE,
        true,
        TIMEOUT,
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string(
            "JSON.stringify([completion.value,microtask])",
            "check.js",
            TIMEOUT
        )
        .unwrap(),
        "[[42,42,0],42]"
    );
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    page.evaluate_for_inspector(
        "try { eval('42'); } catch (e) { e.name; }",
        RECEIVE,
        false,
        TIMEOUT,
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string(
            "JSON.stringify([completion.value,timerError,typeof stringTimerRan,typeof pageRan])",
            "check.js",
            TIMEOUT
        )
        .unwrap(),
        "[\"EvalError\",\"EvalError\",\"undefined\",\"undefined\"]"
    );
}

#[test]
fn debugger_override_does_not_survive_callback_errors_or_timeouts() {
    let mut page = protected_page();
    assert!(
        page.evaluate_for_inspector(
            "42",
            "() => { throw Error('receiver failed'); }",
            true,
            TIMEOUT
        )
        .is_err()
    );
    // Live pages survive an interrupted command; their CSP must survive too.
    page.set_live_socket_enabled(true).unwrap();
    assert_eq!(
        page.evaluate_for_inspector("for(;;){}", RECEIVE, true, Duration::from_millis(10)),
        Err(RuntimeError::TimedOut)
    );
    page.evaluate_for_inspector(
        "try { Function('return 42')(); } catch (e) { e.name; }",
        RECEIVE,
        false,
        TIMEOUT,
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("completion.value", "check.js", TIMEOUT)
            .unwrap(),
        "EvalError"
    );
}

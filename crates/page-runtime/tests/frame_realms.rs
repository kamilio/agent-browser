use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(2);

fn page(html: &str) -> PageRuntime {
    PageRuntime::from_html(
        Limits {
            memory_bytes: 24 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        html,
        "https://frames.test/",
        None,
    )
    .unwrap()
}

#[test]
fn iframe_callbacks_keep_their_own_global_even_when_bound_or_proxied() {
    let mut page = page("<iframe></iframe><iframe></iframe><iframe></iframe>");
    page.evaluate(
        r#"
        const [scheduler, owner, errors] = [frames[0], frames[1], frames[2]];
        const result = [];
        window.onerror = scheduler.onerror = errors.onerror = () => result.push('wrong window');
        owner.reportError = () => result.push('overridable reporter');
        owner.onerror = (message, url, line, col, error) => {
            result.push(error instanceof errors.Error && !(error instanceof owner.Error));
            return true;
        };
        const fn = owner.Function('throw new parent.frames[2].Error("expected")');
        scheduler.queueMicrotask(fn.bind(scheduler));
        scheduler.setTimeout(new Proxy(fn, {}), 0);
    "#,
        "callbacks.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("result.join()", "result.js", TIMEOUT)
            .unwrap(),
        "true,true"
    );
}

#[test]
fn child_constructors_have_own_descriptors_and_can_be_deleted() {
    let mut page = page("<iframe></iframe>");
    assert_eq!(
        page.evaluate_to_string(
            r#"
        const child = frames[0];
        const descriptor = Object.getOwnPropertyDescriptor(child, 'Array');
        const distinct = child.Array !== Array;
        const deleted = delete child.Array;
        [descriptor?.configurable, descriptor?.writable, descriptor?.enumerable,
         distinct, deleted, 'Array' in child].join();
    "#,
            "properties.js",
            TIMEOUT
        )
        .unwrap(),
        "true,true,false,true,true,false"
    );
}

#[test]
fn inherited_policy_blocks_eval_but_allows_an_authorized_child_script() {
    let mut page = page(
        r#"<meta http-equiv="Content-Security-Policy" content="script-src 'self' 'unsafe-inline'"><iframe srcdoc="<script>window.ran = true</script>"></iframe>"#,
    );
    assert_eq!(
        page.evaluate_to_string(
            r#"
        const child = frames[0];
        let blocked = false;
        try { child.eval('window.dynamic = true'); }
        catch (e) { blocked = e instanceof child.EvalError; }
        [child.ran, blocked, child.dynamic === undefined].join();
    "#,
            "policy.js",
            TIMEOUT
        )
        .unwrap(),
        "true,true,true"
    );
}

#[test]
fn messages_from_child_scripts_identify_the_sending_window() {
    let mut page = page("<body></body>");
    page.evaluate(
        r#"
        const frame = document.createElement('iframe');
        let correct = false;
        addEventListener('message', e => { correct = e.source === frame.contentWindow; });
        frame.srcdoc = '<script>parent.postMessage(42, "*")<\/script>';
        document.body.append(frame);
        void frame.contentWindow;
    "#,
        "message.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(100), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("correct", "message.js", TIMEOUT)
            .unwrap(),
        "true"
    );
}

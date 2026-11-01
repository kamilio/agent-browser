use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn listener_exceptions_are_reported_without_canceling_dispatch_or_anchor_activation() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 * 1024 * 1024,
            stack_bytes: 512 * 1024,
            source_bytes: 1024 * 1024,
        },
        "<body><a href='/next'>Next article</a></body>",
        "https://events.example/",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        const errors = [], calls = [];
        addEventListener('error', event => { errors.push(event.error.message); event.preventDefault(); });
        const link = document.querySelector('a');
        link.onclick = () => { throw Error('inline'); };
        link.addEventListener('click', () => { throw Error('listener'); }, {once: true});
        link.addEventListener('click', () => calls.push('link'));
        document.addEventListener('click', () => calls.push('document'));
        link.click();
        if (globalThis.__pendingPageNavigation?.url !== 'https://events.example/next') throw Error('Error canceled anchor navigation');
        if (calls.join(',') !== 'link,document' || errors.join(',') !== 'inline,listener') throw Error('Dispatch stopped or errors lost');
        globalThis.__pendingPageNavigation = null;
        link.addEventListener('click', event => event.preventDefault());
        link.click();
        if (globalThis.__pendingPageNavigation) throw Error('Explicit cancellation ignored');
        const target = new EventTarget();
        target.addEventListener('custom', () => { throw Error('standalone'); });
        target.addEventListener('custom', () => calls.push('standalone'));
        if (!target.dispatchEvent(new Event('custom'))) throw Error('Standalone event canceled');
        if (calls.at(-1) !== 'standalone' || errors.at(-1) !== 'standalone') throw Error('Standalone listener failure');
    "#, "listener-errors.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn explicit_reports_stay_with_the_receiver_and_do_not_inspect_page_objects() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 24 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<iframe></iframe>", "https://events.example/", None,
    ).unwrap();
    page.evaluate(r#"
        const frame = document.querySelector('iframe').contentWindow, calls = [];
        let accessed = 0;
        const hostile = new Proxy({}, {get(){accessed++}, getPrototypeOf(){accessed++}, getOwnPropertyDescriptor(){accessed++}});
        const unsafeError = new Error();
        Object.defineProperty(unsafeError, 'message', {get(){accessed++}});
        window.onerror = function(message, file, line, column, reason) {
            calls.push(reason);
            if (reason === hostile) {
                reportError('recursive');
                frame.reportError(unsafeError);
            }
            return true;
        };
        let fromFrame;
        frame.onerror = function(...args) {
            if (this === frame && args.length === 5) fromFrame = args[4];
            return true;
        };
        window.reportError(hostile);
        if (accessed || calls.length !== 1 || calls[0] !== hostile || fromFrame !== unsafeError)
            throw Error('report inspected the value or dispatched to the wrong global');
        frame.addEventListener('error', e => {
            if (!e.defaultPrevented || !e.isTrusted || e.target !== frame) throw Error('bad frame event');
            calls.push(e.error);
        });
        const unbound = frame.reportError;
        unbound(42);
        if (fromFrame !== 42 || calls[1] !== 42) throw Error('unbound method lost its window');
        document.querySelector('iframe').remove();
        unbound(43);
        if (fromFrame !== 42 || calls.length !== 2) throw Error('inactive Window invoked a listener');
        try { reportError.call({}, 1); throw Error('accepted invalid receiver'); }
        catch (e) { if (!(e instanceof TypeError)) throw e; }
        window.onerror = null;
        reportError(hostile);
        if (accessed) throw Error('console fallback inspected the value');
    "#, "report.js", timeout).unwrap();
}

#[test]
fn worker_reports_are_local_unless_the_error_is_unhandled() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 24 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<body>", "https://events.example/", None,
    ).unwrap();
    page.evaluate(r#"
        const seen = [], forwarded = [];
        window.onerror = () => { seen.push('wrong window'); };
        const worker = new Worker(URL.createObjectURL(new Blob([`
            self.onerror = function(...args) {
                self.postMessage([this === self, args.length, args[4]]);
                return true;
            };
            const canceled = !self.dispatchEvent(new ErrorEvent('error', {error:'synthetic', cancelable:true}));
            self.postMessage([canceled]);
            self.onerror = null;
            self.addEventListener('error', e => {
                self.postMessage([e.error, e.target === self, e.isTrusted]);
                if (e.error === 'handled') e.preventDefault();
            });
            reportError('handled');
            self.reportError('unhandled');
        `], {type:'text/javascript'})));
        worker.onmessage = e => seen.push(...e.data);
        worker.onerror = e => forwarded.push(e.message, e.error, e.isTrusted);
    "#, "worker-report.js", timeout).unwrap();
    page.advance_timers(Duration::from_millis(50), timeout).unwrap();
    page.evaluate(r#"
        if (seen.join() !== 'true,5,synthetic,true,handled,true,true,unhandled,true,true' ||
            forwarded.join() !== 'unhandled,,true') throw Error(JSON.stringify({seen,forwarded}));
    "#, "check.js", timeout).unwrap();
}

#[test]
fn child_window_error_handlers_distinguish_error_events_from_ordinary_events() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits { memory_bytes: 24 << 20, stack_bytes: 512 << 10, source_bytes: 1 << 20 },
        "<iframe srcdoc='<frameset></frameset>'></iframe>", "https://events.example/", None,
    ).unwrap();
    page.evaluate(r#"
        const win = document.querySelector("iframe").contentWindow;
        const frameset = win.document.querySelector("frameset"), reason = {}, seen = [];
        frameset.onerror = function(...args) { seen.push([this, ...args]); return true; };
        for (const target of [win, frameset]) {
            const event = new ErrorEvent("error", {message:"child", filename:"f", lineno:1, colno:2,
                error:reason, bubbles:true, cancelable:true});
            if (target.dispatchEvent(event)) throw Error("ErrorEvent was not canceled");
            const [receiver,message,file,line,column,value] = seen.pop();
            if (receiver !== win || message !== "child" || file !== "f" || line !== 1 ||
                column !== 2 || value !== reason) throw Error("wrong ErrorEvent arguments");
            const ordinary = new Event("error", {bubbles:true, cancelable:true});
            if (!target.dispatchEvent(ordinary)) throw Error("ordinary Event was canceled");
            const args = seen.pop();
            if (args.length !== 2 || args[0] !== win || args[1] !== ordinary)
                throw Error("wrong Event arguments");
        }
    "#, "child-errors.js", timeout).unwrap();
}

#[test]
fn microtasks_report_throws_in_order_and_ignore_callback_return_values() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<body>",
        "https://events.example/",
        None,
    )
    .unwrap();
    page.evaluate(
        r#"
        const seen = [], reason = {};
        window.onerror = (_, file, line, column, error) => {
            seen.push(error === reason ? 'error' : 'wrong error');
            return true;
        };
        queueMicrotask(() => { throw reason; });
        Promise.resolve().then(() => seen.push('promise'));
        queueMicrotask(function() {
            'use strict';
            seen.push(this === undefined ? 'callback' : 'wrong receiver');
            return {get then() { seen.push('read then'); }};
        });
    "#,
        "microtasks.js",
        timeout,
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("seen.join()", "results.js", timeout)
            .unwrap(),
        "error,promise,callback"
    );
}

#[test]
fn text_and_prepared_stacks_keep_the_full_function_name() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "",
        "https://errors.test/",
        None,
        timeout,
    )
    .unwrap();
    page.evaluate(r#"
        const name = 'capture\0🚀é', capture = ({[name](){return new DOMException()}})[name];
        let conversions = 0;
        Error.stackTraceLimit = {valueOf(){conversions++; return 1.75}};
        if (capture().stack.split('\n')[0].indexOf(name) < 0 || conversions !== 1)
            throw Error('truncated function name or incorrect limit conversion');
        Error.prepareStackTrace = (_, sites) => sites.map(site => site.getFunctionName());
        const names = capture().stack;
        if (names.length !== 1 || names[0] !== name || conversions !== 2)
            throw Error('call site lost its name');
        Error.prepareStackTrace = undefined;
        Error.stackTraceLimit = 10;
    "#, "stack.js", timeout).unwrap();
}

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
        }, {once:true});
        const detached = frame.reportError;
        document.querySelector('iframe').remove();
        detached(42);
        if (fromFrame !== 42 || calls[1] !== 42) throw Error('detached method lost its window');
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
        if (seen.join() !== 'handled,true,true,unhandled,true,true' ||
            forwarded.join() !== 'unhandled,,true') throw Error(JSON.stringify({seen,forwarded}));
    "#, "check.js", timeout).unwrap();
}

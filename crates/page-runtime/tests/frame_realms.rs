use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(2);

fn page(html: &str) -> PageRuntime {
    PageRuntime::load_html(
        Limits {
            memory_bytes: 24 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        html,
        "https://frames.test/",
        None,
        TIMEOUT,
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
fn policy_tightens_at_the_meta_and_parser_scripts_do_not_call_page_eval() {
    let mut page = page("<body></body>");
    page.evaluate(r#"
        const f = document.createElement('iframe');
        f.srcdoc = `<script>window.log = [eval('1')]; window.saved = eval; eval = () => log.push('intercepted');</script>
            <meta http-equiv="Content-Security-Policy" content="script-src 'unsafe-inline' 'report-sample'">
            <script>log.push(2); throw Error();</script><script>log.push(3);</script>`;
        document.body.append(f);
        const w = f.contentWindow, reports = [];
        w.document.addEventListener('securitypolicyviolation', e => reports.push(e));
        const constructors = [w.Function, w.saved];
        for (const compile of constructors) {
            try { compile('42'); throw Error('accepted blocked compilation'); }
            catch (e) { if (!(e instanceof w.EvalError)) throw e; }
        }
        if (eval('2 + 2') !== 4 || w.log.join() !== '1,2,3') throw Error(w.log);
    "#,"ordering.js",TIMEOUT).unwrap();
    page.advance_timers(Duration::from_millis(5), TIMEOUT)
        .unwrap();
    assert_eq!(page.evaluate_to_string(
        "reports.length === 2 && reports.every(e => e.target === w.document && e.blockedURI === 'eval') && reports[0].sample === 'function anonymous(\\n) {\\n42\\n}' && reports[1].sample === '42'",
        "reports.js",TIMEOUT).unwrap(), "true");
}

#[test]
fn sandboxed_same_origin_frame_preserves_inherited_eval_policy() {
    let mut page = page(
        r#"<meta http-equiv="Content-Security-Policy" content="script-src 'unsafe-inline'">
        <iframe sandbox="allow-same-origin" srcdoc="<body><noscript><b>inert</b></noscript><script>window.ran=true</script>"></iframe>"#,
    );
    assert_eq!(
        page.evaluate_to_string(
            r#"
        const w = frames[0]; let blocked = false;
        try { w.eval('42'); } catch(e) { blocked = e instanceof w.EvalError; }
        [w.ran === undefined, !!w.document.querySelector('noscript b'), blocked].join();
    "#,
            "sandbox.js",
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

#[test]
fn fetched_child_uses_its_response_policy_for_dynamic_code() {
    let mut page = page("<body></body>");
    page.set_csp_header("script-src 'self'").unwrap();
    page.register_virtual_response_with_headers(
        "/child", 200,
        vec![("Content-Type".into(),"text/html".into()),("Content-Security-Policy".into(),"script-src 'unsafe-inline' 'unsafe-eval'".into())],
        "<script>try { parent.eval('1'); } catch(e) { window.parentBlocked = e instanceof parent.EvalError; }</script>"
    ).unwrap();
    assert_eq!(
        page.evaluate_to_string(
            r#"
        const f = document.createElement('iframe');
        f.src = '/child'; document.body.append(f);
        const w = f.contentWindow;
        [w.parentBlocked, w.eval('19'), w.Function('return 23')()].join();
    "#,
            "response-policy.js",
            TIMEOUT
        )
        .unwrap(),
        "true,19,23"
    );
}

#[test]
fn borrowed_window_messages_keep_the_invoker_and_skip_detached_targets() {
    let mut page =
        page("<body><iframe srcdoc='<iframe></iframe>'></iframe><iframe></iframe></body>");
    page.evaluate(r#"
        const outer = frames[0], inner = outer.document.querySelector('iframe').contentWindow;
        const receiver = frames[1], results = [];
        receiver.onmessage = e => results.push(e.data, e.source === inner, e.origin);
        inner.Function('receiver', 'post', 'post.call(receiver, "borrowed", "/")')(receiver, outer.postMessage);
        const send = receiver.postMessage;
        send('detached method', '/');
        const marker = {};
        try { send({ get payload() { throw marker } }); throw Error('missing exception'); }
        catch(e) { if (e !== marker) throw e; }
        outer.onmessage = () => results.push('removed target');
        outer.postMessage(42, '*');
        document.querySelector('iframe').remove();
    "#, "routing.js", TIMEOUT).unwrap();
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("results.join()", "routing.js", TIMEOUT)
            .unwrap(),
        "borrowed,true,https://frames.test,detached method,false,https://frames.test"
    );
}

#[test]
fn slash_matches_an_inherited_opaque_origin_but_an_explicit_data_url_does_not() {
    let mut page = PageRuntime::load_html(
        Limits {
            memory_bytes: 24 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<iframe></iframe>",
        "data:text/html,opaque",
        None,
        TIMEOUT,
    )
    .unwrap();
    page.evaluate(
        r#"
        const inherited = frames[0], got = [];
        inherited.onmessage = e => got.push(e.data + ':' + e.origin);
        inherited.postMessage('default', '/');
        inherited.postMessage('wildcard', '*');
        inherited.postMessage('explicit opaque', 'data:text/html,opaque');
    "#,
        "opaque.js",
        TIMEOUT,
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("got.join()", "result.js", TIMEOUT)
            .unwrap(),
        "default:null,wildcard:null"
    );
}

#[test]
fn promise_jobs_remember_the_registering_window_even_when_another_window_settles() {
    let mut page = page("<iframe></iframe><iframe></iframe>");
    page.evaluate(r#"
        const registrar = frames[0], resolver = frames[1], results = [];
        onmessage = e => results.push(e.data + ':' + (e.source === registrar ? 'registrar' :
            e.source === resolver ? 'resolver' : e.source === window ? 'top' : 'unknown'));
        const register = registrar.Function('p', 'method', 'tag',
            'p[method](parent.postMessage.bind(parent,tag,"*"))');
        const settle = resolver.Function('f', 'f()');
        register(Promise.resolve(), 'then', 'fulfilled');
        register(Promise.reject(), 'catch', 'rejected');
        for (const reject of [false, true]) {
            let complete;
            const p = new Promise((yes,no) => { complete = reject ? no : yes; });
            register(p, reject ? 'catch' : 'then', reject ? 'pending-reject' : 'pending-fulfill');
            // An author function in a different realm takes precedence over the backup.
            registrar.Function('p', 'fn', 'p.then(fn,fn)')(p,
                resolver.Function('parent.postMessage("explicit","*")'));
            settle(complete);
        }
        registrar.Function('Promise.resolve({then:parent.postMessage.bind(parent,"thenable","*",[])})')();
        Promise.resolve().then(postMessage.bind(window, 'last', '*'));
    "#, "promise-jobs.js", TIMEOUT).unwrap();
    page.advance_timers(Duration::from_millis(10), TIMEOUT)
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("results.join()", "results.js", TIMEOUT)
            .unwrap(),
        "fulfilled:registrar,rejected:registrar,pending-fulfill:registrar,explicit:resolver,pending-reject:registrar,explicit:resolver,thenable:registrar,last:top"
    );
}

#[test]
fn child_event_interfaces_use_the_child_realm_and_dispatch_to_either_window() {
    let mut page = page(
        "<meta http-equiv='Content-Security-Policy' content=\"script-src 'self'\"><iframe></iframe>",
    );
    let result = page.evaluate_to_string(r#"
        const w = frames[0], CE = w.CustomEvent, E = w.Event;
        const detail = {}, event = new CE('child', {detail, __trusted:true});
        let caught, seen = [];
        try { new CE(); } catch(e) { caught = e; }
        addEventListener('child', e => seen.push(e === event && !e.isTrusted && e.detail === detail));
        w.addEventListener('child', e => seen.push(e.target === w && e instanceof E));
        dispatchEvent(event);
        w.dispatchEvent(event);
        w.CustomEvent = null;
        const legacy = w.document.createEvent('CustomEvent');
        legacy.initCustomEvent('legacy', true, true, detail);
        [CE !== CustomEvent, E !== Event, CE instanceof w.Function, caught instanceof w.TypeError,
         !(event instanceof Event), Object.getPrototypeOf(CE.prototype) === E.prototype,
         Object.getPrototypeOf(E.prototype) === w.Object.prototype,
         legacy instanceof CE, legacy.detail === detail, ...seen].join()
    "#, "events.js", TIMEOUT).unwrap();
    assert_eq!(
        result,
        "true,true,true,true,true,true,true,true,true,true,true"
    );
}

#[test]
fn blank_frame_globals_survive_reflection_and_keep_edits_when_its_script_starts() {
    let mut page = page("<body><iframe></iframe><iframe></iframe></body>");
    let result = page.evaluate_to_string(r#"
        const [w, sibling] = [frames[0], frames[1]];
        const keys = Reflect.ownKeys(w);
        if (!keys.includes('Math') || !keys.includes('Infinity')) throw Error('missing globals');
        if (!delete w.Math || Object.hasOwn(w, 'Math') || 'Math' in w) throw Error('failed deletion');
        Reflect.defineProperty(w, 'JSON', {value: 42});
        if (Reflect.set(w,'Infinity',0) || Reflect.deleteProperty(w,'undefined')) throw Error('modified constant');
        const desc = Object.getOwnPropertyDescriptor(w, 'Infinity');
        if (desc.value !== Infinity || desc.writable || desc.configurable || desc.enumerable)
            throw Error('wrong constant descriptor');
        if (w.Array === sibling.Array || w.Array.prototype.constructor !== w.Array) throw Error('shared realm');
        if (Reflect.setPrototypeOf(w, {}) || Reflect.preventExtensions(w)) throw Error('WindowProxy invariants');
        w.eval('[typeof Math,JSON,globalThis === window].join()')
    "#, "frame-globals.js", TIMEOUT).unwrap();
    assert_eq!(result, "undefined,42,true");
}

#[test]
fn meta_policy_applies_before_the_first_intrinsic_is_requested() {
    let mut page = page("<body></body>");
    let result = page.evaluate_to_string(r#"
        const frame = document.createElement('iframe');
        frame.srcdoc = '<meta http-equiv="Content-Security-Policy" content="script-src &#39;none&#39;">';
        document.body.append(frame);
        const w = frame.contentWindow;
        const descriptor = Object.getOwnPropertyDescriptor(w, 'globalThis');
        if (descriptor.value !== w || descriptor.enumerable || !descriptor.writable || !descriptor.configurable)
            throw Error('wrong child globalThis');
        try { w.Function('return 1')(); throw Error('ignored child policy'); }
        catch (e) { e instanceof w.EvalError; }
    "#, "meta-first.js", TIMEOUT).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn unqualified_frame_event_methods_use_their_window_and_honor_explicit_receivers() {
    let mut page = page("<iframe></iframe><iframe></iframe>");
    page.evaluate(
        r#"
        const child = frames[0], sibling = frames[1];
        let topCalls = 0;
        addEventListener('probe', () => topCalls++);
        child.eval(`
            window.calls = 0;
            const listener = () => calls++;
            addEventListener('probe', listener);
            dispatchEvent(new Event('probe'));
            removeEventListener('probe', listener);
            dispatchEvent(new Event('probe'));
        `);
        let borrowedCalls = 0;
        const listener = () => borrowedCalls++;
        child.addEventListener.call(sibling, 'probe', listener);
        child.dispatchEvent.call(sibling, new Event('probe'));
        child.removeEventListener.call(sibling, 'probe', listener);
        child.dispatchEvent.call(sibling, new Event('probe'));
        if (child.calls !== 1 || borrowedCalls !== 1 || topCalls !== 0)
            throw Error([child.calls, borrowedCalls, topCalls]);
    "#,
        "frame-events.js",
        TIMEOUT,
    )
    .unwrap();
}

#[test]
fn frame_literals_and_optional_libraries_keep_independent_intrinsics() {
    let mut page = page("<body></body>");
    page.evaluate(
        r#"
        const probes = [
            `new Date(0).getUTCFullYear() === 1970`,
            `Object.getPrototypeOf(JSON.parse('{"a":1}')) === Object.prototype`,
            `new Proxy({a:1}, {}).a === 1`,
            `new Map([[1, 2]]).get(1) === 2`,
            `new Set([1,1]).size === 1`,
            `new Uint16Array([5]).buffer instanceof ArrayBuffer`,
            `new DataView(new ArrayBuffer(4)).getUint32(0) === 0`,
            `new WeakRef(document).deref() === document`,
            `typeof new FinalizationRegistry(() => {}) === 'object'`,
            `atob(btoa('hello')) === 'hello'`,
            `typeof performance.now() === 'number'`,
        ];
        for (const probe of probes) {
            const f = document.createElement('iframe');
            f.srcdoc = `<script>
                window.literal = [1,2].map(x => x + 1).join() === '2,3' && /ab/.test('abc');
                window.promise = (async () => 42)();
                window.generated = [...(function*(){ yield 3 })()][0] === 3;
                window.library = ${probe};
            <` + `/script>`;
            document.body.append(f);
            const w = f.contentWindow;
            if (!w.literal || !w.generated || !w.library || !(w.promise instanceof w.Promise))
                throw Error('failed library: ' + probe);
            if (w.Object === Object || w.Array === Array || w.Promise === Promise || w.RegExp === RegExp)
                throw Error('shared prototypes');
            f.remove();
        }
    "#,
        "frame-intrinsics.js",
        TIMEOUT,
    )
    .unwrap();
}

#[test]
fn delayed_intrinsics_preserve_window_edits_and_existing_objects() {
    let mut page = page("<iframe></iframe>");
    page.evaluate(
        r#"
        const w = frames[0];
        const object = w.eval('({a:1})');
        const array = w.eval('[1,2]');
        const objectPrototype = w.Object.prototype, arrayPrototype = w.Array.prototype;
        delete w.Date;
        delete w.Uint8Array;
        const replacement = {};
        w.Map = replacement;
        const parsed = w.JSON.parse('{"b":2}');
        if ('Date' in w || 'Uint8Array' in w || w.Map !== replacement)
            throw Error('initialization overwrote window edits');
        if (Object.getPrototypeOf(parsed) !== objectPrototype ||
            Object.getPrototypeOf(object) !== objectPrototype ||
            Object.getPrototypeOf(array) !== arrayPrototype || array.join() !== '1,2')
            throw Error('initialization replaced existing prototypes');
        if (w.Set === Set || w.ArrayBuffer === ArrayBuffer)
            throw Error('shared optional intrinsics');
    "#,
        "frame-intrinsic-edits.js",
        TIMEOUT,
    )
    .unwrap();
}

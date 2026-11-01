use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

const LIMITS: Limits = Limits {
    memory_bytes: 16 << 20,
    stack_bytes: 1 << 20,
    source_bytes: 1 << 20,
};

#[test]
fn structured_messages_preserve_graphs_and_validate_ownership() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html(
        LIMITS,
        "<!doctype html>",
        "https://messages.test/",
        None,
        timeout,
    )
    .unwrap();
    page.evaluate(r#"
        const buffer = new ArrayBuffer(4), view = new Uint8Array(buffer);
        const channel = new MessageChannel();
        let delivered = 0, checkpoint = false;
        onmessage = e => {
            if (!checkpoint || !e.isTrusted || !(e instanceof MessageEvent)) throw Error('incorrect message task');
            delivered++;
            const copy = e.data;
            if (copy.self !== copy || copy.map.get(copy) !== copy.view ||
                copy.view.buffer !== copy.buffer || copy.view[1] !== 99 ||
                Object.getPrototypeOf(copy) !== Object.prototype || copy.__proto__ !== copy.view ||
                copy.port !== e.ports[0]) throw Error('lost graph identity, bytes or port');
            copy.port.postMessage('moved');
        };
        let received;
        channel.port2.onmessage = e => received = e.data;
        const data = {buffer, view, port:channel.port1, get last() { view[1] = 99; }};
        data.self = data;
        data.map = new Map([[data, view]]);
        Object.defineProperty(data, '__proto__', {value:view, enumerable:true});
        postMessage(data, {targetOrigin:'https://messages.test/path', transfer:[buffer, channel.port1]});
        if (!buffer.detached || delivered !== 0) throw Error('transfer failed: '+buffer.detached+' '+delivered);
        Promise.resolve().then(() => { checkpoint = true; });
        const discarded = new ArrayBuffer(1);
        postMessage(0, 'https://elsewhere.test', [discarded]);
        if (!discarded.detached || delivered !== 0) throw Error('origin filter');
        const kept = new ArrayBuffer(1);
        try { postMessage(0, 'https://[', [kept]); throw Error('accepted URL'); }
        catch (e) { if (e.name !== 'SyntaxError') throw e; }
        const marker = Error();
        try { structuredClone({get key() {throw marker}}, {transfer:[kept]}); }
        catch (e) { if (e !== marker) throw e; }
        try { structuredClone(0, {transfer:[kept, kept]}); throw Error('accepted duplicate'); }
        catch (e) { if (e.name !== 'DataCloneError') throw e; }
        if (kept.detached) throw Error('detached on failure');
        const flat = structuredClone({ ['__proto__']: 12n, value: -0, [Symbol()]: true });
        if (flat.__proto__ !== 12n || !Object.is(flat.value, -0) ||
            Reflect.ownKeys(flat).length !== 2 || Object.getPrototypeOf(flat) !== Object.prototype)
            throw Error('incorrect flat record');
        let calls = 0;
        const mixed = structuredClone({ get a() { calls++; return { x: 3 }; }, b: 2 });
        if (calls !== 1 || mixed.a.x !== 3) throw Error('incorrect getter traversal');
        const paused = new MessageChannel();
        paused.port1.postMessage('queued');
        const moved = structuredClone(paused.port2, {transfer:new Set([paused.port2])});
        let queued;
        moved.onmessage = e => queued = e.data;
        const proxy = new Proxy({}, {getPrototypeOf() {throw marker}, ownKeys() {throw marker}});
        try { structuredClone(proxy); throw Error('accepted proxy'); }
        catch (e) { if (e.name !== 'DataCloneError') throw e; }
    "#, "structured-clone.js", timeout).unwrap();
    page.advance_timers(Duration::ZERO, timeout).unwrap();
    assert_eq!(
        page.evaluate_to_string(
            "delivered === 1 && received === 'moved' && queued === 'queued'",
            "check.js",
            timeout
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn populated_file_list_is_live_on_input_and_independent_after_clone() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html(
        LIMITS,
        "<form><input id=upload name=docs type=file value=ignored></form>",
        "https://files.test/",
        None,
        timeout,
    )
    .unwrap();
    page.evaluate(
        r#"
        (async () => {
            const dt = new DataTransfer(), input = document.querySelector('#upload');
            const form = document.querySelector('form');
            const a = new File(['one'], 'a.txt'), b = new File(['two'], 'b.txt');
            dt.items.add('note', 'text/plain');
            dt.items.add(a);
            dt.items.add(b);
            input.files = dt.files;
            const copy = structuredClone({files:input.files, b});
            if (copy.files.item(1) !== copy.b || copy.b === b || await copy.b.text() !== 'two')
                throw Error('cloned file identity or contents');
            dt.items.remove(1);
            if (input.files !== dt.files || input.files[0] !== b || input.files.length !== 1 ||
                input.value !== 'C:\\fakepath\\b.txt' || new FormData(form).get('docs') !== b)
                throw Error('input did not follow the live list');
            if (copy.files.length !== 2 || copy.files.item(0).name !== 'a.txt' ||
                Reflect.set(copy.files, '0', b) || Reflect.deleteProperty(copy.files, '0'))
                throw Error('cloned indices changed');
            form.reset();
            if (input.files.length || dt.files.length !== 1 || input.value !== '')
                throw Error('reset changed the shared selection');
            const empty = new FormData(form).get('docs');
            if (!(empty instanceof File) || empty.name !== '' || empty.size !== 0)
                throw Error('empty file form entry');
            input.files = dt.files;
            input.type = 'text';
            input.type = 'file';
            if (input.files.length || input.value) throw Error('obsolete selection restored');
            globalThis.fileResult = 'ok';
        })().catch(e => { globalThis.fileResult = String(e); })
        "#,
        "files.js",
        timeout,
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("String(globalThis.fileResult)", "files-result.js", timeout)
            .unwrap(),
        "ok"
    );
}

#[test]
fn port_tasks_survive_transfer_and_checkpoint_between_deliveries() {
    let timeout = Duration::from_secs(2);
    let mut page =
        PageRuntime::load_html(LIMITS, "<body>", "https://ports.test/", None, timeout).unwrap();
    page.evaluate(
        r#"
        const c = new MessageChannel(), old = c.port2, order = [];
        old.onmessage = () => order.push('old');
        c.port1.postMessage(1);
        const moved = structuredClone(old, {transfer:[old]});
        c.port1.postMessage(2);
        // The task for the first port has run while its replacement was disabled.
        setTimeout(() => {
            c.port1.postMessage(3);
            moved.onmessage = e => {
                if (!(e instanceof MessageEvent) || !e.isTrusted || e.currentTarget !== moved ||
                    e.target !== moved || !Object.isFrozen(e.ports)) throw Error('invalid event');
                order.push(e.data);
                Promise.resolve().then(() => order.push('microtask' + e.data));
            };
            moved.addEventListener('message', e => order.push('listener' + e.data));
            c.port1.close();
        }, 0);
        if (order.length) throw Error('synchronous delivery');
    "#,
        "port-tasks.js",
        timeout,
    )
    .unwrap();
    page.advance_timers(Duration::ZERO, timeout).unwrap();
    assert_eq!(
        page.evaluate_to_string("order.join()", "order.js", timeout)
            .unwrap(),
        "1,listener1,microtask1,2,listener2,microtask2,3,listener3,microtask3"
    );
}

#[test]
fn repeated_port_messages_allow_delayed_timers_to_run() {
    let timeout = Duration::from_secs(2);
    let mut page =
        PageRuntime::load_html(LIMITS, "<body>", "https://ports.test/", None, timeout).unwrap();
    page.evaluate(
        r#"
        let count = 0, atTimer;
        const c = new MessageChannel();
        c.port2.onmessage = () => { if (++count < 2000) c.port1.postMessage(null); };
        c.port1.postMessage(null);
        setTimeout(() => { atTimer = count; c.port1.close(); }, 5);
    "#,
        "port-loop.js",
        timeout,
    )
    .unwrap();
    for _ in 0..2 {
        page.advance_timers(Duration::from_millis(10), timeout)
            .unwrap();
    }
    assert_eq!(
        page.evaluate_to_string("atTimer > 0 && atTimer < 2000", "timer.js", timeout)
            .unwrap(),
        "true"
    );
}

#[test]
fn cloned_exceptions_keep_the_source_stack_across_realms_without_reading_accessors() {
    let mut page = PageRuntime::load_html(
        LIMITS,
        "<iframe></iframe>",
        "https://messages.test/",
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    page.evaluate(r#"
        const w = document.querySelector('iframe').contentWindow;
        const getStack = Object.getOwnPropertyDescriptor(Error.prototype, 'stack').get;
        for (const original of [new w.TypeError('ordinary'), new w.DOMException('child', 'AbortError')]) {
            const saved = getStack.call(original);
            Object.defineProperty(original, 'stack', {get() { throw Error('page getter'); }});
            const copy = structuredClone(original);
            if (!Error.isError(original) || !w.Error.isError(copy) ||
                Object.hasOwn(copy, 'stack') || typeof saved !== 'string' || copy.stack !== saved ||
                Object.getPrototypeOf(copy) !== globalThis[original.constructor.name].prototype)
                throw Error('lost error data during clone');
            copy.stack = 'own';
            if (copy.stack !== 'own' || !delete copy.stack || copy.stack !== saved)
                throw Error('lost original stack after deleting override');
        }
        for (const fake of [w.DOMException.prototype, Object.create(w.DOMException.prototype),
                            new Proxy(new w.DOMException(), {})]) {
            if (Error.isError(fake) || getStack.call(fake) !== undefined) throw Error('false brand');
        }
    "#, "clone-stacks.js", Duration::from_secs(2)).unwrap();
}

use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn structured_messages_preserve_graphs_and_validate_ownership() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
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
        Promise.resolve().then(() => {checkpoint = true});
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
        for (const move of [false,true]) {
            const rab = new ArrayBuffer(12,{maxByteLength:24});
            const track = new Uint16Array(rab,4), fixed = new Uint16Array(rab,4,4);
            const dv = new DataView(rab,4), fdv = new DataView(rab,4,8);
            const result = structuredClone({rab,track,fixed,dv,fdv}, move ? {transfer:[rab]} : {});
            result.rab.resize(20);
            if (result.track.length !== 8 || result.fixed.length !== 4 ||
                result.dv.byteLength !== 16 || result.fdv.byteLength !== 8 ||
                result.dv.buffer !== result.track.buffer || move !== rab.detached)
                throw Error('fixed and tracking views lost their distinct lengths');
        }
        const sourceError = new RangeError('range');
        const trace = sourceError.stack;
        sourceError.cause = sourceError;
        Object.defineProperty(sourceError, 'stack', {get(){throw marker}});
        let formatted = 0;
        Error.prepareStackTrace = () => { ++formatted; return 'custom'; };
        const clonedError = structuredClone(sourceError);
        try { throw clonedError; } catch (caught) { if (caught.stack !== trace) throw marker; }
        const repeated = structuredClone(clonedError);
        if (formatted || clonedError.stack !== trace || Object.hasOwn(clonedError,'stack') ||
            repeated.stack !== trace || clonedError.cause !== clonedError || !(repeated instanceof RangeError))
            throw Error('error stack was recaptured or shadowed');
        clonedError.stack = 'page value';
        if (clonedError.stack !== 'page value' || structuredClone(clonedError).stack !== trace)
            throw Error('stack assignment overwrote serialized data');
        Error.prepareStackTrace = undefined;
        const paused = new MessageChannel();
        paused.port1.postMessage('queued');
        const moved = structuredClone(paused.port2, {transfer:new Set([paused.port2])});
        let queued;
        moved.onmessage = e => {
            if (!checkpoint || !(e instanceof MessageEvent) || !e.isTrusted) throw Error('bad port event');
            queued = e.data;
        };
        const proxy = new Proxy({}, {getPrototypeOf() {throw marker}, ownKeys() {throw marker}});
        try { structuredClone(proxy); throw Error('accepted proxy'); }
        catch (e) { if (e.name !== 'DataCloneError') throw e; }
    "#, "structured-clone.js", timeout).unwrap();
    page.advance_timers(Duration::ZERO, timeout).unwrap();
    assert_eq!(
        page.evaluate_to_string(
            "JSON.stringify([delivered, received, queued])",
            "received.js",
            timeout
        )
        .unwrap(),
        r#"[1,"moved","queued"]"#
    );
}

#[test]
fn populated_file_list_is_live_on_input_and_independent_after_clone() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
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

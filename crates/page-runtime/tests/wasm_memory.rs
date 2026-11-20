use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn memory_growth_replaces_views_and_browser_transfers_preserve_ownership() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
        "<!doctype html>",
        "https://memory.test/",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        const memory = new WebAssembly.Memory({initial:1, maximum:3});
        const initial = memory.buffer, bytes = new Uint8Array(initial);
        bytes[17] = 42;
        if (memory.grow(0) !== 1 || !initial.detached || bytes.length !== 0) throw Error('stale view');
        const before = memory.buffer;
        if (memory.grow({valueOf() {memory.grow(1); return 1}}) !== 2 || !before.detached)
            throw Error('growth did not use the current size');
        const current = memory.buffer, view = new Uint8Array(current);
        if (view.length !== 3 * 65536 || view[17] !== 42 || view[65536] !== 0) throw Error('memory contents');
        try { memory.grow(1); throw Error('grew past the limit'); }
        catch (e) { if (!(e instanceof RangeError)) throw e; }
        if (current !== memory.buffer || current.detached) throw Error('failed growth changed memory');
        let coerced = 0;
        for (const name of ['transfer','transferToFixedLength','transferToImmutable']) {
            const move = ArrayBuffer.prototype[name];
            if (move === undefined) continue;
            try { move.call(current,{valueOf(){++coerced; return 0;}}); throw Error('detached memory with '+name); }
            catch (e) { if (!(e instanceof TypeError)) throw e; }
        }
        if (coerced < 2 || current.detached || view[17] !== 42) throw Error('wrong coercion or detach');
        const clone = structuredClone(current);
        if (new Uint8Array(clone)[17] !== 42) throw Error('copy not allowed');
        try { structuredClone(current, {transfer:[current]}); throw Error('transferred memory'); }
        catch (e) { if (e.name !== 'DataCloneError') throw e; }
        let controller;
        const stream = new ReadableStream({type:'bytes', start(c) {controller=c;}});
        current.transfer = () => { throw Error('called expando'); };
        try { controller.enqueue(view); throw Error('enqueued memory'); }
        catch (e) { if (!(e instanceof TypeError)) throw e; }
        if (current.detached || view[17] !== 42) throw Error('transfer modified memory');
        clone.transfer = () => { throw Error('called expando'); };
        controller.enqueue(new Uint8Array(clone));
        if (!clone.detached) throw Error('ordinary buffer not transferred');
        controller.close();
        // The maximum is legal, but a 16 MiB backing store exceeds this page's heap.
        const limited = new WebAssembly.Memory({initial:1, maximum:256});
        const old = limited.buffer, oldView = new Uint8Array(old);
        oldView[0] = 9;
        let failed = false;
        try { limited.grow(255); } catch { failed = true; }
        if (!failed || limited.buffer !== old || old.detached || oldView[0] !== 9)
            throw Error('failed allocation invalidated live memory');
    "#, "memory.js", timeout).unwrap();
}

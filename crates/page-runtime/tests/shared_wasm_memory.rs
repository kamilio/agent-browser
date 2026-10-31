use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn shared_memory_views_keep_their_storage_and_respect_the_page_budget() {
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
    page.evaluate(
        r#"
        const survivor = (() => {
            const memory = new WebAssembly.Memory({initial: 1, maximum: 256, shared: true});
            const first = new Int32Array(memory.buffer);
            Atomics.store(first, 0, 37);
            if (memory.grow(1) !== 1) throw Error('previous size');
            const second = new Int32Array(memory.buffer);
            if (first.length !== 16384 || second.length !== 32768 ||
                Atomics.add(second, 0, 5) !== 37 || Atomics.load(first, 0) !== 42 ||
                Atomics.load(second, 16384) !== 0) throw Error('aliased growth');
            const current = memory.buffer;
            let rejected = false;
            try { memory.grow(254); } catch (e) { rejected = e instanceof RangeError; }
            if (!rejected || memory.buffer !== current || Atomics.load(first, 0) !== 42)
                throw Error('failed growth changed existing memory');
            return second;
        })();
        if (Atomics.add(survivor, 0, 1) !== 42) throw Error('old view lost its storage');
    "#,
        "shared-memory.js",
        timeout,
    )
    .unwrap();
    // Each backing store individually fits; retaining its accounting after
    // its last view dies would exhaust this page on the next few iterations.
    page.evaluate(
        r#"
        for (let i = 0; i < 5; i++) {
            const m = new WebAssembly.Memory({initial: 1, maximum: 64, shared: true});
            const bytes = new Uint8Array(m.buffer);
            if (bytes[0] || bytes[65535]) throw Error('previous owner visible');
            bytes[0] = bytes[65535] = 255;
        }
        for (let i = 0; i < 20; i++) {
            const m = new WebAssembly.Memory({initial: 48, maximum: 64, shared: true});
            const first = new Uint8Array(m.buffer);
            if (first[0] !== 0) throw Error('reused initial page');
            first[0] = 255;
            m.grow(16);
            const last = new Uint8Array(m.buffer);
            if (last[last.length - 1] !== 0) throw Error('reused grown page');
            last[last.length - 1] = 255;
        }
        if (Atomics.load(survivor, 0) !== 43) throw Error('released live shared memory');
    "#,
        "shared-memory-release.js",
        timeout,
    )
    .unwrap();
}

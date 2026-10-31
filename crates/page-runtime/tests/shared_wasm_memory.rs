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

#[test]
fn reflected_memory_type_tracks_successful_growth_and_omits_undeclared_limits() {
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
        const zero = new WebAssembly.Memory({initial: -0, maximum: -0}).type();
        if (!Object.is(zero.maximum, 0)) throw Error('negative zero maximum');
        const steps = [];
        const memory = new WebAssembly.Memory({
            get initial() { steps.push('initial'); },
            get minimum() { steps.push('minimum'); return { valueOf() { steps.push('coerce'); return 1.9; } }; },
            get maximum() { steps.push('maximum'); },
        });
        if (steps.join() !== 'initial,minimum,coerce,maximum' || memory.grow(-0.5) !== 1)
            throw Error('page count conversion');
        const type = memory.type();
        if (Object.hasOwn(type, 'maximum') || type.minimum !== 1 || type.shared !== false)
            throw Error('declared limits');
        type.minimum = 99;
        Object.defineProperty(memory.buffer, 'byteLength', {get() { throw Error('expando'); }});
        if (memory.grow({valueOf() { memory.grow(1); return 1; }}) !== 2 ||
            memory.type().minimum !== 3) throw Error('size after reentrant growth');
        const shared = new WebAssembly.Memory({initial: 0, maximum: 1, shared: true});
        shared.grow(1);
        let failed = false;
        try { shared.grow(1); } catch (e) { failed = e instanceof RangeError; }
        if (!failed || shared.type().minimum !== 1 || shared.type().maximum !== 1 ||
            shared.type().shared !== true) throw Error('failed growth changed type');
        "#,
        "memory-type.js",
        Duration::from_secs(2),
    )
    .unwrap();
}

#[test]
fn converting_wasm_buffers_preserves_the_store_and_tracks_live_views() {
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
        const size = 65536;
        const ordinary = new WebAssembly.Memory({initial: 1});
        const original = ordinary.buffer, oldView = new Uint8Array(original);
        oldView[7] = 91;
        const rab = ordinary.toResizableBuffer(), bytes = new Uint8Array(rab);
        if (!original.detached || oldView.length || bytes[7] !== 91 ||
            rab.maxByteLength !== 2**32) throw Error('ordinary conversion');
        const fixedView = new DataView(rab, 0, 4), tracking = new DataView(rab);
        rab.resize(2 * size);
        if (ordinary.grow(1) !== 2 || ordinary.buffer !== rab || tracking.byteLength !== 3 * size ||
            fixedView.byteLength !== 4 || bytes.length !== 3 * size || bytes[size] !== 0)
            throw Error('ordinary growth');
        let refused = false;
        try { rab.resize(256 * size); } catch (e) { refused = e instanceof RangeError; }
        if (!refused || bytes[7] !== 91 || ordinary.buffer !== rab || bytes.length !== 3 * size)
            throw Error('failed ordinary growth');
        const fixed = ordinary.toFixedLengthBuffer();
        if (!rab.detached || rab.maxByteLength !== 0 || new Uint8Array(fixed)[7] !== 91)
            throw Error('return to fixed');
        const shared = new WebAssembly.Memory({initial: 1, maximum: 256, shared: true});
        const first = shared.buffer, live = shared.toResizableBuffer(), view = new Int32Array(live);
        Atomics.store(view, 1, 77);
        const frozen = shared.toFixedLengthBuffer();
        live.grow(2 * size);
        if (shared.type().minimum !== 2 || frozen.byteLength !== size ||
            shared.buffer === frozen || shared.buffer.byteLength !== 2 * size ||
            new Int32Array(first)[1] !== 77) throw Error('growth through an older shared handle');
        const later = shared.toResizableBuffer(), tracked = new DataView(later);
        if (later === live || !Object.isFrozen(later) || shared.grow(1) !== 2 ||
            shared.buffer !== later || view.length !== 3 * size/4 || tracked.byteLength !== 3 * size)
            throw Error('growable shared aliases');
        const last = shared.toFixedLengthBuffer();
        if (shared.grow(1) !== 3 || shared.buffer.byteLength !== 4 * size || last.byteLength !== 3 * size ||
            live.byteLength !== 4 * size || later.byteLength !== live.byteLength)
            throw Error('memory growth with a cached fixed handle');
        refused = false;
        try { later.grow(256 * size); } catch (e) { refused = e instanceof RangeError; }
        if (!refused || live.byteLength !== 4 * size || Atomics.load(view, 1) !== 77)
            throw Error('failed shared growth');
        const survivor = (() => {
            const m = new WebAssembly.Memory({initial: 0, maximum: 8, shared: true});
            const g = m.toResizableBuffer();
            for (let i = 0; i < 6; ++i) { m.toFixedLengthBuffer(); m.toResizableBuffer(); }
            return g;
        })();
        survivor.grow(size);
        if (survivor.byteLength !== size || new Uint8Array(survivor)[0] !== 0)
            throw Error('surviving growable view');
        for (let i = 0; i < 24; i++) {
            const m = new WebAssembly.Memory({initial: 16, maximum: 32, shared: true});
            const g = m.toResizableBuffer();
            if (new Uint8Array(g)[0]) throw Error('reused dirty backing');
            new Uint8Array(g)[0] = 1;
            m.toFixedLengthBuffer();
            m.toResizableBuffer().grow(32 * size);
        }
        "#,
        "convert-memory.js",
        Duration::from_secs(2),
    )
    .unwrap();
}

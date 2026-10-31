use agent_browser_page_runtime::{Limits, PageRuntime};
use rquickjs::{Context, Runtime, Value, qjs};
use std::time::Duration;

#[test]
fn cloning_wasm_memory_preserves_the_maximum_without_reserving_it() {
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
        const memory = new WebAssembly.Memory({initial: 1});
        const original = memory.toResizableBuffer();
        new Uint8Array(original)[0] = 42;
        const copy = structuredClone({
            buffer: original, track: new Uint8Array(original, 1),
            fixed: new Uint8Array(original, 1, 65535), data: new DataView(original, 1),
        });
        const clone = copy.buffer;
        clone.resize(65538);
        if (copy.track.length !== 65537 || copy.fixed.length !== 65535 ||
            copy.data.byteLength !== 65537 || copy.track.buffer !== clone)
            throw Error('lost view bounds or buffer identity');
        const moved = clone.transfer(4);
        const bytes = new Uint8Array(moved);
        if (!clone.detached || moved.maxByteLength !== 2**32 || bytes[0] !== 42)
            throw Error('lost data or maximum on transfer');
        moved.resize(9);
        bytes[0] = 7;
        if (bytes.length !== 9 || bytes[8] !== 0 || original.byteLength !== 65536 ||
            new Uint8Array(original)[0] !== 42) throw Error('clone aliases memory');
        for (const length of [32 * 1024**2, 2**31, 2**32, 2**64, Infinity]) {
            let rejected = false;
            try { moved.resize(length); } catch (e) { rejected = e instanceof RangeError; }
            if (!rejected || bytes.length !== 9 || bytes[0] !== 7)
                throw Error('failed resize changed a live view');
        }
        for (const length of [32 * 1024**2, 2**31, 2**32, 2**32 + 1]) {
            let rejected = false;
            try { moved.transfer(length); } catch (e) { rejected = e instanceof RangeError; }
            if (!rejected || moved.detached || bytes[0] !== 7) throw Error('failed transfer');
        }
        "#,
        "wide-maximum.js",
        Duration::from_secs(2),
    )
    .unwrap();
}

#[test]
fn native_buffer_serialization_distinguishes_wide_limits_from_fixed_buffers() {
    let runtime = Runtime::new().unwrap();
    runtime.set_memory_limit(8 << 20);
    Context::full(&runtime).unwrap().with(|ctx| {
        let source: Value = ctx
            .eval(
                r#"
                const maxima = [undefined, 0, 1, 2**31-1, 2**31, 2**32-2, 2**32-1, 2**32];
                maxima.map(n => {
                    const b = new ArrayBuffer(n === 0 ? 0 : 1, {maxByteLength:n});
                    if (b.byteLength) new Uint8Array(b)[0] = 51;
                    return [b, new Uint8Array(b), new Uint8Array(b, 0, b.byteLength)];
                })
                "#,
            )
            .unwrap();
        let result = unsafe {
            let raw = ctx.as_raw().as_ptr();
            let mut size = 0;
            let data = qjs::JS_WriteObject(
                raw,
                &mut size,
                source.as_raw(),
                qjs::JS_WRITE_OBJ_REFERENCE as i32,
            );
            assert!(!data.is_null());
            let copy = qjs::JS_ReadObject(raw, data, size, qjs::JS_READ_OBJ_REFERENCE as i32);
            qjs::js_free(raw, data.cast());
            assert!(!qjs::JS_IsException(copy));
            Value::from_raw(ctx.clone(), copy)
        };
        ctx.globals().set("copies", result).unwrap();
        assert!(
            ctx.eval::<bool, _>(
                r#"
            copies.every(([b, tracking, fixed], i) => {
                if (b.resizable !== (maxima[i] !== undefined) ||
                    b.maxByteLength !== (maxima[i] ?? 1) ||
                    tracking.buffer !== b || fixed.buffer !== b ||
                    (b.byteLength && tracking[0] !== 51)) return false;
                if (maxima[i] > 1) {
                    b.resize(8);
                    return tracking.length === 8 && fixed.length === 1;
                }
                return true;
            })
            "#
            )
            .unwrap()
        );
    });
}

#[test]
fn shared_buffer_growth_preserves_atomic_views_and_obeys_the_page_heap_limit() {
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
        const b = new SharedArrayBuffer(4, {maxByteLength: 16});
        const tracking = new Int32Array(b), fixed = new Int32Array(b, 0, 1);
        const data = new DataView(b, 4);
        Atomics.store(fixed, 0, 42);
        b.grow(16);
        if (tracking.length !== 4 || fixed.length !== 1 || data.byteLength !== 12 ||
            Atomics.load(tracking, 0) !== 42 || Atomics.load(tracking, 3) !== 0)
            throw Error('incorrect view after growth');
        Atomics.store(tracking, 3, 7);
        for (const operation of [
            () => b.grow(17), () => b.grow(4),
            () => new SharedArrayBuffer(0, {maxByteLength: 64 * 1024**2}),
        ]) {
            let rejected = false;
            try { operation(); } catch (e) { rejected = e instanceof RangeError; }
            if (!rejected || b.byteLength !== 16 || Atomics.load(tracking, 3) !== 7)
                throw Error('shared buffer limit');
        }
        "#,
        "shared-growth.js",
        Duration::from_secs(2),
    )
    .unwrap();
}

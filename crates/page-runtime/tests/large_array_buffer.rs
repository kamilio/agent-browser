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
        const clone = structuredClone(original), moved = clone.transfer(4);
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
                    return b;
                })
                "#,
            )
            .unwrap();
        let result = unsafe {
            let raw = ctx.as_raw().as_ptr();
            let mut size = 0;
            let data = qjs::JS_WriteObject(raw, &mut size, source.as_raw(), 0);
            assert!(!data.is_null());
            let copy = qjs::JS_ReadObject(raw, data, size, 0);
            qjs::js_free(raw, data.cast());
            assert!(!qjs::JS_IsException(copy));
            Value::from_raw(ctx.clone(), copy)
        };
        ctx.globals().set("copies", result).unwrap();
        assert!(
            ctx.eval::<bool, _>(
                r#"
            copies.every((b, i) => b.resizable === (maxima[i] !== undefined) &&
                b.maxByteLength === (maxima[i] ?? 1) &&
                (b.byteLength === 0 || new Uint8Array(b)[0] === 51))
        "#
            )
            .unwrap()
        );
    });
}

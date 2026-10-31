use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn encode_into_respects_view_bounds_and_complete_scalars() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::load_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
        "<!doctype html>",
        "https://encoding.test/",
        None,
        timeout,
    )
    .unwrap();
    page.evaluate(r#"
        const encoder = new TextEncoder();
        const out = new Uint8Array(9).fill(123);
        const input = '🌍\uD800x';
        const first = encoder.encodeInto(input, out.subarray(1, 7));
        if (first.read !== 2 || first.written !== 4) throw Error('partial scalar');
        const rest = encoder.encodeInto(input.slice(first.read), out.subarray(5, 8));
        if (rest.read !== 1 || rest.written !== 3) throw Error('unpaired surrogate');
        if (String(out) !== '123,240,159,140,141,239,191,189,123') throw Error(out);
        const decoder = new TextDecoder('UTF-8', { fatal: true });
        if (decoder.decode(out.subarray(1, 3), { stream: true }) !== '') throw Error('partial output');
        if (decoder.decode(out.subarray(3, 8)) !== '🌍�') throw Error('bad flush');
        if (decoder.decode(new Uint8Array([239,187,191,65])) !== 'A') throw Error('BOM not reset');
    "#, "encoding.js", timeout).unwrap();
}

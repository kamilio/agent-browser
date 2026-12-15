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

#[test]
fn fatal_decode_resets_stream_state_and_bom_handling() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
        "<!doctype html>",
        "https://encoding.test/",
        None,
    )
    .unwrap();
    // Encoding Standard decode() step 5.4 resets even a streaming decoder on error.
    page.evaluate(
        r#"
        function fails(decoder, bytes, stream = true) {
            try { decoder.decode(Uint8Array.from(bytes), {stream}); }
            catch (error) { if (error instanceof TypeError) return; throw error; }
            throw Error('Malformed bytes were accepted');
        }
        for (const [encoding, bad, next, expected] of [
            ['iso-2022-jp', [0x1b,0x28,0x4a,0xff], [0x7e], '~'],
            ['iso-2022-jp', [0x1b,0x28,0x49,0xff], [0x42], 'B'],
            ['euc-jp', [0x8f,0xa2,0x20], [0xa1,0xa1], '\u3000'],
            ['utf-8', [0xfd,0xef], [], ''],
        ]) {
            const decoder = new TextDecoder(encoding, {fatal:true});
            fails(decoder, bad);
            if (decoder.decode(Uint8Array.from(next)) !== expected) throw Error(encoding);
        }
        for (const [encoding, bom, text] of [
            ['utf-8', [0xef,0xbb,0xbf], [0x41]],
            ['utf-16le', [0xff,0xfe], [0x41,0]],
            ['utf-16be', [0xfe,0xff], [0,0x41]],
        ]) {
            const decoder = new TextDecoder(encoding, {fatal:true});
            if (decoder.decode(Uint8Array.from([...bom, ...text]), {stream:true}) !== 'A')
                throw Error('Initial BOM');
            fails(decoder, encoding === 'utf-8' ? [0xff] :
                encoding === 'utf-16le' ? [0,0xdc] : [0xdc,0]);
            if (decoder.decode(Uint8Array.from([...bom, ...text])) !== 'A')
                throw Error('BOM state survived error: ' + encoding);
        }
        const decoder = new TextDecoder('iso-2022-jp', {fatal:true});
        decoder.decode(Uint8Array.of(0x1b,0x28,0x4a), {stream:true});
        if (decoder.decode(Uint8Array.of(0x7e)) !== '\u203e')
            throw Error('Successful stream lost state');
    "#,
        "fatal-stream.js",
        timeout,
    )
    .unwrap();
}

#[test]
fn blob_response_and_codec_streams_share_the_same_pipe_protocol() {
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
        (async () => {
            const source = new Blob(['α🌍']);
            const output = source.stream()
                .pipeThrough(new CompressionStream('gzip'))
                .pipeThrough(new DecompressionStream('gzip'))
                .pipeThrough(new TextDecoderStream());
            const reader = output.getReader();
            if ((await reader.read()).value !== 'α🌍' || !(await reader.read()).done)
                throw Error('bad round trip');
            if (await source.text() !== 'α🌍') throw Error('Blob backing buffer was transferred');
            const response = new Response(new Uint8Array([1, 2, 3]));
            const byob = response.body.getReader({mode:'byob'});
            if ((await byob.read(new Uint8Array(2))).value.join() !== '1,2') throw Error('bad BYOB read');
            if ((await byob.read(new Uint8Array(2))).value.join() !== '3') throw Error('lost remainder');
            if (!(await byob.read(new Uint8Array(2))).done) throw Error('missing EOF');
            let producer, cancelled;
            const bytes = new ReadableStream({start(c) { producer = c; }, cancel(r) { cancelled = r; }});
            const request = new Request('/', {method:'POST', body:bytes, duplex:'half'});
            const text = request.textStream().getReader();
            producer.enqueue(Uint8Array.of(0xef,0xbb));
            producer.enqueue(Uint8Array.of(0xbf,0xf0,0x9f));
            producer.enqueue(Uint8Array.of(0x8c,0x8d));
            if ((await text.read()).value !== '🌍') throw Error('split UTF-8 or BOM');
            const reason = {abort:true};
            await text.cancel(reason);
            if (cancelled !== reason) throw Error('lost cancellation');

            const input = new Uint8Array([11, 22]);
            const original = new Response(input);
            const copy = original.clone();
            (await original.body.getReader().read()).value.fill(0);
            if (input[0] !== 11 || (await copy.bytes())[0] !== 11) throw Error('shared response bytes');
            return 'pass';
        })().then(r => globalThis.pipeResult = r, e => globalThis.pipeResult = String(e));
    "#, "stream.js", timeout).unwrap();
    assert_eq!(
        page.evaluate_to_string("String(globalThis.pipeResult)", "result.js", timeout)
            .unwrap(),
        "pass"
    );
}

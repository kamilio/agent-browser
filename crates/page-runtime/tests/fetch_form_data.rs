use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn streamed_multipart_preserves_file_bytes_and_consumes_errors() {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
        "<!doctype html>",
        "https://example.test/",
        None,
    )
    .unwrap();
    let timeout = Duration::from_secs(3);
    page.evaluate(r#"
        globalThis.result = 'pending';
        (async () => {
            const enc = new TextEncoder(), headers = {'content-type':'Multipart/Form-Data; boundary="Ab"'};
            const raw = Uint8Array.of(255, 0, 13, 10, 45, 45, 65, 98, 88, 128);
            const stream = new ReadableStream({start(c) {
                c.enqueue(enc.encode('preamble\r\n--A'));
                c.enqueue(enc.encode('b\r\nContent-Disposition: form-data; name="a;%22"; filename="x%0dy"\r\n\r\n'));
                c.enqueue(raw);
                c.enqueue(enc.encode('\r\n--Ab--\t\r\nepilogue'));
                c.close();
            }});
            const response = new Response(stream, {headers});
            const file = (await response.formData()).get('a;"');
            if (!(file instanceof File) || file.name !== 'x\ry' || file.type !== 'text/plain') throw Error('metadata');
            if (String(await new Response(file).bytes()) !== String(raw)) throw Error('file contents');
            if (!response.bodyUsed || !stream.locked) throw Error('stream not consumed');
            const invalid = new Response('--Ab\r\nContent-Disposition: form-data; name=x\r\n\r\nx', {headers});
            for (const read of [() => invalid.formData(), () => invalid.text(), () => response.formData()]) {
                try { await read(); } catch (e) { if (e instanceof TypeError) continue; throw e; }
                throw Error('unusable body accepted');
            }
            const empty = new Request('about:blank', {headers:{'content-type':'application/x-www-form-urlencoded'}});
            empty.bytes = () => { throw Error('shadowed bytes'); };
            if ([...await empty.formData()].length || empty.bodyUsed) throw Error('null body');
            const fetched = await fetch('data:application/x-www-form-urlencoded,a=1%26a=%25FF+z%26%25EF%25BB%25BF=%2500');
            const decoded = [...await fetched.formData()];
            if (JSON.stringify(decoded) !== JSON.stringify([['a','1'],['a','� z'],['\uFEFF','\0']]))
                throw Error('fetched urlencoded entries');
            const input = Uint8Array.of(128);
            const original = new Response(input), clone = original.clone();
            (await original.bytes())[0] = 0;
            if (input[0] !== 128 || (await clone.bytes())[0] !== 128) throw Error('shared mutable snapshot');
            const source = new ReadableStream({start(c) { c.enqueue(input); c.close(); }});
            const request = new Request('/', {method:'POST',body:source,duplex:'half'});
            const copy = request.clone();
            (await request.body.getReader().read()).value[0] = 9;
            const transferred = new Request(copy);
            if (!copy.bodyUsed || (await transferred.bytes())[0] !== 128)
                throw Error('cloned request stream shared a mutable chunk');
            result = 'ok';
        })().catch(e => { result = String(e); });
    "#, "multipart.js", timeout).unwrap();
    assert_eq!(
        page.evaluate_to_string("result", "multipart-result.js", timeout)
            .unwrap(),
        "ok"
    );
}

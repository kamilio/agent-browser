use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

#[test]
fn pipes_defer_sink_calls_and_from_observes_the_iterator() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
        "<!doctype html>",
        "https://streams.test/",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        (async () => {
            for (const queued of [true, false]) {
                let controller;
                const writes = [];
                const source = new ReadableStream({start(c) { controller = c; }}, {highWaterMark:0});
                const dest = new WritableStream({write(v) { writes.push(v); }, close() { writes.push('closed'); }});
                await Promise.resolve();
                const chunk = Promise.resolve('chunk');
                if (queued) controller.enqueue(chunk);
                const done = source.pipeTo(dest);
                if (!queued) controller.enqueue(chunk);
                controller.close();
                if (writes.length) throw Error('synchronous sink callback');
                await done;
                if (writes.length !== 2 || writes[0] !== chunk || writes[1] !== 'closed') throw Error('delivery order');
            }
            const source = {get getReader() { throw Error('not an iterator method'); },
                async *[Symbol.asyncIterator]() { yield 42; }};
            const reader = ReadableStream.from(source).getReader();
            if ((await reader.read()).value !== 42 || !(await reader.read()).done) throw Error('iterable input');
            try { ReadableStream.from('xy'); throw Error('accepted primitive'); }
            catch (e) { if (!(e instanceof TypeError)) throw e; }
            return 'pass';
        })().then(v => globalThis.result = v, e => globalThis.result = String(e));
    "#, "streams.js", timeout).unwrap();
    assert_eq!(
        page.evaluate_to_string("String(globalThis.result)", "result.js", timeout)
            .unwrap(),
        "pass"
    );
}

#[test]
fn owning_streams_release_queued_frames_but_not_delivered_frames() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
        "<!doctype html>",
        "https://streams.test/",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        (async () => {
            const bytes = Uint8Array.of(11,12,13,14,15,16);
            const frame = new VideoFrame(bytes, {format:'I420',codedWidth:2,codedHeight:2,timestamp:3});
            const padded = new VideoFrame(Uint8Array.of(99,1,2,3,4,98,5,6,7,8,97), {
                format:'RGBA',codedWidth:1,codedHeight:2,timestamp:0,layout:[{offset:1,stride:5}]
            });
            const out = new Uint8Array(12).fill(42);
            const [plane] = await padded.copyTo(out,{layout:[{offset:2,stride:5}]});
            if (padded.allocationSize() !== 8 || plane.offset !== 2 || plane.stride !== 5 ||
                String(out) !== '42,42,1,2,3,4,42,5,6,7,8,42') throw Error('copied plane padding');
            bytes.fill(0);
            frame.clone = frame.close = () => { throw Error('page override was invoked'); };
            const source = {frame, other:frame};
            const moved = structuredClone(source, {transfer:[frame]});
            if (frame.format !== null || frame.codedWidth || moved.frame !== moved.other) throw Error('bad transfer');
            const copy = structuredClone(moved.frame);
            moved.frame.close();
            await copy.copyTo(bytes);
            if (String(bytes) !== '11,12,13,14,15,16' || copy.timestamp !== 3) throw Error('frame lost its samples');
            try { structuredClone(frame); throw Error('cloned detached frame'); }
            catch (e) { if (e.name !== 'DataCloneError') throw e; }
            let controller, queued;
            const stream = new ReadableStream({type:'owning', start(c){controller=c;}},
                {size(chunk){queued=chunk.frame; return 1;}});
            controller.enqueue({frame:copy});
            const reader = stream.getReader(), delivered = (await reader.read()).value.frame;
            controller.enqueue({frame:copy});
            await reader.cancel();
            if (queued.format !== null || delivered.format !== 'I420' || copy.format !== 'I420') throw Error('incorrect lifetime');
            await delivered.copyTo(bytes);
            const original = {value:1};
            let plain;
            const ordinary = new ReadableStream({start(c){plain=c}});
            plain.enqueue(original);
            if ((await ordinary.getReader().read()).value !== original) throw Error('ordinary chunk was cloned');
            return 'pass';
        })().then(v => globalThis.result = v, e => globalThis.result = String(e));
    "#,"frames.js",timeout).unwrap();
    assert_eq!(
        page.evaluate_to_string("String(globalThis.result)", "result.js", timeout)
            .unwrap(),
        "pass"
    );
}

#[test]
fn transferred_streams_forward_chunks_errors_and_backpressure() {
    let timeout = Duration::from_secs(2);
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 16 << 20,
            stack_bytes: 1 << 20,
            source_bytes: 1 << 20,
        },
        "<!doctype html>",
        "https://streams.test/",
        None,
    )
    .unwrap();
    page.evaluate(r#"
        (async () => {
            const data = {n:1}, original = new TransformStream();
            const {stream, alias} = structuredClone({stream:original, alias:original}, {transfer:[original]});
            if (alias !== stream || !original.readable.locked || !original.writable.locked)
                throw Error('bad transform transfer');
            const writer = stream.writable.getWriter(), reader = stream.readable.getReader();
            const written = writer.write(data);
            const chunk = await reader.read();
            if (chunk.value === data || chunk.value.n !== 1 || chunk.done) throw Error('lost snapshot');
            await written;
            await writer.close();
            if (!(await reader.read()).done) throw Error('missing close');

            let reason;
            const source = new ReadableStream({cancel(e){reason=e}});
            const moved = structuredClone(source,{transfer:[source]});
            await moved.cancel(data);
            await new Promise(resolve => setTimeout(resolve,0));
            if (reason === data || reason?.n !== 1) throw Error('bad cancellation');
            const invalid = new ReadableStream({start(c){c.enqueue(()=>{})}});
            const bad = structuredClone(invalid,{transfer:[invalid]}).getReader();
            try { await bad.read(); throw Error('nonserializable chunk was delivered'); }
            catch (e) { if (e.name !== 'DataCloneError') throw e; }
            const paused = new TransformStream(), proxy = structuredClone(paused,{transfer:[paused]});
            const producer = proxy.writable.getWriter(), consumer = proxy.readable.getReader();
            let accepted = 0;
            const writes = [1,2,3,4].map(n => producer.write(n).then(()=>++accepted));
            await new Promise(resolve => setTimeout(resolve,0));
            if (accepted === writes.length) throw Error('no backpressure');
            for (const n of [1,2,3,4]) if ((await consumer.read()).value !== n) throw Error('out of order');
            await Promise.all(writes);
            await producer.close();
            if (!(await consumer.read()).done) throw Error('missing end');
            let wrote = false;
            const sink = new WritableStream({write(){wrote=true}});
            const receiver = structuredClone(sink,{transfer:[sink]});
            const w = receiver.getWriter(), attempted = w.write(data);
            if (wrote) throw Error('write ignored demand');
            await attempted;
            await w.close();
            await new Promise(resolve => setTimeout(resolve,0));
            if (!wrote) throw Error('lost write');
        })().then(()=>globalThis.outcome='pass', e=>globalThis.outcome=String(e));
    "#, "transferred-streams.js", timeout).unwrap();
    page.advance_timers(Duration::ZERO, timeout).unwrap();
    assert_eq!(
        page.evaluate_to_string("String(globalThis.outcome)", "result.js", timeout)
            .unwrap(),
        "pass"
    );
}

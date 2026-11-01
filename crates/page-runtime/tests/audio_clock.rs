use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

fn page() -> PageRuntime {
    PageRuntime::from_html(
        Limits {
            memory_bytes: 32 * 1024 * 1024,
            stack_bytes: 512 * 1024,
            source_bytes: 1024 * 1024,
        },
        "<!doctype html><title>Audio clock</title>",
        "https://example.test/meeting",
        None,
    )
    .unwrap()
}

fn eval(page: &mut PageRuntime, source: &str) {
    page.evaluate(source, "audio-clock.js", Duration::from_secs(2))
        .unwrap();
}

#[test]
fn buffer_completion_preserves_scheduled_delay_and_full_duration() {
    let mut page = page();
    eval(
        &mut page,
        r#"
        const context = new AudioContext({sampleRate: 24000});
        const source = context.createBufferSource();
        source.buffer = context.createBuffer(1, 24000 * 6, 24000);
        globalThis.ended = 0;
        source.onended = () => { ended++; };
        source.start(context.currentTime + 1);
    "#,
    );
    page.advance_timers(Duration::from_millis(6900), Duration::from_secs(2))
        .unwrap();
    eval(
        &mut page,
        "if (ended !== 0) throw Error('Audio ended before its scheduled tail');",
    );
    page.advance_timers(Duration::from_millis(200), Duration::from_secs(2))
        .unwrap();
    eval(
        &mut page,
        "if (ended !== 1) throw Error('Audio did not complete exactly once: ' + ended);",
    );
}

#[test]
fn live_pcm_is_delivered_promptly_and_archived_once_without_padding() {
    let mut page = page();
    eval(
        &mut page,
        r#"
        globalThis.__isLiveZoomRwg = true;
        globalThis.__zoomLivePcmQueue = [];
        const context = new AudioContext({sampleRate: 16000});
        const worklet = new AudioWorkletNode(context, 'capture-pcm', {processorOptions:{liveAudio:true}});
        const live = [], archive = [], ended = [];
        worklet.port.onmessage = e => {
            if (e.data.live) {
                const pcm = new Int16Array(e.data.pcm);
                live.push([...pcm]);
                // A live encoder owns this buffer and may transfer it immediately.
                pcm.fill(0);
                structuredClone(pcm.buffer, {transfer:[pcm.buffer]});
            } else if (e.data instanceof ArrayBuffer) archive.push([...new Int16Array(e.data)]);
            else if (e.data.ended) ended.push([live.length, archive.length]);
        };
        for (let block = 0; block < 11; block++) {
            __zoomLivePcmQueue.push(...Array(1600).fill(block + 1));
            __notetakerTickCapture();
            if (live.length !== block + 1) throw Error('Live PCM was delayed or duplicated');
            if (archive.length !== Math.floor((block + 1) / 10)) throw Error('Archive cadence changed');
        }
        // Empty capture ticks must not add silence or advance the sample clock.
        for (let i=0;i<5;i++) __notetakerTickCapture();
        if (live.length !== 11) throw Error('Padded silence entered live input');
        // A stalled publisher can release ten blocks at once. Capture drains them
        // in order even when the live consumer transfers each buffer immediately.
        for (let block = 12; block <= 21; block++)
            __zoomLivePcmQueue.push(...Array(1600).fill(block));
        __notetakerTickCapture();
        if (live.length !== 21 || archive.length !== 2 || __zoomLivePcmQueue.length)
            throw Error('Burst changed live or archive cadence');
        for (let i = 11; i < live.length; i++)
            if (live[i].length !== 1600 || live[i].some(x => x !== i + 1))
                throw Error('Dropped or reordered samples at block ' + i);
        // Consume one complete block and leave a two-sample tail for stop.
        __zoomLivePcmQueue.push(...Array(1600).fill(22), 23, -23);
        __notetakerTickCapture();
        if (live.length !== 22 || __zoomLivePcmQueue.length !== 2) throw Error('Lost a partial block');
        worklet.port.postMessage('stop');
    "#,
    );
    page.advance_timers(Duration::from_millis(1), Duration::from_secs(2))
        .unwrap();
    eval(
        &mut page,
        r#"
        if (JSON.stringify(ended) !== '[[23,3]]') throw Error('Stop did not acknowledge the flushed tail exactly once');
        if (archive.length !== 3 || archive[0].length !== 16000 || archive[1].length !== 16000 || archive[2].length !== 3202) throw Error('Incomplete archive flush');
        if (String(live[22]) !== '23,-23') throw Error('Lost final samples');
        if (JSON.stringify(live.flat()) !== JSON.stringify(archive.flat())) throw Error('Live and archive audio differ');
        if (Math.abs(worklet._captureClockSec - 35202 / 16000) > 1e-9) throw Error('Sample clock drift');
    "#,
    );
}

#[test]
fn recording_pause_does_not_replay_waiting_live_audio() {
    let mut page = page();
    eval(
        &mut page,
        r#"
        globalThis.__isLiveZoomRwg = true;
        globalThis.__zoomLivePcmQueue = [1, 2, 3];
        const context = new AudioContext({sampleRate: 16000});
        globalThis.worklet = new AudioWorkletNode(context, 'capture-pcm', {processorOptions:{liveAudio:true}});
        worklet.port.postMessage({paused:true, id:1});
    "#,
    );
    page.advance_timers(Duration::from_millis(1), Duration::from_secs(2))
        .unwrap();
    eval(
        &mut page,
        r#"
        if (__zoomLivePcmQueue.length) throw Error('Old input retained on pause');
        __zoomLivePcmQueue.push(4, 5, 6);
        worklet.port.postMessage({paused:false, id:2});
    "#,
    );
    page.advance_timers(Duration::from_millis(1), Duration::from_secs(2))
        .unwrap();
    eval(
        &mut page,
        "if (__zoomLivePcmQueue.length) throw Error('Paused input replayed on resume');",
    );
}

#[test]
fn closed_context_does_not_consume_the_next_recorders_audio() {
    let mut page = page();
    eval(&mut page, r#"
        globalThis.__isLiveZoomRwg = true;
        globalThis.__zoomLivePcmQueue = [];
        const received = [];
        function recorder(label) {
            const ctx = new AudioContext({sampleRate:16000});
            const w = new AudioWorkletNode(ctx, 'capture-pcm', {processorOptions:{liveAudio:true}});
            w.port.onmessage = e => { if (e.data.live) received.push(label + ':' + new Int16Array(e.data.pcm)[0]); };
            return ctx;
        }
        const old = recorder('old');
        recorder('new');
        old.close();
        __zoomLivePcmQueue.push(...Array(1600).fill(27));
        __notetakerTickCapture();
        if (received.join() !== 'new:27') throw Error(received);
    "#);
}

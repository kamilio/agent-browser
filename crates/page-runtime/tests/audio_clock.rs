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
        const live = [], archive = [];
        worklet.port.onmessage = e => {
            if (e.data.live) live.push([...new Int16Array(e.data.pcm)]);
            else if (e.data instanceof ArrayBuffer) archive.push([...new Int16Array(e.data)]);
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
        worklet._emitInitialCaptureChunk(true);
        if (archive.length !== 2 || archive[0].length !== 16000 || archive[1].length !== 1600) throw Error('Incomplete archive flush');
        if (JSON.stringify(live.flat()) !== JSON.stringify(archive.flat())) throw Error('Live and archive audio differ');
        if (Math.abs(worklet._captureClockSec - 1.1) > 1e-9) throw Error('Sample clock drift');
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
fn queued_zoom_audio_uses_media_time_for_each_archive_and_partial_tail() {
    let mut page = page();
    eval(
        &mut page,
        r#"
        globalThis.__isLiveZoomRwg = true;
        globalThis.__zoomLivePcmQueue = Array(36000).fill(7);
        const worklet = new AudioWorkletNode(new AudioContext({sampleRate:16000}), "capture-pcm");
        globalThis.__zoomLivePcmEndMs = worklet._captureAfterMs + 2250;
        const ends = [];
        worklet.port.onmessage = e => { if(e.data.clock) ends.push(e.data.pageAt - worklet._captureAfterMs); };
        worklet._emitInitialCaptureChunk(true);
        if (JSON.stringify(ends)!=="[1000,2000,2250]") throw Error("Media timestamp changed while draining: "+ends);
    "#,
    );
}

#[test]
fn late_pipe_audio_cannot_enter_an_archive_from_before_capture() {
    let mut page = page();
    eval(
        &mut page,
        r#"
        globalThis.__isLiveZoomRwg = true;
        const worklet = new AudioWorkletNode(new AudioContext({sampleRate:16000}), "capture-pcm");
        globalThis.__zoomLivePcmQueue = [...Array(16000).fill(9), ...Array(1600).fill(3)];
        globalThis.__zoomLivePcmEndMs = worklet._captureAfterMs + 100;
        let stored;
        worklet.port.onmessage = e => { if(e.data instanceof ArrayBuffer) stored = new Int16Array(e.data); };
        worklet._emitInitialCaptureChunk(true);
        if(stored.length!==1600 || !stored.every(v=>v===3)) throw Error("Old samples leaked into recording");
    "#,
    );
}

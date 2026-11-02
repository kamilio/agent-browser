use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

fn page() -> PageRuntime {
    PageRuntime::from_html(
        Limits {
            memory_bytes: 16 * 1024 * 1024,
            stack_bytes: 512 * 1024,
            source_bytes: 1024 * 1024,
        },
        "<!doctype html><title>Audio lifecycle</title>",
        "https://example.test/audio",
        None,
    )
    .unwrap()
}

#[test]
fn audio_channels_copy_overlapping_views_and_validate_web_idl_arguments() {
    let mut page = page();
    page.evaluate(r#"
        'use strict';
        const buffer = new AudioBuffer({ length: 5, sampleRate: 8000 });
        const channel = buffer.getChannelData(undefined);
        channel.set([1,2,3,4,5]);
        buffer.copyToChannel(channel.subarray(0,4), 0, 1);
        if (channel.join() !== '1,1,2,3,4') throw Error('overlapping write');
        buffer.copyFromChannel(channel.subarray(0,3), 0, 2);
        if (channel.join() !== '2,3,4,3,4') throw Error('overlapping read');
        const observed = new Float32Array(2);
        channel.subarray = channel.set = () => { throw Error('used a page override'); };
        buffer.copyFromChannel(observed, 0, 2);
        buffer.copyToChannel(observed, 0, 0);
        if (channel[0] !== 4 || channel[1] !== 3) throw Error('channel copy used the wrong storage');
        if (new AudioBuffer({length: 1, sampleRate: 192000}).sampleRate !== 192000)
            throw Error('high-rate audio buffer');
        const impostor = new Uint32Array(1);
        Object.defineProperty(impostor, Symbol.toStringTag, { value: 'Float32Array' });
        const bad = [() => buffer.getChannelData(), () => buffer.copyToChannel(impostor, 0),
            () => { buffer.length = 10; }, () => buffer.copyFromChannel(new Float32Array(1))];
        bad.push(() => buffer.copyFromChannel(new Float32Array(new SharedArrayBuffer(8)), 0));
        bad.push(() => buffer.copyToChannel(new Float32Array(new ArrayBuffer(8, {maxByteLength:16})), 0));
        for (const call of bad) {
            try { call(); throw Error('accepted invalid input'); }
            catch (e) { if (!(e instanceof TypeError)) throw e; }
        }
        const order = [];
        const n = value => ({ valueOf() { order.push(value); return value; } });
        try { buffer.copyFromChannel(new Float32Array(1), n(9), n(1)); throw Error('bad index'); }
        catch (e) { if (e.name !== 'IndexSizeError') throw e; }
        if (order.join() !== '9,1') throw Error('argument conversion order');
    "#, "audio-channels.js", Duration::from_secs(2)).unwrap();
}

#[test]
fn starting_or_assigning_a_playing_source_acquires_every_channel() {
    let mut page = page();
    page.evaluate(
        r#"
        const c = new AudioContext();
        const b = c.createBuffer(3, 16, c.sampleRate);
        for (const late of [false, true]) {
            const views = [0,1,2].map(i => b.getChannelData(i));
            views.forEach((v,i) => v[4] = i + 0.25);
            const s = c.createBufferSource();
            if (late) s.start();
            s.buffer = b;
            if (!late) s.start();
            for (const [i, v] of views.entries()) {
                if (v.byteLength || b.getChannelData(i)[4] !== i + 0.25)
                    throw Error('Lost or shared source channel ' + i);
            }
            s.stop();
        }
    "#,
        "audio-acquisition.js",
        Duration::from_secs(2),
    )
    .unwrap();
}

#[test]
fn completed_audio_buffers_fit_within_a_fixed_page_memory_limit() {
    let mut page = page();
    page.evaluate("globalThis.audioContext = new AudioContext({sampleRate:16000}); globalThis.completedAudio = 0;",
        "setup.js", Duration::from_secs(2)).unwrap();
    // More than 80 MiB of audio passes through a page capped at 16 MiB.
    // Keep only one batch alive, as streaming speech does in a long meeting.
    for batch in 0..20 {
        page.evaluate(
            r#"
            for (let i=0; i<64; i++) {
                const source=audioContext.createBufferSource();
                source.buffer=audioContext.createBuffer(1,16000,16000);
                source.connect(audioContext.destination);
                source.onended=()=>{ source.disconnect(); completedAudio++; };
                source.start();
            }
        "#,
            "audio-batch.js",
            Duration::from_secs(2),
        )
        .unwrap();
        page.advance_timers(Duration::from_millis(1001), Duration::from_secs(2))
            .unwrap();
        assert_eq!(
            page.evaluate_to_string("String(completedAudio)", "count.js", Duration::from_secs(2))
                .unwrap(),
            ((batch + 1) * 64).to_string()
        );
    }
}

#[test]
fn cancelled_audio_buffers_do_not_accumulate_in_the_context() {
    let mut page = page();
    page.evaluate(
        r#"
        const context=new AudioContext({sampleRate:16000});
        for(let i=0; i<1280; i++) {
            const source=context.createBufferSource();
            source.buffer=context.createBuffer(1,16000,16000);
            source.connect(context.destination);
            source.start(); source.stop(); source.disconnect();
        }
    "#,
        "cancelled-audio.js",
        Duration::from_secs(5),
    )
    .unwrap();
}

#[test]
fn detected_tone_history_coalesces_refreshes_and_expires() {
    let mut page = page();
    page.evaluate(
        r#"
        globalThis.wallClock = 100000;
        Date.now = () => wallClock;
        globalThis.context = new AudioContext({sampleRate:16000});
        const buffer = context.createBuffer(1,64,16000);
        globalThis.playTone = (frequency = 1000) => {
            const samples = buffer.getChannelData(0);
            for (let i=0; i<samples.length; i++) samples[i] = Math.sin(2*Math.PI*frequency*i/16000);
            const source = context.createBufferSource();
            source.buffer = buffer;
            source.start(); source.stop(); source.disconnect();
        };
        for (let i=0; i<2000; i++) playTone();
    "#,
        "tone-history.js",
        Duration::from_secs(3),
    )
    .unwrap();
    let counts = "JSON.stringify([context._recentBufferTones.length, globalThis.__recentPageBufferTones.length, __getActiveWebAudioTones().length])";
    assert_eq!(
        page.evaluate_to_string(counts, "counts.js", Duration::from_secs(1))
            .unwrap(),
        "[1,1,1]"
    );
    page.evaluate(
        "wallClock += 7000; playTone(); wallClock += 2000;",
        "refresh.js",
        Duration::from_secs(1),
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string(counts, "refreshed.js", Duration::from_secs(1))
            .unwrap(),
        "[1,1,1]"
    );
    assert_eq!(
        page.evaluate_to_string(
            "playTone(2000); JSON.stringify(__getActiveWebAudioTones().map(t => t.freq).sort((a,b) => a-b))",
            "distinct.js",
            Duration::from_secs(1),
        ).unwrap(),
        "[1000,2000]"
    );
    assert_eq!(
        page.evaluate_to_string(
            &("wallClock += 6001; __getActiveWebAudioTones(); ".to_owned() + counts),
            "expired.js",
            Duration::from_secs(1)
        )
        .unwrap(),
        "[1,1,1]"
    );
    assert_eq!(
        page.evaluate_to_string(
            &("wallClock += 2000; __getActiveWebAudioTones(); ".to_owned() + counts),
            "all-expired.js",
            Duration::from_secs(1)
        )
        .unwrap(),
        "[0,0,0]"
    );
}

#[test]
fn offline_sources_render_distinct_acquisitions_to_their_connected_channels() {
    let mut page = page();
    page.evaluate(
        r#"
        const c = new OfflineAudioContext(2, 133, 8000);
        const b = c.createBuffer(1, 3, 8000);
        const merger = c.createChannelMerger(2);
        merger.connect(c.destination);
        b.getChannelData(0).set([0.75, -0.5, 0.25]);
        const first = new AudioBufferSourceNode(c, {buffer:b});
        first.connect(merger, 0, 1);
        first.start(127/8000);
        b.getChannelData(0).set([-0.25, 0.5, -1]);
        const second = c.createBufferSource();
        second.start(128/8000);
        second.buffer = b;
        second.connect(merger, 0, 0);
        b.getChannelData(0).fill(9);
        c.startRendering().then(result => {
            globalThis.tail = [0,1].map(i => result.getChannelData(i).slice(126).join()).join(';');
        }, error => { globalThis.tail = String(error) + '\n' + error.stack; });
    "#,
        "offline-acquisition.js",
        Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("tail", "rendered.js", Duration::from_secs(2))
            .unwrap(),
        "0,0,-0.25,0.5,-1,0,0;0,0.75,-0.5,0.25,0,0,0"
    );
}

#[test]
fn looped_pcm_holds_and_reverses_at_the_next_render_quantum() {
    let mut page = page();
    page.evaluate(
        r#"
        const ctx = new OfflineAudioContext(1, 260, 8192);
        const buf = ctx.createBuffer(1, 8, 4096);
        buf.getChannelData(0).set([0,1,2,3,4,5,6,7]);
        const s = new AudioBufferSourceNode(ctx, {
            buffer:buf, loop:true, loopStart:2/4096, loopEnd:6/4096, detune:1200
        });
        // The last event in each quantum sets the rate for the next quantum.
        s.playbackRate.setValueAtTime(-1, 192/8192);
        s.playbackRate.setValueAtTime(2, 16/8192);
        s.playbackRate.setValueAtTime(0, 17/8192);
        if (s.playbackRate.value !== 1) throw Error('Future rate applied early');
        s.connect(ctx.destination);
        s.start();
        ctx.startRendering().then(b => {
            const pcm = b.getChannelData(0);
            globalThis.boundaries = [
                ...pcm.slice(0,8), ...pcm.slice(126,131), ...pcm.slice(254)
            ].join();
        });
    "#,
        "k-rate-loop.js",
        Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("boundaries", "samples.js", Duration::from_secs(2))
            .unwrap(),
        "0,1,2,3,4,5,2,3,2,3,4,4,4,4,4,4,3,2,5"
    );
}

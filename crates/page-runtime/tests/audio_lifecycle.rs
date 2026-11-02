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

#[test]
fn offline_convolver_acquires_and_routes_delayed_stereo_impulses() {
    let mut page = page();
    page.evaluate(r#"
        async function check(mono, normalized, detached) {
            const c = new OfflineAudioContext(2, 515, 44100);
            const b = c.createBuffer(2, 128, 44100);
            b.getChannelData(0)[127] = 2;
            b.getChannelData(1)[127] = -3;
            const impulse = c.createBuffer(4, 259, 44100);
            const taps = [0, 129, 257, 258];
            const views = taps.map((i, k) => impulse.getChannelData(k));
            views.forEach((v, k) => v[taps[k]] = k + 1);
            if (detached) views[2].buffer.transfer();
            const f = c.createConvolver();
            f.buffer = b;
            f.normalize = normalized;
            f.channelCount = mono ? 1 : 2;
            f.buffer = impulse;
            if (!detached) {
                if (views.some(v => v.length) || f.buffer !== impulse) throw Error('acquisition');
                impulse.getChannelData(0).fill(100);
            }
            f.normalize = !normalized;
            const source = new AudioBufferSourceNode(c, {buffer:b});
            source.connect(f).connect(c.destination);
            source.start();
            const result = await c.startRendering();
            const scale = normalized ? 0.00125 * 0.5 / Math.sqrt(30 / (259 * 4)) : 1;
            for (let out = 0; out < 2; out++) {
                const data = result.getChannelData(out);
                for (let i = 0; i < data.length; i++) {
                    let expected = 0;
                    for (let k = out; !detached && k < 4; k += 2)
                        if (i === 127 + taps[k]) expected += (k+1) * (mono ? -0.5 : k<2 ? 2 : -3) * scale;
                    if (Math.abs(data[i] - expected) > 1e-6) throw Error([out,i,data[i],expected]);
                }
            }
        }
        Promise.all([check(false,false,false), check(true,true,false), check(false,false,true)])
            .then(() => globalThis.outcome = 'ok', e => globalThis.outcome = String(e));
    "#, "convolver.js", Duration::from_secs(2)).unwrap();
    assert_eq!(
        page.evaluate_to_string("outcome", "samples.js", Duration::from_secs(2))
            .unwrap(),
        "ok"
    );
}

#[test]
fn offline_convolver_limits_partition_storage_before_rendering() {
    let mut page = page();
    page.evaluate(
        r#"
        const c = new OfflineAudioContext(1, 1, 44100);
        const f = new ConvolverNode(c, {buffer:c.createBuffer(1, 400000, 44100)});
        f.connect(c.destination);
        c.startRendering().then(() => globalThis.error = 'accepted',
            e => globalThis.error = String(e));
    "#,
        "large-impulse.js",
        Duration::from_secs(2),
    )
    .unwrap();
    let message = page
        .evaluate_to_string("error", "budget.js", Duration::from_secs(2))
        .unwrap();
    assert!(message.contains("exceeds convolution budget"), "{message}");
}

#[test]
fn constant_offset_changes_at_the_scheduled_sample_and_stops_once() {
    let mut page = page();
    page.evaluate(
        r#"
        const c = new OfflineAudioContext(2, 270, 8192);
        const s = new ConstantSourceNode(c, {offset: -0.25});
        let ended = 0;
        s.addEventListener('ended', () => ++ended);
        s.offset.setValueAtTime(0.5, 127/8192).setValueAtTime(-1, 129.5/8192);
        s.start(1.5/8192);
        s.stop(128/8192);
        s.stop(259/8192);
        s.connect(c.destination);
        c.startRendering().then(b => {
            for (let ch=0; ch<2; ++ch) {
                const values = b.getChannelData(ch);
                for (let i=0; i<values.length; ++i) {
                    const expected = i<2 || i>=259 ? 0 : i<127 ? -0.25 : i<130 ? 0.5 : -1;
                    if (values[i] !== expected) throw Error([ch,i,values[i],expected]);
                }
            }
            if (ended !== 1) throw Error('ended events: '+ended);
        }).then(() => globalThis.outcome = 'ok', e => globalThis.outcome = String(e));
    "#,
        "constant.js",
        Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("outcome", "samples.js", Duration::from_secs(2))
            .unwrap(),
        "ok"
    );
}

#[test]
fn offline_completion_delivers_one_trusted_event_with_the_rendered_buffer() {
    let mut page = page();
    page.evaluate(r#"
        const c = new OfflineAudioContext(1, 16, 8000), order = [];
        let delivered;
        c.addEventListener('complete', () => order.push(1));
        c.oncomplete = () => order.push(9);
        c.addEventListener('complete', () => order.push(3));
        c.oncomplete = function(event) {
            if (this !== c || c.state !== 'closed' || event.currentTarget !== c ||
                !event.isTrusted || !(event instanceof OfflineAudioCompletionEvent)) return;
            delivered = event.renderedBuffer;
            order.push(2);
        };
        const s = new ConstantSourceNode(c, {offset: 0.75});
        s.connect(c.destination);
        s.start();
        c.startRendering().then(async result => {
            if (delivered !== result || delivered.getChannelData(0)[15] !== 0.75)
                throw Error('Completion delivered the wrong samples');
            try { await c.startRendering(); throw Error('Rendered twice'); }
            catch(e) { if (e.name !== 'InvalidStateError') throw e; }
            if (order.join() !== '1,2,3') throw Error('Unexpected dispatch order: '+order);
            const synthetic = new OfflineAudioCompletionEvent('complete',{renderedBuffer:result});
            if (synthetic.isTrusted || synthetic.renderedBuffer !== result) throw Error('Synthetic event');
            try { new OfflineAudioCompletionEvent('complete', {renderedBuffer:{}}); throw Error('Wrong buffer accepted'); }
            catch(e) { if (!(e instanceof TypeError)) throw e; }
        }).then(() => globalThis.outcome = 'ok', e => globalThis.outcome = String(e));
    "#, "completion.js", Duration::from_secs(2)).unwrap();
    assert_eq!(
        page.evaluate_to_string("outcome", "completion-result.js", Duration::from_secs(2))
            .unwrap(),
        "ok"
    );
}

#[test]
fn audio_rate_offset_sums_connected_inputs_only_while_the_source_plays() {
    let mut page = page();
    page.evaluate(r#"
        const c = new OfflineAudioContext(1, 260, 8192), dc = new ConstantSourceNode(c,{offset:0.5});
        const b = c.createBuffer(2, 260, 8192);
        for(let i=0;i<b.length;i++) {
            b.getChannelData(0)[i] = i;
            b.getChannelData(1)[i] = -2*i;
        }
        b.getChannelData(0)[129] = NaN;
        b.getChannelData(1)[130] = Infinity;
        const m = new AudioBufferSourceNode(c,{buffer:b}), extra = c.createConstantSource();
        if (m.connect(dc.offset) !== undefined) throw Error('AudioParam connection result');
        m.connect(dc.offset);
        extra.connect(dc.offset);
        extra.start(128/8192);
        m.start();
        dc.start(2/8192); dc.stop(258/8192); dc.connect(c.destination);
        const removed = new ConstantSourceNode(c,{offset:42});
        removed.connect(dc.offset); removed.start(); removed.disconnect(dc.offset);
        c.startRendering().then(b => {
            const actual=b.getChannelData(0);
            for(let i=0;i<actual.length;i++) {
                const expected=i<2 || i>=258 ? 0 : i===129 ? dc.offset.defaultValue :
                    i===130 ? dc.offset.maxValue : 0.5-i/2+(i>=128 ? 1:0);
                if(actual[i]!==expected) throw Error([i,actual[i],expected]);
            }
        }).then(() => globalThis.outcome='ok',e => globalThis.outcome=String(e));
    "#, "modulation.js", Duration::from_secs(2)).unwrap();
    assert_eq!(
        page.evaluate_to_string("outcome", "samples.js", Duration::from_secs(2))
            .unwrap(),
        "ok"
    );
}

#[test]
fn gain_modulation_scales_both_channels_and_uses_mono_control_samples() {
    let mut page = page();
    page.evaluate(
        r#"
        const c = new OfflineAudioContext(2, 260, 8192);
        const input = c.createBuffer(2, 260, 8192);
        for (let i=0; i<input.length; i++) {
            input.getChannelData(0)[i] = i;
            input.getChannelData(1)[i] = -2*i;
        }
        const control = c.createBuffer(2, 130, 8192);
        control.getChannelData(0).fill(2);
        control.getChannelData(1).fill(-1);
        const signal = new AudioBufferSourceNode(c,{buffer:input});
        const mod = new AudioBufferSourceNode(c,{buffer:control});
        const gain = new GainNode(c,{gain:0.25});
        signal.connect(gain).connect(c.destination);
        mod.connect(gain.gain);
        mod.connect(gain.gain);
        gain.gain.setValueAtTime(-1, 129/8192);
        signal.start();
        mod.start(1/8192);
        c.startRendering().then(b => {
            for (let ch=0; ch<2; ch++) {
                const data=b.getChannelData(ch);
                for (let i=0; i<data.length; i++) {
                    const g=(i < 129 ? 0.25 : -1) + (i>=1 && i<131 ? 0.5 : 0);
                    const expected=(ch ? -2*i : i)*g;
                    if(data[i]!==expected) throw Error([ch,i,data[i],expected]);
                }
            }
        }).then(()=>globalThis.outcome='ok',e=>globalThis.outcome=String(e));
    "#,
        "gain.js",
        Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("outcome", "samples.js", Duration::from_secs(2))
            .unwrap(),
        "ok"
    );
}

#[test]
fn discrete_gain_preserves_stereo_width_through_a_mono_convolution_tail() {
    let mut page = page();
    page.evaluate(
        r#"
        const c = new OfflineAudioContext(2, 700, 8192);
        const input = c.createBuffer(2, 128, 8192);
        input.getChannelData(1)[127] = 2;
        const ir = c.createBuffer(1, 140, 8192);
        ir.getChannelData(0)[139] = 0.5;
        const src = new AudioBufferSourceNode(c,{buffer:input});
        const filter = new ConvolverNode(c,{buffer:ir,disableNormalization:true});
        const mix = new GainNode(c,{channelInterpretation:'discrete'});
        const dc = c.createConstantSource();
        src.connect(filter).connect(mix).connect(c.destination);
        dc.connect(mix); src.start(); dc.start();
        c.startRendering().then(b => {
            const l=b.getChannelData(0),r=b.getChannelData(1);
            for(let i=0;i<b.length;i++) {
                const expected = i===266 || i>=384 ? 1 : 0;
                if(l[i]!==1 || Math.abs(r[i]-expected)>1e-6) throw Error([i,l[i],r[i],expected]);
            }
        }).then(()=>globalThis.outcome='ok',e=>globalThis.outcome=String(e));
    "#,
        "discrete-tail.js",
        Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("outcome", "samples.js", Duration::from_secs(2))
            .unwrap(),
        "ok"
    );
}

#[test]
fn media_stream_audio_can_cross_contexts_while_direct_node_connections_cannot() {
    let mut page = page();
    page.evaluate(r#"
        const sending=new AudioContext(), receiving=new AudioContext();
        const osc=sending.createOscillator(), volume=sending.createGain(), out=sending.createMediaStreamDestination();
        osc.connect(volume).connect(out);
        const input=receiving.createMediaStreamSource(out.stream.clone());
        const analyser=receiving.createAnalyser();
        input.connect(analyser); osc.start();
        const levels=new Float32Array(64);
        analyser.getFloatTimeDomainData(levels);
        if (!levels.some(x=>x>0)) throw Error('No audio crossed the stream');
        volume.gain.value=0;
        analyser.getFloatTimeDomainData(levels);
        if (levels.some(x=>x!==0)) throw Error('Mute lost across the stream');
        try { volume.connect(analyser); throw Error('Direct cross-context connection accepted'); }
        catch(e) { if (e.name!=='InvalidAccessError') throw e; }
    "#,"media-stream-gain.js",Duration::from_secs(2)).unwrap();
}

#[test]
fn offline_destination_reports_its_fixed_layout_and_mixes_to_that_layout() {
    let mut page = page();
    page.evaluate(r#"
        async function render(interpretation) {
            const c=new OfflineAudioContext(1,4,8192), dest=c.destination;
            if (!(dest instanceof AudioDestinationNode) || dest.channelCount!==1 ||
                dest.maxChannelCount!==1 || dest.channelCountMode!=='explicit' || dest.numberOfOutputs!==0)
                throw Error('Incorrect destination layout');
            try { dest.channelCount=2; throw Error('Changed offline channel count'); }
            catch(e) { if (e.name!=='InvalidStateError') throw e; }
            dest.channelInterpretation=interpretation;
            const b=c.createBuffer(2,4,8192);
            b.getChannelData(0).set([2,4,-6,8]);
            b.getChannelData(1).set([0,2,4,6]);
            const s=new AudioBufferSourceNode(c,{buffer:b});s.connect(dest);s.start();
            return (await c.startRendering()).getChannelData(0).join();
        }
        Promise.all([render('speakers'),render('discrete')]).then(r=>globalThis.outcome=r.join(';'),
            e=>globalThis.outcome=String(e));
    "#,"destination.js",Duration::from_secs(2)).unwrap();
    assert_eq!(
        page.evaluate_to_string("outcome", "mixed.js", Duration::from_secs(2))
            .unwrap(),
        "1,3,-1,7;2,4,-6,8"
    );
}

#[test]
fn splitter_routes_individual_ports_to_merger_and_gain_parameter() {
    let mut page = page();
    page.evaluate(r#"
        const c = new OfflineAudioContext(8, 259, 8192);
        const buffer=c.createBuffer(8,259,8192);
        for(let k=0;k<8;k++) for(let i=0;i<259;i++) buffer.getChannelData(k)[i]=k+1+i/512;
        const s=new AudioBufferSourceNode(c,{buffer}), split=new ChannelSplitterNode(c,{numberOfOutputs:8});
        const merge=new ChannelMergerNode(c,{numberOfInputs:8}), gain=new GainNode(c,{gain:0});
        s.connect(split);
        for(let k=0;k<8;k++) split.connect(merge,k,7-k);
        split.connect(merge,2,5);
        split.disconnect(merge,2,5);
        split.connect(gain,1);split.connect(gain.gain,5); gain.connect(merge,0,5);
        split.disconnect(0);
        merge.connect(c.destination);s.start();
        c.startRendering().then(b=>{
            for(let k=0;k<8;k++) for(let i=0;i<259;i++){
                const x=i/512;
                const expected=k===5?(2+x)*(6+x):k===7?0:8-k+x;
                if(b.getChannelData(k)[i]!==expected) throw Error([k,i,b.getChannelData(k)[i],expected]);
            }
        }).then(()=>globalThis.outcome='ok',e=>globalThis.outcome=String(e));
    "#,"split-merge.js",Duration::from_secs(2)).unwrap();
    assert_eq!(
        page.evaluate_to_string("outcome", "samples.js", Duration::from_secs(2))
            .unwrap(),
        "ok"
    );
}

#[test]
fn wav_speech_preserves_both_channels_through_the_last_resampled_frame() {
    let mut page = page();
    page.evaluate(r#"
        (async () => {
            const frames = 4200, bytes = new Uint8Array(54 + frames * 4);
            const v = new DataView(bytes.buffer);
            function tag(i, s) { for (const c of s) bytes[i++] = c.charCodeAt(0); }
            tag(0,'RIFF'); v.setUint32(4, bytes.length - 8, true); tag(8,'WAVE');
            tag(12,'JUNK'); v.setUint32(16,1,true); bytes[20] = 99;
            tag(22,'fmt '); v.setUint32(26,16,true); v.setUint16(30,1,true);
            v.setUint16(32,2,true); v.setUint32(34,8000,true); v.setUint32(38,32000,true);
            v.setUint16(42,4,true); v.setUint16(44,16,true);
            tag(46,'data'); v.setUint32(50, frames * 4, true);
            v.setInt16(bytes.length - 4, -32768, true); v.setInt16(bytes.length - 2, 16384, true);
            const context = new AudioContext({sampleRate:16000});
            for (const invalid of [bytes.buffer.slice(0,-1), new ArrayBuffer(32)]) {
                try { await context.decodeAudioData(invalid); throw Error('accepted invalid input'); }
                catch (e) { if (e.name !== 'EncodingError') throw e; }
            }
            const encoded = btoa(String.fromCharCode(...bytes));
            const input = Uint8Array.from(atob(encoded), c => c.charCodeAt(0)).buffer;
            const b = await context.decodeAudioData(input);
            if (input.byteLength || b.numberOfChannels !== 2 || b.sampleRate !== 16000 ||
                b.length !== frames * 2 || b.getChannelData(0).slice(-4).join() !== '0,-0.5,-1,-1' ||
                b.getChannelData(1).slice(-4).join() !== '0,0.25,0.5,0.5') throw Error('incorrect WAV tail');
        })().then(()=>globalThis.outcome='ok',e=>globalThis.outcome=String(e));
    "#,"decode-speech.js",Duration::from_secs(2)).unwrap();
    assert_eq!(
        page.evaluate_to_string("outcome", "decoded.js", Duration::from_secs(2))
            .unwrap(),
        "ok"
    );
}

#[test]
fn stereo_pan_combines_automation_and_connected_control_samples() {
    let mut page = page();
    page.evaluate(r#"
        const c = new OfflineAudioContext(2, 257, 8192);
        const stereo = c.createBuffer(2, c.length, c.sampleRate);
        stereo.getChannelData(0).fill(1); stereo.getChannelData(1).fill(2);
        const src = new AudioBufferSourceNode(c, {buffer: stereo});
        const control = new ConstantSourceNode(c, {offset: -0.75});
        const p = c.createStereoPanner();
        if (p.pan.minValue !== -1 || p.pan.maxValue !== 1) throw Error('pan bounds');
        p.pan.value = -0.25;
        control.offset.setValueAtTime(0.25, 63 / c.sampleRate);
        p.pan.setValueAtTime(0.75, 129 / c.sampleRate);
        src.connect(p).connect(c.destination); control.connect(p.pan);
        src.start(); control.start();
        c.startRendering().then(b => {
            for (let i=0; i<c.length; i++) {
                const left = i<63 ? 3 : i<129 ? 1 : 0;
                const right = i<63 ? 0 : i<129 ? 2 : 3;
                if (Math.abs(b.getChannelData(0)[i]-left)>1e-7 ||
                    Math.abs(b.getChannelData(1)[i]-right)>1e-7) throw Error('incorrect pan at '+i);
            }
        }).then(()=>globalThis.outcome='ok',e=>globalThis.outcome=String(e));
    "#,"stereo-pan.js",Duration::from_secs(2)).unwrap();
    assert_eq!(
        page.evaluate_to_string("outcome", "samples.js", Duration::from_secs(2))
            .unwrap(),
        "ok"
    );
}

#[test]
fn playback_completion_uses_acquired_duration_for_immediate_and_future_starts() {
    let mut page = page();
    page.evaluate(r#"
        const c = new AudioContext({sampleRate: 16000});
        const b = c.createBuffer(1, 1600, 16000);
        Object.defineProperty(b, 'duration', { get() { throw Error('consulted page duration'); } });
        globalThis.completed = [];
        for (const [name, when] of [['now', 0], ['later', c.currentTime + 0.5]]) {
            const s = new AudioBufferSourceNode(c, {buffer: b});
            s.onended = () => completed.push(name);
            s.start(when);
        }
    "#, "schedule.js", Duration::from_secs(2)).unwrap();
    for (advance, expected) in [(250, "now"), (500, "now,later")] {
        page.advance_timers(Duration::from_millis(advance), Duration::from_secs(2))
            .unwrap();
        assert_eq!(
            page.evaluate_to_string("completed.join()", "ended.js", Duration::from_secs(2))
                .unwrap(),
            expected
        );
    }
}

#[test]
fn offline_source_events_follow_the_render_clock() {
    let mut page = page();
    page.evaluate(r#"
        const c = new OfflineAudioContext(1, 259, 8192);
        const empty = c.createBufferSource();
        const signal = new ConstantSourceNode(c);
        const tail = new ConstantSourceNode(c);
        const events = [];
        for (const [name, node] of [['tail',tail], ['signal',signal], ['empty',empty]]) {
            node.onended = () => events.push([name, c.currentTime * c.sampleRate, c.state].join(':'));
        }
        tail.start(); tail.stop(259/8192);
        signal.start(); signal.stop(130/8192);
        empty.start(10);
        c.startRendering().then(() => {
            if (events.join() !== 'empty:128:running,signal:256:running,tail:259:running')
                throw Error(events.join());
        }).then(()=>globalThis.outcome='ok',e=>globalThis.outcome=String(e));
    "#, "source-events.js", Duration::from_secs(2)).unwrap();
    assert_eq!(
        page.evaluate_to_string("outcome", "events.js", Duration::from_secs(2))
            .unwrap(),
        "ok"
    );
}

#[test]
fn oscillator_retains_phase_across_frequency_and_detune_steps() {
    let mut page = page();
    page.evaluate(
        r#"
        const c = new OfflineAudioContext(1, 384, 8192);
        const o = new OscillatorNode(c, {frequency: 512, detune: 1200});
        o.frequency.setValueAtTime(-512, 129/8192);
        o.detune.setValueAtTime(0, 193/8192);
        o.connect(c.destination);
        o.start(0.5/8192);
        o.stop(201/8192);
        o.stop(260/8192);
        c.startRendering().then(b => {
            const data = b.getChannelData(0);
            for (let i=0;i<data.length;i++) {
                const cycles = (Math.min(i,129)-0.5)/8 - Math.max(0,Math.min(i,193)-129)/8 -
                    Math.max(0,i-193)/16;
                const expected = i<1 || i>=260 ? 0 : Math.sin(2*Math.PI*cycles);
                if (Math.abs(data[i]-expected)>1e-6) throw Error([i,data[i],expected]);
            }
        }).then(()=>globalThis.outcome='ok',e=>globalThis.outcome=String(e));
    "#,
        "oscillator.js",
        Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("outcome", "samples.js", Duration::from_secs(2))
            .unwrap(),
        "ok"
    );
}

#[test]
fn capture_tones_follow_oscillator_start_stop_and_detune() {
    let mut page = page();
    page.evaluate(
        r#"
        const c = new AudioContext();
        const o = c.createOscillator(), later = c.createOscillator();
        o.connect(c.destination); later.connect(c.destination);
        later.start(c.currentTime + 10);
        o.frequency.value = 330;
        o.detune.value = 1200;
        o.start();
        const tones = __getActiveWebAudioTones();
        if (tones.length!==1 || tones[0].freq!==660) throw Error(JSON.stringify(tones));
        o.stop();
        if (__getActiveWebAudioTones().length) throw Error('Stopped oscillator is still audible');
        let ends = 0;
        o.onended = () => ++ends;
    "#,
        "capture-tones.js",
        Duration::from_secs(2),
    )
    .unwrap();
    page.advance_timers(Duration::from_millis(1), Duration::from_secs(2))
        .unwrap();
    assert_eq!(
        page.evaluate_to_string("ends", "ended.js", Duration::from_secs(2))
            .unwrap(),
        "1"
    );
}

#[test]
fn offline_source_graph_must_fit_the_page_memory_budget() {
    let mut page = page();
    page.evaluate(
        r#"
        const c = new OfflineAudioContext(1, 1, 44100);
        for (let i=0; i<1000; ++i) c.createConstantSource().start();
        c.startRendering().then(() => globalThis.outcome = 'rendered',
            e => globalThis.outcome = String(e));
        "#,
        "graph-budget.js",
        Duration::from_secs(2),
    )
    .unwrap();
    let error = page
        .evaluate_to_string("outcome", "result.js", Duration::from_secs(2))
        .unwrap();
    assert!(
        error.contains("Offline audio graph exceeds page memory budget"),
        "{error}"
    );
}

#[test]
fn periodic_wave_snapshots_and_filters_harmonics_without_changing_gain() {
    let mut page = page();
    page.evaluate(
        r#"
        const c = new OfflineAudioContext(1, 256, 8192);
        const real = new Float32Array([50, 1, 0, 3, 0, 2]);
        const wave = c.createPeriodicWave(real, [0,0,0,0,0,0]);
        real.fill(0);
        const o = c.createOscillator();
        o.setPeriodicWave(wave);
        o.frequency.value = 256;
        o.frequency.setValueAtTime(-1024, 128/8192);
        o.frequency.setValueAtTime(2048, 192/8192);
        o.connect(c.destination);
        o.start();
        c.startRendering().then(b => {
            const samples = b.getChannelData(0);
            for(let i=0;i<samples.length;i++) {
                const phase = 2*Math.PI*(i<128 ? i/32 : i<192 ? 4-(i-128)/8 : -4+(i-192)/4);
                const expected = (Math.cos(phase) + (i<192 ? 3*Math.cos(3*phase) : 0) +
                    (i<128 ? 2*Math.cos(5*phase) : 0))/6;
                if(Math.abs(samples[i]-expected)>1e-6) throw Error([i,expected,samples[i]]);
            }
        }).then(()=>globalThis.outcome='ok', e=>globalThis.outcome=String(e));
    "#,
        "periodic-wave.js",
        Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("outcome", "samples.js", Duration::from_secs(2))
            .unwrap(),
        "ok"
    );
}

#[test]
fn standard_oscillator_shapes_have_distinct_quarter_cycle_samples() {
    let mut page = page();
    page.evaluate(
        r#"
        const c = new OfflineAudioContext(3, 256, 8192);
        const merger = c.createChannelMerger(3); merger.connect(c.destination);
        for (const [ch,type] of ['square','sawtooth','triangle'].entries()) {
            const o = new OscillatorNode(c, {frequency:32, type});
            o.connect(merger, 0, ch); o.start();
        }
        c.startRendering().then(b=>{
            const rows = [0,1,2].map(i=>b.getChannelData(i));
            const [square,saw,triangle] = rows;
            if (Math.abs(square[32]-square[64])>0.03 || square[64]<0.8 ||
                Math.abs(2*saw[32]-saw[64])>0.03 || saw[64]<0.38 ||
                triangle[64]<0.98 || Math.abs(triangle[32]-0.5)>0.02)
                throw Error(rows.map(r=>[r[32],r[64]]).join(';'));
            for (const r of rows)
                if (Math.abs(r[64]+r[192])>1e-5) throw Error('wrong phase');
        }).then(()=>globalThis.outcome='ok',e=>globalThis.outcome=String(e));
    "#,
        "wave-shapes.js",
        Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("outcome", "samples.js", Duration::from_secs(2))
            .unwrap(),
        "ok"
    );
}

#[test]
fn periodic_wave_tables_fit_within_the_page_memory_budget() {
    let mut page = page();
    page.evaluate(
        r#"
        const c = new OfflineAudioContext(1, 128, 8192);
        const imag = new Float32Array(32768);
        imag[imag.length-1] = 1;
        const o = new OscillatorNode(c, {periodicWave:new PeriodicWave(c, {imag})});
        o.start(); o.connect(c.destination);
        c.startRendering().then(()=>globalThis.outcome='rendered',e=>globalThis.outcome=String(e));
        "#,
        "wave-budget.js",
        Duration::from_secs(2),
    )
    .unwrap();
    let error = page
        .evaluate_to_string("outcome", "result.js", Duration::from_secs(2))
        .unwrap();
    assert!(
        error.contains("Offline periodic wave exceeds page memory budget"),
        "{error}"
    );
}

#[test]
fn modulated_delay_interpolates_across_quanta_and_keeps_the_tail() {
    let mut page = page();
    page.evaluate(
        r#"
        const c = new OfflineAudioContext(1, 400, 8192);
        const b = c.createBuffer(1, 260, c.sampleRate);
        const data = b.getChannelData(0);
        for(let i=0;i<data.length;i++) data[i]=i+1;
        const src = new AudioBufferSourceNode(c,{buffer:b});
        const delay = c.createDelay(256/8192);
        delay.delayTime.value=1/8192;
        delay.delayTime.setValueAtTime(129/8192,167/8192);
        const ctl = new ConstantSourceNode(c,{offset:0.5/8192});
        ctl.connect(delay.delayTime);
        src.connect(delay).connect(c.destination);
        ctl.start(); src.start();
        const sample = i=>i<0||i>=260 ? 0 : i+1;
        c.startRendering().then(b=>{
            const a=b.getChannelData(0);
            for(let i=0;i<a.length;i++){
                const j=i-(i<167?1:129);
                const expected=(sample(j)+sample(j-1))/2;
                if(a[i]!==expected) throw Error([i,a[i],expected]);
            }
        }).then(()=>globalThis.outcome='ok',e=>globalThis.outcome=String(e));
        "#,
        "delay.js",
        Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("outcome", "samples.js", Duration::from_secs(2))
            .unwrap(),
        "ok"
    );
}

#[test]
fn long_modulated_delay_must_fit_the_page_memory_budget() {
    let mut page = page();
    page.evaluate(
        r#"
        const c = new OfflineAudioContext(1, 180000, 48000);
        const delay = new DelayNode(c,{maxDelayTime:179, channelCountMode:'explicit', channelCount:32});
        const ctl = c.createConstantSource();
        ctl.connect(delay.delayTime); delay.connect(c.destination); ctl.start();
        c.startRendering().then(()=>globalThis.outcome='rendered',e=>globalThis.outcome=String(e));
        "#,
        "delay-budget.js",
        Duration::from_secs(2),
    )
    .unwrap();
    let error = page
        .evaluate_to_string("outcome", "result.js", Duration::from_secs(2))
        .unwrap();
    assert!(
        error.contains("Offline delay exceeds page memory budget"),
        "{error}"
    );
}

#[test]
fn oversampling_suppresses_aliases_created_by_the_transfer_curve() {
    let mut page = page();
    page.evaluate(
        r#"
        const c = new OfflineAudioContext(6, 4096, 48000);
        const b = c.createBuffer(1, c.length, c.sampleRate);
        const x = b.getChannelData(0);
        for (let i=0; i<x.length; i++) x[i]=Math.cos(2*Math.PI*3*i/8);
        const src = new AudioBufferSourceNode(c,{buffer:b});
        const merge = c.createChannelMerger(6); merge.connect(c.destination);
        for(let power=0;power<2;power++) {
            const curve = Float32Array.from({length:1025},(_,k)=>{
                const t=k/512-1;
                return power===0 ? t*t : 16*t**5-20*t**3+5*t;
            });
            for(const [k,oversample] of ['none','2x','4x'].entries()) {
                const s = new WaveShaperNode(c,{oversample,curve});
                src.connect(s).connect(merge,0,power*3+k);
            }
        }
        src.start();
        c.startRendering().then(result=>{
            function magnitude(ch, f) {
                const samples=result.getChannelData(ch);
                let re=0, im=0;
                for(let i=2048;i<4096;i++){
                    re+=samples[i]*Math.cos(2*Math.PI*f*i);
                    im+=samples[i]*Math.sin(2*Math.PI*f*i);
                }
                return Math.hypot(re,im)/1024;
            }
            const second=[0,1,2].map(ch=>magnitude(ch,1/4));
            const fifth=[3,4,5].map(ch=>magnitude(ch,1/8));
            if(second[0]<0.49 || second[1]>0.01 || second[2]>0.01 ||
                fifth[0]<0.99 || fifth[1]<0.5 || fifth[2]>0.02)
                throw Error('alias amplitudes '+second+'; '+fifth);
        }).then(()=>globalThis.outcome='ok',e=>globalThis.outcome=String(e));
        "#,
        "distortion.js",
        Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("outcome", "samples.js", Duration::from_secs(2))
            .unwrap(),
        "ok"
    );
}

#[test]
fn wave_shaper_renders_an_immutable_curve_and_accepts_only_one_assignment() {
    let mut page = page();
    page.evaluate(
        r#"
        const c = new OfflineAudioContext(1, 257, 16000);
        const s = c.createWaveShaper();
        try { s.curve=new Float32Array(1); throw Error('accepted short curve'); }
        catch(e){ if(e.name!=='InvalidStateError') throw e; }
        const v = new Float32Array([0,2,0]);
        s.curve=v; s.oversample='4x';
        v.fill(0); s.curve.fill(0); s.connect(c.destination);
        c.startRendering().then(b=>{
            if (!b.getChannelData(0).every(x=>x===2)) throw Error('incorrect silence bias');
            s.curve=null;
            try { s.curve=v; throw Error('accepted second curve'); }
            catch(e){ if(e.name!=='InvalidStateError') throw e; }
        }).then(()=>globalThis.outcome='ok',e=>globalThis.outcome=String(e));
        "#,
        "curve.js",
        Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(
        page.evaluate_to_string("outcome", "samples.js", Duration::from_secs(2))
            .unwrap(),
        "ok"
    );
}

#[test]
fn tone_capture_tracks_media_element_destinations_as_they_change() {
    let mut page = page();
    page.evaluate(
        r#"
        const c = new AudioContext();
        const osc = c.createOscillator(), g = c.createGain(), stream = c.createMediaStreamDestination();
        g.gain.value = 0.25; osc.connect(g).connect(stream); osc.start();
        const amplitude = () => __getActiveWebAudioTones()[0].amp;
        if (amplitude() !== 0) throw Error('unattached stream is audible');
        const player = document.createElement('audio'); document.body.appendChild(player);
        player.srcObject = stream.stream.clone();
        if (amplitude() !== 0.25) throw Error('attached clone not audible');
        g.connect(c.destination);
        if (amplitude() !== 0.5) throw Error('lost parallel speaker output');
        player.remove();
        if (amplitude() !== 0.25) throw Error('removed media element still audible');
        "#,
        "media-destinations.js",
        Duration::from_secs(2),
    )
    .unwrap();
}

#[test]
fn iir_snapshots_iterables_and_preserves_double_precision_feedback() {
    let mut page = page();
    page.evaluate(
        r#"
        const c = new OfflineAudioContext(1, 257, 16000);
        const feedback = [1, -0.99999999], calls = [];
        function* coefficients(tag, values) { calls.push(tag); yield* values; }
        const f = c.createIIRFilter(coefficients('b', [1]), coefficients('a', feedback));
        if (calls.join() !== 'b,a') throw Error('argument conversion order');
        feedback[1] = 0;
        const mag = new Float32Array(1);
        f.getFrequencyResponse(new Float32Array([0]), mag, new Float32Array(1));
        if (Math.abs(mag[0] - 1e8) > 8) throw Error('DC response: ' + mag[0]);
        c.createIIRFilter([1e308, 1e308], [1e308]).getFrequencyResponse(
            new Float32Array([0]), mag, new Float32Array(1));
        if (mag[0] !== 2) throw Error('scaled DC response: ' + mag[0]);
        const s = c.createBufferSource(); s.buffer = c.createBuffer(1, 1, c.sampleRate);
        s.buffer.getChannelData(0)[0] = 1; s.connect(f).connect(c.destination); s.start();
        c.startRendering().then(b => {
            if (b.getChannelData(0)[256] !== Math.fround(0.99999999 ** 256)) throw Error('tail');
        }).then(()=>globalThis.outcome='ok', e=>globalThis.outcome=String(e));
        "#,
        "iir.js",
        Duration::from_secs(2),
    ).unwrap();
    assert_eq!(page.evaluate_to_string("outcome", "iir.js", Duration::from_secs(2)).unwrap(), "ok");
}

#[test]
fn biquad_applies_scheduled_values_and_connected_controls_per_sample() {
    let mut page = page();
    page.evaluate(
        r#"
        const rate = 16000, n = 257, c = new OfflineAudioContext(1, n, rate);
        const filter = new BiquadFilterNode(c, {type:'bandpass', frequency:1000, Q:2});
        const source = new ConstantSourceNode(c, {offset:1});
        const mod = c.createBufferSource(), b = c.createBuffer(1,n,rate);
        const delta = Float32Array.from({length:n}, (_,i) => i%2 ? 800 : -500);
        b.copyToChannel(delta,0); mod.buffer = b; mod.connect(filter.frequency);
        filter.frequency.setValueAtTime(10000, 193/rate);
        filter.detune.setValueAtTime(1200, 128/rate);
        filter.detune.setValueAtTime(-1200, 193/rate);
        source.connect(filter).connect(c.destination); source.start(); mod.start();
        c.startRendering().then(buf => {
            const actual = buf.getChannelData(0);
            let y1=0, y2=0;
            for (let i=0;i<n;i++) {
                const w=2*Math.PI*((i>=193?10000:1000)+delta[i])*(i>=193?.5:i>=128?2:1)/rate;
                const a=Math.sin(w)/4;
                const y=(a*(i<2?1:0)+2*Math.cos(w)*y1-(1-a)*y2)/(1+a);
                if (Math.abs(actual[i]-y)>1e-6) throw Error('frame '+i+': '+actual[i]+' vs '+y);
                y2=y1; y1=y;
            }
        }).then(()=>globalThis.outcome='ok', e=>globalThis.outcome=String(e));
        "#,
        "biquad-controls.js",
        Duration::from_secs(2),
    ).unwrap();
    assert_eq!(page.evaluate_to_string("outcome", "samples.js", Duration::from_secs(2)).unwrap(), "ok");
}

#[test]
fn tone_capture_respects_biquad_gain_at_each_oscillator_frequency() {
    let mut page = page();
    page.evaluate(
        r#"
        const c = new AudioContext();
        const f = new BiquadFilterNode(c, {type:'highpass', frequency:1000, Q:0});
        f.connect(c.destination);
        for (const hz of [100,1000]) {
            const o = new OscillatorNode(c,{frequency:hz}); o.connect(f); o.start();
        }
        const tones = __getActiveWebAudioTones();
        if (tones.length !== 2 || !(tones[0].amp>0 && tones[0].amp<.02)
            || Math.abs(tones[1].amp-1)>1e-5) throw Error(JSON.stringify(tones));
        "#,
        "biquad-capture.js",
        Duration::from_secs(2),
    ).unwrap();
}

#[test]
fn oscillator_ramps_sample_frequency_and_detune_before_accumulating_phase() {
    let mut page = page();
    page.evaluate(r#"
        const rate=8192, c=new OfflineAudioContext(1,385,rate);
        const o=new OscillatorNode(c,{frequency:128});
        o.frequency.linearRampToValueAtTime(256,256/rate);
        o.detune.setValueAtTime(-1200,0);
        o.detune.linearRampToValueAtTime(0,256/rate);
        o.connect(c.destination); o.start();
        c.startRendering().then(buf=>{
            const data=buf.getChannelData(0); let phase=0;
            for(let i=0;i<data.length;i++){
                if(Math.abs(data[i]-Math.sin(2*Math.PI*phase))>1e-6) throw Error('phase at '+i);
                const t=Math.min(1,i/256);
                phase+=(128+128*t)*2**(t-1)/rate;
            }
        }).then(()=>globalThis.result='ok',e=>globalThis.result=String(e));
    "#,"pitch-ramp.js",Duration::from_secs(2)).unwrap();
    assert_eq!(page.evaluate_to_string("result","result.js",Duration::from_secs(2)).unwrap(),"ok");
}

#[test]
fn buffer_pitch_ramps_sample_each_quantum_and_keep_the_completion_frame() {
    let mut page = page();
    page.evaluate(r#"
        const rate=8192, c=new OfflineAudioContext(1,515,rate), b=c.createBuffer(1,1000,rate);
        const data=b.getChannelData(0); for(let i=0;i<data.length;i++) data[i]=i;
        const s=new AudioBufferSourceNode(c,{buffer:b});
        s.playbackRate.exponentialRampToValueAtTime(4,256/rate);
        s.detune.setValueAtTime(-1200,384/rate);
        s.connect(c.destination); s.start();
        c.startRendering().then(buf=>{
            let p=0;
            for(const [i,v] of buf.getChannelData(0).entries()){
                if(v!==(p<1000?p:0)) throw Error('buffer at '+i+' got '+v+' vs '+p);
                p+=i<128?1:i<256?2:i<384?4:2;
            }
        }).then(()=>globalThis.result='ok',e=>globalThis.result=String(e));
    "#,"buffer-ramp.js",Duration::from_secs(2)).unwrap();
    assert_eq!(page.evaluate_to_string("result","result.js",Duration::from_secs(2)).unwrap(),"ok");
}

#[test]
fn tone_capture_reads_ramped_pitch_and_gain_at_the_current_time() {
    let mut page = page();
    page.evaluate(r#"
        const c = new AudioContext(), o = new OscillatorNode(c, {frequency:128});
        const g = new GainNode(c, {gain:0.25});
        let now=1;
        Object.defineProperty(c,'currentTime',{get:()=>now});
        o.connect(g).connect(c.destination); o.start();
        o.frequency.setValueAtTime(1024,4);
        o.frequency.exponentialRampToValueAtTime(512,3);
        g.gain.linearRampToValueAtTime(0.75,3);
        g.gain.setValueAtTime(0,3);
        now=2;
        const t=__getActiveWebAudioTones()[0];
        if(t.freq!==256 || t.amp!==0.5) throw Error(JSON.stringify(t));
        now=3;
        if(__getActiveWebAudioTones()[0].amp!==0) throw Error('step lost at ramp endpoint');
    "#,"capture-ramp.js",Duration::from_secs(2)).unwrap();
}

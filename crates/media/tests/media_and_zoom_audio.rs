use agent_browser_media::{
    DEFAULT_MAX_WASM_MEMORY_PAGES, MediaError, ParticipantAudioHub, check_wasm_allowed,
    validate_wasm_module,
};
use agent_browser_net::ContentSecurityPolicy;

#[test]
fn captures_zoom_participant_pcm_resamples_to_16khz_detects_voice_and_exports_wav() {
    let mut hub = ParticipantAudioHub::new(16_000);
    hub.register_participant("u_alice", "Alice (Host)", true, false);
    hub.register_participant("u_bob", "Bob", false, true);

    // Simulate 48 kHz sine wave speech from Alice (480 samples = 10ms at 48kHz -> 160 samples at 16kHz)
    let alice_48k: Vec<f32> = (0..480)
        .map(|i| ((i as f32) * 2.0 * std::f32::consts::PI * 440.0 / 48_000.0).sin() * 0.5)
        .collect();
    let seg = hub.capture_participant_pcm("u_alice", "Alice (Host)", &alice_48k, 48_000, 1_000);
    assert_eq!(seg.sample_rate_hz, 16_000);
    assert_eq!(seg.samples.len(), 160);
    assert!(seg.voice_active);
    assert!(seg.rms_energy > 0.3);

    // Silence from Bob
    let bob_silence = vec![0.0f32; 480];
    let bob_seg = hub.capture_participant_pcm("u_bob", "Bob", &bob_silence, 48_000, 1_010);
    assert!(!bob_seg.voice_active);

    let speakers = hub.active_speakers();
    assert_eq!(speakers.len(), 1);
    assert_eq!(speakers[0].user_id, "u_alice");
    assert_eq!(speakers[0].display_name, "Alice (Host)");
    assert_eq!(speakers[0].duration_ms, 10);

    let wav = hub.export_participant_wav("u_alice").unwrap();
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");
    assert_eq!(wav.len(), 44 + 160 * 2);
}

#[test]
fn validates_wasm_binaries_memory_limits_and_csp_wasm_eval() {
    let mut strict_csp = ContentSecurityPolicy::default();
    strict_csp.add_policy_header("script-src 'self'");
    assert!(matches!(
        check_wasm_allowed(&strict_csp),
        Err(MediaError::CspBlocked(_))
    ));

    let mut wasm_csp = ContentSecurityPolicy::default();
    wasm_csp.add_policy_header("script-src 'self' 'wasm-unsafe-eval'");
    assert!(check_wasm_allowed(&wasm_csp).is_ok());

    // Minimal valid WASM binary with memory section requesting 2 pages initial, 4 pages max,
    // and export section exporting "mem"
    let valid_wasm: Vec<u8> = vec![
        0x00, 0x61, 0x73, 0x6d, // \0asm
        0x01, 0x00, 0x00, 0x00, // version 1
        0x05, 0x04, 0x01, 0x01, 0x02,
        0x04, // Memory section: 1 memory, flags=1, initial=2, max=4
        0x07, 0x07, 0x01, 0x03, b'm', b'e', b'm', 0x02, 0x00, // Export section: "mem"
    ];
    let meta = validate_wasm_module(&valid_wasm, DEFAULT_MAX_WASM_MEMORY_PAGES).unwrap();
    assert_eq!(meta.initial_memory_pages, 2);
    assert_eq!(meta.max_memory_pages, Some(4));
    assert_eq!(meta.exported_names, vec!["mem".to_owned()]);

    // Exceeding page limit is rejected before instantiation
    assert_eq!(
        validate_wasm_module(&valid_wasm, 3),
        Err(MediaError::WasmMemoryLimitExceeded {
            requested_pages: 4,
            max_pages: 3,
        })
    );
}

#[test]
fn fans_out_audio_source_hub_isolates_slow_reader_overflow_and_verifies_cleanup() {
    use agent_browser_media::{AudioSourceHub, AudioSourceHubLimits, AudioValue};

    let mut gain = AudioValue::new(1.0, 0.0, 2.0);
    gain.set(0.5, 1.0).unwrap();
    gain.set(1.5, 3.0).unwrap();
    assert_eq!(gain.at(0.5), 1.0);
    assert_eq!(gain.at(2.0), 0.5);
    assert_eq!(gain.integral(3.0), 1.0 * 1.0 + 2.0 * 0.5);

    let limits = AudioSourceHubLimits {
        channels: 1,
        max_packet_frames: 128,
        max_source_frames: 4096,
        max_readers: 4,
        max_created_readers: 16,
        max_queued_frames: 256,
    };
    let mut hub = AudioSourceHub::new(limits).unwrap();
    let fast_reader = hub.open_reader().unwrap();
    let slow_reader = hub.open_reader().unwrap();

    // Push 2 packets of 128 frames (256 frames total): fast_reader consumes, slow_reader does not
    hub.push_packet(128, vec![0.25; 128]).unwrap();
    assert_eq!(hub.read_reader(fast_reader).unwrap().unwrap().frames, 128);
    hub.push_packet(128, vec![0.5; 128]).unwrap();
    assert_eq!(hub.read_reader(fast_reader).unwrap().unwrap().frames, 128);

    // 3rd packet overflows slow_reader (> 256 frames), but fast_reader continues unaffected!
    hub.push_packet(128, vec![0.75; 128]).unwrap();
    assert!(hub.read_reader(slow_reader).is_err());
    assert_eq!(hub.read_reader(fast_reader).unwrap().unwrap().frames, 128);

    // Closing the last remaining reader automatically closes the hub and verifies cleanup
    hub.close_reader(fast_reader);
    let m = hub.metrics();
    assert_eq!(m.state, "closed");
    assert!(m.cleanup_verified);
    assert_eq!(m.retained_bytes, 0);
}

#[test]
fn native_audio_graph_synthesizes_oscillator_buffer_and_gain_and_rejects_cycles() {
    use agent_browser_media::{AUDIO_QUANTUM_FRAMES, NativeAudioGraph, compute_rms};

    let mut graph = NativeAudioGraph::new(16_000).expect("new graph");
    let osc = graph.create_oscillator().unwrap();
    let gain = graph.create_gain().unwrap();
    let gain2 = graph.create_gain().unwrap();
    let dest = graph.create_destination().unwrap();

    graph.set_parameter_at_time(osc, 440.0, 0.0).unwrap();
    graph.set_parameter_at_time(gain, 0.5, 0.0).unwrap();

    graph.connect(osc, gain).unwrap();
    graph.connect(gain, gain2).unwrap();
    // Attempt feedback cycle gain2 -> gain
    let cycle_err = graph.connect(gain2, gain).unwrap_err();
    assert!(cycle_err.contains("Audio feedback cycles are unsupported"));

    graph.connect(gain2, dest).unwrap();
    graph.start(osc, 0.0, 0.0, None).unwrap();

    let [left, right] = graph.render_quantum(dest, 0).unwrap();
    assert_eq!(left.len(), AUDIO_QUANTUM_FRAMES);
    assert_eq!(left, right);
    let rms = compute_rms(&left);
    // 440Hz sine wave at amplitude 0.5 has RMS ~ 0.353
    assert!(rms > 0.30 && rms < 0.40, "unexpected rms: {rms}");
}

#[test]
fn audio_value_step_automation_and_time_integral_work() {
    use agent_browser_media::AudioValue;

    let mut param = AudioValue::new(1.0, 0.0, 10.0);
    param.set(2.0, 1.0).unwrap();
    param.set(4.0, 3.0).unwrap();
    assert_eq!(param.at(0.5), 1.0);
    assert_eq!(param.at(2.0), 2.0);
    assert_eq!(param.at(4.0), 4.0);
    // Integral from 0..1 is 1.0*1 = 1.0; from 1..3 is 2.0*2 = 4.0; from 3..4 is 4.0*1 = 4.0 -> total 9.0
    assert_eq!(param.integral(4.0), 9.0);
    param.release(4.0);
    assert_eq!(param.at(5.0), 4.0);
}

#[test]
fn audio_recording_options_and_state_validate() {
    use agent_browser_media::{
        AudioRecordingOptions, AudioRecordingState, validate_audio_recording_options,
    };

    let opts = validate_audio_recording_options(AudioRecordingOptions {
        input_sample_rate: 48_000,
        input_channels: 2,
        max_input_frames: 4096,
        max_source_frames: 480_000,
    })
    .unwrap();
    assert_eq!(opts.input_sample_rate, 48_000);
    assert_eq!(AudioRecordingState::Idle, AudioRecordingState::Idle);
    assert!(
        validate_audio_recording_options(AudioRecordingOptions {
            input_sample_rate: 48_000,
            input_channels: 3,
            max_input_frames: 4096,
            max_source_frames: 480_000,
        })
        .is_err()
    );
}

#[test]
fn seek_reconstructs_convolution_tails_through_fanout() {
    use agent_browser_media::NativeAudioGraph;
    let mut graph = NativeAudioGraph::new(8192).unwrap();
    let source = graph.create_buffer_source().unwrap();
    graph.set_buffer(source, vec![vec![1.]], 8192).unwrap();
    graph.start(source, 256. / 8192., 0., None).unwrap();
    let mut taps = vec![0.; 134];
    taps[133] = 2.;
    let first = graph
        .create_convolver(vec![taps.clone()], false, false)
        .unwrap();
    let second = graph.create_convolver(vec![taps], false, false).unwrap();
    let dest = graph.create_destination().unwrap();
    for (from, to) in [
        (source, first),
        (first, second),
        (first, dest),
        (second, dest),
    ] {
        graph.connect(from, to).unwrap();
    }
    let continuous: Vec<_> = graph
        .render_quanta(dest)
        .take(7)
        .flat_map(|block| block.unwrap()[0].clone())
        .collect();
    assert_eq!(continuous[389], 2.);
    assert_eq!(continuous[522], 4.);
    for frame in [370, 512, 515, 731] {
        let [left, right] = graph.render_quantum(dest, frame).unwrap();
        for (i, sample) in left.iter().enumerate() {
            assert!((sample - continuous[frame + i]).abs() < 1e-6);
        }
        assert_eq!(left, right);
    }
}

#[test]
fn resampling_extrapolates_the_fractional_tail_before_the_buffer_ends() {
    use agent_browser_media::NativeAudioGraph;
    let mut graph = NativeAudioGraph::new(16_000).unwrap();
    for (samples, expected) in [
        (vec![-0.5, 0.25], [-0.5, -0.125, 0.25, 0.625, 0.0]),
        (vec![0.25], [0.25, 0.25, 0.0, 0.0, 0.0]),
    ] {
        let source = graph.create_buffer_source().unwrap();
        graph.set_buffer(source, vec![samples], 8_000).unwrap();
        graph.start(source, 0.0, 0.0, None).unwrap();
        let block = graph.render_quantum(source, 0).unwrap();
        assert_eq!(block[0][..expected.len()], expected);
    }
}

#[test]
fn exact_and_fractional_buffer_starts_survive_silent_quanta() {
    use agent_browser_media::NativeAudioGraph;

    let mut graph = NativeAudioGraph::new(44_100).unwrap();
    let mut starts = Vec::new();
    // 90 / 44100 converts back to just above frame 90 in double precision.
    for frame in [90.0, 90.5] {
        let source = graph.create_buffer_source().unwrap();
        graph
            .set_buffer(source, vec![vec![1.0, 0.5]], 44_100)
            .unwrap();
        graph.start(source, frame / 44_100.0, 0.0, None).unwrap();
        starts.push(source);
    }
    for (source, expected) in starts.into_iter().zip([[1., 0.5, 0.], [0., 0.75, 0.25]]) {
        let mut blocks = graph.render_channels(source);
        assert_eq!(blocks.next().unwrap().unwrap()[0][90..93], expected);
        assert_eq!(blocks.next().unwrap().unwrap(), vec![vec![0.; 128]]);
    }
}

#[test]
fn seeking_into_cascaded_delays_preserves_fractional_impulse_tails() {
    use agent_browser_media::NativeAudioGraph;
    let mut graph = NativeAudioGraph::new(8192).unwrap();
    let source = graph.create_buffer_source().unwrap();
    graph.set_buffer(source, vec![vec![1.0]], 8192).unwrap();
    graph.start(source, 0., 0., None).unwrap();
    let mut output = source;
    for frames in [154.5, 190.0] {
        let delay = graph.create_delay(179.).unwrap();
        graph.set_parameter_at_time(delay, frames / 8192., 0.).unwrap();
        graph.connect(output, delay).unwrap();
        output = delay;
    }
    let [left, right] = graph.render_quantum(output, 341).unwrap();
    assert_eq!(&left[..7], &[0., 0., 0., 0.5, 0.5, 0., 0.]);
    assert_eq!(left, right);
}

#[test]
fn seek_preserves_the_oversampling_filter_tail_on_each_channel() {
    use agent_browser_media::NativeAudioGraph;
    let mut graph = NativeAudioGraph::new(8192).unwrap();
    let source = graph.create_buffer_source().unwrap();
    graph
        .set_buffer(source, vec![vec![1.], vec![-1.]], 8192)
        .unwrap();
    graph.start(source, 255. / 8192., 0., None).unwrap();
    let shaper = graph
        .create_wave_shaper(Some(vec![-1., 0., 1.]), 4)
        .unwrap();
    graph.set_input_channels(shaper, Some(2), true).unwrap();
    graph.connect(source, shaper).unwrap();
    let mut stream = graph.render_quanta(shaper);
    let blocks: Vec<_> = (0..4).map(|_| stream.next().unwrap().unwrap()).collect();
    let actual = graph.render_quantum(shaper, 271).unwrap();
    for ch in 0..2 {
        let expected: Vec<_> = (271..399).map(|i| blocks[i / 128][ch][i % 128]).collect();
        assert_eq!(actual[ch], expected);
    }
    assert!(actual[0].iter().any(|&v| v > 0.5));
    let residual = actual[0]
        .iter()
        .zip(&actual[1])
        .map(|(&l, &r)| (l + r).abs())
        .fold(0.0f32, f32::max);
    assert!(residual <= f32::EPSILON, "stereo residual: {residual}");
}

#[test]
fn seek_reconstructs_separate_iir_tails_after_the_stereo_source_ends() {
    use agent_browser_media::NativeAudioGraph;
    let mut graph = NativeAudioGraph::new(8192).unwrap();
    let source = graph.create_buffer_source().unwrap();
    graph.set_buffer(source, vec![vec![1.], vec![-0.5]], 8192).unwrap();
    graph.start(source, 127. / 8192., 0., None).unwrap();
    let filter = graph.create_iir_filter(&[0.5, 1.], &[2., -1.98]).unwrap();
    graph.connect(source, filter).unwrap();
    let tail = graph.render_quantum(filter, 289).unwrap();
    for i in 0..128 {
        let expected = ((0.5 + 0.25 * 0.99) * 0.99_f64.powi(161 + i as i32)) as f32;
        assert_eq!(tail[0][i], expected);
        assert_eq!(tail[1][i], -0.5 * expected);
    }
}

#[test]
fn biquad_seek_keeps_the_stereo_tail_after_an_impulse() {
    use agent_browser_media::{BiquadType, NativeAudioGraph};
    let mut g = NativeAudioGraph::new(8192).unwrap();
    let s = g.create_buffer_source().unwrap();
    g.set_buffer(s, vec![vec![1.], vec![-0.5]], 8192).unwrap();
    g.start(s, 127. / 8192., 0., None).unwrap();
    let f = g.create_biquad_filter(BiquadType::Bandpass).unwrap();
    g.biquad_parameter(f, 2).unwrap().set(50., 0.).unwrap();
    g.connect(s, f).unwrap();
    let [left, right] = g.render_quantum(f, 193).unwrap();
    let mut blocks = g.render_channels(f);
    let stereo: Vec<_> = (0..3).map(|_| blocks.next().unwrap().unwrap()).collect();
    assert!(left.iter().any(|&v| v.abs() > 0.001));
    for (i, (&l, &r)) in left.iter().zip(&right).enumerate() {
        let frame = i + 193;
        assert_eq!(l, stereo[frame / 128][0][frame % 128]);
        assert_eq!(r, -0.5 * l);
    }
}

#[test]
fn coincident_ramp_and_step_preserve_the_interval_before_the_step() {
    use agent_browser_media::{AudioValue, audio_graph::Automation};
    let mut p = AudioValue::new(1., -10., 10.);
    p.schedule(4., 2., Automation::Exponential).unwrap();
    p.set(-2., 2.).unwrap();
    p.schedule(2., 4., Automation::Linear).unwrap();
    assert_eq!(p.at(1.), 2.);
    assert_eq!(p.at(2.), -2.);
    assert_eq!(p.at(3.), 0.);
    let area = 3. / 2_f64.ln();
    assert!((p.integral(2.) - area).abs() < 1e-12);
    assert!((p.integral(3.) - (area - 1.)).abs() < 1e-12);
    assert!((p.integral(4.) - area).abs() < 1e-12);
}

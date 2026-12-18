//! Keep the production JS media path in the normal Cargo acceptance gate.
//! These tests use deterministic clocks, private temporary files and local
//! workers. They never join Zoom or make model requests.
#[test]
fn zoom_encoder_audio_continuity() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = std::process::Command::new("bun")
        .current_dir(root)
        .args([
            "test",
            "./scripts/pcm-playout.test.mjs",
            "./scripts/media-pipe.test.mjs",
            "./scripts/media-clock.test.mjs",
            "./scripts/audio-readiness.test.mjs",
            "./scripts/zoom-audio-startup.test.mjs",
            "./scripts/zoom-low-memory.test.mjs",
            "./scripts/video-clock.test.mjs",
            "./scripts/media-log.test.mjs",
            "./scripts/media-files.test.mjs",
            "./scripts/zoom-speech-source.test.mjs",
            "./scripts/media-ipc.test.mjs",
            "./scripts/camera-frame-source.test.mjs",
            "./scripts/parent-lifetime.test.mjs",
            "./scripts/zoom-media-ports.test.mjs",
            "./scripts/zoom-media-worker.test.mjs",
            "./scripts/worker-video-input.test.mjs",
            "./scripts/worker-audio-clock.test.mjs",
            "./scripts/received-video-frames.test.mjs",
            "./scripts/zoom-video-state.test.mjs",
            "./scripts/zoom-data-channel.test.mjs",
        ])
        .output()
        .expect("Bun is required to validate the production Zoom media worker");
    assert!(
        output.status.success(),
        "Zoom audio continuity gate failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

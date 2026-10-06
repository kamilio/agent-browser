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

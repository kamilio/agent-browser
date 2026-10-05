//! Ordered speech boundaries for the real Zoom encoder, separate from Web Audio.
use std::io;

pub(crate) fn command(expression: &str, was_playing: bool) -> io::Result<Option<String>> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "Invalid Zoom PCM handoff");
    // Only recognize actual notetaker calls, never source definitions, quoted
    // text, or arbitrary scripts which happen to mention these method names.
    let expression = expression.trim().trim_end_matches(';').trim();
    let expression = expression
        .strip_prefix("(async () => { await globalThis.__notetakerCamera.start(); await ")
        .and_then(|tail| tail.strip_suffix("; })()"))
        .unwrap_or(expression);
    let Some(call) = expression.strip_prefix("globalThis.__notetaker.") else {
        return Ok(None);
    };
    if let Some(tail) = call.strip_prefix("appendPcmSpeech(") {
        let tail = tail.strip_suffix(')').ok_or_else(invalid)?.trim();
        let quote = tail.chars().next().ok_or_else(invalid)?;
        if quote != '"' && quote != '\'' {
            return Err(invalid());
        }
        let data = tail[1..].strip_suffix(quote).ok_or_else(invalid)?;
        if data.is_empty()
            || data.len() > 32000
            || !data
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"+/=".contains(&byte))
        {
            return Err(invalid());
        }
        return Ok(Some(format!(r#"{{"command":"append","data":"{data}"}}"#)));
    }
    if let Some(tail) = call.strip_prefix("startPcmSpeech(") {
        let mut arguments = tail.strip_suffix(')').ok_or_else(invalid)?.split(',');
        let rate = arguments
            .next()
            .unwrap_or("")
            .trim()
            .parse::<u32>()
            .map_err(|_| invalid())?;
        let volume = arguments
            .next()
            .unwrap_or("1")
            .trim()
            .parse::<f32>()
            .map_err(|_| invalid())?;
        if !(8000..=48000).contains(&rate) || !volume.is_finite() || !(0.0..=1.0).contains(&volume)
        {
            return Err(invalid());
        }
        return Ok(Some(format!(
            r#"{{"command":"start","sampleRate":{rate},"volume":{volume}}}"#
        )));
    }
    if call == "finishPcmSpeech()" {
        return Ok(Some(r#"{"command":"finish"}"#.to_owned()));
    }
    if was_playing && call == "stopSpeech()" {
        return Ok(Some(r#"{"command":"cancel"}"#.to_owned()));
    }
    Ok(None)
}

pub(crate) fn complete_handoff(
    result: String,
    command: Option<&str>,
    send: impl FnOnce(&str) -> io::Result<()>,
) -> String {
    if result != "__DEFERRED_CDP_RESPONSE__"
        && !result.contains("\"exceptionDetails\":")
        && let Some(command) = command
        && send(command).is_err()
    {
        return r#"{"result":{"type":"undefined"},"exceptionDetails":{"text":"Zoom PCM pipe unavailable or overloaded"}}"#.to_owned();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::command;

    #[test]
    fn carries_pcm_lifecycle_and_rate_without_guessing_from_silence() {
        assert_eq!(
            command("globalThis.__notetaker.startPcmSpeech(24000, 1, 60)", false)
                .unwrap()
                .as_deref(),
            Some(r#"{"command":"start","sampleRate":24000,"volume":1}"#)
        );
        assert_eq!(
            command("globalThis.__notetaker.appendPcmSpeech(\"AQACAA==\")", true)
                .unwrap()
                .as_deref(),
            Some(r#"{"command":"append","data":"AQACAA=="}"#)
        );
        assert_eq!(
            command("globalThis.__notetaker.finishPcmSpeech()", true)
                .unwrap()
                .as_deref(),
            Some(r#"{"command":"finish"}"#)
        );
        assert!(
            command("globalThis.__notetaker.stopSpeech()", false)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            command("globalThis.__notetaker.stopSpeech()", true)
                .unwrap()
                .as_deref(),
            Some(r#"{"command":"cancel"}"#)
        );
    }

    #[test]
    fn rejects_bad_rates_and_unbounded_or_escaped_pcm_without_echoing_it() {
        for source in [
            "globalThis.__notetaker.startPcmSpeech(0)",
            "globalThis.__notetaker.startPcmSpeech(48001)",
            "globalThis.__notetaker.startPcmSpeech(24000, NaN)",
            "globalThis.__notetaker.appendPcmSpeech(secret)",
            "globalThis.__notetaker.appendPcmSpeech(\"bad\\ninput\")",
            "globalThis.__notetaker.appendPcmSpeech(\"AQACAA==)",
        ] {
            assert_eq!(
                command(source, false).unwrap_err().to_string(),
                "Invalid Zoom PCM handoff"
            );
        }
        assert!(
            command(
                &format!(
                    "globalThis.__notetaker.appendPcmSpeech(\"{}\")",
                    "A".repeat(32001)
                ),
                false
            )
            .is_err()
        );
    }

    #[test]
    fn ignores_script_installation_and_supports_the_avatar_start_wrapper() {
        for expression in [
            "(() => { globalThis.__notetaker = { appendPcmSpeech(encoded) {}, startPcmSpeech(rate) {} }; })()",
            "'globalThis.__notetaker.appendPcmSpeech(\"AQACAA==\")'",
        ] {
            assert!(command(expression, false).unwrap().is_none());
        }
        assert_eq!(
            command("(async () => { await globalThis.__notetakerCamera.start(); await globalThis.__notetaker.startPcmSpeech(44100, 0.5, 60); })()", false).unwrap().as_deref(),
            Some(r#"{"command":"start","sampleRate":44100,"volume":0.5}"#)
        );
    }

    #[test]
    fn rejected_or_deferred_evaluations_never_emit_audio_and_transport_faults_reach_cdp() {
        let start = command("globalThis.__notetaker.startPcmSpeech(24000)", false).unwrap();
        for rejected in [
            r#"{"exceptionDetails":{"text":"Playback busy"}}"#,
            "__DEFERRED_CDP_RESPONSE__",
        ] {
            assert_eq!(
                super::complete_handoff(rejected.into(), start.as_deref(), |_| panic!(
                    "rejected evaluation sent PCM"
                )),
                rejected
            );
        }
        let success = r#"{"result":{"type":"undefined"}}"#;
        assert_eq!(
            super::complete_handoff(success.into(), start.as_deref(), |_| Ok(())),
            success
        );
        assert!(
            super::complete_handoff(success.into(), start.as_deref(), |_| Err(
                std::io::Error::from(std::io::ErrorKind::BrokenPipe)
            ))
            .contains("exceptionDetails")
        );
    }
}

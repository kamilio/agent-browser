//! Anonymous OS pipes carry media without polling or blocking the CDP thread.
//! Blocking pipe IO runs on dedicated threads; all in-process buffers are bounded.
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::process::Child;
use std::sync::{Arc, Mutex, mpsc};

const SPEECH: u8 = 1;
const VIDEO_STATE: u8 = 2;
const STOP: u8 = 3;
const ENDED: u8 = 19;
const PCM: u8 = 16;
const STATS: u8 = 17;
const READY: u8 = 18;
const MAX_MESSAGE: usize = 32768;
const MAX_CAPTURE: usize = 30 * 16000 * 2; // Match the recorder's 30-second archive backlog (PCM16).

#[derive(Default)]
struct Received {
    ready: bool,
    failed: bool,
    ending: bool,
    ended: bool,
    pcm: VecDeque<u8>,
    tracks: VecDeque<String>,
    track_owner: String,
    track_target: String,
    track_failed: bool,
    capture_end: usize,
    capture_page_ms: f64,
    capture_overruns: usize,
    stats: Option<String>,
    failure_kind: Option<&'static str>,
}

static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Default)]
pub(crate) struct CaptureCursor {
    generation: u64,
    position: usize,
    pub(crate) end_page_ms: f64,
    initialized: bool,
    failure_reported: bool,
}

struct Pipe {
    generation: u64,
    sender: mpsc::SyncSender<Vec<u8>>,
    received: Arc<Mutex<Received>>,
    last_video: String,
}

static CURRENT: Mutex<Option<Pipe>> = Mutex::new(None);

fn failure() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "Zoom media pipe unavailable or overloaded",
    )
}

fn packet(kind: u8, bytes: &[u8]) -> io::Result<Vec<u8>> {
    if bytes.is_empty() || bytes.len() > MAX_MESSAGE {
        return Err(failure());
    }
    let mut frame = Vec::with_capacity(bytes.len() + 5);
    frame.push(kind);
    frame.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    frame.extend_from_slice(bytes);
    Ok(frame)
}

fn receive(input: &mut impl Read, state: &Mutex<Received>) -> io::Result<()> {
    loop {
        let mut header = [0u8; 5];
        input.read_exact(&mut header)?;
        let length = u32::from_le_bytes(header[1..].try_into().unwrap()) as usize;
        if length == 0 || length > MAX_MESSAGE {
            return Err(failure());
        }
        let mut data = vec![0; length];
        input.read_exact(&mut data)?;
        let mut state = state.lock().map_err(|_| failure())?;
        match header[0] {
            READY if data == b"pipe-v1" && !state.ready => state.ready = true,
            PCM if state.ready && length % 2 == 0 => {
                state.capture_end += length;
                state.capture_page_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
                let discard = (state.pcm.len() + length).saturating_sub(MAX_CAPTURE);
                state.pcm.drain(..discard);
                state.pcm.extend(data);
            }
            // Worker/socket diagnostics share the protocol's bounded payload
            // limit. Growing counters must not disconnect subsequent PCM.
            20 if state.ready => {
                if !state.track_owner.is_empty() && data.starts_with(state.track_owner.as_bytes()) {
                    if state.tracks.len() >= 64 { state.track_failed=true; state.tracks.clear(); }
                    else if !state.track_failed {
                        if let Ok(row)=std::str::from_utf8(&data[state.track_owner.len()..]) {
                            if row.starts_with('{') && row.ends_with('}') { state.tracks.push_back(row.to_owned()); }
                        }
                    }
                }
            }
            STATS if state.ready => {
                let text = String::from_utf8(data).map_err(|_| failure())?;
                if !text.starts_with('{') || !text.ends_with('}') {
                    return Err(failure());
                }
                state.failed |= text.contains("\"sourceFailed\":true");
                state.stats = Some(text);
            }
            ENDED if state.ending && data == b"host-ended" => {
                state.ended = true;
                return Ok(());
            }
            _ => return Err(failure()),
        }
    }
}

pub(crate) fn attach(child: &mut Child) -> io::Result<()> {
    let mut input = child.stdin.take().ok_or_else(failure)?;
    let mut output = child.stdout.take().ok_or_else(failure)?;
    let received = Arc::new(Mutex::new(Received::default()));
    // 32 bounded messages plus one in-flight write; enqueue never blocks CDP.
    let (sender, queue) = mpsc::sync_channel::<Vec<u8>>(32);
    let writer_state = received.clone();
    std::thread::spawn(move || {
        for frame in queue {
            if writer_state.lock().map_or(true, |s| s.failed) || input.write_all(&frame).is_err() {
                if let Ok(mut state) = writer_state.lock() {
                    state.failed = true;
                    state.failure_kind.get_or_insert("pipe_write_failed");
                }
                break;
            }
        }
    });
    let reader_state = received.clone();
    std::thread::spawn(move || {
        let Err(error) = receive(&mut output, &reader_state) else {
            return;
        };
        if let Ok(mut state) = reader_state.lock() {
            state.failed = true;
            state
                .failure_kind
                .get_or_insert(if error.kind() == io::ErrorKind::UnexpectedEof {
                    "publisher_disconnected"
                } else {
                    "invalid_publisher_message"
                });
        }
    });
    *CURRENT.lock().map_err(|_| failure())? = Some(Pipe {
        generation: GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1,
        sender,
        received,
        last_video: String::new(),
    });
    Ok(())
}

fn send(kind: u8, bytes: &[u8], require_ready: bool) -> io::Result<()> {
    let current = CURRENT.lock().map_err(|_| failure())?;
    let pipe = current.as_ref().ok_or_else(failure)?;
    {
        let state = pipe.received.lock().map_err(|_| failure())?;
        if state.failed || (state.ending && kind != STOP) || (require_ready && !state.ready) {
            return Err(failure());
        }
    }
    if pipe.sender.try_send(packet(kind, bytes)?).is_err() {
        if let Ok(mut state) = pipe.received.lock() {
            state.failed = true;
            state.failure_kind.get_or_insert("command_backpressure");
        }
        return Err(failure());
    }
    Ok(())
}

pub(crate) fn participant_audio(target: &str, owner: &str, op: &str) -> Option<String> {
    if owner.len()!=36 || !owner.bytes().all(|b| b.is_ascii_hexdigit() || b==b'-') { return None; }
    let current=CURRENT.lock().ok()?;
    let pipe=current.as_ref()?;
    let mut state=pipe.received.lock().ok()?;
    if op=="start" && state.ready && !state.failed && state.track_owner.is_empty() {
        pipe.sender.try_send(packet(4,owner.as_bytes()).ok()?).ok()?;
        state.track_owner=owner.to_owned();
        state.track_target=target.to_owned();
        state.track_failed=false;
        return Some(r#"{"running":true}"#.into());
    }
    if state.track_owner!=owner || state.track_target!=target {return None;}
    if op=="stop" {
        state.track_owner.clear();
        state.track_target.clear();
        state.tracks.clear();
        pipe.sender.try_send(packet(4,b"stop").ok()?).ok()?;
        return Some(r#"{"running":false}"#.into());
    }
    if op=="drain" && !state.failed && !state.track_failed {
        let n=state.tracks.len().min(16);
        let rows=state.tracks.drain(..n).collect::<Vec<_>>().join(",");
        return Some(format!(r#"{{"running":true,"chunks":[{rows}]}}"#));
    }
    None
}

pub(crate) fn speech(command: &str) -> io::Result<()> {
    send(SPEECH, command.as_bytes(), true)
}
pub(crate) fn audio_ready() -> bool {
    let Ok(current) = CURRENT.lock() else {
        return false;
    };
    let Some(pipe) = current.as_ref() else {
        return false;
    };
    pipe.received
        .lock()
        .is_ok_and(|state| state.ready && !state.failed && !state.ending)
}
pub(crate) fn video_state(json: &str) {
    // CDP polls page state much faster than the video clock. Repeating an
    // unchanged state can fill even a healthy pipe during codec startup.
    {
        let Ok(mut current) = CURRENT.lock() else {
            return;
        };
        let Some(pipe) = current.as_mut() else {
            return;
        };
        if pipe.last_video == json {
            return;
        }
        pipe.last_video = json.to_owned();
    }
    let _ = send(VIDEO_STATE, json.as_bytes(), false);
}

pub(crate) fn capture(cursor: &mut CaptureCursor) -> Vec<u8> {
    let Ok(current) = CURRENT.lock() else {
        return Vec::new();
    };
    let Some(pipe) = current.as_ref() else {
        return Vec::new();
    };
    capture_from(pipe, cursor)
}

fn capture_from(pipe: &Pipe, cursor: &mut CaptureCursor) -> Vec<u8> {
    let Ok(mut state) = pipe.received.lock() else {
        return Vec::new();
    };
    let start = state.capture_end - state.pcm.len();
    if cursor.generation != pipe.generation {
        cursor.generation = pipe.generation;
        cursor.position = start;
        cursor.initialized = false;
        cursor.failure_reported = false;
    }
    if cursor.position < start {
        if cursor.initialized {
            state.capture_overruns += (start - cursor.position) / 2;
        }
        cursor.position = start;
    }
    cursor.initialized = true;
    let offset = cursor.position - start;
    let available = (state.pcm.len() - offset).min(16000);
    // A dead producer cannot finish the final 100ms block. Preserve its tail.
    let count = if state.failed || state.ended {
        available
    } else {
        (available / 3200) * 3200
    };
    let bytes = state.pcm.iter().skip(offset).take(count).copied().collect();
    cursor.position += count;
    // A newly attached recorder can drain several seconds of buffered samples at once.
    cursor.end_page_ms = state.capture_page_ms - (state.capture_end - cursor.position) as f64 / 32.0;
    bytes
}

/// Do not make consumers wait for a PCM timeout after the producer is known
/// dead. Report once per producer generation, after its buffered PCM drains.
pub(crate) fn capture_failure(cursor: &mut CaptureCursor) -> Option<&'static str> {
    let current = CURRENT.lock().ok()?;
    let pipe = current.as_ref()?;
    capture_failure_from(pipe, cursor)
}

fn capture_failure_from(pipe: &Pipe, cursor: &mut CaptureCursor) -> Option<&'static str> {
    let state = pipe.received.lock().ok()?;
    if !state.failed
        || cursor.failure_reported
        || cursor.generation != pipe.generation
        || cursor.position < state.capture_end
    {
        return None;
    }
    cursor.failure_reported = true;
    Some(match state.failure_kind {
        Some("signaling_disconnected") => "ZOOM_SIGNALING_DISCONNECTED",
        Some("publisher_disconnected") => "MEDIA_PUBLISHER_DISCONNECTED",
        _ => "MEDIA_PIPE_FAILED",
    })
}

// Only a decoded host-end notification may initiate a clean publisher drain.
pub(crate) fn host_ended_meeting() {
    if let Ok(current) = CURRENT.lock()
        && let Some(pipe) = current.as_ref()
        && let Ok(mut state) = pipe.received.lock()
    {
        state.ending = true;
    }
    let _ = send(STOP, b"host-ended", false);
}

pub(crate) fn meeting_ended() -> bool {
    let Ok(current) = CURRENT.lock() else {
        return false;
    };
    current.as_ref().is_some_and(|pipe| {
        pipe.received
            .lock()
            .is_ok_and(|state| state.ended && !state.failed)
    })
}

pub(crate) fn capture_ended(cursor: &CaptureCursor) -> bool {
    let Ok(current) = CURRENT.lock() else {
        return false;
    };
    let Some(pipe) = current.as_ref() else {
        return false;
    };
    capture_ended_from(pipe, cursor)
}

fn capture_ended_from(pipe: &Pipe, cursor: &CaptureCursor) -> bool {
    pipe.received.lock().is_ok_and(|state| {
        state.ended
            && !state.failed
            && cursor.generation == pipe.generation
            && cursor.position == state.capture_end
    })
}

pub(crate) fn signaling_disconnected() {
    if let Ok(current) = CURRENT.lock()
        && let Some(pipe) = current.as_ref()
        && let Ok(mut state) = pipe.received.lock()
    {
        state.failed = true;
        state.failure_kind.get_or_insert("signaling_disconnected");
    }
}

pub(crate) fn stats() -> Option<String> {
    let current = CURRENT.lock().ok()?;
    let pipe = current.as_ref()?;
    let state = pipe.received.lock().ok()?;
    let json = state.stats.as_deref().unwrap_or("{}");
    Some(format!(
        "{{\"transport\":\"stdio-pipes\",\"transportReady\":{},\"transportFailed\":{},\"transportFailure\":\"{}\",\"captureOverrunSamples\":{}{}{}",
        state.ready,
        state.failed,
        state.failure_kind.unwrap_or(""),
        state.capture_overruns,
        if json.len() > 2 { "," } else { "" },
        &json[1..]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_end_drains_final_pcm_before_completion_without_hiding_failure() {
        let (sender, _receiver) = mpsc::sync_channel(1);
        let pipe = Pipe {
            generation: 91,
            sender,
            last_video: String::new(),
            received: Arc::new(Mutex::new(Received {
                ending: true,
                ..Received::default()
            })),
        };
        let bytes = [
            packet(READY, b"pipe-v1").unwrap(),
            packet(PCM, &[7; 3300]).unwrap(),
            packet(ENDED, b"host-ended").unwrap(),
        ]
        .concat();
        receive(&mut bytes.as_slice(), &pipe.received).unwrap();
        let mut cursor = CaptureCursor::default();
        assert!(!capture_ended_from(&pipe, &cursor));
        assert_eq!(capture_from(&pipe, &mut cursor), vec![7; 3300]);
        assert!(capture_ended_from(&pipe, &cursor));
        assert_eq!(capture_failure_from(&pipe, &mut cursor), None);
        // A prior media failure must survive the host's end notification.
        {
            let mut state = pipe.received.lock().unwrap();
            state.failed = true;
            state.failure_kind = Some("signaling_disconnected");
        }
        assert!(!capture_ended_from(&pipe, &cursor));
        assert_eq!(
            capture_failure_from(&pipe, &mut cursor),
            Some("ZOOM_SIGNALING_DISCONNECTED")
        );
    }

    #[test]
    fn missing_truncated_or_unsolicited_end_acknowledgement_is_not_clean() {
        for ending in [false, true] {
            let state = Mutex::new(Received {
                ending,
                ..Received::default()
            });
            let bytes = packet(READY, b"pipe-v1").unwrap();
            assert!(receive(&mut bytes.as_slice(), &state).is_err());
            assert!(!state.lock().unwrap().ended);
        }
        let state = Mutex::new(Received::default());
        assert!(
            receive(
                &mut packet(ENDED, b"host-ended").unwrap().as_slice(),
                &state
            )
            .is_err()
        );
        assert!(!state.lock().unwrap().ended);
        let state = Mutex::new(Received {
            ending: true,
            ..Received::default()
        });
        let mut bytes = packet(ENDED, b"host-ended").unwrap();
        bytes.pop();
        assert!(receive(&mut bytes.as_slice(), &state).is_err());
        assert!(!state.lock().unwrap().ended);
    }

    #[test]
    fn buffered_audio_keeps_sample_end_times_when_read_in_a_burst() {
        let (sender, _receiver) = mpsc::sync_channel(1);
        let pipe = Pipe {
            generation: 1, sender, last_video: String::new(),
            received: Arc::new(Mutex::new(Received {
                ready: true, pcm: vec![7; 64_000].into(), capture_end: 64_000,
                capture_page_ms: 12_000.0, ..Received::default()
            })),
        };
        let mut cursor = CaptureCursor::default();
        for end in [10_500.0, 11_000.0, 11_500.0, 12_000.0] {
            assert_eq!(capture_from(&pipe, &mut cursor).len(), 16_000);
            assert_eq!(cursor.end_page_ms, end);
        }
    }

    #[test]
    fn disconnect_drains_pcm_tail_and_reports_once_per_producer() {
        let (sender, _receiver) = mpsc::sync_channel(1);
        let mut pipe = Pipe {
            generation: 1,
            sender,
            received: Arc::new(Mutex::new(Received {
                ready: true,
                pcm: vec![7; 3300].into(),
                capture_end: 3300,
                ..Received::default()
            })),
            last_video: String::new(),
        };
        let mut cursor = CaptureCursor::default();
        assert_eq!(capture_from(&pipe, &mut cursor), vec![7; 3200]);
        assert_eq!(capture_failure_from(&pipe, &mut cursor), None);
        assert!(capture_from(&pipe, &mut cursor).is_empty());
        {
            let mut state = pipe.received.lock().unwrap();
            state.failed = true;
            state.failure_kind = Some("signaling_disconnected");
        }
        // Failure must not discard the partial block still in memory.
        assert_eq!(capture_failure_from(&pipe, &mut cursor), None);
        assert_eq!(capture_from(&pipe, &mut cursor), vec![7; 100]);
        assert_eq!(
            capture_failure_from(&pipe, &mut cursor),
            Some("ZOOM_SIGNALING_DISCONNECTED")
        );
        assert_eq!(capture_failure_from(&pipe, &mut cursor), None);

        pipe.generation = 2;
        *pipe.received.lock().unwrap() = Received {
            ready: true,
            ..Received::default()
        };
        assert!(capture_from(&pipe, &mut cursor).is_empty());
        assert_eq!(capture_failure_from(&pipe, &mut cursor), None);
        {
            let mut state = pipe.received.lock().unwrap();
            state.failed = true;
            state.failure_kind = Some("publisher_disconnected");
        }
        assert_eq!(
            capture_failure_from(&pipe, &mut cursor),
            Some("MEDIA_PUBLISHER_DISCONNECTED")
        );
        assert_eq!(capture_failure_from(&pipe, &mut cursor), None);

        pipe.generation = 3;
        pipe.received.lock().unwrap().failure_kind = Some("pipe_write_failed");
        assert_eq!(capture_failure_from(&pipe, &mut cursor), None);
        assert!(capture_from(&pipe, &mut cursor).is_empty());
        assert_eq!(
            capture_failure_from(&pipe, &mut cursor),
            Some("MEDIA_PIPE_FAILED")
        );
    }

    #[test]
    fn expanded_worker_diagnostics_do_not_disconnect_following_audio() {
        let socket = r#"{"mode":7,"sent":123456,"received":123456,"sendGapMs":60.123456789,"receiveGapMs":780.123456789,"bufferedBytes":0,"mediaReceived":123456,"mediaReceiveGapMs":780.123456789,"mediaReceiveGapAt":1791265552000,"lastSendAgeMs":20.123456789,"lastReceiveAgeMs":20.123456789,"lastMediaReceiveAgeMs":20.123456789}"#;
        let sockets = vec![socket; 4].join(",");
        let worker = format!(
            r#"{{"worker":"audio-network","health":{{"ticks":123456,"maxTimerLateMs":12.123456789,"sockets":[{sockets}]}}}}"#
        );
        let diagnostics = format!(r#"{{"workerHandoffs":[{}]}}"#, vec![worker; 5].join(","));
        assert!(diagnostics.len() > 4096 && diagnostics.len() < MAX_MESSAGE);
        let mut bytes = packet(READY, b"pipe-v1").unwrap();
        bytes.extend(packet(STATS, diagnostics.as_bytes()).unwrap());
        bytes.extend(packet(PCM, &[1, 0, 2, 0]).unwrap());
        let state = Mutex::new(Received::default());
        assert_eq!(
            receive(&mut bytes.as_slice(), &state).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        let state = state.lock().unwrap();
        assert_eq!(state.stats.as_deref(), Some(diagnostics.as_str()));
        assert_eq!(state.pcm.iter().copied().collect::<Vec<_>>(), [1, 0, 2, 0]);
        assert!(!state.failed);
    }

    #[test]
    fn duplicate_video_polls_do_not_flood_pipes_and_stalled_speech_writers_fail_without_blocking_cdp()
     {
        let mut child = std::process::Command::new("bun")
            .args(["--eval", "process.stdout.write(Buffer.from([18,7,0,0,0,...Buffer.from('pipe-v1')])); setInterval(()=>{},1000);"])
            .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null()).spawn().unwrap();
        attach(&mut child).unwrap();
        let result = std::panic::catch_unwind(|| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while !stats().unwrap().contains("\"transportReady\":true") {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(audio_ready());
            for _ in 0..10000 {
                video_state(r#"{"videoOn":false}"#);
            }
            assert!(stats().unwrap().contains("\"transportFailed\":false"));
            let command = "x".repeat(32000);
            let mut overloaded = false;
            for _ in 0..100 {
                if speech(&command).is_err() {
                    overloaded = true;
                    break;
                }
            }
            assert!(overloaded);
            assert!(!audio_ready());
            assert!(stats().unwrap().contains("command_backpressure"));
        });
        let _ = child.kill();
        let _ = child.wait();
        *CURRENT.lock().unwrap() = None;
        if let Err(error) = result {
            std::panic::resume_unwind(error);
        }
    }

    #[test]
    fn rust_commands_cross_real_child_pipes_into_the_bundled_playout() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut child = std::process::Command::new("bun").current_dir(root)
            .args(["--eval", r#"
                import { MediaDecoder, MediaMessage as M, mediaWriter, applySpeechCommand } from './scripts/media-pipe.mjs';
                import { PcmPlayout } from './scripts/pcm-playout.mjs';
                const p = new PcmPlayout(), send = mediaWriter(process.stdout);
                send(M.READY, 'pipe-v1');
                const decoder = new MediaDecoder((kind, bytes) => {
                    if (kind !== M.SPEECH) throw Error('wrong command');
                    applySpeechCommand(p, bytes);
                });
                process.stdin.on('data', bytes => decoder.push(bytes));
                process.stdin.on('end', () => {
                    decoder.end(); const frame = p.tick();
                    if (frame.valid !== 4 || frame.samples[0] !== 0.5/32768 || frame.samples[3] !== 1/32768)
                        throw Error('Rust/publisher audio mismatch');
                    send(M.PCM, Buffer.from([1, 0, 2, 0]));
                    send(M.STATS, JSON.stringify(p.snapshot()));
                });
            "#])
            .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped()).spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        for expression in [
            "globalThis.__notetaker.startPcmSpeech(24000, 0.5)",
            "globalThis.__notetaker.appendPcmSpeech(\"AQACAA==\")",
            "globalThis.__notetaker.finishPcmSpeech()",
        ] {
            let command = crate::zoom_speech::command(expression, false)
                .unwrap()
                .unwrap();
            // Fragment header and body deliberately: OS pipes have no message boundaries.
            for fragment in packet(SPEECH, command.as_bytes()).unwrap().chunks(3) {
                input.write_all(fragment).unwrap();
            }
        }
        drop(input);
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let state = Mutex::new(Received::default());
        assert_eq!(
            receive(&mut output.stdout.as_slice(), &state)
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof
        );
        let state = state.lock().unwrap();
        assert!(state.ready);
        assert_eq!(state.pcm.iter().copied().collect::<Vec<_>>(), [1, 0, 2, 0]);
        assert!(
            state
                .stats
                .as_ref()
                .unwrap()
                .contains("\"emittedSamples\":4")
        );
    }

    #[test]
    fn seven_second_consumer_pause_preserves_every_received_sample() {
        let (sender, _receiver) = mpsc::sync_channel(1);
        let pipe = Pipe {
            generation: 100,
            sender,
            last_video: String::new(),
            received: Arc::new(Mutex::new(Received::default())),
        };
        let initial = [packet(READY, b"pipe-v1").unwrap(), packet(PCM, &[0; 3200]).unwrap()].concat();
        assert!(receive(&mut initial.as_slice(), &pipe.received).is_err());
        let mut cursor = CaptureCursor::default();
        assert_eq!(capture_from(&pipe, &mut cursor), vec![0; 3200]);

        // The publisher keeps receiving while the CDP consumer is delayed.
        let mut wire = Vec::new();
        let mut expected = Vec::new();
        for sample in 1..=70u8 {
            let chunk = vec![sample; 3200];
            wire.extend(packet(PCM, &chunk).unwrap());
            expected.extend(chunk);
        }
        assert!(receive(&mut wire.as_slice(), &pipe.received).is_err());
        let mut recovered = Vec::new();
        loop {
            let chunk = capture_from(&pipe, &mut cursor);
            if chunk.is_empty() { break; }
            recovered.extend(chunk);
        }
        assert_eq!(recovered.len(), expected.len());
        assert_eq!(recovered, expected);
        assert_eq!(capture_failure_from(&pipe, &mut cursor), None);
        assert_eq!(pipe.received.lock().unwrap().capture_overruns, 0);
    }

    #[test]
    fn invalid_or_truncated_frames_fail_before_allocating_and_capture_memory_is_bounded() {
        for bytes in [vec![PCM, 255, 255, 255, 127], vec![PCM, 4, 0, 0, 0, 1]] {
            assert!(receive(&mut bytes.as_slice(), &Mutex::new(Received::default())).is_err());
        }
        let mut bytes = packet(READY, b"pipe-v1").unwrap();
        for _ in 0..400 {
            bytes.extend(packet(PCM, &[42; 3200]).unwrap());
        }
        let state = Mutex::new(Received::default());
        assert!(receive(&mut bytes.as_slice(), &state).is_err());
        let state = state.lock().unwrap();
        assert_eq!(state.pcm.len(), MAX_CAPTURE);
        assert_eq!(state.capture_end, 1280000);
    }
}

//! Anonymous OS pipes carry media without polling or blocking the CDP thread.
//! Blocking pipe IO runs on dedicated threads; all in-process buffers are bounded.
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::process::Child;
use std::sync::{Arc, Mutex, mpsc};

const SPEECH: u8 = 1;
const VIDEO_STATE: u8 = 2;
const STOP: u8 = 3;
const RTC_ANSWER: u8 = 5;
const RTC_OFFER: u8 = 21;
const RTC_CLOSED: u8 = 22;
const ENDED: u8 = 19;
const PCM: u8 = 16;
const STATS: u8 = 17;
const READY: u8 = 18;
const MAX_MESSAGE: usize = 32768;
const MAX_TRACK_BYTES: usize = 64 * 1024 * 1024;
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
    track_bytes: usize,
    track_batch: usize,
    track_receipt: u64,
    track_finished: bool,
    track_finishing: bool,
    capture_end: usize,
    capture_page_ms: f64,
    capture_overruns: usize,
    capture_delivery_retries: usize,
    independent_capture: bool,
    stats: Option<String>,
    rtc_offer: Option<String>,
    rtc_closed: bool,
    failure_kind: Option<&'static str>,
}

static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Clone, Default)]
pub(crate) struct CaptureCursor {
    generation: u64,
    position: usize,
    pub(crate) end_page_ms: f64,
    initialized: bool,
    failure_reported: bool,
    overrun: bool,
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
            RTC_CLOSED if data == b"video" => {
                state.rtc_closed = true;
                state.rtc_offer = None;
            }
            RTC_OFFER if state.rtc_offer.is_none() => {
                let offer = String::from_utf8(data).map_err(|_| failure())?;
                if !offer.starts_with('{') || !offer.ends_with('}') {
                    return Err(failure());
                }
                state.rtc_offer = Some(offer);
            }
            READY if data == b"pipe-v1" && !state.ready => state.ready = true,
            PCM if state.ready && length.is_multiple_of(2) => {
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
                if !state.track_owner.is_empty()
                    && data.starts_with(state.track_owner.as_bytes())
                    && let Ok(row) = std::str::from_utf8(&data[state.track_owner.len()..])
                {
                    if row == r#"{"ended":true}"# {
                        state.track_finished = true;
                    } else if row.starts_with('{') && row.ends_with('}') && !state.track_failed {
                        if state.track_bytes + row.len() > MAX_TRACK_BYTES {
                            state.track_failed = true;
                        } else {
                            state.track_bytes += row.len();
                            state.tracks.push_back(row.to_owned());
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

// Drain close and replacement offer together so a newly arrived offer cannot
// overtake its close between two separate polls on the signaling thread.
pub(crate) fn take_rtc_signaling() -> (bool, Option<String>) {
    let Ok(current) = CURRENT.lock() else {
        return (false, None);
    };
    let Some(pipe) = current.as_ref() else {
        return (false, None);
    };
    let Ok(mut received) = pipe.received.lock() else {
        return (false, None);
    };
    (
        std::mem::take(&mut received.rtc_closed),
        received.rtc_offer.take(),
    )
}

pub(crate) fn rtc_answer(answer: &str) {
    let _ = send(RTC_ANSWER, answer.as_bytes(), false);
}

pub(crate) fn participant_audio(
    target: &str,
    owner: &str,
    op: &str,
    receipt: Option<u64>,
) -> Option<String> {
    if owner.len() != 36 || !owner.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        return None;
    }
    let current = CURRENT.lock().ok()?;
    let pipe = current.as_ref()?;
    participant_audio_from(pipe, target, owner, op, receipt)
}

fn participant_audio_from(
    pipe: &Pipe,
    target: &str,
    owner: &str,
    op: &str,
    receipt: Option<u64>,
) -> Option<String> {
    let mut state = pipe.received.lock().ok()?;
    if op == "start" && state.ready && !state.failed && state.track_owner.is_empty() {
        pipe.sender
            .try_send(packet(4, owner.as_bytes()).ok()?)
            .ok()?;
        state.track_owner = owner.to_owned();
        state.track_target = target.to_owned();
        state.track_failed = false;
        state.track_finished = false;
        state.track_finishing = false;
        state.track_batch = 0;
        state.track_receipt = 0;
        state.track_bytes = 0;
        state.tracks.clear();
        return Some(r#"{"running":true,"acknowledged":true}"#.into());
    }
    if state.track_owner != owner || state.track_target != target {
        return None;
    }
    if op == "start" {
        return Some(r#"{"running":true,"acknowledged":true}"#.into());
    }
    if op == "stop" {
        state.track_owner.clear();
        state.track_target.clear();
        state.tracks.clear();
        state.track_bytes = 0;
        state.track_batch = 0;
        let _ = pipe.sender.try_send(packet(4, b"stop").ok()?);
        return Some(r#"{"running":false}"#.into());
    }
    if op == "finish" {
        if !state.track_finished && !state.track_finishing {
            pipe.sender.try_send(packet(4, b"finish").ok()?).ok()?;
            state.track_finishing = true;
        }
        return Some(r#"{"running":true}"#.into());
    }
    if op == "ack" {
        let receipt = receipt?;
        if receipt == state.track_receipt + 1 && state.track_batch > 0 {
            let count = state.track_batch;
            for _ in 0..count {
                let row = state.tracks.pop_front()?;
                state.track_bytes -= row.len();
            }
            state.track_batch = 0;
            state.track_receipt = receipt;
        } else if receipt > state.track_receipt {
            return None;
        }
        return Some(r#"{"running":true,"acknowledged":true}"#.into());
    }
    if op == "drain" {
        if state.track_batch == 0 {
            state.track_batch = state.tracks.len().min(16);
        }
        let rows = state
            .tracks
            .iter()
            .take(state.track_batch)
            .cloned()
            .collect::<Vec<_>>()
            .join(",");
        let failure = if state.tracks.is_empty() && (state.failed || state.track_failed) {
            r#","failure":"TRACK_CAPTURE_FAILED""#
        } else {
            ""
        };
        return Some(format!(
            r#"{{"running":true,"receipt":{},"finished":{},"chunks":[{rows}]{failure}}}"#,
            state.track_receipt + 1,
            state.track_finished && state.tracks.is_empty()
        ));
    }
    None
}

/// The recording stream has its own IO thread. Page evaluation, rendering and
/// CDP output never run on it or hold its receive buffer while doing IO.
#[cfg(unix)]
pub(crate) fn start_audio_capture(path: &str) -> io::Result<()> {
    use std::os::unix::net::UnixStream;
    let current = CURRENT.lock().map_err(|_| failure())?;
    let pipe = current.as_ref().ok_or_else(failure)?;
    let mut state = pipe.received.lock().map_err(|_| failure())?;
    if !state.ready || state.failed || state.ending || state.independent_capture {
        return Err(failure());
    }
    let stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(std::time::Duration::from_millis(20)))?;
    let position = state.capture_end;
    state.independent_capture = true;
    let received = pipe.received.clone();
    let generation = pipe.generation;
    std::thread::Builder::new()
        .name("zoom-audio-capture".into())
        .spawn(move || {
            let (sender, _receiver) = mpsc::sync_channel(1);
            let pipe = Pipe {
                generation,
                sender,
                received,
                last_video: String::new(),
            };
            let mut stream = stream;
            let _ = stream_audio_capture(&pipe, position, &mut stream);
            if let Ok(mut state) = pipe.received.lock() {
                state.independent_capture = false;
            }
            let _ = stream.shutdown(std::net::Shutdown::Both);
        })
        .inspect_err(|_error| {
            state.independent_capture = false;
        })?;
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn start_audio_capture(_path: &str) -> io::Result<()> {
    Err(failure())
}

fn stream_audio_capture(
    pipe: &Pipe,
    position: usize,
    stream: &mut (impl Read + Write),
) -> io::Result<()> {
    let mut cursor = CaptureCursor {
        generation: pipe.generation,
        position,
        initialized: true,
        ..Default::default()
    };
    let mut paused = false;
    let mut stopping = None;
    let mut heartbeat = std::time::Instant::now();
    stream.write_all(&packet(READY, b"pcm16-v1")?)?;
    loop {
        if stopping.is_none() {
            let mut command = [0];
            match stream.read(&mut command) {
                Ok(0) => return Ok(()),
                Ok(_) => match command[0] {
                    0 => stopping = Some(pipe.received.lock().map_err(|_| failure())?.capture_end),
                    1 | 2 => {
                        paused = command[0] == 1;
                        // Controls define a new capture boundary. In particular,
                        // never archive audio received while recording was paused.
                        cursor.position = pipe.received.lock().map_err(|_| failure())?.capture_end;
                        stream.write_all(&packet(22, &[u8::from(paused)])?)?;
                        heartbeat = std::time::Instant::now();
                    }
                    _ => return Err(failure()),
                },
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(error) => return Err(error),
            }
        }
        if paused {
            cursor.position = pipe.received.lock().map_err(|_| failure())?.capture_end;
            if heartbeat.elapsed() >= std::time::Duration::from_secs(1) {
                stream.write_all(&packet(22, &[1])?)?;
                heartbeat = std::time::Instant::now();
            }
        } else {
            // A slow consumer must not latch the healthy Zoom transport off.
            // Report the exact missing interval, then resume at retained audio.
            let (missing, bytes) = independent_capture_batch(pipe, &mut cursor, stopping)?;
            if missing > 0 {
                stream.write_all(&packet(20, &(missing as u64).to_le_bytes())?)?;
            }
            if !bytes.is_empty() {
                let mut body = cursor.end_page_ms.to_le_bytes().to_vec();
                body.extend(bytes);
                stream.write_all(&packet(PCM, &body)?)?;
            }
        }
        if stopping.is_some_and(|end| cursor.position >= end) || capture_ended_from(pipe, &cursor) {
            stream.write_all(&packet(ENDED, &[1])?)?;
            return Ok(());
        }
        if let Some(reason) = capture_failure_from(pipe, &mut cursor) {
            stream.write_all(&packet(21, reason.as_bytes())?)?;
            return Ok(());
        }
    }
}

fn independent_capture_batch(
    pipe: &Pipe,
    cursor: &mut CaptureCursor,
    stopping: Option<usize>,
) -> io::Result<(usize, Vec<u8>)> {
    let mut state = pipe.received.lock().map_err(|_| failure())?;
    let start = state.capture_end - state.pcm.len();
    let end = stopping.unwrap_or(state.capture_end).min(state.capture_end);
    let missing = start.min(end).saturating_sub(cursor.position) / 2;
    state.capture_overruns += missing;
    cursor.position += missing * 2;
    let available = end.saturating_sub(cursor.position).min(16000);
    let count = if stopping.is_some() || state.failed || state.ended {
        available
    } else {
        available / 3200 * 3200
    };
    let offset = cursor.position.saturating_sub(start);
    let bytes = state.pcm.iter().skip(offset).take(count).copied().collect();
    cursor.position += count;
    cursor.end_page_ms =
        state.capture_page_ms - (state.capture_end - cursor.position) as f64 / 32.0;
    Ok((missing, bytes))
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

/// Commit the cursor only after the consumer accepts the exact batch. A full
/// page queue or a transient evaluation error must not discard received speech.
pub(crate) fn deliver_capture(
    cursor: &mut CaptureCursor,
    accept: impl FnOnce(&[u8], f64) -> bool,
) -> bool {
    let Ok(current) = CURRENT.lock() else {
        return false;
    };
    let Some(pipe) = current.as_ref() else {
        return false;
    };
    deliver_from(pipe, cursor, accept)
}

fn deliver_from(
    pipe: &Pipe,
    cursor: &mut CaptureCursor,
    accept: impl FnOnce(&[u8], f64) -> bool,
) -> bool {
    let bytes = capture_from(pipe, cursor);
    if bytes.is_empty() {
        return false;
    }
    if accept(&bytes, cursor.end_page_ms) {
        true
    } else {
        if let Ok(mut state) = pipe.received.lock() {
            state.capture_delivery_retries += 1;
        }
        cursor.position -= bytes.len();
        false
    }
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
        cursor.overrun = false;
    }
    if cursor.overrun {
        return Vec::new();
    }
    if cursor.position < start {
        if cursor.initialized {
            state.capture_overruns += (start - cursor.position) / 2;
            cursor.overrun = true;
            return Vec::new();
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
    cursor.end_page_ms =
        state.capture_page_ms - (state.capture_end - cursor.position) as f64 / 32.0;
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
    if cursor.overrun && !cursor.failure_reported && cursor.generation == pipe.generation {
        cursor.failure_reported = true;
        return Some("MEDIA_CAPTURE_OVERRUN");
    }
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

static CDP_DELAYS: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

pub(crate) fn record_cdp_delay(method: &str, queue_ms: u128, processing_ms: u128) {
    if queue_ms < 1000 && processing_ms < 1000 {
        return;
    }
    // No expressions, URLs, command arguments or arbitrary caller-supplied names.
    let method = match method {
        "Runtime.evaluate"
        | "Runtime.callFunctionOn"
        | "Page.captureScreenshot"
        | "Page.navigate"
        | "Browser.periodic" => method,
        _ => "Other",
    };
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    if let Ok(mut delays) = CDP_DELAYS.lock() {
        if delays.len() == 8 {
            delays.pop_front();
        }
        delays.push_back(format!(r#"{{"method":"{method}","queueMs":{queue_ms},"processingMs":{processing_ms},"at":{at}}}"#));
    }
}

pub(crate) fn stats() -> Option<String> {
    let current = CURRENT.lock().ok()?;
    let pipe = current.as_ref()?;
    let state = pipe.received.lock().ok()?;
    let json = state.stats.as_deref().unwrap_or("{}");
    let delays = CDP_DELAYS
        .lock()
        .ok()?
        .iter()
        .cloned()
        .collect::<Vec<_>>()
        .join(",");
    Some(format!(
        "{{\"transport\":\"stdio-pipes\",\"transportReady\":{},\"transportFailed\":{},\"transportFailure\":\"{}\",\"captureOverrunSamples\":{},\"captureSamplesReceived\":{},\"captureBufferedSamples\":{},\"captureDeliveryRetries\":{},\"cdpDelays\":[{}]{}{}",
        state.ready,
        state.failed,
        state.failure_kind.unwrap_or(""),
        state.capture_overruns,
        state.capture_end / 2,
        state.pcm.len() / 2,
        state.capture_delivery_retries,
        delays,
        if json.len() > 2 { "," } else { "" },
        &json[1..]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_restart_discards_stale_offer_and_preserves_audio() {
        let state = Mutex::new(Received::default());
        let initial = [
            packet(READY, b"pipe-v1").unwrap(),
            packet(RTC_OFFER, br#"{"sdp":"old","type":2}"#).unwrap(),
            packet(RTC_CLOSED, b"video").unwrap(),
        ]
        .concat();
        assert_eq!(
            receive(&mut initial.as_slice(), &state).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof,
        );
        assert!(state.lock().unwrap().rtc_offer.is_none());
        let replacement = [
            packet(RTC_OFFER, br#"{"sdp":"new","type":2}"#).unwrap(),
            packet(PCM, &[1, 2, 3, 4]).unwrap(),
        ]
        .concat();
        assert_eq!(
            receive(&mut replacement.as_slice(), &state).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof,
        );
        let state = state.lock().unwrap();
        assert!(state.ready && state.rtc_closed);
        assert_eq!(state.rtc_offer.as_deref(), Some(r#"{"sdp":"new","type":2}"#));
        assert_eq!(state.pcm, [1, 2, 3, 4]);
    }

    #[test]
    fn participant_batches_survive_forty_seconds_and_lost_replies() {
        let (sender, _receiver) = mpsc::sync_channel(32);
        let pipe = Pipe {
            generation: 1,
            sender,
            last_video: String::new(),
            received: Arc::new(Mutex::new(Received {
                ready: true,
                ..Default::default()
            })),
        };
        let owner = "11111111-1111-1111-1111-111111111111";
        let command =
            |op, receipt| participant_audio_from(&pipe, "target", owner, op, receipt).unwrap();
        assert!(command("start", None).contains("acknowledged"));
        let mut expected = Vec::new();
        for sequence in 0..80 {
            for channel in 0..16 {
                let row = format!(
                    r#"{{"channel":{channel},"sequence":{sequence},"data":"{}"}}"#,
                    "a".repeat(21336)
                );
                let bytes = packet(20, format!("{owner}{row}").as_bytes()).unwrap();
                let _ = receive(&mut bytes.as_slice(), &pipe.received);
                expected.push(row);
            }
        }
        assert!(!pipe.received.lock().unwrap().track_failed);
        // A retry of start must not reset a retained capture.
        command("start", None);
        assert_eq!(pipe.received.lock().unwrap().tracks.len(), 1280);
        for (i, batch) in expected.chunks(16).enumerate() {
            let first = command("drain", None);
            assert_eq!(first, command("drain", None));
            assert!(first.contains(&batch.join(",")));
            let receipt = (i + 1) as u64;
            assert!(participant_audio_from(&pipe, "wrong", owner, "ack", Some(receipt)).is_none());
            assert!(
                participant_audio_from(&pipe, "target", owner, "ack", Some(receipt + 1)).is_none()
            );
            command("ack", Some(receipt));
            command("ack", Some(receipt)); // ACK committed, reply lost
        }
        command("finish", None);
        let bytes = packet(20, format!(r#"{owner}{{"ended":true}}"#).as_bytes()).unwrap();
        let _ = receive(&mut bytes.as_slice(), &pipe.received);
        assert!(command("drain", None).contains(r#""finished":true"#));
        assert_eq!(pipe.received.lock().unwrap().track_bytes, 0);
    }

    #[test]
    fn participant_overflow_preserves_retained_audio_and_reports_incomplete() {
        let (sender, _receiver) = mpsc::sync_channel(32);
        let pipe = Pipe {
            generation: 1,
            sender,
            last_video: String::new(),
            received: Arc::new(Mutex::new(Received {
                ready: true,
                ..Default::default()
            })),
        };
        let owner = "11111111-1111-1111-1111-111111111111";
        participant_audio_from(&pipe, "target", owner, "start", None).unwrap();
        {
            let mut state = pipe.received.lock().unwrap();
            state.tracks.push_back(r#"{"data":"retained"}"#.into());
            state.track_bytes = MAX_TRACK_BYTES;
        }
        let bytes = packet(20, format!(r#"{owner}{{"data":"over budget"}}"#).as_bytes()).unwrap();
        let _ = receive(&mut bytes.as_slice(), &pipe.received);
        let read = participant_audio_from(&pipe, "target", owner, "drain", None).unwrap();
        assert!(read.contains("retained"));
        assert!(!read.contains("failure"));
        participant_audio_from(&pipe, "target", owner, "ack", Some(1)).unwrap();
        assert!(
            participant_audio_from(&pipe, "target", owner, "drain", None)
                .unwrap()
                .contains("TRACK_CAPTURE_FAILED")
        );
        assert!(!pipe.received.lock().unwrap().failed);
    }

    #[cfg(unix)]
    #[test]
    fn independent_capture_drains_forty_seconds_without_any_cdp_pump() {
        use std::os::unix::net::UnixStream;
        let (sender, _receiver) = mpsc::sync_channel(1);
        let state = Arc::new(Mutex::new(Received {
            ready: true,
            ..Default::default()
        }));
        let pipe = Pipe {
            generation: 1,
            sender,
            received: state.clone(),
            last_video: String::new(),
        };
        let (mut server, mut client) = UnixStream::pair().unwrap();
        server
            .set_read_timeout(Some(std::time::Duration::from_millis(2)))
            .unwrap();
        client
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let worker =
            std::thread::spawn(move || stream_audio_capture(&pipe, 0, &mut server).unwrap());
        let producer_state = state.clone();
        let producer = std::thread::spawn(move || {
            for n in 0..400u16 {
                let pcm = n.to_le_bytes().repeat(1600);
                let _ = receive(
                    &mut std::io::Cursor::new(packet(PCM, &pcm).unwrap()),
                    &producer_state,
                );
                std::thread::sleep(std::time::Duration::from_millis(3));
            }
            producer_state.lock().unwrap().ended = true;
        });
        let mut received = Vec::new();
        loop {
            let mut header = [0; 5];
            client.read_exact(&mut header).unwrap();
            let mut body = vec![0; u32::from_le_bytes(header[1..].try_into().unwrap()) as usize];
            client.read_exact(&mut body).unwrap();
            match header[0] {
                READY => assert_eq!(body, b"pcm16-v1"),
                PCM => received.extend_from_slice(&body[8..]),
                ENDED => break,
                kind => panic!("unexpected capture event {kind}"),
            }
        }
        worker.join().unwrap();
        producer.join().unwrap();
        let expected: Vec<_> = (0..400u16)
            .flat_map(|n| n.to_le_bytes().repeat(1600))
            .collect();
        assert_eq!(received, expected);
        let state = state.lock().unwrap();
        assert_eq!(state.capture_overruns, 0);
        assert_eq!(state.pcm.len(), MAX_CAPTURE);
        assert!(!state.failed);
    }

    struct CaptureTransport {
        commands: VecDeque<u8>,
        output: Vec<u8>,
    }
    impl Read for CaptureTransport {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            if let Some(command) = self.commands.pop_front() {
                bytes[0] = command;
                Ok(1)
            } else {
                Err(io::ErrorKind::TimedOut.into())
            }
        }
    }
    impl Write for CaptureTransport {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.output.extend(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn independent_capture_reports_overflow_and_continues_without_failing_transport() {
        let (sender, _receiver) = mpsc::sync_channel(1);
        let state = Arc::new(Mutex::new(Received {
            ready: true,
            ..Default::default()
        }));
        let pipe = Pipe {
            generation: 1,
            sender,
            received: state.clone(),
            last_video: String::new(),
        };
        for _ in 0..400 {
            let _ = receive(
                &mut std::io::Cursor::new(packet(PCM, &[7; 3200]).unwrap()),
                &state,
            );
        }
        state.lock().unwrap().ended = true;
        let mut transport = CaptureTransport {
            commands: VecDeque::new(),
            output: vec![],
        };
        stream_audio_capture(&pipe, 0, &mut transport).unwrap();
        let mut messages = transport.output.as_slice();
        let mut audio = 0;
        let mut missing = 0;
        let mut ended = false;
        while !messages.is_empty() {
            let length = u32::from_le_bytes(messages[1..5].try_into().unwrap()) as usize;
            let body = &messages[5..5 + length];
            match messages[0] {
                PCM => {
                    audio += body.len() - 8;
                    assert!(body[8..].iter().all(|byte| *byte == 7));
                }
                20 => missing += u64::from_le_bytes(body.try_into().unwrap()),
                ENDED => ended = true,
                READY => {}
                kind => panic!("unexpected capture event {kind}"),
            }
            messages = &messages[5 + length..];
        }
        assert_eq!(audio, MAX_CAPTURE);
        assert_eq!(missing, 10 * 16000);
        assert!(ended);
        assert!(!state.lock().unwrap().failed);
    }

    #[test]
    fn independent_capture_stop_flushes_less_than_one_hundred_milliseconds() {
        let (sender, _receiver) = mpsc::sync_channel(1);
        let state = Arc::new(Mutex::new(Received {
            ready: true,
            ..Default::default()
        }));
        let pipe = Pipe {
            generation: 1,
            sender,
            received: state.clone(),
            last_video: String::new(),
        };
        let _ = receive(
            &mut std::io::Cursor::new(packet(PCM, &[4; 1602]).unwrap()),
            &state,
        );
        let mut transport = CaptureTransport {
            commands: VecDeque::from([0]),
            output: vec![],
        };
        stream_audio_capture(&pipe, 0, &mut transport).unwrap();
        let ready_length = packet(READY, b"pcm16-v1").unwrap().len();
        assert_eq!(transport.output[ready_length], PCM);
        assert_eq!(
            u32::from_le_bytes(
                transport.output[ready_length + 1..ready_length + 5]
                    .try_into()
                    .unwrap()
            ),
            1610
        );
        assert!(transport.output.ends_with(&packet(ENDED, &[1]).unwrap()));
        assert!(!state.lock().unwrap().failed);
    }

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
    fn rejected_capture_is_retried_exactly_and_overrun_is_not_hidden() {
        let (sender, _receiver) = mpsc::sync_channel(1);
        let state = Arc::new(Mutex::new(Received {
            ready: true,
            pcm: VecDeque::from(vec![7; 6400]),
            capture_end: 6400,
            ..Received::default()
        }));
        let mut pipe = Pipe {
            generation: 42,
            sender,
            received: state.clone(),
            last_video: String::new(),
        };
        let mut cursor = CaptureCursor::default();
        let mut attempts = Vec::new();
        assert!(!deliver_from(&pipe, &mut cursor, |bytes, _| {
            attempts.push(bytes.to_vec());
            false
        }));
        assert!(deliver_from(&pipe, &mut cursor, |bytes, _| {
            attempts.push(bytes.to_vec());
            true
        }));
        assert_eq!(attempts, vec![vec![7; 6400], vec![7; 6400]]);
        assert!(!deliver_from(&pipe, &mut cursor, |_, _| panic!(
            "accepted samples replayed"
        )));
        // A consumer stalled beyond retention cannot silently splice two sentences.
        {
            let mut value = state.lock().unwrap();
            value.pcm = VecDeque::from(vec![9; MAX_CAPTURE]);
            value.capture_end += MAX_CAPTURE + 3200;
        }
        assert!(!deliver_from(&pipe, &mut cursor, |_, _| panic!(
            "lost audio treated as continuous"
        )));
        assert_eq!(
            capture_failure_from(&pipe, &mut cursor),
            Some("MEDIA_CAPTURE_OVERRUN")
        );
        assert_eq!(capture_failure_from(&pipe, &mut cursor), None);
        assert_eq!(state.lock().unwrap().capture_overruns, 1600);
        assert!(capture_from(&pipe, &mut cursor).is_empty());
        // A fresh producer generation recovers the consumer.
        pipe.generation += 1;
        assert!(deliver_from(&pipe, &mut cursor, |bytes, _| bytes == vec![9; 16000]));
        assert_eq!(capture_failure_from(&pipe, &mut cursor), None);
    }

    #[test]
    fn buffered_audio_keeps_sample_end_times_when_read_in_a_burst() {
        let (sender, _receiver) = mpsc::sync_channel(1);
        let pipe = Pipe {
            generation: 1,
            sender,
            last_video: String::new(),
            received: Arc::new(Mutex::new(Received {
                ready: true,
                pcm: vec![7; 64_000].into(),
                capture_end: 64_000,
                capture_page_ms: 12_000.0,
                ..Received::default()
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
        let sockets = [socket; 4].join(",");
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
        let initial = [
            packet(READY, b"pipe-v1").unwrap(),
            packet(PCM, &[0; 3200]).unwrap(),
        ]
        .concat();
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
            if chunk.is_empty() {
                break;
            }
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

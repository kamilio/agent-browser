<h1 align="center">Agent Browser</h1>

<p align="center"><strong>Zoom automation. Passkeys you control.</strong></p>
<p align="center">A standalone browser built in Rust, with JavaScript powered by QuickJS-NG.</p>
<p align="center">
  <a href="#zoom-authentication">Zoom authentication</a> ·
  <a href="#bring-your-passkey-provider">Passkey API</a> ·
  <a href="#build">Build</a> ·
  <a href="CLI.md">CLI reference</a> ·
  <a href="TASKS.md">Project status</a>
</p>

Run the Zoom SSO flow, handle password forms, and answer WebAuthn challenges
with a passkey provider supplied by your application. The native browser runs
without Chromium, Firefox, or a remote browser service.

- **Working Zoom login:** fresh Okta password + passkey authentication has reached
  Zoom and returned a valid Hub token without existing cookies or user interaction.
- **Your credential provider:** inject a Rust signer, import an enrolled ES256
  passkey into memory, or use the built-in persistent software authenticator.
- **Built for agents:** embed a browser session in Rust or use the CLI and CDP
  adapter. The workspace also includes Zoom audio/video transport and capture.

## Zoom authentication

```mermaid
flowchart LR
    A[Your application] --> B[Zoom SSO]
    B --> C[Okta password form]
    C --> D[Passkey provider signs challenge]
    D --> E[Zoom cookies + Hub token]
    E --> F[Caller validates identity and saves session]
```

The included `zoom-okta-login` worker drives the real login pages using the
native browser. Its current integration targets `quora.zoom.us` and
`quora.okta.com`, with an enrolled passkey imported from 1Password.

**Verified live:** login from an empty cookie jar, renewal from a separate native
process, and recovery after Zoom rejected a deliberately invalid session cookie.
The companion Automations integration renews authentication every 15 minutes;
on an authentication rejection it runs the worker, checks the expected Zoom
user/account and token expiry, and atomically saves refreshed cookies.

Passwords and signing keys travel through a private stdin pipe and stay in
process memory. The worker returns credentials through stdout for its caller to
consume. Its login path needs no temporary credential file or browser profile.

The observed Okta policy requests **preferred** user verification, which permits
this unattended flow. The imported passkey provider rejects **required** PIN or
biometric verification. Revoked credentials or a changed policy can still require
operator action.

<details>
<summary><strong>Login worker protocol and caller responsibilities</strong></summary>

Build the helper using the command in [Build](#build). Both stdin and stdout must
be pipes. The input is seven byte strings, each prefixed with its length as a
big-endian `u32`, followed by EOF:

1. Username (UTF-8).
2. Password (UTF-8).
3. RP ID (UTF-8).
4. Credential ID (raw bytes).
5. User handle (raw bytes).
6. P-256 private scalar (32 bytes).
7. Uncompressed public point (65 bytes).

Output is a version-1 JSON envelope containing Zoom cookies and a Hub token.
**Treat stdout as credentials; never send it to a terminal or log.** Errors are
fixed codes on stderr. The caller must supervise the process group, bound the
full attempt, and validate token expiry and the expected Zoom identity before
publishing cookies. Automations provides that supervision and the vault JSON
adapter; raw vault JSON is not the worker's input format.

The worker has a 90-second login deadline. Its supervisor must also enforce an
external deadline for blocked transports and credential input. Password rejection
is not retried inside the worker; the caller owns retry policy and backoff.
Timer callbacks share the remaining login budget. Fixed stderr codes identify
the failed operation, such as `LOGIN_NAVIGATION_FAILED`, `LOGIN_SUBMIT_FAILED`
or `HUB_REQUEST_FAILED`, without including page content or credential values.

</details>

## Bring your passkey provider

Attach your signer directly to a Rust browser session:

```rust
use agent_browser::{BrowserSession, PasskeyProvider};
use std::rc::Rc;

fn connect(provider: Rc<dyn PasskeyProvider>) -> Result<BrowserSession, Box<dyn std::error::Error>> {
    let mut browser = BrowserSession::default();
    browser.set_passkey_provider(provider)?;
    browser.navigate_live_socket("https://quora.zoom.us/signin")?;
    Ok(browser)
}
```

The provider retains its private keys. The browser supplies the validated origin,
RP ID, client-data hash, and requested verification level. Your provider returns
WebAuthn response bytes; the page never receives the signing key. The provider
survives navigation and reload, and replacing it updates the current page.

- **Custom signer:** implement `PasskeyProvider::create` for enrollment and `get`
  for assertions. Calls are synchronous; external I/O needs its own deadline.
- **Existing vault passkey:** use
  `ImportedPasskey::from_private_key_and_public_key(rp_id, id, user_handle, private_key, public_key)`.
  It validates matching P-256 key parts and holds them in memory without writing
  files. Supply the decoded 32-byte scalar and 65-byte uncompressed public point
  from the enrolled credential's JWK. Import does not enroll a new credential.
- **Persistent software authenticator:** call
  `browser.enable_software_authenticator(path)` to open the built-in private
  credential store, or supply `SoftwareAuthenticator` through the same interface.

Current support covers **ES256 platform credentials with exact-host RP IDs**.
The built-in providers do not perform PIN or biometric verification and reject
requests requiring it. A custom provider must actually perform verification
before reporting it; capability reporting alone does not satisfy the browser.

See the [provider interface](crates/net/src/authenticator.rs),
[provider integration tests](crates/browser/tests/passkey_provider.rs), and
[imported passkey tests](crates/net/tests/imported_passkey.rs).

## Build

Requires Rust 1.91 or newer, Cargo, a C compiler for QuickJS, and a C++20 compiler for the bundled
Ada URL parser. The native Zoom data-channel helper links system OpenSSL 3
(`libssl` and `libcrypto`; install the development package when building).
From the repository root:

```bash
# Standalone browser
cargo build --release --locked -p agent-browser --bin agent-browser

# Native Zoom + Okta login worker
cargo build --release --locked -p agent-browser --bin zoom-okta-login
```

Cargo writes the executables to `target/release/` by default. See the
[CLI reference](CLI.md) for browser commands and service usage. For programmatic
use, embed the `agent-browser` crate from this workspace.

## What works today

The native engine includes DOM, layout, networking, JavaScript, WebAssembly
workers, browser automation, and Zoom media transport. The authenticated Zoom
flow above is live-tested. General web compatibility is still in progress;
[TASKS.md](TASKS.md) tracks pending compatibility work and acceptance gates.

Ordinary HTTPS redirects and reloads work without a prior click. Cross-origin
iframes expose restricted window objects while protecting their documents.
Separate cross-origin child execution remains incomplete. Canvas text uses
poe-code's bundled fonts, Rustybuzz shaping, and native antialiased glyph painting.
Canvas text supports left-to-right and right-to-left base directions, start/end
alignment, and saved direction state in pages and workers. Canvas font assignments
resolve absolute, element-relative and viewport sizes when assigned; invalid
assignments preserve the previous font. Saved fonts retain their resolved size
across style changes, and zero-size fonts produce no text pixels. These behaviors
also apply to OffscreenCanvas and worker contexts.
HTML `dir="auto"` resolves Unicode text direction and follows changes to text,
form values, and slot assignments. `:dir()` follows HTML directionality; computed CSS
and inherited canvas direction also account for CSS overrides and slot inheritance.
Transferred offscreen canvases retain their captured direction across worker
handoffs and publish bitmap updates to the native page renderer.
Ordinary HTML canvases also publish their pixels, including shaped text,
`putImageData()`, WebGL and bitmaprenderer output. Page screenshots use those
pixels, and canvas fallback children stay out of layout, painting and hit testing.
Canvas exports produce standard PNG/JPEG files with asynchronous blob snapshots.
Document text still uses bitmap glyphs; dynamic stylesheets, CSS imports, webfonts,
and complete canvas font/style behavior have outstanding limitations.

Zoom audio/video transport, participant capture, and playout diagnostics have
separate test gates. A successful login or meeting admission does not establish
that another participant can hear or see the agent. The native Rust engine is
the development target; TypeScript/SafeJS remains a historical behavior reference.

## Developer reference

<details>
<summary><strong>Build and test gates</strong></summary>

## Development

Native builds need a C compiler for QuickJS and a C++20 compiler for the bundled Ada URL parser.
Cargo precompiles the DOM and [Web Streams 4.3.0](https://www.npmjs.com/package/web-streams-polyfill/v/4.3.0) for native builds. Cross builds use the same JavaScript source.

```bash
cargo build --release --locked -p agent-browser --bin agent-browser
cargo test --workspace --locked
```

The data-channel interoperability check connects a separate native candidate to
an independent local Chromium peer, using the adjacent Automations browser test
launcher. It checks both DTLS roles and exact fragmented message echoes:

```bash
NODE_ENV=test AGENT_BROWSER_TEST_BINARY=/absolute/path/to/candidate \
  bun scripts/zoom-data-channel-interop.mjs
```

The Zoom media gate also runs as part of Cargo tests and requires Bun:

```bash
cargo test --locked -p agent-browser --lib --test zoom_audio_gate
```

It exercises delayed PCM packets, exact sample continuity, partial replies,
interruption, delayed stream completion, pipe fragmentation/backpressure, video timer stalls,
blocked diagnostic writes, worker transport and the bundled Rust/JS handoff.
The old 40 ms audio buffer is a fault-injection control which must reproduce gaps.
Live websites, SafeJS, sockets and TTY/PTY checks are separate acceptance gates.

Run the independent live check in the authorized Zoom room with:

```bash
NODE_ENV=test AGENT_BROWSER_TEST_BINARY=/absolute/path/to/candidate \
  bun scripts/zoom-acceptance.mjs
```

The verifier uses the adjacent Automations checkout (`AUTOMATIONS_REPO` overrides
its location), its existing Zoom cookie file, and its Rust recording/media checks.
Build its test codec once with `bun run frame-stamp:build` in Automations.
Two independent Chrome participants supply test-only tones and animated camera grids.
The verifier measures full-frame color changes, a moving patch on a stable grid,
and a second full-frame interval. Each interval has a 15-second warmup and a
10-second measurement. It pairs cumulative encoder counters with the native
received-frame count for each participant, while keeping the same received-video
limits. The candidate records through the real meeting connection and exchanges chat. No retired Live, voice or avatar feature is required.
The Linux live check also terminates the candidate's video transport child and
requires recovery within the same video limits, with the media workers unchanged.

The check requires exact roster agreement, chat received exactly once in both
directions, fresh video from both sources, camera pixels in a meeting photo,
continuous mixed and isolated audio, retriable participant receipts, durable ACKs,
partial final audio chunks, and stored PCM matching the capture callback.
It keeps the 40 ms audio dropout, 15 fps video, 500 ms video gap and 1 s freshness
limits. Its deadline is six minutes, with 90-second admission, 45-second roster
convergence and 15-second chat/departure limits. It closes owned browsers and
purges its isolated database, recordings and profiles on both success and failure.
Each participant uses a unique submitted name, verified in every roster and on
received chat messages. Pending compatibility and long-duration work remains in
[TASKS.md](TASKS.md).

The historical measurements below do not replace a passing run for the current
candidate. Decoder-replacement and long-duration campaigns remain separate checks.

Independent Zoom receivers on Ubuntu hosts with restricted user namespaces use
the installed Chrome covered by its AppArmor profile. Candidate tests must use
a separate native executable to preserve the deployed browser.

Put the intended Bun executable on the browser process's `PATH`, including when
launching through systemd. Starting the verifier with an absolute Bun path does
not select the Bun used by its descendants. Bun 1.4.2 and newer select direct
worker MessageChannels; older releases use the publisher relay to avoid a
known native-port race. Confirm `stats.workerTransport` is `message-channel`
when testing that path (`publisher-relay` identifies the fallback).

On Linux 6.12+ (x86-64 and AArch64), the media publisher requests a 1 ms normal
scheduler slice, inherited by its workers. This reduces wake-up latency under
CPU contention without changing CPU weight, nice value, or scheduling policy.
Older kernels and restricted hosts keep their existing settings. The live timing
gate remains required; a scheduling request does not guarantee timely execution.

The Automations Zoom integration sends PCM16 WAV files through the same native
PCM publisher, including mono/stereo files with metadata chunks. Its live speech
check transcribes saved receiver recordings locally in both directions while
toggling the camera; it does not require an external speech API credential.
Generic page Web Audio decoding remains a separate compatibility task.

Native Zoom media passed a 30-minute, three-participant endurance run with 66
bidirectional audio/video cycles, zero audible underruns and zero capture
overruns. Maximum outgoing and incoming frame gaps were 66 ms and 225 ms against
unchanged 100 ms and 500 ms limits. All eight microphone/camera/incoming-video
combinations were verified before and after the run. During the soak, native
browser RSS stayed at 54.0–54.3 MiB and the media publisher ranged from 293–333 MiB;
each test receiver retained at most 3.84 MB of PCM. These measurements exclude
the recorder, avatar renderer and reference Chromium processes. Remote departure,
browser/publisher exit and media-namespace cleanup were verified afterward.

Three-participant notetaker acceptance also passes admission, presence, roster/chat,
saved speech transcription in both directions, simultaneous-speaker capture,
microphone/avatar controls, photos, remote departure and process/resource cleanup.
Both saved speech recordings transcribed locally with zero word errors. The mixed
tone detector removes the known peer tone before measuring continuity: the old
whole-mix dominance check falsely reported gaps in a quieter continuous speaker.
Mixed-tone acceptance waits for each following-tone marker before measuring
loss, so audio still in transit cannot be mistaken for missing samples.
Fresh mixed captures stayed within the unchanged 40 ms gap limit, and isolated
speaker recordings contained no audible peer tone. Negative controls still reject
real gaps above that limit. Repeat Zoom/Okta login and refresh checks whenever
authentication code changes; broader browser gates remain in [TASKS.md](TASKS.md).

The live decoder-replacement check compares retained decoded samples with durable
PCM byte-for-byte, verifies the other participant keeps recording, and exercises
drain/ACK retries and final partial tails. A replacement preserves the source's
channel and sequence. Undecoded packets can be lost during a worker failure;
the caller receives a warning and Automations leaves that capture incomplete.

To check codec initialization with already cached Zoom assets, including roster
updates arriving before WASM finishes loading:

```bash
ZOOM_CODEC_ASSETS="$HOME/.cache/agent-browser/zoom-media/wbvwjpv" bun test scripts/zoom-audio-startup.test.mjs
```

This test runs the actual codec with network access disabled. It is skipped when
`ZOOM_CODEC_ASSETS` is unset; the normal media gate still tests update ordering.

</details>

<details>
<summary><strong>Zoom media operation and diagnostics</strong></summary>

## Zoom media operation

The release binary bundles its matching publisher scripts. Source checkout edits
cannot alter a running release's speech protocol; rebuild the binary to apply
media changes. On Linux, each browser uses a private directory under `/dev/shm`
for bundled scripts and low-frequency signaling state. Live PCM, video state and
playout statistics use anonymous stdin/stdout pipes with bounded buffers; they
do not read, append, or poll media files. Normal shutdown and the publisher's parent watch
remove it. Zoom's public codec assets are cached under
`~/.cache/agent-browser/zoom-media/<SDK_VERSION>/`. Each release pins one SDK
version for all worker scripts and WASM files; updating that pin cannot reuse
another version's cached assets. The current pin is `wbvwjpv`.

Zoom video uses a native unordered data channel with zero retransmissions for
its existing encoded packets. SDP travels over the authenticated Zoom signaling
connection. The SDK network worker retains packet routing and bandwidth feedback;
its WebSocket transport remains the fallback when the data channel closes.
`stats.videoTransport` reports connection state, packet counts, offer/answer
counts and reconnects. Its `timing` fields measure elapsed milliseconds from
spawning the helper; `timing.native` measures route lookup, offer, answer, ICE,
DTLS, SCTP, channel opening and first packet from the helper's entry point.
Both sets reset on each connection attempt. The transport runs as an owned
browser subprocess and reconnects without replacing the audio publisher.
`receivedKinds` counts packets by their first byte and resets on each attempt;
worker socket health exposes the same counts for WebSockets, resetting with
worker health. Video packet types 103 and 104 distinguish video traffic from
keepalives and controls, but only decoded-frame measurements establish continuity. Worker
health's `decodedVideo` reports frame counts, maximum output gaps and last-frame
times for each source inside the decoder, resetting with worker health. Compare
these with `videoReceive.sources` to distinguish decoder pauses from delivery
or publisher delays; recovery acceptance reports include both sets of counters.
Worker output gaps include camera-off time. Active-stream acceptance continues
using the publisher counters, which account for explicit camera pauses.
Both peers initiate SCTP independently of their DTLS role; channel numbers
still follow that role. Local channels can send immediately after queuing OPEN;
messages stay ordered until an acknowledgment or peer data confirms opening.
Incoming SCTP packets go to the association owned by
the DTLS connection, including simultaneous startup packets. The WebSocket
adapter delivers actual server messages without fabricating subscription replies.
This is Zoom's video packet transport, not a general `RTCPeerConnection` page
API. It currently uses IPv4 UDP candidates, SHA-256 fingerprints and SCTP port
5000. Networks that cannot establish that UDP path retain the SDK's WebSocket
fallback; that fallback has not met the sustained video acceptance gates.

The ICE and SCTP sources are included under `vendor/`, with their upstream tests,
licenses and source revisions. They come from `str0m` and `sctp-proto`; the full
`str0m` media engine is not included. DTLS uses system OpenSSL 3. The copied
sources reuse the registry versions already in this workspace's lockfile.

Microphone signaling starts muted and stays muted while audio initializes.
Each audio codec receives participant/key updates only after its own session
starts, using the latest roster at that point. Meeting admission can precede
audio readiness; seeing the bot in the room does not establish that capture has
started.

The WebSocket transport answers server keepalive pings with masked pongs before
returning control to callers. Unexpected Zoom signaling or media-publisher loss
is reported through the capture binding after buffered PCM drains, including
the last partial block. These failures preserve their transport cause instead
of waiting for the consumer's generic capture-stall timeout.

PCM streams carry explicit start, sample rate, volume, finish and cancellation
commands after page evaluation succeeds. The encoder prebuffers 400 ms and
restores that margin during sustained silence before beginning the next word.
This accommodates the producer's omitted silence without stopping mid-word to
refill. Genuine starvation remains a reported fault. Streaming backlog is bounded to six seconds; complete
standalone replies are limited to five minutes. Streaming camera frames drive
video encoding directly from the producer's clock; legacy frame files use a
monotonic 30 fps sampler that skips obsolete frames after stalls. Disk diagnostic writes are
asynchronous and bounded. Older browser binaries are accepted through the raw
PCM adapter, whose reply boundaries are inferred and less precise. Camera frames
arrive over the existing local WebSocket stream from the renderer stdout pipe;
a single latest frame replaces obsolete video. Absolute frame-file sources
remain supported for older callers.

`Zoom.getAudioPlayoutStats` returns `{available, stats}`. Check `stats.at` for
freshness (normally updated every 250 ms), `protocol`, `sourceFailed`, `errors`,
`underruns`, `gapMs`, `lateTicks`, sample accounting and queued duration. Raw
underruns include deliberately suppressed source silence. `audibleUnderruns`
and `audibleGapMs` count gaps without at least 100 ms below 0.002 RMS preceding
them; use the received-audio gate as well, since quiet speech can fall below that
threshold. The `video` counters report frames, skipped ticks, repeated source frames, maximum
frame gap and source age. `transportFailed` reports broken pipes or queue overflow;
`captureOverrunSamples` reports a capture consumer falling behind the 30-second
ring buffer. `Zoom.startAudioCapture` connects a private Unix socket supplied by
an authorized Zoom target to a dedicated PCM delivery thread, independent of
CDP evaluation and rendering. The framed stream uses the media pipe header:
18 = `pcm16-v1` readiness, 16 = little-endian f64 sample-end epoch milliseconds
followed by PCM16 at 16 kHz, 20 = little-endian u64 missing samples, 22 = one-byte
pause state/heartbeat, 19 = clean end, and 21 = a bounded failure code. Client
control bytes are 0 = stop/drain, 1 = pause, 2 = resume. Overruns report a gap and
resume retained audio without failing Zoom media. Legacy page capture retains
its existing failure behavior. `cdpDelays` retains eight sanitized operations
whose queue or processing time exceeded one second; CDP input queues are bounded
to 128 commands. `pendingGapMs` is provisional until PCM resumes; `trailingWaitMs`
counts quiet time discarded when the reply finishes. `silenceRebuffers` records
margin restored during existing pauses. Video `sourceFailed` and `lastFrameAt`
expose a disconnected or stalled frame stream; `frameRate` measures frame delivery
over active encoding intervals, excluding time with the camera off. These measure handoff to the codec workers. They do
not prove what another Zoom participant hears or sees; fresh live acceptance
must verify received audio and video before declaring the regression fixed.

For incoming video, `videoReceive.sources` reports validated decoded frames,
maximum frame gap and last-frame time for each participant. Compare frame counts
across the test interval and require every expected source to remain fresh.
These counts include frames omitted from the throttled gallery snapshots.
`videoReceive.qos` reports the SDK's latest numeric receive bandwidth, rate,
round-trip time, jitter and loss measurements, with an arrival timestamp `at`.
Its monitor runs independently of the SDK canvas renderer, since native code
paints the decoded frames. These diagnostics do not establish uninterrupted video.
`videoReceive.decoders` adds the SDK's cumulative decoded-frame and received/lost
packet counters. Each entry includes the participant `id`, stream `ssrc`, report
arrival time `at` and SDK `timestamp`; use differences across fresh reports to
measure rates. SDK timestamps can wrap as signed 32-bit milliseconds, and its
`framesPerSecond` field can cover more than one second.

`Zoom.participantAudio` uses an owner-scoped receipt protocol. `start` returns
`acknowledged: true`; `drain` returns up to 16 chunks with a stable `receipt`
until `ack` confirms durable storage. Repeating `start` or `ack` is safe.
The native queue retains 64 MiB; exhaustion preserves queued chunks and reports
failure after they drain. `finish` flushes decoded partial chunks and reports
`finished: true` only after the final batch is acknowledged. Call it after the
receiver has obtained the desired audio: remote playback completion does not
mean its final network packets have arrived. `stop` aborts and
releases the owner. Use matching browser and notetaker releases. Publisher pipe
buffering allows a burst from all 16 supported participant decoders, with a
1 MiB bound. These buffers do not survive process death.

The publisher reads legacy roster/chat/control files asynchronously, with only
one poll in flight. Audio and video timers use cached control state; mute signals
retain only the latest pending value if their asynchronous writer stalls. This
keeps control-file I/O out of the PCM clock without building an unbounded queue.

</details>

<details>
<summary><strong>Browser compatibility campaigns</strong></summary>

## Reference corpus profiling

`scripts/corpus-profile.mjs` measures public candidate pages with an independent
Chromium reference from the Automations checkout. Native compatibility does not
affect selection. The input is JSON with a `source` URL and a `candidates` array
of `{ "rank": 1, "url": "https://example.org/" }` entries. Keep downloaded inputs
and profiling output in ignored temporary storage. Live probes require explicit
authorization; the offline selection tests run with
`bun test scripts/corpus-profile.test.mjs`.

```bash
TMPDIR=/tmp bun scripts/corpus-profile.mjs --mode profile --allow-network yes --input tmp/browser-campaign/candidates.json --output tmp/browser-campaign/profiles.jsonl --limit 5000 --workers 2 --settle-ms 5000
bun scripts/corpus-profile.mjs --mode select --input tmp/browser-campaign/profiles.jsonl --output tmp/browser-campaign/corpus.json --count 1000
```

Selection requires a completed profile, deduplicates redirect destinations, and
ranks reference DOM, script, control, frame, graphics and resource measurements.
The ranking applies to that candidate pool. Error/challenge pages remain in the
raw results. Neither successful profiling nor selection proves native browser
support or application-specific interaction correctness. Output files are never
silently overwritten or resumed; check the actual process before starting
another run. `--automations` selects a different Automations checkout.

## Native viewer campaign

`scripts/browser-campaign.mjs` pins a copy of the native executable and exercises
the selected pages through the real Automations service and viewer. Chromium
only observes the viewer. Each visit checks fetched content, JPEG and PNG decoding,
scrolling, viewport changes, available search editing, and a same-origin link with
Back navigation. It records failures, completed checks, reconnects, native memory,
process identity, and hashes of the binary, corpus, and runner in an exclusive
temporary output directory.

```bash
TMPDIR=/tmp AUTOMATIONS_VIEWER_TEST=1 bun test scripts/browser-campaign.test.mjs
TMPDIR=/tmp bun scripts/browser-campaign.mjs --allow-network yes --corpus tmp/browser-campaign/corpus.json --output tmp/browser-campaign/native-24h --duration-seconds 86400
```

The integration test accepts `AGENT_BROWSER_TEST_BINARY` and `AUTOMATIONS_REPO`.
The campaign defaults to `target/release/agent-browser` and `../../automations`;
override them with `--binary` and `--automations`. For a short pilot, supply a
JSON object with a `pages` array of `{ "url": "https://example.org/" }` entries
and set `--max-visits 5 --duration-seconds 300 --dwell-ms 5000`.

The broad coverage gate requires a completed run of at least 24 hours, at least
1,000 distinct pages passing, and no failures or native process restarts. Failed
pages stay in the results. A short pilot cannot satisfy this gate. Application
specific acceptance remains unverified: these broad interactions do not exercise
every application workflow. This command does not switch the public viewer's
backend. Check the live process and status before launching another campaign,
and remove obsolete pilot artifacts after recording their outcome in `TASKS.md`.

</details>

<details>
<summary><strong>Historical TypeScript runtime and audio APIs</strong></summary>

The following API notes describe the historical TypeScript implementation.

The TypeScript extension page runtime can opt into bounded WebAssembly with
`runtimeOptions.webAssembly: "bounded-v1"`. Pages and classic Workers share
metered execution and memory limits, and enforce WASM compilation CSP separately
from string eval. This currently requires Node24 with modern JSPI explicitly
enabled; the default Node22 runtime reports unsupported. Streaming, Table/Global
wrappers and full Zoom/media compatibility remain incomplete.

The SDK's `PcmResampler` converts supplied planar Float32 audio into bounded
PCM16 packets, with sample-rate conversion, mono/stereo mixing and source-frame
offsets. Its synchronous sink can feed `PcmCapture.push`. Call `reset()` when
discarding pending audio for a pause, and finish the resampler before finishing
the recording. Device capture, Web Audio and meeting transport remain incomplete.

`AudioRecording` connects an existing asynchronous audio source to the converter
and recorder. It supports an owner abort signal and pause controls; `stop()` flushes
accepted audio, while `close()` discards pending audio. Completion waits for both
the pending read and source cleanup to settle.

`AudioSourceHub` shares an existing source among independent recording readers.
Each `open()` starts at the next packet with its own audio buffers. A slow reader
fails at its queue limit. Closing the last reader releases the source unless a
`retain()` hold keeps it available for an idle live track. Explicit owner shutdown
always releases the source.

Pages with initialization support expose audio `MediaStream` and
`MediaStreamTrack` objects. After initializing a `PageScripts` instance, its
`mediaStreams` owner can adopt an existing audio source with `createAudioStream`
and open recording readers by track ID with `openAudioReader`. Tracks support
cloning, independent enable/stop controls, settings and source-ended events.
Video, WebRTC, full constraints and full EventTarget behavior remain incomplete.

HTTPS and loopback HTTP pages also expose a partial `navigator.mediaDevices`.
After page initialization, `page.mediaDevices.registerAudioInput(...)` grants that
page access to an explicitly supplied input:

```ts
const registration = page.mediaDevices.registerAudioInput({
  deviceId: "supplied-microphone", groupId: "supplied-audio", label: "Audio input",
  sampleRate: 48000, channels: 1,
  open: async (signal) => openSuppliedAudioSource(signal),
});
```

The factory returns an `AudioRecordingSource` and must settle when its signal is
aborted. `getUserMedia` opens a source for each successful audio request, and
`enumerateDevices` lists registered inputs. Basic exact/ideal device and group IDs,
sample rates and channel counts are supported, including numeric min/max bounds.
Track settings and clones preserve device identity. Unconfigured audio and video
requests fail with `NotFoundError`; unsatisfied required constraints reject with
`OverconstrainedError`. Advanced constraint sets, `devicechange`, display capture,
physical-device discovery and full MediaDeviceInfo/EventTarget facades remain
unsupported. Registration does not automatically access a physical microphone.

There are at most 16 registered inputs and eight pending acquisitions per page.
Opening and attaching a source share a 10 s deadline. Timed-out factories continue
to occupy their slot until they settle; late sources are closed. Page shutdown
waits for source cleanup acknowledgement. `registration.unregister()` removes the
input and cancels pending acquisitions; already acquired tracks keep their source
until stopped or the page closes. Existing stream and source lifetime limits apply.

Page `AudioContext` supports sine oscillators, gain, step parameter scheduling,
`createBuffer`, `createBufferSource`, and `createMediaStreamDestination()` for the
notetaker's virtual microphone and PCM playback graph. Buffer sources copy channel
data at start, linearly resample mono/stereo PCM, support scheduled start/stop,
offset and duration, and notify an `onended` handler after the final audio quantum.
Finished sources release their native sample storage and active graph slots.
Destination tracks provide clocked 128-frame stereo packets through the same
recording readers. Contexts support suspend/resume/close; delayed readers receive
the latest completed packet with frame gaps. Limits are four contexts per page,
128 active nodes, 4096 created nodes and 256 connections per context, 16 active
outputs, 512 automation events per parameter, and one hour of source frames at
8–96 kHz. Native PCM copies are limited to 32 MiB per context and clips to 300 s;
guest buffers also consume the SafeJS data quota. Compressed audio decoding,
looping, variable playback rates, full audio EventTarget behavior, hardware media,
WebRTC, AudioWorklet, feedback graphs and other oscillator types remain unsupported.
This graph does not establish working Zoom microphone audio.

</details>

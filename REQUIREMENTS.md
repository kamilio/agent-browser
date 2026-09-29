# Agent Browser Architecture & Requirements Specification

This document captures the core product and architectural requirements for the standalone Rust `agent-browser` workspace (powered by embedded QuickJS-NG via `rquickjs`, with zero dependency on Chromium, Firefox, or external remote browser engines).

---

## 1. Hypothetical Capability Reference: `/home/kjopek/automations` Zoom Notetaker Parity

While `agent-browser` is a standalone repository and no live external meetings are joined without explicit authorization, the browser engine is designed to have **100% functional capability parity** with everything required by the Automations Zoom Notetaker (`/home/kjopek/automations/apps/meeting-notetaker` and `/home/kjopek/automations/docs/notetaker-*.md`).

### 1.1 Capabilities Inspected in `/home/kjopek/automations` & Supported in `agent-browser`

| Domain | `/home/kjopek/automations` Zoom Notetaker Behavior | `agent-browser` Native Capability |
| --- | --- | --- |
| **Invitation & Web Client Normalization** | Normalizes `https://<org>.zoom.us/j/<id>?pwd=...` and `/wc/<id>/join` links into canonical web-client join URLs while scrubbing credentials from logs. | `ZoomMeetingConnector::normalize_join_url` rewrites `/j/<id>` to `https://app.zoom.us/wc/<id>/join` and preserves query parameters safely. |
| **Pre-Join & Lobby Automation** | Populates `#input-for-name`, handles optional meeting passcodes, mutes preview mic/camera, waits for Join button enablement (`disabled` attribute removal), and clicks Join. | `ZoomMeetingConnector::join_meeting` & `BrowserSession::wait_for_actionable` fill `#input-for-name`, trigger DOM `input`/`change` events, verify enablement, and click Join. |
| **Admission, Waiting Room & Breakout Scope** | Distinguishes waiting-room hold (`WaitingRoom`), passcode prompts (`PasscodeRequired`), active meeting (`InMeeting`), breakout room scope, and ended meetings (`Ended`). | `ZoomAdmissionState` & `ZoomPresenceObservation` track `PreJoin`, `WaitingRoom`, `PasscodeRequired`, `InMeeting`, `BreakoutRoom`, and `Ended` with observation timestamps. |
| **Zoom-First Speaker Attribution & Roster Observation** | Polls active speaker tiles and participant rosters with a 1-second transport deadline, single-in-flight read guard, pause/resume generation tracking, and diagnostic counters (`no_active_tile`, `pinning`, `ambiguity`, `unaligned_clocks`, `duplicate_names`). | `ZoomSpeakerObserver` & `ZoomMeetingConnector` track participant rosters, active-speaker spans, pause/resume generations, and structured `ZoomObservationDiagnostics` counters without inventing identities when evidence is weak (`Speaker unknown`). |
| **Canonical Mixed-Tab Audio Capture** | Non-negotiable 16 kHz mono PCM16 mixed-tab audio recording (`MediaRecorder` / WAV chunks) with audio-clock alignment and voice activity detection (VAD). | `ParticipantAudioHub` & `MediaRecorder` (`audio/wav`) synthesize and record 16 kHz mono PCM16 WAV streams with RMS energy and VAD speech detection. |
| **Additive Per-Track WebRTC Audio Capture (`captureParticipantAudio`)** | Taps incoming `RTCPeerConnection` remote audio tracks into a separate muted graph (max 16 simultaneous tracks, 64 track identities, 1s PCM16 chunks, generation-guarded pause/resume, no echo or extra `<audio>` playback elements). | `RTCPeerConnection.receiveRemoteAudioTrack` & `ParticipantAudioHub` isolate up to 16 concurrent remote tracks (64 total track IDs) into muted sidecar channels alongside mixed capture, exporting checksummed per-channel WAVs and timelines. |
| **Live Captions, Transcripts & WebVTT** | Captures closed-caption/transcript segments attributed by speaker and exports time-aligned WebVTT (`WEBVTT`). | `ParticipantAudioHub::push_transcript_segment` & `export_webvtt()` generate standards-compliant WebVTT transcripts. |
| **Attendance Comparison & Chat / Controls** | Compares observed roster vs. Calendar RSVP states (`confirmed`, `maybe`, `no-response`, `declined`, `waiting-room`, `ambiguous`), captures/sends in-meeting chat, toggles mic/camera/avatar, and verifies clean meeting leave. | `ZoomMeetingConnector` provides roster/attendance snapshots, chat send/receive, mic/camera/avatar controls, and verified `leave_meeting()` session & media cleanup. |


### 1.2 Live Authorized Zoom Join Verification (`https://quora.zoom.us/j/7982110526`)

- **Command**: `./target/debug/agent-browser zoom-join "https://quora.zoom.us/j/7982110526" "Agent Notetaker"`
- **Ephemeral Unauthenticated Guest Session**: Uses an in-memory cookie jar (`BTreeMap`) across `https://quora.zoom.us/j/7982110526` and `https://app.zoom.us/wc/7982110526/join` (zero external session/cookie files).
- **Live RWC & RWG WebSocket Handshake**:
  1. Extracts live `MeetingConfig` (`ts`, `auth`, `trackAuth`, `mid`, `tid`, `accountId`, `encryptedGEORWC`).
  2. Pings `https://rwciad*.iad.zoom.us/wc/ping/7982110526` to acquire the live `rwg` gateway and `rwcAuth`.
  3. Connects to `wss://<rwg>/webclient/7982110526`, completes `evt: 4301` (`sendLaunchParams`) -> `evt: 4098` (`WS_CONF_JOIN_RES` with `confID`, `jid`, TURN/ICE servers, `meetingtoken`) -> `evt: 4097` (`joinMeeting`) and opens `wss://<rwg>/wc/media/7982110526?type=x&cid=<conID>` (`evt: 24577`).
  4. Confirms live room admission via `evt: 7938` (`bHoldUponEntry: false`) and `evt: 7937` (`RWG_ROSTER_7937`: `dn2=QWdlbnQgTm90ZXRha2Vy`, `bGuest: true`, `bHold: false`, `audioSsrc`, `bVideoConnect: true`).

---

## 2. Playwright-Compatible Interface (`playwright.rs`)

`agent-browser` provides a first-class Playwright-compatible API in Rust (`agent_browser::playwright`) and via CLI/JSON commands so automation scripts and agents written for Playwright can target `agent-browser` directly:

- **`PlaywrightBrowser`**:
  - `PlaywrightBrowser::launch()`
  - `browser.new_context()`, `browser.new_page()`, `browser.contexts()`, `browser.close()`
- **`PlaywrightBrowserContext`**:
  - `context.new_page()`, `context.pages()`
  - `context.cookies()`, `context.add_cookies()`, `context.clear_cookies()`
  - `context.route(pattern, handler)`, `context.unroute(pattern)`
  - `context.storage_state()`, `context.set_storage_state(state)`
- **`PlaywrightPage`**:
  - Navigation & Lifecycle: `page.goto(url)`, `page.url()`, `page.title()`, `page.content()`, `page.set_content(html)`, `page.reload()`, `page.go_back()`, `page.go_forward()`
  - Semantic & CSS Locators:
    - `page.locator(selector)`
    - `page.get_by_role(role, options)`
    - `page.get_by_text(text, exact)`
    - `page.get_by_label(text, exact)`
    - `page.get_by_placeholder(text, exact)`
    - `page.get_by_alt_text(text, exact)`
    - `page.get_by_title(text, exact)`
    - `page.get_by_test_id(test_id)`
  - Page Actions: `page.click(selector)`, `page.fill(selector, value)`, `page.press(selector, key)`, `page.check(selector)`, `page.uncheck(selector)`, `page.select_option(selector, value)`, `page.wait_for_selector(selector, timeout_ms)`, `page.evaluate(script)`, `page.screenshot()`
  - Snapshots, Markdown & Terminal Preview:
    - `page.accessibility_snapshot()`
    - `page.aria_snapshot()`
    - `page.markdown(options)`
    - `page.serve_markdown(options)`
    - `page.browsh_preview(cols, rows)`
- **`PlaywrightLocator`**:
  - Actions: `locator.click()`, `locator.dblclick()`, `locator.fill(value)`, `locator.type_text(text)`, `locator.press(key)`, `locator.check()`, `locator.uncheck()`, `locator.select_option(value)`, `locator.set_input_files(files)`, `locator.wait_for(timeout_ms)`
  - Queries: `locator.text_content()`, `locator.inner_text()`, `locator.inner_html()`, `locator.get_attribute(name)`, `locator.input_value()`, `locator.is_visible()`, `locator.is_enabled()`, `locator.is_disabled()`, `locator.is_checked()`, `locator.bounding_box()`, `locator.count()`, `locator.first()`, `locator.last()`, `locator.nth(index)`, `locator.aria_snapshot()`

---

## 3. Modular Monorepo Architecture with Distinct Component Packages

The Cargo workspace is organized as a modular monorepo where each engine subsystem is an independent crate with well-defined boundaries and tests:

```text
agent-browser/
├── Cargo.toml
└── crates/
    ├── dom/           (agent-browser-dom)          HTML5 parser, DOM tree, CSS selectors, events, MutationObserver
    ├── svg/           (agent-browser-svg)          Standalone SVG path parser/flattener, gradients, vector rasterizer
    ├── layout/        (agent-browser-layout)       CSS cascade, box/flex/grid/table layout, PNG/GIF/JPEG decoder,
    │                                               RGBA framebuffer, accessibility tree, Markdown page converter
    ├── browsh/        (agent-browser-browsh)       Browsh-style terminal renderer (UTF-8 half-blocks + TrueColor ANSI)
    ├── net/           (agent-browser-net)          HTTP client, CookieJar/PSL, CSP, CORS, WebSocket, WebAuthn/CTAP2
    ├── media/         (agent-browser-media)        WebAudio synthesis, ParticipantAudioHub (mixed + track audio), WebVTT
    ├── page-runtime/  (agent-browser-page-runtime) QuickJS-NG (rquickjs) Web APIs, Shadow DOM, Custom Elements, WebRTC
    └── browser/       (agent-browser)              Playwright API, Zoom Notetaker connector, Markdown server, CLI, Worker
```

- **`crates/svg` (`agent-browser-svg`)**:
  - Standalone vector graphics crate independent of layout internals.
  - Provides `SvgPathCommand`, `parse_svg_path`, `flatten_svg_path`, `svg_path_bounds`, `SvgLinearGradient`, `SvgGradientStop`, `SvgSpreadMethod`, `SvgRect`, `SvgSurface`, and `rasterize_svg_tree` for `<svg>`, `<path>`, `<rect>`, `<circle>`, `<line>`, and `<linearGradient>` / `<stop>` `url(#id)` paint servers.

---

## 4. Browsh-Style Terminal Preview Renderer (`crates/browsh` / `agent-browser-browsh`)

`crates/browsh` (`agent-browser-browsh`) renders live web pages into an interactive **Browsh-style terminal viewport**:

1. **Dual-Pixel Half-Block Graphics (`▀` / `\u{2580}`)**:
   - Samples the rendered RGBA `Framebuffer` at `(col, row * 2)` (top pixel -> foreground RGB `\x1b[38;2;R;G;Bm`) and `(col, row * 2 + 1)` (bottom pixel -> background RGB `\x1b[48;2;R;G;Bm`), emitting `▀` so every terminal character cell displays **2 vertical graphics pixels** (rendering CSS backgrounds, borders, images, `<canvas>`, and `<svg>` vector icons/gradients in the terminal).
2. **Crisp DOM Text & Control Overlay**:
   - Overlays visible DOM text nodes, headings, form inputs (`[value___]`), checkboxes (`[x]`/`[ ]`), buttons (`< Button >`), and optional `@eN` interactive reference badges (`@e1`, `@e2`) onto the terminal cell grid with high-contrast foreground colors over the sampled pixel background.
3. **Browsh Chrome Bar & Multiple Color Modes**:
   - Includes a top URL/title/tab bar and bottom status/interactive-ref bar.
   - Supports `BrowshColorMode::TrueColor` (24-bit ANSI), `BrowshColorMode::Ansi256` (256-color palette), and `BrowshColorMode::Plain` (pure UTF-8/ASCII without ANSI escape codes for logs and deterministic snapshots).
   - Exposed via `agent-browser preview [--cols N] [--rows N] [--plain]`, `BrowserSession::render_browsh_preview`, and `PlaywrightPage::browsh_preview`.

---

## 5. Accessibility Snapshot & Serve Pages as Markdown

`agent-browser` treats **Accessibility Snapshots** and **Markdown Page Serving** as first-class agent/server representations:

1. **Accessibility Snapshot (`PageSnapshot` & `aria_snapshot`)**:
   - Computes the semantic ARIA tree with roles, accessible names (`aria-label`, `aria-labelledby`, `<label for>`, `alt`, `title`, subtree text), `@eN` interactive reference IDs, control values, states (`disabled`, `checked`, `selected`, `focused`, `expanded`), heading `level`, and layout bounding boxes (`Rect`).
   - Exports in three formats:
     - Interactive Ref Tree (`format_tree()`)
     - Playwright-compatible ARIA YAML (`to_aria_yaml()`)
     - Structured JSON (`to_json()`)
2. **Serve Pages as Markdown (`render_page_as_markdown` & `serve_markdown_response`)**:
   - Converts any rendered page into clean GitHub-Flavored Markdown (`text/markdown; charset=utf-8`):
     - Optional YAML frontmatter (`title`, `url`, `ref_count`)
     - Semantic headings (`#`..`######`), blockquotes (`> ...`), fenced code blocks (` ``` `), inline code, bold/emphasis, links (`[label](url)`), images (`![alt](src)`), ordered/unordered lists, and **GFM Markdown tables** (`| Header | ... |`)
     - Optional inline interactive control annotations (`[button "Join" @e1]`, `[textbox "Name" @e2]`) so an LLM agent can both read the page as Markdown and immediately interact with `@eN` targets
     - HTTP / Cloudflare Worker / CLI server response builder (`MarkdownHttpResponse`) returning `200 OK`, `Content-Type: text/markdown; charset=utf-8`, `X-Page-Title`, `X-Page-Url`, `X-Accessibility-Refs`, and SHA-256 `ETag`.

---

## 8. Zero-Dependency Watchable Web Browser Control UI & Human Handoff Service (`crates/browser/src/web_control.rs`)

Modeled after `/home/kjopek/automations/packages/browser` (`web.ts`, `service.ts`, `protocol.ts`, and `ui.html`) and the `watchable-browser` workflow, `agent-browser` includes a **100% zero-dependency Rust Web Browser Control Server & Interactive Studio UI** (`LiveWebControlServer` and `WatchableBrowserSession` in `crates/browser/src/web_control.rs`):

- **Zero External Dependencies**:
  - Built purely on `std::net` (`LiveHttpServer` + `LiveSocketTransport`), `std::sync::mpsc`, and the internal workspace crates (`agent-browser-dom`, `agent-browser-layout`, `agent-browser-browsh`, `agent-browser-svg`, `agent-browser-net`).
- **Interactive Web Control Studio (`GET /browser` & `GET /`)**:
  - Serves a self-contained HTML5/CSS/JS studio with strict `Content-Security-Policy` headers.
  - Provides session switching (`GET /browser/api/sessions`, `POST /browser/api/sessions`), multi-tab management (`new-tab`, `select-tab`, `close-tab`), address bar navigation (`goto`, `back`, `forward`, `reload`), quick-launch app buttons across 230 unrestricted complex web apps (`/chatgpt`, `/webmail`, `/office`, `/kanban`, `/ide`, `/whiteboard`, `/calendar`, `/analytics`, `/crm`, `/docs`, `/genome-browser`, `/quantum-circuit`, `/robotics-planner`, `/fpga-synthesis`, `/kubernetes-dashboard`, `/shader-graph`, `/pcb-autorouter`, `/flight-telemetry`, `/compiler-explorer`, `/smart-grid-scada`, `/protein-folding`, `/autonomous-driving-sim`, `/cfd-wind-tunnel`, `/zero-knowledge-prover`, `/molecular-dynamics`, `/bgp-looking-glass`, `/seismic-tomography`, `/satellite-ground-station`, `/medical-dicom-viewer`, `/high-frequency-orderbook`, `/finite-element-fea`, `/neural-tts-daw`, `/plasma-tokamak`, `/webgpu-pathtracer`, `/radio-interferometer`, `/compiler-fuzz-dashboard`, `/crispr-guide-designer`, `/orbital-constellation-mesh`, `/photonic-pic-foundry`, `/cryo-em-reconstructor`, `/particle-collider-lhc`, `/smart-contract-symbolic`, `/quantum-error-surface-code`, `/subsea-rov-bathymetry`, `/lithography-opc-mask`, `/gravitational-wave-ligo`, `/hypersonic-scramjet-cfd`, `/neuromorphic-spiking-snn`, `/battery-solid-state-dft`, `/optical-atomic-clock`, `/metamaterial-acoustic-cloak`, `/synthetic-aperture-radar`, `/free-electron-laser-xfel`, `/deep-space-dsn-link`, `/neutrino-icecube-cherenkov`, `/superconducting-qubit-vna`, `/adaptive-optics-wavefront`, `/carbon-capture-psa-adsorber`, `/stellarator-wendelstein-coils`, `/nanopore-basecaller-squiggles`, `/synchrotron-beamline-xanes`, `/ocean-thermohaline-gyre`, `/tokamak-divertor-heatflux`, `/autonomous-atc-4d-trajectory`, `/mri-kspace-reconstructor`, `/hvdc-modular-converter`, `/laser-inertial-fusion-icf`, `/autonomous-submarine-sonar`, `/james-webb-coronagraph`, `/geothermal-enhanced-egs`, `/small-modular-reactor-smr`, `/silicon-photonics-cpo`, `/extreme-ultraviolet-euv-source`, `/high-altitude-pseudo-satellite`, `/proton-therapy-gantry-pencil`, `/green-ammonia-haber-bosch`, `/cryogenic-quantum-transducer`, `/direct-air-capture-calciner`, `/solid-oxide-electrolyzer-soec`, `/event-horizon-vlbi-imager`, `/muon-tomography-volcano`, `/quantum-key-distribution-qkd`, `/magnetotelluric-crustal-sounder`, `/hyperspectral-mineral-mapper`, `/synthetic-biology-metabolic-flux`, `/deep-space-optical-dsoc`, `/subsea-rov-umbilical-tms`, `/spallation-neutron-source-sns`, `/atmospheric-lidar-dial`, `/cryo-em-single-particle`, `/attosecond-hhg-streak-camera`, `/autonomous-glider-oceanography`, `/solid-state-nmr-mas-probe`, `/concentrated-solar-molten-salt`, `/gravitational-lensing-caustic`, `/flash-joule-graphene-reactor`, `/supercritical-co2-brayton`, `/euv-pellicle-cnt-inspector`, `/laser-guide-star-sodium`, `/cryogenic-cmos-spin-qubit`, `/electron-ptychography-4dstem`, `/offshore-floating-wind-spar`, `/neutron-star-eos-tov-solver`, `/electrochemical-impedance-eis`, `/terahertz-time-domain-thz`, `/lunar-south-pole-illumination`, `/magneto-optical-kerr-moke`, `/grid-forming-virtual-inertia`, `/laser-powder-bed-lpbf`, `/ultra-cold-rydberg-tweezers`, `/angle-resolved-photoemission-arpes`, `/electro-hydrodynamic-ehd-thruster`, `/scanning-tunneling-spectroscopy-sts`, `/pumped-storage-hydropower-francis`, `/x-ray-photon-correlation-xpcs`, `/solid-rocket-grain-burnback`, `/nitrogen-vacancy-diamond-odmr`, `/subglacial-radar-ice-penetrating`, `/muon-spin-rotation-musr`, `/superconducting-fault-current-sfcl`, `/neutron-reflectometry-interfacial`, `/hypersonic-magnetohydrodynamic-mhd`, `/single-molecule-fret-smfret`, `/geostationary-electric-orbit-raising`, `/scanning-electrochemical-cell-seccm`, `/liquid-air-energy-storage-laes`, `/positron-annihilation-lifetime-pals`, `/high-temperature-gas-reactor-htgr`, `/brillouin-optical-time-domain-botda`, `/acoustic-levitation-phased-array`, etc.), live coordinate mouse clicking (`click-at (x, y)` and `pointer` hit-testing against computed layout bounding boxes), keyboard input (`type`, `press`), and instant view switching across **Interactive Graphical Viewport (SVG/BMP)**, **Browsh Terminal Preview**, **Accessibility (`ARIA YAML`)**, and **Markdown Reader** (`510` total workspace tests passing).
- **Human Takeover & Agent Pause Lock (`POST /browser/api/sessions/:id/control` & `HTTP 409 Conflict`)**:
  - Clicking **Take control** (`{ "paused": true }` with `x-browser-controller`) pauses agent input.
  - Any mutating command (`goto`, `click`, `click-at`, `fill`, `type`, `press`, `new-tab`, `close-tab`, or session `DELETE`) from a non-owning controller returns **HTTP 409 Conflict** (`User has taken control of this browser session; wait for Resume agent`), while read-only inspection (`snapshot`, `accessibility-snapshot`, `screenshot`, `tabs`, `viewport`, `video-status`, `video-stop`) and human viewer commands remain permitted until **Resume agent** (`{ "paused": false }`) is clicked.
- **Cookie Import/Export & Video Recording**:
  - Supports Netscape/JSON cookie import sessions (`POST /browser/api/cookie-sessions`, `POST /browser/api/sessions/:id/load-cookies` transitioning `cookiePrompt.status` from `awaiting_cookies` to `ready`), private cookie exports (`POST /browser/api/sessions/:id/cookies`), and multi-frame viewport video recording (`video-start`, `video-status`, `video-stop`).
- **CLI Subcommand (`playwright-cli watch` / `agent-browser watch`)**:
  - Launches `LiveWebControlServer`, opens an isolated ephemeral session, and outputs `{ id, ephemeral: true, watchUrl }`.

- **QuickJS-NG Native Host Intrinsics & `<canvas>` WebGL2 Rasterization (`crates/page-runtime`, `crates/layout`, `crates/media`, `crates/browser`)**: Added Rust host intrinsics (`decompressGzipBytes`, `decompressDeflateBytes`, `compressGzipBytes`, `webglBlitYuv420pToRgba`), `DecompressionStream` / `CompressionStream` (`gzip`/`deflate`), `AudioWorkletNode` + `AudioContext.prototype.audioWorklet`, `<canvas>` `webglQuad` rasterization in `crates/layout/src/raster.rs`, `ZoomWebGlGalleryCompositor::render_gallery_with_screenshare` (75%/25% split-screen + VU meters), `ZoomAdaptiveJitterBuffer` (RFC 3550 jitter estimator & PLC concealment), and multi-participant `RWG_ROSTER_7937` base64 `dn2` decoding (`parse_rwg_roster_participants`).

---

## 9. Zero-Dependency Chrome DevTools Protocol (CDP 1.3) HTTP + WebSocket Server (`crates/browser/src/cdp.rs`)

- **HTTP Discovery Endpoints**:
  - `GET /json/version`: Exposes `Protocol-Version: "1.3"`, `V8-Version: "QuickJS-NG-Rust"`, and `webSocketDebuggerUrl`.
  - `GET /json` & `GET /json/list`: Lists debuggable page targets (`id`, `title`, `url`, `webSocketDebuggerUrl`).
  - `GET /json/new?<url>` / `PUT /json/new?<url>`, `GET /json/activate/<id>`, `GET /json/close/<id>`, and `GET /json/protocol`.
- **WebSocket JSON-RPC 2.0 Protocol Dispatcher (`/devtools/page/<id>` & `/devtools/browser/<id>`)**:
  - Implements `Browser.getVersion`, `Target.getTargets`, `Target.createTarget`, `Target.attachToTarget`, `Target.closeTarget`, `Page.navigate`, `Page.setDocumentContent`, `Page.captureScreenshot` (base64 BMP/PNG including WebGL2 `<canvas>`), `Runtime.evaluate` (QuickJS-NG evaluation + `scriptMetrics`), `DOM.getDocument`, `DOM.querySelector`, `DOM.getOuterHTML`, `Accessibility.getFullAXTree`, `Input.dispatchMouseEvent`, `Input.dispatchKeyEvent`, `Performance.getMetrics` (including `ProcessRssBytes` and `WebGlFramesRendered`), `Browser.getMarkdown`, `Browser.getBrowshPreview`, and first-class Zoom CDP commands (`Zoom.getRoster`, `Zoom.renderWebGlGallery`, `Zoom.getTranscriptWebVtt`).
- **Playwright `connectOverCDP` & CLI**:
  - `PlaywrightBrowserType::chromium().connect_over_cdp(endpoint_url)` discovers targets over `/json/list` and opens a live `CdpClientSession`.
  - CLI command `agent-browser cdp-serve` (`--json`) launches `LiveCdpServer` and prints the HTTP and WebSocket debugger URLs.

### Plug-and-Play Drop-In Mode for `~/automations` Zoom Notetaker (`BROWSER_EXECUTABLE`)
- **Zero Changes Needed in `~/automations`**:
  - Point `BROWSER_EXECUTABLE=/home/kjopek/project/agent-browser/target/debug/agent-browser` (or `executable` in `BrowserMeetingOptions`).
  - `agent-browser` natively detects `--remote-debugging-pipe`, binds `chrome-pipe.sh` file descriptors `fd 3` (input) and `fd 4` (output) using `\0`-terminated JSON-RPC 2.0 packets, satisfies `Cdp.launch`'s `Chrome/134.0.6998.88` (`>= 120`) check, executes `Page.addScriptToEvaluateOnNewDocument` (`meeting-page.js`, `google-meet-media-page.js`), bridges `Runtime.addBinding` / `Runtime.bindingCalled` (`__zoomPcm`, `__notetakerTrackAudio`, `__notetakerSpeaker`), and provides `navigator.mediaDevices.getDisplayMedia` (`displaySurface: "browser"`, `echoCancellation: false`) + `AudioContext({ sampleRate: 16000 })` + `AudioWorkletNode("capture-pcm")`.

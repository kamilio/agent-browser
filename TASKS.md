# Pending work

Goal: pass upstream Web Platform Tests without performance regressions, and
complete native Zoom notetaker acceptance. Keep the Rust + QuickJS-NG engine
independent of Chromium, Firefox and remote browsers. Preserve the working
Automations deployment while testing candidates.

Current capabilities and the deployed Zoom/Okta integration are documented in
[README.md](README.md). Completed work and earlier measurements remain in Git
history. Keep this file limited to unresolved work and the evidence needed to
close it; remove items when their acceptance gates pass.

## Test and development blockers

- [ ] Fix `suite_24_iframe_postmessage_nested_hit_test_and_locale_conformance`:
  the fixture directly accesses a localhost child from a 127.0.0.1 parent.
  Preserve same-origin enforcement; use messaging for cross-origin interaction
  or a same-origin fixture where direct DOM access is intended.
- [ ] Investigate the load-sensitive failure in
  `advances_timers_animation_frames_and_supports_web_platform_apis`. Its isolated
  rerun passed; establish reliable behavior under the full workspace run.
- [ ] Resolve the reference browser's “No usable sandbox” startup failure so
  candidate builds can complete independent live Zoom media checks.
- [ ] Reconcile the absent historical TypeScript package/native test manifest
  with the development instructions. Preserve the SafeJS behavior reference and
  upstream bug findings; the historical source is available at `8de14cc`.
- [ ] Resolve repository-wide formatting drift and existing Clippy warnings
  without bundling unrelated code changes into feature patches.

## Zoom media acceptance

Live testing is authorized in `https://quora.zoom.us/j/7982110526`.

- [ ] Pass a continuous 30-minute native call under normal scheduling with
  bidirectional received audio and video. Investigate encoder scheduling delays,
  video-input stalls and intermittent receive pauses. Keep the existing timing
  thresholds; CPU affinity experiments have not established a solution.
- [ ] Verify received speech through independent transcription: counting,
  memory/recall after idle, interruption and concurrent video. Compare source
  speech when words are missing so generation and transport failures remain
  distinguishable. Include microphone/camera toggles and recording-storage load.
- [ ] Live-test participant audio receipt/acknowledgement, retry after lost
  replies, decoder replacement and final-tail flushing. Confirm durable capture
  without duplicates or dropped samples, including simultaneous participant bursts.
- [ ] Measure active-call memory for microphone, camera and gallery combinations
  over the endurance run; idle codec-startup measurements do not bound it.
- [ ] Close the notetaker acceptance gate on the final candidate: admission,
  presence, roster/chat, capture/transcription, playback, microphone/avatar,
  receiver-verified departure and process/resource cleanup. Retain fresh
  Zoom/Okta login and refresh checks when authentication code changes.

## Browser compatibility

Recheck these gaps against the candidate being promoted. Several partial fixes
exist on `wpt/deferred-frame-realms`; isolated prototype results do not establish
support in the deployed browser.

- [ ] Finish independent frame execution and navigation, including external and
  module scripts, sandboxed/opaque documents, and cross-origin WindowProxy and
  named-access behavior. Keep cross-origin documents inaccessible.
- [ ] Close child-realm constructor/prototype, adopted-element and custom-element
  registry gaps. Complete parser-time reactions, synchronous `document.write`,
  reentrant construction and document-stream observer ordering.
- [ ] Finish `javascript:` frame/popup execution and string-result document
  replacement, Trusted Types default policies/reporting, and report-only CSP.
- [ ] Close remaining dynamic stylesheet/CSSOM, imported/adopted sheet, nested
  color-function and container-query failures. Verify parsing, computed values,
  layout and paint independently.
- [ ] Finish font shaping and painting and replace approximate bitmap text where
  needed. Verify dynamic font/style changes in both document and worker contexts.
- [ ] Resolve layout gaps in grid/subgrid baselines and intrinsic tracks,
  orthogonal sizing, percentage spacing, margin trimming, collapsed table
  borders, offset parents, absolute flex children and CSS zoom. Include hit
  testing and reference images, not only computed values.
- [ ] Close remaining canvas text, shadows, filters, smoothing, float/wide-gamut
  storage, dashed-stroke hit testing and SVG-path parsing gaps. Run worker and
  reference-image coverage as well as Window assertions.
- [ ] Finish Web Audio automation-rate selection, graph/parameter changes during
  offline suspension, feedback cycles and decoding beyond PCM16 WAV. Verify
  output samples and preserve Zoom PCM continuity.
- [ ] Complete cross-realm stream/structured-clone transfer and shared-memory
  coverage, including worker/service-worker harnesses and WebIDL checks.
- [ ] Close live HTTP revalidation, header-dependent fetch/XHR, streaming upload
  and request-duplex gaps. Fix EUC-JP recovery after a fatal streaming error
  without regressing UTF-8 recovery.
- [ ] Complete rich-text editing, clipboard, undo and collection behavior with
  upstream and WebDriver checks; preserve native input and selection handling.

## Performance and prototype promotion

- [ ] Resolve the shallow scoped-clone slowdown and vertical-grid clipped-baseline
  regressions recorded on `wpt/deferred-frame-realms`. Check the column-reverse
  lanes reference mismatch against the final candidate.
- [ ] Close broader performance gates for frame messaging, missing-property
  lookup, cross-window event dispatch, abort handling, queued request completion
  and markup replacement after custom-element registration. Use paired release
  runs covering ordinary pages, layout, gallery and PCM workloads.
- [ ] Before promoting prototype changes, retain every previously passing
  upstream assertion and reference result, pass adjacent Rust/Zoom/viewport
  checks, and complete independent live Zoom acceptance. Do not replace a
  failed gate with an aggregate pass-count improvement.

## Full-suite and live-site coverage

- [ ] Run the full upstream WPT suite with its required HTTP/HTTPS, worker,
  iframe, WebDriver and reference-rendering support. Missing fixture responses,
  timeouts and pages producing no assertions remain coverage gaps.
- [ ] Verify the status of the previously launched browser campaign before
  starting another. Complete a 24-hour run through the Automations viewer on
  at least 1,000 distinct complex pages, with no failures or native process
  restarts. Keep failing native pages in the corpus.
- [ ] Add application-specific acceptance to the viewer campaign: navigation,
  extraction, forms/search, interaction, screenshots, Back, reconnect and
  sustained resource use. Recheck retail search, map interaction, slow or denied
  navigation and the loader's early script cutoff; shell rendering alone is
  insufficient.
- [ ] Run `cargo test --workspace --locked` on the final integrated candidate
  and close all remaining failures. Keep offline passes separate from live
  website, socket, TTY/PTY, SafeJS and Zoom acceptance results.

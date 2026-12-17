# Pending work

Goal: pass upstream Web Platform Tests without performance regressions, and
preserve native Zoom notetaker acceptance. Keep the Rust + QuickJS-NG engine
independent of Chromium, Firefox and remote browsers. Preserve the working
Automations deployment while testing candidates.

Current capabilities and the deployed Zoom/Okta integration are documented in
[README.md](README.md). Completed work and earlier measurements remain in Git
history. Keep this file limited to unresolved work and the evidence needed to
close it; remove items when their acceptance gates pass.

## Browser compatibility

Recheck these gaps against the candidate being promoted. Several partial fixes
exist on `wpt/deferred-frame-realms` and `wpt/frame-realms-main`; isolated
prototype results do not establish support in the deployed browser.

- [ ] Finish independent frame execution and navigation, including scripts during
  initial parsing, async/deferred and module queues, sandboxed/opaque documents,
  and cross-origin WindowProxy and named-access behavior. Keep cross-origin
  documents inaccessible.
- [ ] Close child-realm constructor/prototype, adopted-element and custom-element
  registry gaps. Before cross-origin execution, finish ownership of Window
  accessors, `fetch`, document methods, inline-style/CSSOM objects and `navigator`;
  these still share parent bindings or expose its constructors/global.
  Complete parser-time reactions, `document.write` during initial parsing,
  reentrant construction and document-stream observer ordering.
- [ ] Finish `javascript:` frame/popup execution and string-result document
  replacement, Trusted Types default policies/reporting, and report-only CSP.
- [ ] Close remaining dynamic stylesheet/CSSOM, imported/adopted sheet, nested
  color-function and container-query failures. Verify parsing, computed values,
  layout and paint independently.
- [ ] Replace document bitmap text with font shaping and painting. Finish webfont
  loading, canvas font units and validation, script segmentation, fallback
  coverage and font-provided baseline tables. Reconcile inherited canvas
  direction with HTML directionality when CSS overrides it; the current inherited
  direction follows computed CSS, matching Chromium's rendering behavior.
  Verify dynamic font/style changes in both document and worker contexts, and
  compare shaped text metrics and rendered pixels with upstream references.
  Reduce the remaining canvas measurement and state overhead before expanding
  font rendering to documents; check repeated and changing text separately.
  Reading all seven bounding/width metrics for 2,000 repeated measurements still
  takes 1.63 → 1.78 ms against the pre-readonly reference (`28ca6b60`), with a
  median paired increase of 0.13 ms. Preserve the readonly interface, immutable
  snapshots and gains for repeated/changing text while removing that remainder.
  Resolving inherited direction in HTML canvases adds a native lookup: nine
  paired release runs against `07acbcb2` measured 2,000 repeated width reads at 1.08 → 1.33 ms
  (+0.26 ms paired), and seven-metric reads at 1.74 → 1.94 ms (+0.21 ms paired).
  Explicit direction also adds 0.07/0.08 ms paired for those workloads. Remove
  these costs while retaining dynamic style/dir changes and direction-aware
  shaping, alignment, cache invalidation and saved-state behavior.
  At `07acbcb2`, nine paired release runs measured 1,000 save/change/restore
  cycles at 0.61 → 0.95 ms against the pre-text-state reference (`2efacea6`,
  which does not restore text state), and 0.90 → 0.94 ms against `7c4bc405`;
  median paired increases are 0.34 and 0.055 ms. Retain text-state restoration, enum validation
  and the shared context accessors while reducing this remaining cost.
- [ ] Resolve layout gaps in grid/subgrid baselines and intrinsic tracks,
  orthogonal sizing, percentage spacing, margin trimming, collapsed table
  borders, offset parents, absolute flex children and CSS zoom. Include hit
  testing and reference images, not only computed values. Vertical-grid overflow
  references still differ in block sizes and outline thickness.
  Verify shadow-slot geometry and paint with upstream reference images;
  direction-value comparisons alone do not establish pixel parity.
- [ ] Close remaining canvas transforms, line styles and compositing state,
  advanced text options, shadows, filters, smoothing, float/wide-gamut storage,
  dashed-stroke hit testing and SVG-path parsing gaps. Run worker and
  reference-image coverage as well as Window assertions.
- [ ] Finish Web Audio automation-rate selection, graph/parameter changes during
  offline suspension, feedback cycles and decoding beyond PCM16 WAV. Verify
  output samples and preserve Zoom PCM continuity.
- [ ] Complete cross-realm stream/structured-clone transfer and shared-memory
  coverage, including worker/service-worker harnesses and WebIDL checks.
- [ ] Close live HTTP revalidation, header-dependent fetch/XHR, streaming upload
  and request-duplex gaps.
- [ ] Complete rich-text editing, clipboard, undo and collection behavior with
  upstream and WebDriver checks; preserve native input and selection handling.

## Performance and prototype promotion

- [ ] Remove the remaining ordinary canvas publication and paint overhead.
  Against `ccce685a`, nine paired release runs measured 100 `drawImage()` calls
  at 640×360 at 7.59 → 7.69 ms (median paired +0.19 ms), and a 640×360 canvas
  PNG screenshot at 2.49 → 2.58 ms (+0.09 ms paired). Preserve actual pixel
  publication, transparent compositing, clipped row copying, immediate HTML
  resizing and transferred offscreen timing. Recheck drawing, readback,
  screenshots, text measurement and ordinary layout together.
- [ ] Resolve the shallow scoped-clone slowdown on `wpt/deferred-frame-realms`.
  Check the column-reverse lanes reference mismatch against the final candidate.
- [ ] Remove the remaining private frame-state creation overhead before
  promotion. Ten paired release CDP runs against the pre-privacy reference
  measured 500 blank frames at 12.72 → 12.98 ms (median paired +0.36 ms).
  Against the preceding prototype, 150 scripted frames measured
  41.83 → 42.18 ms (+0.28 ms paired); resolve this creation increase as well.
  Preserve private frame records and the removal of page-controlled loader,
  node-lookup and markup hooks. Recheck creation, repeated and rotating reads,
  deep nesting and native mutation invalidation together.
- [ ] Remove child CSS interface initialization overhead before promotion.
  Creating 30 frames and reading their computed styles still takes 8.22 ms;
  the pre-isolation reference measured 1.85 ms. Realm creation alone adds about
  2.1 ms per 30 frames, with CSS interface setup accounting for most of the rest.
  Preserve private property-name metadata, each frame's CSS function, object,
  iterator and exception realms, borrowed-method behavior and CSP. Recheck
  ordinary page startup and frame construction as well as first CSS access.
- [ ] Remove the dynamic-CSP fragment scan overhead before promotion. Nine paired
  release runs measured 100 HTML replacements at 26.43 → 26.86 ms; the median
  paired increase was 0.41 ms. Attribute writes and ordinary insertions did not
  regress in the same comparison.
- [ ] Remove the remaining vertical-baseline measurement overhead before
  promotion. Nine paired release runs measured the 60-grid workload at
  6.03 → 6.36 ms after measurement reuse; the median paired increase was 0.47 ms.
- [ ] Remove `wpt/frame-realms-main` construction and shallow-clone overhead
  before integration. Reapplying the prototype to `ea8b275c`, nine paired release
  CDP runs measured 150 scripted frame creations at 6.4 → 14.3 ms,
  500 blank frames at 16.9 → 19.4 ms, and 50,000 shallow clones at 42.6 → 45.6 ms.
  Close the broader gates for frame messaging, missing-property lookup,
  cross-window event dispatch, abort handling, queued request completion and
  markup replacement after custom-element registration. Use paired release
  runs covering ordinary pages, layout, gallery and PCM workloads.
- [ ] Before promoting prototype changes, retain every previously passing
  upstream assertion and reference result, pass adjacent Rust/Zoom/viewport
  checks, and complete independent live Zoom acceptance. Do not replace a
  failed gate with an aggregate pass-count improvement.
- [ ] Restore the remaining prototype Rust failure in iframe messaging and
  nested input (`suite_24`). The corrected fixture passes in Chromium and uses
  loaded cross-origin documents, asynchronous messages, trusted input and
  explicit access-denial checks. The prototype returns a null `contentWindow`
  for the cross-origin child; implement its WindowProxy and execution without
  exposing its document.

## Full-suite and live-site coverage

- [ ] Run the full upstream WPT suite with its required HTTP/HTTPS, worker,
  iframe, WebDriver and reference-rendering support. Missing fixture responses,
  timeouts and pages producing no assertions remain coverage gaps.
- [ ] Complete a 24-hour run through the Automations viewer on
  at least 1,000 distinct complex pages, with no failures or native process
  restarts. Keep failing native pages in the corpus.
- [ ] Add application-specific acceptance to the viewer campaign: navigation,
  extraction, forms/search, interaction, screenshots, Back, reconnect and
  sustained resource use. Recheck retail search, map interaction, slow or denied
  navigation and the loader's early script cutoff; shell rendering alone is
  insufficient.

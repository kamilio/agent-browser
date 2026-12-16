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

- [ ] Finish independent frame execution and navigation, including external and
  module scripts, sandboxed/opaque documents, and cross-origin WindowProxy and
  named-access behavior. Keep cross-origin documents inaccessible.
- [ ] Close child-realm constructor/prototype, adopted-element and custom-element
  registry gaps. Complete parser-time reactions, synchronous `document.write`,
  reentrant construction and document-stream observer ordering.
- [ ] Finish `javascript:` frame/popup execution and string-result document
  replacement, Trusted Types default policies/reporting, and report-only CSP.
  Fix inherited-CSP violation delivery after `document.write`:
  `eval-blocked-in-about-blank-iframe.html` times out on both the unchanged
  prototype and the candidate; Chromium passes the upstream test.
- [ ] Close remaining dynamic stylesheet/CSSOM, imported/adopted sheet, nested
  color-function and container-query failures. Verify parsing, computed values,
  layout and paint independently.
- [ ] Finish font shaping and painting and replace approximate bitmap text where
  needed. Verify dynamic font/style changes in both document and worker contexts.
- [ ] Resolve layout gaps in grid/subgrid baselines and intrinsic tracks,
  orthogonal sizing, percentage spacing, margin trimming, collapsed table
  borders, offset parents, absolute flex children and CSS zoom. Include hit
  testing and reference images, not only computed values. Vertical-grid overflow
  references still differ in block sizes and outline thickness.
- [ ] Close remaining canvas text, shadows, filters, smoothing, float/wide-gamut
  storage, dashed-stroke hit testing and SVG-path parsing gaps. Run worker and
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

- [ ] Resolve the shallow scoped-clone slowdown on `wpt/deferred-frame-realms`.
  Check the column-reverse lanes reference mismatch against the final candidate.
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
- [ ] Restore the prototype's existing Rust failures in bitmap raster/pointer
  events, meeting lifecycle hit coordinates, Browsh half-block rendering, and
  iframe messaging/hit testing (`suite_24`). Each also fails on the unchanged
  `33aeb445` prototype. Verify the fixtures against browser behavior before
  changing expectations; `suite_24` currently reaches into a cross-origin frame.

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

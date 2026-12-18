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
  color-function and container-query failures. In
  `css/css-nesting/nested-declarations-matching.html`, finish top-level specificity,
  nested grouping declarations on pseudo-elements and nested `@scope` rules;
  preserve the other seven assertions, including live nested selector edits.
  Finish indexed inline shorthand expansion, read-only transition aliases,
  remaining rule/list WebIDL and serialization, and computed styles for nodes
  excluded from the flat tree. Close the namespace insertion, constructed/adopted
  sheet application, imported child sheet and frame-realm failures in the focused
  CSSOM sample. Preserve live rule/declaration identities, fetched-sheet edits,
  unchanged DOM text/observer records, stale-rule isolation and detached-rule
  editing. Preserve nested layer/media
  parsing, declaration order and selector specificity. Verify parsing, computed
  values, layout and paint independently.
- [ ] Finish layer rollback across remaining shorthand grammar, including complex
  backgrounds, transition/animation origins and shadow host/slotted/pseudo styles.
  In `css/css-cascade/`, `revert-layer-008.html` now computes 20px but needs the
  transition's 15px; `010` and `011` retain 150px animation widths instead of
  100px. The `004`, `013` and `014` targets remain transparent instead of green;
  `015` still needs placeholder styling. In `006`, block display is corrected
  but text paints beyond the 100px overflow clip (the green region is 111px tall).
  Preserve ordinary/custom rollback,
  shorthand/longhand selection, `all` exceptions, inline/important priority,
  logical side mapping, invalid-substitution handling and native box/border pixels.
  Preserve full-page native matches for `001`, `002`, `003`, `005`, `007`, `009`
  and `012` against the parsed XHTML green-square reference. Do not count the
  blank `004`, `013` and `014` targets as passing against that reference.
- [ ] Finish CSS variable computed-value validation and serialization. Preserve
  the passing basic substitution, cycle, dependency-chain, layer rollback,
  computed-inheritance and invalid-value assertions. Close the four property-name
  failures in `variable-definition.html`, eight registered-property default
  failures in `variable-css-wide-keywords.html`, and 19 remaining assertions in
  `test_variable_legal_values.html`, including invalid substituted colors and
  declaration recovery. Finish EOF URL/token handling and reconcile escaped
  trailing whitespace: native preserves the authored escape while the reference
  returns a replacement character. Preserve edge-comment trimming, escaped
  CSS-wide keywords, empty-value round trips, rejection of malformed balanced
  URLs, UTF-16 CSSOM strings and ordinary comment token boundaries.
  Preserve oversized-value fallbacks, valid large values, cycle membership,
  inherited styles, computed border widths and subsequent edits.
- [ ] Replace document bitmap text with font shaping and painting. Finish webfont
  loading, upstream font grammar/unit coverage, synthetic small caps, stretch,
  oblique angles, script segmentation, fallback coverage and font-provided
  baseline tables. Complete the remaining font/longhand grammar.
  Finish computed font-size/line-height units and math, and fractional-size
  metric differences. Missing families and the default serif still differ from
  the reference browser's font selection.
  Reconcile inherited canvas direction with HTML directionality when CSS
  overrides it; inherited direction currently follows computed CSS, matching
  Chromium's rendering behavior.
  Verify dynamic font/style changes in both document and worker contexts, and
  compare shaped text metrics and rendered pixels with upstream references.
  Close the small remaining repeated-font assignment cost against `806a9054`,
  whose plain property accepts invalid font values: nine paired release runs
  measured 1,000 assignments at 0.254 → 0.265 ms (+0.010 ms paired).
  Preserve assignment-time resolution, invalid-value handling and saved font
  snapshots; continue checking nested/rotating state, cache eviction, changing
  text, context creation and ordinary layout alongside further font changes.
  Before promoting the font-math changes, resolve two measured increases
  against `d0656b48`: nine paired release runs measured 10,000
  save/font-change/restore cycles at 1.901 → 1.993 ms (+0.078 ms paired), and
  10,000 changing-string measurements at 45.541 → 45.840 ms (+0.237 ms paired).
  Preserve comment-aware parsing and unitless line-height calculations.
  Before promoting the CSSOM font changes, resolve the remaining costs against
  `1a783d55`: nine paired release runs measured 1,000 unique font writes at
  5.391 → 5.565 ms (+0.167 ms paired), and 1,000 writes rotating through
  24 complex shorthands (italic, small caps, bold, line height and a family list)
  at 5.855 → 6.485 ms (+0.574 ms paired). The 100-node font-styled layout
  workload measured 0.960 → 0.992 ms (+0.032 ms paired); 10,000 changing-text
  measurements took 45.081 → 45.388 ms (+0.373 ms paired). Preserve the
  passing replacement/removal, variant, priority, readback, cache-independence
  and canvas-pixel fixtures. Repeated, alternating, ordinary cache-evicting and
  mixed style edits must retain their improvements.
  Recheck the small increases from retained pending declarations against
  `d418e738`: nine paired release runs measured 1,000 font reads at
  1.950 → 1.973 ms (+0.036 ms paired), 100 new styled elements at
  1.638 → 1.656 ms (+0.005 ms paired), and 10,000 changing-text measurements
  at 45.865 → 46.471 ms (+0.131 ms paired). Preserve pending-font overrides,
  removal, cloning/importing, attribute invalidation, EOF function handling,
  mutation records and inherited canvas pixels while resolving these costs.
  Recheck the measured increases from variable resolution against `ab274b65`:
  nine paired release CDP runs measured 1,000 rotating complex font writes at
  6.076 → 6.098 ms (+0.009 ms paired), 1,000 mixed font edits with `cssText`
  reads at 100.740 → 100.127 ms (+0.126 ms paired), and 10,000
  save/rotating-font/restore cycles at 15.885 → 16.201 ms (+0.203 ms paired).
  Preserve escaped names, cyclic fallbacks, computed inheritance, token
  boundaries, open-comment font readback and the matching canvas pixels.
- [ ] Resolve layout gaps in grid/subgrid baselines and intrinsic tracks,
  orthogonal sizing, percentage spacing, margin trimming, collapsed table
  borders, offset parents, absolute flex children and CSS zoom. Include hit
  testing and reference images, not only computed values. Vertical-grid overflow
  references still differ in block sizes and outline thickness. Finish default
  paragraph spacing: the XHTML green-square reference positions its box at
  (8, 24), while Chromium positions it at (8, 50). Both paint a 100×100 green
  square; native reftest matches do not establish cross-browser document parity.
  Preserve the 52 matching target-box dimensions, computed sizes and border
  hit tests, and 48 matching full-page box-sizing images. Finish inline-block
  line gaps and button content vertical alignment in the four remaining images.
  Keep content/border-box min/max constraints, flex bases and control defaults.
  Finish layout for zero-scaled content; suppressed boxes currently retain
  declared dimensions instead of resolving their constrained sizes. Complete
  default 300×150 iframe sizing and child-document hit testing.
  Finish border corner color joins and non-solid styles: a 40×30px box with a
  3px red top and 5px blue right border differs from Chromium at 10 corner
  pixels; dotted/dashed/double styles still paint solid rectangles.
  Finish caption inline baselines and remaining anonymous table sizing. A 160×6px
  inline-block inside a 10px caption paints at y=0 instead of Chromium's y=8,
  despite matching table/caption widths. Finish anonymous column boxes, inline
  contexts, nested intrinsic sizing and margin collapsing. Upstream
  `table-row-group-nested-anonymous-001.html` still differs from its reference
  at 341 pixels; `anonymous-table-cell-margin-collapsing.html` differs at
  16,400 pixels (the preceding candidate differed at 10,000). Complete default
  table spacing, row/cell baseline alignment and intrinsic sizing in flex/grid.
  Preserve all 22 independent anonymous-table image, geometry, display and hit
  comparisons, dynamic splitting/merging without DOM mutations, collapsed
  inline whitespace and the 320-level nested-DOM fixture. Retain native reference
  matches for `anonymous-table-ws-001.html`, the three
  `fixup-dynamic-anonymous-inline-table` cases and
  `fixup-dynamic-anonymous-table-001.html`. Preserve caption
  wrapper/grid background separation, computed dimensions, min/max constraints,
  inherited caption-side changes, default block alignment and author overrides,
  viewport transforms and dynamic hit testing.
  Preserve the matching separate-table spans, row groups, RTL columns, cell
  padding and dynamic spacing hit tests. Finish inline whitespace and bidi text
  layout beyond the covered adjacent boxes, indentation and wrapping fixtures.
  Finish textarea resize and scrollbar painting. The appearance fixtures match
  only with `resize:none; overflow:hidden`; default textarea controls still
  differ from Chromium.
  Verify shadow-slot geometry and paint with upstream reference images;
  direction-value comparisons alone do not establish pixel parity.
- [ ] Close remaining canvas transforms, line styles and compositing state,
  advanced text options, shadows, filters, smoothing, float/wide-gamut storage,
  dashed-stroke hit testing and SVG-path parsing gaps. Complete context WebIDL
  descriptors, including `Symbol.toStringTag` and `save`/`restore` enumerability.
  Reconcile canvas `currentColor` with the reference: after a missing color
  variable inherits orange, Chromium reports the computed orange color but
  assigns black to `fillStyle='currentColor'`; native assigns orange.
  Run worker and reference-image coverage as well as Window assertions.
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

- [ ] Resolve the custom-property parsing candidate's width-read increase against
  `ac82a300` before promotion. Eighteen paired release runs at 400×300, with
  100 sibling boxes and one comparison process at a time pinned to the same CPU,
  measured 100 width edits with computed reads at 6.85 → 7.09 ms (median paired
  +0.21 ms; bootstrap 95% interval +0.14 to +0.31 ms). Preserve the custom-property,
  font, cascade and painting regressions, the 124 passing assertions in the
  focused eight-page upstream sample, and fresh login with separate-process
  Hub renewal. The 31 failures in that sample remain open above.

- [ ] Resolve remaining used-size read costs against `80804769` before promotion.
  Nine paired release runs without concurrent builds measured 100 width
  edits with computed reads at 1.154 → 1.244 ms (+0.079 ms paired), and
  100 height edits at 1.153 → 1.243 ms (+0.067 ms). Layout must continue
  supplying constrained used sizes without duplicate style computation.
  Against `bc40f3ba`, recheck 1,000 rotating font writes and ten table screenshots.
  Eighteen paired release runs measured 4.034 → 4.055 ms (+0.045 ms paired)
  and 12.421 → 12.395 ms (+0.099 ms paired), respectively. Paired ranges were
  -0.157 to +0.540 ms and -0.812 to +0.400 ms; both bootstrap 95% intervals for
  the median included zero. These measurements do not establish reproducible increases.
  Unchanged/reused width reads remain faster than `80804769`; ordinary style
  edits, layout, spacing and tables also improved against that baseline.
  Preserve live computed-style views, intrinsic sizing after formatting-context
  changes and paint/hit order after adding or
  removing stacking contexts. Preserve zero-opacity layout, constrained sizes,
  descendant paint suppression and inherited/overridden pointer targeting;
  the independent check matches all 36 opacity images. Retain the box-sizing
  results, sampled WPT assertions, all three viewer checks and fresh Okta login with
  separate-process Hub renewal. The expanded reference check matches all
  60 target geometry/computed-size/hit cases and 56 full-page images; its four
  inline-block line-gap differences remain open.

- [ ] Recheck the small anonymous-table costs against `fcce38bc`. Eighteen paired
  release runs across two campaigns without concurrent builds measured 100 color
  edits at 1.239 → 1.258 ms (median paired +0.012 ms), 100 border edits at
  1.414 → 1.426 ms (+0.012 ms), 100 styled nodes at 1.679 → 1.690 ms
  (+0.017 ms), and 1,000 rotating font writes at 4.633 → 4.638 ms
  (+0.018 ms). Twenty ordinary tables measured 0.872 → 0.870 ms
  (+0.001 ms paired). Width reads, mixed spacing, caption tables and screenshots
  improved in the paired comparison. Differences varied in both directions;
  separate timing variation from reproducible cost before promotion. Preserve
  the independent anonymous-table references and fresh login/renewal results.

- [ ] Recheck the marginal caption-layout costs against `76f82654`. Nine paired
  release runs without concurrent builds/tests measured 100 styled nodes at
  2.258 → 2.262 ms (median paired +0.026 ms), 100 mixed-math indent edits at
  1.431 → 1.446 ms (+0.023 ms), 100 nodes with mixed spacing at
  2.244 → 2.273 ms (+0.035 ms), and 20 tables without captions at
  1.165 → 1.190 ms (+0.022 ms). Border edits measured 1.431 → 1.443 ms
  (+0.002 ms paired); ten screenshots measured 12.438 → 12.430 ms
  (+0.080 ms paired). Color edits, width reads and rotating fonts improved
  in the paired comparison. Separate timing variation from reproducible cost;
  an earlier campaign overlapped an unrelated build and is not an uncontended
  baseline. Preserve the 32 matching independent caption images, geometry,
  computed sizes and hit tests, including constrained children, inherited
  caption side, block alignment, margins and viewport transforms.

- [ ] Recheck the marginal spacing costs against `17433a9e`. Eighteen paired
  release runs across two campaigns without concurrent builds/tests measured
  100 mixed-math indent edits/readbacks at 1.421 → 1.439 ms (median paired
  +0.022 ms), 100 nodes with mixed spacing at 2.228 → 2.287 ms (+0.031 ms),
  and 100 color edits at 1.301 → 1.300 ms (+0.001 ms paired). Separate timing
  variation from reproducible cost. Border edits, styled layout, rotating fonts,
  tables and screenshots improved across the paired runs. Preserve root-relative
  borders/spacing, computed percentage/length math, table gaps, indentation
  geometry, dynamic hit testing and the 16 independent pixel matches.

- [ ] Recheck and resolve the measured login-budget/form-paint increases against
  `a48b4f4e`. Nine paired release runs without concurrent builds/tests measured
  100 color edits at 1.187 → 1.238 ms (+0.037 ms paired), 100 styled nodes at
  2.292 → 2.324 ms (+0.028 ms), 100 border edits at 1.784 → 1.809 ms
  (+0.027 ms), and 1,000 rotating fonts at 5.788 → 5.818 ms (+0.173 ms).
  Ten screenshots measured 12.224 → 12.347 ms (+0.151 ms); styled-control
  screenshots measured 12.714 → 12.768 ms (+0.116 ms), and default-control
  screenshots measured 12.594 → 12.726 ms (+0.139 ms). One hundred unique
  borders measured 2.480 → 2.523 ms (+0.024 ms), and 20 stylesheet replacements
  measured 5.708 → 5.839 ms (+0.076 ms). Twenty ordinary navigations measured
  152.919 → 154.544 ms (+0.025 ms paired); form-heavy navigation measured
  154.987 → 157.680 ms (+0.917 ms paired). Paired navigation differences varied
  from -1.369 to +10.157 ms and -13.148 to +8.756 ms respectively; separate
  timing variation from reproducible cost. Bordered layout improved.
  Preserve the supplied script/timer budgets, fresh Okta login and separate
  Hub renewal, control text and dynamic appearance updates, all 376 passing
  sampled WPT assertions and the 19 matching local reference images.
- [ ] Resolve the remaining border-computation costs against `3a3862ba` before
  promotion. Nine paired release CDP runs at 400×300 measured 100 bordered
  layout nodes at 2.335 → 2.399 ms (+0.064 ms paired), 100 unique functional-color
  borders at 2.384 → 2.480 ms (+0.058 ms paired), and 20 stylesheet replacements
  affecting 100 bordered nodes at 5.606 → 5.737 ms (+0.089 ms paired).
  Build archived baselines in isolated target directories: the shared Cargo
  target reused a newer layout library when archive timestamps were older than
  cached artifacts. Verify baseline behavior before using its measurements.
  Preserve default/hidden widths,
  shorthand priority, invalid-substitution resets, final-font resolution,
  computed shorthand readback and membership, border-box geometry, child offsets
  and pixels. Shared stylesheet components must remain independent of each
  element's variables, font, color, inheritance and later edits.
  Keep case-insensitive border-color keywords, inherited currentColor semantics,
  and final-color changes consistent in computed values and paint. Recheck
  ordinary style edits/layout, rotating and complex fonts, and screenshots
  alongside the remaining bordered-layout costs.
  Against `70fe54c1`, recheck the small increases observed in 18 paired release
  runs after removing layout's computed-style copies: 100 color edits/readbacks
  took 1.169 → 1.194 ms (+0.021 ms paired), 100 border edits/readbacks took
  1.739 → 1.743 ms (+0.003 ms paired), 1,000 rotating font writes took
  5.596 → 5.622 ms (+0.057 ms paired), and ten screenshots took
  11.886 → 11.932 ms (+0.045 ms paired). Bordered layout, unique borders and
  stylesheet replacement improved in this comparison.
- [ ] Resolve remaining costs from XHTML navigation against `f2d2eb1d`.
  Nine paired release CDP runs at a 400×300 viewport measured 1,000 new
  elements with text at 4.987 → 4.992 ms (+0.022 ms paired), and 100 HTML
  DOMParser calls at 0.945 → 0.949 ms (+0.004 ms paired). Keep HTML's borrowed
  content type and direct element-creation path. Styled layout, rotating font
  writes, PNG screenshots and repeated navigation improved in this comparison.
  Preserve XML naming, CDATA styles/scripts, response decoding, reload/history,
  native reference images and the independent Chromium behavior checks.
- [ ] Resolve ordinary-property rollback costs against `047746a8`. Nine paired
  release CDP runs at a 400×300 viewport measured 1,000 rotating complex font
  writes at 6.027 → 6.072 ms (+0.026 ms paired), 100 color-variable updates
  with computed reads at 1.298 → 1.324 ms (+0.023 ms paired), and 100 styled
  layout nodes at 0.933 → 0.941 ms (+0.004 ms paired). Fifty stylesheet
  replacements with computed reads took 2.093 → 2.133 ms (+0.031 ms paired);
  ten PNG screenshots of bordered nodes took 12.907 → 13.018 ms
  (+0.154 ms paired), including reuse of parsed border colors. Preserve
  shorthand/longhand rollback, important/inline ordering, logical sides,
  border-color inheritance and the independent box/pixel fixtures.
- [ ] Resolve the measured layer-rollback/nesting costs against `2ac1e2a9`.
  Nine paired release CDP runs measured 1,000 unique CSS font writes at
  5.314 → 5.426 ms (+0.129 ms paired), 1,000 rotating complex font writes at
  6.006 → 6.167 ms (+0.124 ms paired), and 10,000 changing-text measurements
  at 50.087 → 50.791 ms (+0.392 ms paired). One hundred color-variable
  updates with computed reads took 1.302 → 1.331 ms (+0.024 ms paired);
  100 styled layout nodes took 0.933 → 0.934 ms (+0.007 ms paired), and
  50 stylesheet replacements with computed reads took 2.088 → 2.116 ms
  (+0.031 ms paired). Preserve custom-property layer rollback, inline priority,
  nested-rule ordering/specificity, layout and pixel results while closing
  these costs.
- [ ] Resolve the measured computed-value costs against `dc9c81e7`. Nine paired
  release CDP runs measured 1,000 unique font writes at 5.045 → 5.101 ms
  (+0.055 ms paired), 1,000 rotating complex fonts at 6.042 → 6.105 ms
  (+0.130 ms paired), and 10,000 changing-text measurements at
  64.050 → 64.541 ms (+0.366 ms paired). One hundred color-variable updates
  with computed reads took 1.335 → 1.357 ms (+0.017 ms paired); layout of
  100 nodes with explicit border spacing and text indentation took
  2.214 → 2.324 ms (+0.101 ms paired). Preserve invalid-substitution
  inheritance, token separation, final-font-size unit resolution, color
  serialization and painted pixels while closing these costs.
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

- [ ] Fix Zoom video continuity, including forced channel recovery.
  The latest full normal acceptance passed three video intervals, three restarts
  (204/305/305 ms), photo, participant audio and stored PCM, with maximum frame
  gaps of 415/475 ms and no measured audio gaps.
  A fresh unmodified baseline also failed normal playback and recovery, with
  2,502/1,239 ms gaps during a contended run; contention alone does not locate
  those pauses. Preserve source capture/encode timing alongside native counters.
  Adding 30 ms in each UDP direction still fails recovery. Decoder-boundary
  probes measured output gaps of 1,215/1,406 ms while per-source packet gaps
  stayed below 170 ms, decoder-to-publisher delivery stayed within 11 ms and
  decoder timer lateness stayed below 20 ms. Arriving packets do not prove
  complete, decodable frames. Matching the SDK's desktop platform and receive
  MTU settings did not resolve this slower recovery.
  Replacing only the native transport with an independent Chromium data channel,
  through the same delay relay and native SDK decoder, reproduced gaps of
  1,357/1,442 ms. This points toward the shared SDK recovery path rather than a
  fault unique to the Rust transport; it is not full Chromium receiver acceptance.
  Trace complete-frame reconstruction and retransmission/keyframe feedback
  across fallback before changing decoder or transport behavior.
  Keep per-source decoder-worker output counters separate from publisher frame
  counters. Recovery reports include worker health and codec counters. Packet
  types confirm fallback video traffic, but decoded frames must establish
  continuity. Do not infer loss from unvalidated RTP sequence interpretation;
  the initial interpretation also reported gaps during uninterrupted playback.
  Preserve immediate retry: a two-second delay, unchanged-subscription replay,
  delayed SDK routing until the first native packet, unsubscribe/resubscribe,
  and releasing decoder contexts on fallback all failed and were discarded.
  The actual Zoom client sends incremental subscription updates; preserve that
  behavior. Local channels open when OPEN is queued and keep messages ordered
  until ACK or peer data confirms opening. Recovery must require the current
  attempt's first-packet timestamp, not lifetime counts. Preserve media workers,
  the 15-second reconnect deadline and existing video/audio continuity limits.
- [ ] Resolve the intermittent Zoom source startup stall between capture and
  encoding. With the corrected decoder configuration and delayed transport, the
  first reference participant's SDK capture total rose from 195 to 708 frames,
  while `frameRateInput`, new encoded frames, bytes and packets stayed zero.
  Its canvas continued drawing about 30 fps; native decoding stayed at two
  frames. The second source continued normally. This locates the stalled stage
  but does not establish its cause. Trace encoder state and subscriptions;
  preserve capture reports and the raw frameRateInput field (it can contain
  multi-second totals). Capture reports update intermittently, so identical
  before/after reports do not establish a capture stall. The delayed full run
  failed before restart checks; the normal full run passed. Keep stale/missing
  reference counters distinguishable from native transport and continuity
  failures using the acceptance stage and numeric diagnostics.
- [ ] Resolve intermittent received-audio continuity failures. A normal run
  passed mixed audio, isolated audio and stored PCM with no measured gaps.
  A subsequent CPU-contended run stretched 8.23-second tones to 8.65/8.56
  seconds in the mix and 8.57/8.74 seconds in isolated capture, with a maximum
  60 ms gap. Source wall/audio clocks also diverged. Measure reference capture
  alongside native playout to locate the stretching and dropout; host load alone
  does not classify the cause. A later run with delay applied only to the video
  transport passed mixed/stored audio but reproduced 50 ms isolated dropout and
  160 ms isolated stretching. This does not attribute audio failures to UDP delay.
  Preserve mixed-tone measurement after both trailing markers arrive: a fixed
  delay previously truncated a tone that passed in the complete recording.
  Preserve the limits: at most 200 ms lost audio,
  40 ms interior gaps and 150 ms stretching.
- [ ] Classify the intermittent native Okta worker failure before claiming
  unattended reliability. A three-attempt campaign reproduced worker exit 1
  with `LOGIN_FAILED` after two successful logins and renewals. Instrumented
  attempts also reached the 90-second deadline under CPU contention before the
  shared startup fixes. Local fixtures reproduced early script and timer
  interruption; initialization and polling now honor the supplied timeout.
  Subsequent normal and CPU-contended campaigns have passed fresh login and
  separate-process Hub renewal, but do not classify the original generic failure.
  Continue bounded fresh-login and separate-process Hub renewal checks,
  recording only fixed worker codes and output-shape, identity and expiry
  pass/fail results; never log credential values.
- [ ] Run the full upstream WPT suite with its required HTTP/HTTPS, worker,
  iframe, WebDriver and reference-rendering support. Missing fixture responses,
  timeouts and pages producing no assertions remain coverage gaps. In the
  136-page CSS variables, nesting, border and hit-testing sample, close the
  17 pages without successful harness completion and retain all 470 passing
  assertions. These include every individually matched pass from the previous
  92- and 105-page samples. The incomplete pages still include nested-rule
  parsing/CSSOM, variable animation and transition cases,
  `border-image-width-interpolation-math-functions.html` and
  `elementsFromPoint-iframes.html`. Expanded coverage does not close the earlier
  incomplete pages. Preload static fixture dependencies before comparing results;
  fetching them on first request previously left helpers and a stylesheet missing.
  `css/css-cascade/all-prop-revert-layer.html` now completes with 48/79 passing
  assertions; close the remaining 31 declaration/cascade failures. Preserve all
  199 individually matched passes in the focused 25-case CSSOM/cascade/nesting
  comparison, including the 124 baseline passes and all 114 no-op layer variants.
- [ ] Complete a 24-hour run through the Automations viewer on
  at least 1,000 distinct complex pages, with no failures or native process
  restarts. Keep failing native pages in the corpus.
- [ ] Add application-specific acceptance to the viewer campaign: navigation,
  extraction, forms/search, interaction, screenshots, Back, reconnect and
  sustained resource use. Recheck retail search, map interaction, slow or denied
  navigation and initialization across slow script/timer callbacks. The five
  local slow-initialization fixtures now complete, but the full live-page
  campaign remains open; shell rendering alone is insufficient.
  Preserve the three local viewer checks for JPEG display/interaction, link/form
  navigation and HTTP redirects/response initialization while completing the
  broader campaign.

// Explicit live acceptance in the user-authorized room. Run with Bun and NODE_ENV=test.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { accessSync, constants, mkdirSync, mkdtempSync, readdirSync, readFileSync, readlinkSync, rmSync } from "node:fs";
import { open } from "node:fs/promises";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { installZoomAcceptanceSource } from "./zoom-acceptance-source.mjs";

assert.equal(process.env.NODE_ENV, "test", "Run with NODE_ENV=test to isolate database imports");
assert(process.env.AGENT_BROWSER_TEST_BINARY, "Set AGENT_BROWSER_TEST_BINARY to a separate candidate binary");
const binary = resolve(process.env.AGENT_BROWSER_TEST_BINARY);
accessSync(binary, constants.X_OK);
const automations = resolve(process.env.AUTOMATIONS_REPO ?? resolve(import.meta.dir, "../../../automations"));
const load = (path) => import(pathToFileURL(resolve(automations, path)).href);
const [
  { Cdp },
  { BrowserMeetingDriver },
  { RecordingStore },
  { FileAudioStorage },
  { Database },
  audio,
  video,
  { evalRustJson },
  { renderProbeSource, installWorkerRenderProbe },
] = await Promise.all([
  load("packages/browser/src/cdp.ts"),
  load("packages/zoom-notetaker/src/browser-meeting.ts"),
  load("packages/zoom-notetaker/src/recordings.ts"),
  load("packages/zoom-notetaker/src/audio-storage.ts"),
  load("packages/db/src/sqlite.ts"),
  load("packages/native/src/audio.ts"),
  load("scripts/video-frame-stamp.mjs"),
  load("packages/zoom-notetaker/src/rust-engine.ts"),
  load("scripts/zoom-render-probe.mjs"),
]);
// Fail missing test-codec setup before creating browsers or joining the room.
video.createFrameStampCodec();
const encoderProbe = renderProbeSource({ encoder: true });
const cookieFile = resolve(automations, ".automations/zoom-hub/cookies.json");
accessSync(cookieFile, constants.R_OK);
// Chromium creates Unix sockets under TMPDIR; keep this path short enough for sockaddr_un.
const directory = mkdtempSync(resolve(".zoom-"));
const previousTmp = process.env.TMPDIR;
let db, store;
const abort = new AbortController();
const deadline = setTimeout(() => abort.abort(), 360_000);
const cancel = () => abort.abort();
process.once("SIGINT", cancel);
process.once("SIGTERM", cancel);
const peers = [];
const run = randomUUID().slice(0, 8);
let stage = "setup",
  failure,
  isolated = false;
const report = (event, fields = {}) => console.log(JSON.stringify({ event, ...fields }));
const wait = async (check, milliseconds, label) => {
  const until = Date.now() + milliseconds;
  do {
    abort.signal.throwIfAborted();
    if (await check()) return;
    await Bun.sleep(100);
  } while (Date.now() < until);
  throw Error(label);
};
const send = (peer, method, params = {}) => peer.browser.send(method, params, peer.session);
async function evaluate(peer, expression) {
  const response = await send(peer, "Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
  if (response.exceptionDetails) {
    report("page-command-failed", {
      stage,
      audioProfileUnavailable: String(response.exceptionDetails.exception?.description).includes(
        "Audio profile unavailable",
      ),
    });
    throw Error("Acceptance page command failed");
  }
  return response.result.value;
}
async function join(backend, index) {
  stage = `join-${backend}-${index}`;
  const peer = {
    backend,
    mediaWorkers: new Map(),
    name: `Browser check ${run} ${index}`,
    received: new audio.ReceivedPcmWindow(16000 * 2 * 360),
  };
  peers.push(peer);
  peer.driver = new BrowserMeetingDriver(
    { backend, cookieFile, onPcm: (chunk) => peer.received.push(chunk.pcm) },
    async (executable, options) => {
      stage = `launch-${backend}-${index}`;
      const browser = (peer.browser = await Cdp.launch(backend === "agent-browser" ? binary : executable, {
        ...options,
        ephemeralProfileRoot: `${directory}/profiles`,
      }));
      if (backend === "chromium") {
        const rawSend = browser.send.bind(browser);
        const arming = new Map(),
          sessions = new Map();
        // The launcher also resumes workers. Arm the application breakpoint first.
        browser.send = async (method, params, session, options) => {
          if (method === "Runtime.runIfWaitingForDebugger") await arming.get(sessions.get(session));
          return rawSend(method, params, session, options);
        };
        browser.on("Target.attachedToTarget", ({ targetInfo, sessionId }) => {
          if (targetInfo?.type !== "worker" || !sessionId) return;
          const target = targetInfo.targetId;
          sessions.set(sessionId, target);
          if (peer.mediaWorkers.has(target)) return;
          peer.mediaWorkers.set(target, sessionId);
          const armed = Promise.withResolvers();
          arming.set(target, armed.promise);
          void installWorkerRenderProbe(
            { on: browser.on.bind(browser), send: rawSend },
            sessionId,
            encoderProbe,
            armed.resolve,
          )
            .catch(() => {
              peer.mediaWorkers.delete(target);
              report("encoder-probe-failed", { index });
            })
            .finally(() => {
              armed.resolve();
              arming.delete(target);
            });
        });
        browser.on("Target.detachedFromTarget", ({ sessionId }) => {
          sessions.delete(sessionId);
          for (const [target, session] of peer.mediaWorkers)
            if (session === sessionId) peer.mediaWorkers.delete(target);
        });
      }
      stage = `admit-${backend}-${index}`;
      return {
        on: browser.on.bind(browser),
        close: browser.close.bind(browser),
        async send(method, params = {}, session) {
          if (method === "Page.navigate" && String(params.url).startsWith("https://app.zoom.us/")) {
            peer.session = session;
            if (backend === "chromium") {
              await browser.send(
                "Page.addScriptToEvaluateOnNewDocument",
                {
                  source: `if(location.origin === "https://app.zoom.us") (${installZoomAcceptanceSource.toString()})()`,
                },
                session,
              );
              await browser.send(
                "Target.setAutoAttach",
                {
                  autoAttach: true,
                  waitForDebuggerOnStart: true,
                  flatten: true,
                  filter: [{ type: "worker" }, { exclude: true }],
                },
                session,
              );
            }
          }
          return browser.send(method, params, session);
        },
      };
    },
  );
  peer.connection = await peer.driver.join(
    {
      meeting: "https://quora.zoom.us/j/7982110526",
      displayName: peer.name,
      captureChat: true,
      signal: AbortSignal.any([abort.signal, AbortSignal.timeout(90_000)]),
    },
    () => {},
  );
  report("admitted", { backend, index });
  return peer;
}
async function encoderStats(peer, enable = false) {
  const samples = await Promise.all(
    [...peer.mediaWorkers.entries()].map(async ([target, session]) => {
      const response = await peer.browser.send(
        "Runtime.evaluate",
        {
          expression: `globalThis.__zoomEncoderProbe?.(${enable})`,
          returnByValue: true,
        },
        session,
      );
      assert(!response.exceptionDetails, "Encoder probe snapshot failed");
      return { target, ...response.result.value };
    }),
  );
  if (enable) return;
  const active = samples.filter((sample) => sample.encoder);
  if (active.length !== 1 || Date.now() - active[0].encoder.at >= 5000)
    report("source-encoder-unavailable", {
      encoders: active.length,
      agesMs: active.map((sample) => Date.now() - sample.encoder.at),
    });
  assert.equal(active.length, 1, "Expected one measured reference encoder");
  const sample = active[0];
  assert(Date.now() - sample.encoder.at < 5000, "Stale reference encoder counters");
  return sample;
}
async function click(peer, action) {
  let point = await evaluate(peer, `globalThis.__notetaker.point(${JSON.stringify(action)})`);
  assert(point, `Missing ${action} control`);
  for (let attempt = 0; attempt < 3; attempt++) {
    await send(peer, "Input.dispatchMouseEvent", { type: "mouseMoved", x: point.x, y: point.y });
    const next = await evaluate(peer, `globalThis.__notetaker.point(${JSON.stringify(action)})`);
    assert(next, `Obscured ${action} control`);
    const stable = Math.abs(next.x - point.x) <= 1 && Math.abs(next.y - point.y) <= 1;
    point = next;
    if (stable) break;
    assert(attempt < 2, `Moving ${action} control`);
  }
  for (const type of ["mousePressed", "mouseReleased"])
    await send(peer, "Input.dispatchMouseEvent", {
      type,
      x: point.x,
      y: point.y,
      button: "left",
      buttons: type === "mousePressed" ? 1 : 0,
      clickCount: 1,
    });
}
async function play(peer, frequency, seconds) {
  const encoded = audio.playoutTonePcm(frequency, seconds).toString("base64");
  const receipt = await evaluate(peer, `__zoomAcceptance.play(${JSON.stringify(encoded)})`);
  report("source-tone", { frequency, seconds, wallSeconds: receipt.wallSeconds, audioSeconds: receipt.audioSeconds });
  assert.equal(receipt.samples, 24000 * seconds);
  assert.equal(receipt.state, "running");
}
async function chat(sender, receiver) {
  const text = `Browser acceptance ${randomUUID()}`;
  await sender.connection.chat(text, abort.signal);
  let count = 0,
    first = 0;
  await wait(
    async () => {
      const chat = await receiver.connection.drainChat(abort.signal);
      const matches = chat.messages.filter((message) => message.text === text);
      assert(
        matches.every((message) => message.sender === sender.name),
        "Chat sender name differs from roster",
      );
      count += matches.length;
      assert(count <= 1, "Duplicate chat delivery");
      if (matches.length) first ||= Date.now();
      return chat.status === "available" && count === 1 && Date.now() - first >= 1000;
    },
    15000,
    "Chat was not delivered exactly once",
  );
}
async function participantAudio(native, sources) {
  const owner = randomUUID();
  const command = (op, receipt) =>
    send(native, "Zoom.participantAudio", { owner, op, ...(receipt === undefined ? {} : { receipt }) });
  const channels = new Map();
  const storage = await open(directory, "r");
  const frequencies = [733, 997],
    tails = [1871, 2137],
    seconds = 8.23;
  let batches = 0,
    partial = 0,
    audioFailure;
  async function persist(retry = false) {
    const batch = await command("drain");
    assert(batch.running && !batch.failure && Array.isArray(batch.chunks), "Participant capture failed");
    if (!batch.chunks.length) {
      assert(!retry, "No live participant batch to retry");
      return !!batch.finished;
    }
    if (retry) await Bun.sleep(600);
    assert.deepEqual(await command("drain"), batch, "Drain retry changed pending audio");
    await command("start");
    assert.deepEqual(await command("drain"), batch, "Start retry changed pending audio");
    for (const chunk of batch.chunks) {
      assert(!chunk.warning, "Participant decoder warning");
      assert(typeof chunk.channel === "string" && /^[0-9a-f-]{36}:\d+$/.test(chunk.channel), "Invalid channel");
      assert(
        sources.some((source) => source.name === chunk.displayName),
        "Unexpected audio source",
      );
      let channel = channels.get(chunk.channel);
      if (!channel) channels.set(chunk.channel, (channel = { name: chunk.displayName, next: 0, files: [] }));
      assert.equal(channel.name, chunk.displayName);
      assert.equal(chunk.sequence, channel.next++);
      const pcm = Buffer.from(chunk.data, "base64");
      assert(pcm.length > 0 && pcm.length <= 16000 && pcm.length % 320 === 0, "Invalid PCM block");
      if (pcm.length < 16000) partial++;
      const file = `${directory}/participant-${chunk.channel}-${chunk.sequence}.pcm`;
      const handle = await open(file, "wx", 0o600);
      try {
        await handle.writeFile(pcm);
        await handle.sync();
      } finally {
        await handle.close();
      }
      assert(readFileSync(file).equals(pcm), "Stored participant PCM changed");
      channel.files.push(file);
      channel.tailBytes = pcm.length;
      channel.pageAt = chunk.pageAt;
    }
    await storage.sync();
    assert((await command("ack", batch.receipt)).acknowledged);
    assert((await command("ack", batch.receipt)).acknowledged);
    batches++;
    return false;
  }
  try {
    assert((await command("start")).acknowledged);
    assert((await command("start")).acknowledged);
    await Promise.all(sources.map((source) => play(source, 389, 2)));
    await Bun.sleep(500);
    const start = native.received.mark();
    const results = await Promise.allSettled([
      Promise.all(sources.map((source, i) => play(source, frequencies[i], seconds))),
      persist(true),
    ]);
    for (const result of results) if (result.status === "rejected") throw result.reason;
    const tailResults = await Promise.allSettled([
      Promise.all(sources.map((source, i) => play(source, tails[i], 4))),
      (async () => {
        await Bun.sleep(1000);
        await wait(
          async () => {
            await persist();
            return (
              channels.size === 2 &&
              [...channels.values()].every(
                (channel) =>
                  Number.isFinite(channel.pageAt) &&
                  Date.now() - channel.pageAt >= 100 &&
                  Date.now() - channel.pageAt <= 400,
              )
            );
          },
          2000,
          "No partial-tail interval",
        );
        await command("finish");
      })(),
    ]);
    for (const result of tailResults) if (result.status === "rejected") throw result.reason;
    await wait(() => persist(), 15000, "Participant tail did not flush");
    // Source playback completion does not mean its final PCM has reached the
    // receiver. The existing following tones establish that both source tails
    // arrived before measuring loss; a fixed sleep could truncate valid audio.
    const received = native.received.since(start);
    for (let i = 0; i < 2; i++) {
      assert(audio.toneStats(received, tails[i]).audibleSeconds > 0, "Mixed audio tail marker missing");
      const stats = audio.mixedToneStats(received, frequencies[i], frequencies[1 - i]);
      report("received-audio", { index: i, ...stats });
      try {
        audio.assertContinuousTone(stats, seconds);
      } catch (error) {
        audioFailure ??= error;
      }
    }
    assert.equal(channels.size, 2);
    assert(partial > 0);
    for (let i = 0; i < 2; i++) {
      const owned = [...channels.values()].filter((channel) => channel.name === sources[i].name);
      assert.equal(owned.length, 1);
      assert(owned[0].tailBytes < 16000);
      const pcm = owned[0].files.map((file) => readFileSync(file));
      assert(audio.toneStats([pcm.at(-1)], tails[i]).audibleSeconds > 0);
      const stats = audio.toneStats(pcm, frequencies[i]);
      report("isolated-audio", { index: i, ...stats });
      try {
        audio.assertContinuousTone(stats, seconds);
      } catch (error) {
        audioFailure ??= error;
      }
      assert.equal(audio.toneStats(pcm, frequencies[1 - i]).audibleSeconds, 0);
    }
    if (audioFailure) throw audioFailure;
    report("participant-audio-passed", { sources: 2, batches, partial });
  } finally {
    try {
      await command("stop");
    } finally {
      await storage.close();
    }
  }
}
try {
  mkdirSync(`${directory}/temp`, { mode: 0o700 });
  process.env.TMPDIR = `${directory}/temp`;
  db = new Database(`${directory}/recordings.sqlite`);
  store = new RecordingStore(db, new FileAudioStorage(`${directory}/audio`), Date.now, {
    captureWorker: true,
  });
  const sources = [await join("chromium", 1), await join("chromium", 2)];
  const native = await join("agent-browser", 3);
  stage = "roster";
  let lastRoster;
  await wait(
    async () => {
      const rosters = await Promise.all(peers.map((peer) => peer.connection.listParticipants(abort.signal)));
      const counts = rosters.map((roster) => ({
        complete: roster.coverage === "complete",
        count: roster.participants.length,
        owned: peers.map(
          (peer) => roster.participants.filter((person) => person.displayName === peer.name).length,
        ),
      }));
      if (JSON.stringify(counts) !== lastRoster) {
        lastRoster = JSON.stringify(counts);
        report("roster", { counts });
      }
      return rosters.every(
        (roster) =>
          roster.coverage === "complete" &&
          roster.participants.length === peers.length &&
          peers.every((peer) => roster.participants.some((person) => person.displayName === peer.name)),
      );
    },
    45000,
    "Room must contain exactly the owned test participants",
  );
  isolated = true;
  const nativeRoster = await native.connection.listParticipants(abort.signal);
  for (const source of sources) {
    const participant = nativeRoster.participants.find((person) => person.displayName === source.name);
    source.nodeId = Number(/^user-(\d+)$/.exec(participant?.id)?.[1]);
    assert(
      Number.isSafeInteger(source.nodeId) && source.nodeId > 0,
      "Source missing from native transport roster",
    );
  }
  stage = "recording-start";
  native.capture = await native.connection.record({
    store,
    meetingId: "7982110526",
    occurrenceKey: `acceptance-${run}`,
    audioRetentionDays: 1,
    maxDurationMs: 330_000,
    signal: abort.signal,
    onAudio: () => {},
  });
  stage = "chat";
  await chat(sources[0], native);
  await chat(native, sources[0]);
  report("chat-passed", { directions: 2 });
  stage = "source-setup";
  for (const [index, source] of sources.entries()) {
    stage = `source-audio-profile-${index}`;
    assert(await evaluate(source, "__zoomAcceptance.configureAudio()"));
    stage = `source-unmute-${index}`;
    await click(source, "unmute");
    await wait(async () => !(await evaluate(source, "__notetaker.snapshot()")).muted, 5000, "Microphone stayed muted");
    stage = `source-video-${index}`;
    await click(source, "videoOn");
    let prior;
    await wait(
      async () => {
        const state = await evaluate(source, "__notetaker.snapshot()");
        const media = await evaluate(source, "__zoomAcceptance.snapshot()");
        const current = JSON.stringify({
          muted: state.muted,
          videoOn: state.videoOn,
          audioRequests: media.audioRequests,
          videoRequests: media.videoRequests,
          audioState: media.audioState,
        });
        if (current !== prior) {
          prior = current;
          report("source-controls", { index, ...JSON.parse(current) });
        }
        return !state.muted && state.videoOn;
      },
      5000,
      "Source controls not enabled",
    );
  }
  stage = "received-video";
  const videoStats = async () => {
    const stats = (await send(native, "Zoom.getAudioPlayoutStats")).stats;
    return {
      ...stats?.videoReceive,
      transport: stats?.videoTransport,
      workers: stats?.workerHandoffs?.filter(
        (row) => row.worker === "video-decode" || row.worker === "video-network",
      ),
    };
  };
  let lastVideo;
  await wait(
    async () => {
      const stats = await videoStats();
      const state = JSON.stringify({
        ready: stats?.ready,
        errors: stats?.errors,
        count: stats?.sources?.length,
      });
      if (state !== lastVideo) {
        lastVideo = state;
        report("received-video-state", JSON.parse(state));
      }
      return stats?.sources?.length === 2;
    },
    15000,
    "Two video sources did not arrive",
  );
  await Promise.all(sources.map((peer) => encoderStats(peer, true)));
  for (const fullFrame of [true, false, true]) {
    await Promise.all(sources.map((peer) => evaluate(peer, `__zoomAcceptance.fullFrame = ${fullFrame}`)));
    await Bun.sleep(15000); // Match the previous verifier's camera/decoder warmup.
    const sourceBefore = await Promise.all(
      sources.map((peer) => evaluate(peer, "__zoomAcceptance.snapshot()")),
    );
    stage = "source-encoder-baseline";
    const encoderBefore = await Promise.all(sources.map((peer) => encoderStats(peer)));
    const before = await videoStats(),
      began = Date.now();
    stage = "native-transport-baseline";
    assert.equal(before.transport?.state, "open", "Native video transport did not open");
    assert(before.transport.received > 0 && before.transport.sent > 0, "Native transport has no packets");
    stage = "received-video-continuity";
    report("received-video-baseline", {
      fullFrame,
      ready: before.ready,
      errors: before.errors,
      sources: before.sources.map((s) => ({
        id: s.id,
        frames: s.frames,
        maxGapMs: s.maxGapMs,
        ageMs: Date.now() - s.lastFrameAt,
      })),
    });
    await Bun.sleep(10000);
    const after = await videoStats(),
      ended = Date.now();
    report("received-video-measured", {
      fullFrame,
      ready: after.ready,
      errors: after.errors,
      sources: after.sources.map((s) => ({
        id: s.id,
        frames: s.frames,
        maxGapMs: s.maxGapMs,
        ageMs: Date.now() - s.lastFrameAt,
      })),
    });
    stage = "source-encoder-sample";
    const encoderAfter = await Promise.all(sources.map((peer) => encoderStats(peer)));
    stage = "source-encoder-interval";
    report("source-encoder-counts", {
      fullFrame,
      workers: { before: before.workers, after: after.workers },
      receiveQos: { before: before.qos, after: after.qos },
      decoders: { before: before.decoders, after: after.decoders },
      sources: encoderAfter.map((sample, index) => {
        const start = encoderBefore[index];
        assert.equal(sample.target, start.target, "Reference encoder changed during measurement");
        // The SDK's signed timestamp wraps, and its framesPerSecond field can
        // contain a multi-second total. Use cumulative frames over the actual interval.
        const milliseconds = (sample.encoder.timestamp - start.encoder.timestamp) >>> 0;
        const frames = sample.encoder.framesEncoded - start.encoder.framesEncoded;
        assert(milliseconds > 0 && milliseconds < 15000 && frames >= 0, "Invalid encoder interval");
        const receivedBefore = before.sources.find((source) => source.id === sources[index].nodeId);
        const receivedAfter = after.sources.find((source) => source.id === sources[index].nodeId);
        assert(receivedBefore && receivedAfter, "Source missing from decoder counters");
        const receivedFrames = receivedAfter.frames - receivedBefore.frames;
        return {
          index,
          frames,
          milliseconds,
          fps: (frames * 1000) / milliseconds,
          frameRateInput: sample.encoder.frameRateInput,
          capture: { before: start.capture ?? null, after: sample.capture ?? null },
          receivedFrames,
          receivedFps: (receivedFrames * 1000) / (ended - began),
          width: sample.encoder.frameWidthSent,
          height: sample.encoder.frameHeightSent,
          bytes: sample.encoder.bytesSent - start.encoder.bytesSent,
          packets: sample.encoder.packetsSent - start.encoder.packetsSent,
        };
      }),
    });
    stage = "source-camera-sample";
    const sourceAfter = await Promise.all(
      sources.map((peer) => evaluate(peer, "__zoomAcceptance.snapshot()")),
    );
    report("source-frame-counts", {
      fullFrame,
      frames: sourceAfter.map((state, i) => state.frames - sourceBefore[i].frames),
    });
    stage = "received-video-continuity";
    try {
      video.assertNativeReceivedVideo(before, after, (ended - began) / 1000, ended);
      report("received-video-passed", { fullFrame, sources: 2 });
    } catch (error) {
      failure ??= error;
      report("received-video-failed", { fullFrame });
    }
  }
  for (let attempt = 1; attempt <= 3; attempt++) {
    stage = "native-channel-recovery";
    const recoveryBefore = await videoStats();
    assert.equal(recoveryBefore.transport?.state, "open", "Native transport must be open before recovery");
    stage = "native-channel-child";
    const children = [];
    for (const pid of readdirSync("/proc").filter(name => /^\d+$/.test(name))) {
      try {
        if (readlinkSync(`/proc/${pid}/exe`) !== binary) continue;
        const args = readFileSync(`/proc/${pid}/cmdline`).toString().split("\0");
        if (args[1] !== "--zoom-data-channel") continue;
        // Follow process parents rather than transient Rust/Bun worker threads.
        let parent = Number(pid);
        while (parent > 1 && parent !== native.browser.child.pid) {
          const status = readFileSync(`/proc/${parent}/status`, "utf8");
          parent = Number(status.match(/^PPid:\s+(\d+)/m)?.[1]);
        }
        if (parent === native.browser.child.pid) children.push(Number(pid));
      } catch (error) {
        if (error.code !== "ENOENT" && error.code !== "ESRCH" && error.code !== "EACCES") throw error;
      }
    }
    assert.equal(children.length, 1, "Expected one transport child owned by the candidate");
    const recoveryBegan = Date.now();
    process.kill(children[0], "SIGTERM");
    stage = "native-channel-reconnect";
    let lastRecovery;
    await wait(async () => {
      const stats = await videoStats();
      const state = JSON.stringify([stats.transport, stats.sources.map(source => source.frames)]);
      if (state !== lastRecovery) {
        lastRecovery = state;
        report("native-channel-recovery-state", { attempt, milliseconds: Date.now() - recoveryBegan,
          ...stats.transport,
          sources: stats.sources.map(source => ({
            frames: source.frames - recoveryBefore.sources.find(prior => prior.id === source.id)?.frames,
            ageMs: Date.now() - source.lastFrameAt,
          })),
          sockets: stats.workers.find(row => row.worker === "video-network")?.health.sockets,
        });
      }
      // A late packet from the old child can increase the lifetime counter.
      // firstData resets on every attempt and proves the new channel received.
      return stats.transport?.reconnects === recoveryBefore.transport.reconnects + 1 &&
        stats.transport.state === "open" && Number.isFinite(stats.transport.timing?.firstData) &&
        stats.transport.received > recoveryBefore.transport.received;
    }, 15000, "Native transport did not recover");
    const recoveredMs = Date.now() - recoveryBegan;
    stage = "native-channel-continuity";
    await Bun.sleep(10000);
    const recoveryAfter = await videoStats(), recoveryEnd = Date.now();
    report("native-channel-recovery-measured", {
      attempt,
      milliseconds: recoveredMs,
      seconds: (recoveryEnd - recoveryBegan) / 1000,
      ready: recoveryAfter.ready,
      errors: recoveryAfter.errors,
      transport: recoveryAfter.transport,
      decoders: recoveryAfter.decoders,
      workers: recoveryAfter.workers,
      sources: recoveryAfter.sources.map(source => ({
        frames: source.frames - recoveryBefore.sources.find(prior => prior.id === source.id)?.frames,
        maxGapMs: source.maxGapMs,
        ageMs: recoveryEnd - source.lastFrameAt,
      })),
    });
    assert.deepEqual(recoveryAfter.workers.map(row => row.health.threadId),
      recoveryBefore.workers.map(row => row.health.threadId), "Transport recovery restarted a media worker");
    try {
      video.assertNativeReceivedVideo(recoveryBefore, recoveryAfter, (recoveryEnd - recoveryBegan) / 1000, recoveryEnd);
      report("native-channel-recovered", {
        attempt,
        milliseconds: recoveredMs,
        ...recoveryAfter.transport,
        maxGapMs: recoveryAfter.sources.map(source => source.maxGapMs),
      });
    } catch (error) {
      // Keep the run failed, but still measure later restarts and independent
      // photo, audio and stored-PCM gates, as with ordinary video intervals.
      failure ??= error;
      report("native-channel-continuity-failed", { attempt, workersRetained: true });
    }
  }
  stage = "received-video-photo";
  try {
    const photo = await native.connection.capturePhoto(abort.signal);
    assert.equal(photo.coverage, "complete");
    assert.equal(photo.captured.length, photo.expectedCount);
    assert.equal(photo.missing.length, 0);
    const colors = evalRustJson("meeting_photo_tile_colors", {
      png: Buffer.from(photo.data).toString("base64"),
      count: photo.captured.length,
    });
    for (const source of sources) {
      const index = photo.captured.findIndex((person) => person.displayName === source.name);
      assert(index >= 0 && colors[index] >= 10, "Received camera pixels missing from photo");
    }
    report("received-video-photo-passed", { participants: photo.captured.length });
  } catch (error) {
    failure ??= error;
    report("received-video-photo-failed");
  }
  stage = "participant-audio";
  try {
    await participantAudio(native, sources);
  } catch (error) {
    failure ??= error;
    report("participant-audio-failed");
  }
  stage = "persisted-recording";
  const status = await native.capture.stop();
  report("recording-status", {
    failed: status.failure !== null,
    savedSeconds: status.savedSeconds,
    chunks: status.chunks,
    recorded: store.get(status.recordingId).state === "recorded",
  });
  assert.equal(status.failure, null);
  assert.equal(store.get(status.recordingId).state, "recorded");
  const pcm = Buffer.concat(
    store.chunks(status.recordingId).map((chunk) => Buffer.from(store.read(status.recordingId, chunk.id)).subarray(44)),
  );
  assert(pcm.length > 0);
  assert(pcm.equals(Buffer.concat(native.received.since(0))), "Stored recording differs from received PCM");
  for (const [frequency, other] of [
    [733, 997],
    [997, 733],
  ])
    audio.assertContinuousTone(audio.mixedToneStats([pcm], frequency, other), 8.23);
  report("recording-passed", { savedSeconds: status.savedSeconds });
} catch (error) {
  failure = error;
  // Fixed stage names and known error codes only; browser errors can contain page credentials.
  report("failed", {
    stage,
    kind: error?.name === "AssertionError" ? "assertion" : "operation",
    code: /^[A-Z_0-9]{1,50}$/.test(error?.code ?? "") ? error.code : "UNCLASSIFIED",
  });
} finally {
  for (const peer of peers.toReversed()) {
    try {
      await peer.capture?.stop();
    } catch (error) {
      failure ??= error;
      report("cleanup-failed", { stage: "capture" });
    }
    try {
      await peer.driver?.close();
    } catch (error) {
      failure ??= error;
      report("cleanup-failed", { stage: "browser" });
      try {
        await peer.driver?.forceClose();
      } catch {}
    }
    if (peer.backend === "agent-browser" && isolated) {
      try {
        const until = Date.now() + 15000;
        let departed = false;
        do {
          const roster = await peers[0].connection.listParticipants(AbortSignal.timeout(5000));
          if (
            roster.coverage === "complete" &&
            !roster.participants.some((person) => person.displayName === peer.name)
          ) {
            departed = true;
            break;
          }
          await Bun.sleep(250);
        } while (Date.now() < until);
        assert(departed, "Native participant did not leave");
        report("departure-passed");
      } catch (error) {
        failure ??= error;
        report("cleanup-failed", { stage: "departure" });
      }
    }
    const pid = peer.browser?.child?.pid;
    if (pid) {
      let alive = false;
      try {
        process.kill(pid, 0);
        alive = true;
      } catch (error) {
        if (error.code !== "ESRCH") alive = true;
      }
      if (alive) {
        failure ??= Error("Owned browser survived cleanup");
        report("cleanup-failed", { stage: "process" });
      }
    }
  }
  try {
    await store?.closeCaptureWriter();
  } catch (error) {
    failure ??= error;
    report("cleanup-failed", { stage: "writer" });
  }
  try {
    db?.close();
  } catch (error) {
    failure ??= error;
    report("cleanup-failed", { stage: "database" });
  }
  clearTimeout(deadline);
  process.removeListener("SIGINT", cancel);
  process.removeListener("SIGTERM", cancel);
  if (previousTmp === undefined) delete process.env.TMPDIR;
  else process.env.TMPDIR = previousTmp;
  try {
    rmSync(directory, { recursive: true, force: true });
  } catch (error) {
    failure ??= error;
    report("cleanup-failed", { stage: "files" });
  }
}
report(failure ? "acceptance-failed" : "acceptance-passed");
if (failure) process.exitCode = 1;

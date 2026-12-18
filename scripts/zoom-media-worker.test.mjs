import assert from "node:assert/strict";
import test from "node:test";
import vm from "node:vm";
import { existsSync } from "node:fs";
import { mediaWorkerBootstrap, readVideoQos, readVideoEncoderStats, readVideoDecoderStats, readVideoCaptureStats } from "./zoom-media-worker.mjs";

function transport({ failDiagnostics = false, threadCpu = true, threadPath, url = "wss://example.test/media?type=a" } = {}) {
	const packets = [];
	const diagnostics = [], transfers = [];
	let now = 0, cpu = 0, threadReads = 0;
	const timers = [], timeouts = [];
	const intervals = new Map(); let timerId = 0;
	class Socket extends EventTarget {
		constructor(url) {
			super();
			this.url = url;
			this.readyState = 1;
		}
		send(data) { packets.push(data); }
	}
	const context = vm.createContext({
		WebSocket: Socket,
		self: new EventTarget(),
		setTimeout(callback) { timeouts.push(callback); },
		setInterval(callback, ms) {
			if (ms === 20) timers.push(callback);
			intervals.set(++timerId, callback); return timerId;
		},
		clearInterval(id) { intervals.delete(id); },
		clearTimeout(id) { intervals.delete(id); },
		performance: { now: () => now },
		Date: { now: () => 1000 + now },
		process: {
			threadCpuUsage: threadCpu ? () => ({ user: cpu * 1000, system: 0 }) : undefined,
			getBuiltinModule: threadPath === undefined ? undefined : name => {
				assert.equal(name, "node:fs");
				return { readlinkSync(path) {
					assert.equal(path, "/proc/thread-self"); threadReads++;
					if (threadPath === null) throw Error("procfs unavailable");
					return threadPath;
				} };
			},
		},
		Uint8Array, ArrayBuffer, MessageEvent, URL,
		postMessage(message, ...args) {
			if (failDiagnostics) throw new Error("diagnostics unavailable");
			diagnostics.push(message); transfers.push(args);
		},
	});
	vm.runInContext(mediaWorkerBootstrap, context);
	return { socket: new context.WebSocket(url), packets, diagnostics, transfers,
		postMessage: (message, ...args) => context.postMessage(message, ...args),
		get threadReads() { return threadReads; },
		flushTimeouts() { for (const callback of timeouts.splice(0)) callback(); },
		interval(period, workMs = 0) { return context.setInterval(() => { now += workMs; }, period); },
		fire(id, elapsed) { now += elapsed; intervals.get(id)(); },
		clearInterval(id) { context.clearInterval(id); },
		clearTimeout(id) { context.clearTimeout(id); },
		runTask(ms, cpuMs) { context.setTimeout(() => { now += ms; cpu += cpuMs; }, 0); timeouts.shift()(); },
		advance(ms) { now += ms; for (const callback of timers) callback(); },
		reset() { context.self.dispatchEvent(new MessageEvent("message", { data: { __agentBrowserResetWorkerHealth: true } })); } };
}

test("worker health distinguishes timer stalls, socket gaps, and buffered sends without exposing endpoints", () => {
	const probe = transport(), packet = new Uint8Array(120);
	probe.advance(20);
	probe.socket.send(packet);
	probe.socket.dispatchEvent(new MessageEvent("message", { data: packet }));
	probe.advance(40);
	probe.socket.bufferedAmount = 512;
	probe.socket.send(packet);
	probe.socket.dispatchEvent(new MessageEvent("message", { data: packet }));
	probe.advance(300);
	const health = probe.diagnostics.filter(row => row.__agentBrowserWorkerHealth).at(-1).__agentBrowserWorkerHealth;
	assert.equal(health.maxTimerLateMs, 280);
	assert.equal(health.sockets[0].sent, 2);
	assert.equal(health.sockets[0].received, 2);
	assert.equal(health.sockets[0].sendGapMs, 40);
	assert.equal(health.sockets[0].receiveGapMs, 40);
	assert.equal(health.sockets[0].bufferedBytes, 512);
	assert.equal(JSON.stringify(health).includes("example.test"), false);
	probe.reset();
	probe.socket.send(packet);
	for (let i = 0; i < 15; i++) probe.advance(20);
	const reset = probe.diagnostics.filter(row => row.__agentBrowserWorkerHealth).at(-1).__agentBrowserWorkerHealth;
	assert.equal(reset.maxTimerLateMs, 0);
	assert.equal(reset.sockets[0].sent, 1);
	assert.equal(reset.sockets[0].sendGapMs, 0);
});

test("decoder timing separates per-source output pauses and preserves frame transfers", () => {
	const probe = transport();
	const frame = id => ({ status: 0, video_ssrc: id, data: new Uint8Array(6) });
	const first = frame(1024), transfer = [first.data.buffer];
	probe.postMessage(first, transfer);
	assert.equal(probe.diagnostics.at(-1), first);
	assert.equal(probe.transfers.at(-1)[0], transfer);
	probe.postMessage(frame(2048));
	for (let i = 0; i < 30; i++) { probe.advance(20); probe.postMessage(frame(2048)); }
	probe.postMessage(frame(1024));
	// Audio and decoder control messages are not video output.
	probe.postMessage({ status: 0, data: new Uint8Array(6) });
	probe.postMessage({ status: 203, video_ssrc: 3072, data: new Uint8Array(6) });
	probe.advance(260);
	const health = probe.diagnostics.filter(row => row.__agentBrowserWorkerHealth).at(-1).__agentBrowserWorkerHealth;
	assert.deepEqual(JSON.parse(JSON.stringify(health.decodedVideo)), [
		{ id: 1024, frames: 2, maxGapMs: 600, lastFrameAt: 1600 },
		{ id: 2048, frames: 31, maxGapMs: 20, lastFrameAt: 1600 },
	]);
	assert.equal("data" in health.decodedVideo[0], false);
	probe.reset();
	probe.advance(260);
	assert.equal(probe.diagnostics.at(-1).__agentBrowserWorkerHealth.decodedVideo.length, 0);
	probe.postMessage(frame(1024));
	probe.advance(260);
	const next = probe.diagnostics.at(-1).__agentBrowserWorkerHealth.decodedVideo[0];
	assert.equal(next.frames, 1);
	assert.equal(next.maxGapMs, 0);
});

test("worker scheduling identity is read once and unavailable IDs remain null", () => {
	for (const threadPath of [undefined, null, "12/task/0", "12/task/-1", "12/task/1.5", "12/task/314"]) {
		const probe = transport({ threadPath });
		probe.advance(260); probe.reset(); probe.advance(260);
		for (const row of probe.diagnostics.filter(row => row.__agentBrowserWorkerHealth))
			assert.equal(row.__agentBrowserWorkerHealth.threadId, threadPath === "12/task/314" ? 314 : null);
		assert.equal(probe.threadReads, threadPath === undefined ? 0 : 1);
	}
});

test("a real media worker preserves video transfers and reports its Linux scheduling thread", { skip: process.platform !== "linux" || typeof Bun === "undefined" }, async () => {
	const url = URL.createObjectURL(new Blob([mediaWorkerBootstrap, `
		const frame = new Uint8Array([1, 2, 3, 4, 5, 6]);
		postMessage({ status: 0, video_ssrc: -1024, data: frame }, [frame.buffer]);
		postMessage({ detached: frame.byteLength === 0 });
	`], { type: "application/javascript" }));
	const worker = new Worker(url);
	let timer, frame, detached;
	try {
		const health = await new Promise((resolve, reject) => {
			timer = setTimeout(() => reject(Error("Worker health timed out")), 5000);
			worker.onerror = event => { event.preventDefault(); reject(Error("Worker failed")); };
			worker.onmessage = ({ data }) => {
				if (data.status === 0) frame = data.data;
				if ("detached" in data) detached = data.detached;
				if (data.__agentBrowserWorkerHealth) resolve(data.__agentBrowserWorkerHealth);
			};
		});
		assert.deepEqual([...frame], [1, 2, 3, 4, 5, 6]);
		assert.equal(detached, true);
		assert.equal(health.decodedVideo[0].id, (-1024 >>> 0));
		assert.equal(health.decodedVideo[0].frames, 1);
		assert.ok(Number.isSafeInteger(health.threadId) && health.threadId > 0);
		assert.notEqual(health.threadId, process.pid);
		assert.ok(existsSync(`/proc/self/task/${health.threadId}/schedstat`));
	} finally { clearTimeout(timer); worker.terminate(); URL.revokeObjectURL(url); }
});

test("worker task timing separates elapsed time from CPU work and resets after startup", () => {
	for (const threadCpu of [true, false]) {
		const probe = transport({ threadCpu });
		probe.runTask(120, 7);
		probe.advance(260);
		const health = probe.diagnostics.filter(row => row.__agentBrowserWorkerHealth).at(-1).__agentBrowserWorkerHealth;
		assert.equal(health.longestTask.durationMs, 120);
		assert.equal(health.longestTask.cpuMs, threadCpu ? 7 : null);
		assert.equal(health.longestTask.at, 1120);
		assert.equal(health.maxTimerLateAt, 1380);
		probe.reset();
		for (let i = 0; i < 15; i++) probe.advance(20);
		const reset = probe.diagnostics.filter(row => row.__agentBrowserWorkerHealth).at(-1).__agentBrowserWorkerHealth;
		assert.equal(reset.longestTask, null);
		assert.equal(reset.maxTimerLateAt, null);
	}
});

test("keepalives do not conceal a media delivery pause", () => {
	const probe = transport(), media = new Uint8Array([1, 2, 3]), heartbeat = new Uint8Array([0, 0]);
	const receive = data => probe.socket.dispatchEvent(new MessageEvent("message", { data }));
	receive(media);
	for (let i = 0; i < 30; i++) { probe.advance(20); receive(heartbeat); }
	receive(media);
	for (let i = 0; i < 15; i++) { probe.advance(20); receive(heartbeat); }
	const health = probe.diagnostics.filter(row => row.__agentBrowserWorkerHealth).at(-1).__agentBrowserWorkerHealth;
	assert.equal(health.maxTimerLateMs, 0);
	assert.equal(health.sockets[0].receiveGapMs, 20);
	assert.equal(health.sockets[0].mediaReceived, 2);
	assert.equal(health.sockets[0].receivedKinds[1], 2);
	assert.ok(health.sockets[0].receivedKinds[0] >= 30);
	assert.equal(health.sockets[0].mediaReceiveGapMs, 600);
	assert.equal(health.sockets[0].mediaReceiveGapAt, 1600);
	assert.ok(health.sockets[0].lastMediaReceiveAgeMs >= 180);
	probe.reset();
	for (let i = 0; i < 15; i++) probe.advance(20);
	const reset = probe.diagnostics.filter(row => row.__agentBrowserWorkerHealth).at(-1).__agentBrowserWorkerHealth;
	assert.equal(reset.sockets[0].mediaReceived, 0);
	assert.equal(reset.sockets[0].receivedKinds[1], undefined);
	assert.equal(Object.keys(reset.sockets[0].receivedKinds).length, 0);
	assert.equal(reset.sockets[0].mediaReceiveGapAt, null);
	assert.equal(reset.sockets[0].lastMediaReceiveAgeMs, null);
});

test("audio and keepalive packets continue past the diagnostic sampling boundary", () => {
	const { socket, packets, diagnostics } = transport();
	for (let i = 0; i < 510; i++) {
		const packet = new Uint8Array(i % 50 === 0 ? 8 : 120);
		packet[0] = i & 255;
		socket.send(packet);
		assert.equal(packets[i], packet);
	}
	assert.equal(packets.length, 510);
	assert.ok(diagnostics.some(event => event.data.startsWith("WS_SEND#40 ")));
	assert.ok(diagnostics.some(event => event.data.startsWith("WS_SEND#500 ")));
});

test("a diagnostics failure does not prevent sending media", () => {
	const { socket, packets } = transport({ failDiagnostics: true });
	for (let i = 0; i < 30; i++) socket.send(new Uint8Array(120));
	assert.equal(packets.length, 30);
});

test("video controls reach the codec once without invented subscription replies", () => {
	for (const prefix of ["66000001", "88000000", "1000000001000000", "1000000000000000"]) {
		const probe = transport({ url: "wss://example.test/media?type=v" });
		const payload = new Uint8Array([...Buffer.from(prefix, "hex"), ...new Uint8Array(128).fill(173)]);
		const received = [];
		probe.socket.addEventListener("message", event => received.push(event.data));
		probe.socket.dispatchEvent(new MessageEvent("message", { data: payload }));
		probe.flushTimeouts();
		assert.equal(received[0], payload);
		assert.equal(received.length, 1);
		probe.advance(260);
		const health = probe.diagnostics.filter(row => row.__agentBrowserWorkerHealth).at(-1).__agentBrowserWorkerHealth;
		assert.equal(health.sockets[0].received, 1);
		assert.equal(health.sockets[0].mediaReceived, 1);
		assert.equal(health.sockets[0].receivedKinds[payload[0]], 1);
		assert.equal(Object.keys(health.sockets[0].receivedKinds).length, 1);
		assert.ok(probe.diagnostics.some(row => row.data?.startsWith("WS_RECV#1 ") && row.data.endsWith("kind=" + prefix.slice(0, 8))));
		assert.ok(probe.diagnostics.every(row => !row.data?.includes("adad")));
	}
});

test("a closed media socket is not sent new packets", () => {
	const { socket, packets } = transport();
	socket.readyState = 3;
	socket.send(new Uint8Array(120));
	assert.equal(packets.length, 0);
});

test("third-party worker logs cannot corrupt the binary stdout pipe", () => {
	const stdout = [], stderr = [];
	const context = vm.createContext({
		console: {
			log: (...args) => stdout.push(args), info: (...args) => stdout.push(args),
			debug: (...args) => stdout.push(args), warn: (...args) => stdout.push(args),
			error: (...args) => stderr.push(args),
		},
		self: new EventTarget(), WebSocket: class {}, setTimeout() {}, setInterval() {},
	});
	vm.runInContext(mediaWorkerBootstrap + `\nfor (const method of ['log','info','debug','warn','error']) console[method]('codec initialized');`, context);
	assert.equal(stdout.length, 0);
	assert.equal(stderr.length, 5);
});

test("video QoS accepts only the SDK status and finite numerical counters", () => {
	const data = { width: 640, height: 360, fps: 27, rtt: 30, jitter: 5,
		avg_loss: 0, max_loss: 0, bandwidth: 500, rate: 300 };
	assert.deepEqual(readVideoQos({ status: "VIDEO_QOS_DATA", data: { ...data, token: "private" } }, 123), { at: 123, ...data });
	assert.equal(readVideoQos({ status: 7, data }), undefined);
	for (const value of [NaN, Infinity, -1, "27", null, undefined]) {
		assert.equal(readVideoQos({ status: "VIDEO_QOS_DATA", data: { ...data, fps: value } }), undefined);
	}
});

test("worker cadence distinguishes timer progress from codec work and forgets cleared intervals", () => {
	const probe = transport();
	const timer = probe.interval(33, 4);
	probe.fire(timer, 33); probe.fire(timer, 33); probe.fire(timer, 33);
	probe.advance(260);
	const health = () => probe.diagnostics.filter(row => row.__agentBrowserWorkerHealth).at(-1).__agentBrowserWorkerHealth;
	assert.deepEqual(JSON.parse(JSON.stringify(health().intervals)), [{ periodMs: 33, calls: 3, intervals: 2, elapsedMs: 74, maxGapMs: 37, minGapMs: 37, gapsUnder20Ms: 0, taskMs: 12 }]);
	probe.reset(); probe.fire(timer, 33); probe.advance(260);
	assert.deepEqual(JSON.parse(JSON.stringify(health().intervals)), [{ periodMs: 33, calls: 1, intervals: 0, elapsedMs: 0, maxGapMs: 0, minGapMs: null, gapsUnder20Ms: 0, taskMs: 4 }]);
	probe.fire(timer, 5); probe.advance(260);
	assert.equal(health().intervals[0].minGapMs, 269);
	probe.fire(timer, 5); probe.fire(timer, 5); probe.advance(260);
	assert.equal(health().intervals[0].minGapMs, 9);
	assert.equal(health().intervals[0].gapsUnder20Ms, 1);
	probe.clearInterval(timer); probe.advance(260);
	assert.deepEqual(JSON.parse(JSON.stringify(health().intervals)), []);
	for (let i = 0; i < 100; i++) probe.interval(10 + i);
	probe.advance(260);
	assert.equal(health().intervals.length, 16);
	const other = transport(), sharedId = other.interval(30);
	other.clearTimeout(sharedId); other.advance(260);
	assert.deepEqual(JSON.parse(JSON.stringify(other.diagnostics.at(-1).__agentBrowserWorkerHealth.intervals)), []);
});

test("video encoder counters distinguish input and output without retaining participant identity", () => {
	const data = { timestamp: 1000, roundTripTime: 30, jitter: 2, frameWidthInput: 640,
		frameHeightInput: 360, frameWidthSent: 640, frameHeightSent: 360, frameRateInput: 30,
		framesPerSecond: 27, bytesSent: 120000, packetsSent: 130, totalPacketSendDelay: 2,
		totalEncodeTime: 3, framesEncoded: 27 };
	const envelope = { status: 202, kind: "video", type: "outbound-rtp", nodeId: 123 };
	assert.deepEqual(readVideoEncoderStats({ ...data, ...envelope }, 99), { at: 99, ...data });
	for (const timestamp of [-2147483648, -2044637759, -1, 0, 2147483647])
		assert.deepEqual(readVideoEncoderStats({ ...data, ...envelope, timestamp }, 99), { at: 99, ...data, timestamp });
	for (const timestamp of [NaN, Infinity, -Infinity, "1000", null])
		assert.equal(readVideoEncoderStats({ ...data, ...envelope, timestamp }), undefined);
	assert.equal(readVideoEncoderStats({ ...data, ...envelope, framesEncoded: -1 }), undefined);
	assert.equal(readVideoEncoderStats({ ...data, ...envelope, kind: "audio" }), undefined);
	assert.equal(readVideoEncoderStats({ ...data, ...envelope, totalEncodeTime: Infinity }), undefined);
});

test("SDK capture reports expose only their numeric frame history", () => {
	assert.deepEqual(readVideoCaptureStats({ status: 21, data: "WCL_M,VCAPTURE:1000-94-90-0-3-30|29|31" }, 1001),
		{ at: 1001, reportedAt: 1000, timerCalls: 94, capturedFrames: 90, framesPerSecond: [30,29,31] });
	for (const data of ["WCL_M,VCAPTURE:1000-94-90-0-2-30|29|31", "WCL_M,VCAPTURE:1000-94-90-0-1-private", "WCL_M,VCAPTURE:1000-94-90-0-3-30||31", "other report"])
		assert.equal(readVideoCaptureStats({ status: 21, data }), undefined);
});

test("video decoder counters retain signed timestamps and distinguish sources without payloads", () => {
	const envelope = { status: 203, kind: "video", type: "inbound-rtp", nodeId: 16778242, token: "private" };
	const counters = { timestamp: -2044637759, rtt: 7, jitter: 2, frameWidth: 640, frameHeight: 360,
		framesPerSecond: 27, packetsLost: 3, packetsReceived: 130, framesDecoded: 270 };
	assert.deepEqual(readVideoDecoderStats({ ...envelope, ...counters }, 99), { at: 99, id: 16778240, ssrc: 16778242, ...counters });
	assert.equal(readVideoDecoderStats({ ...envelope, ...counters, nodeId: 16783362 }).id, 16783360);
	assert.deepEqual(readVideoDecoderStats({ ...envelope, ...counters,
		bytesReceived: 120000n, jitterBufferEmittedCount: 270n }, 99),
		{ at: 99, id: 16778240, ssrc: 16778242, ...counters });
	for (const change of [{ status: 202 }, { kind: "audio" }, { type: "outbound-rtp" },
		{ nodeId: 0 }, { nodeId: 1023 }, { nodeId: -1 }, { nodeId: 2**32 }, { nodeId: 0.5 }, { nodeId: "42" },
		{ timestamp: Infinity }, { rtt: NaN }, { framesDecoded: -1 },
		{ packetsReceived: null }, { jitter: undefined }])
		assert.equal(readVideoDecoderStats({ ...envelope, ...counters, ...change }), undefined);
});

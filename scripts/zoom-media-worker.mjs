export const mediaWorkerBootstrap = `
// stdout belongs to the browser's binary media pipe. Codec console output must
// stay on stderr, including log/info/debug captured during WASM initialization.
console.log = console.info = console.debug = console.warn = (...args) => console.error(...args);
self.addEventListener("error", ev => { try { ev.preventDefault(); } catch {} });
const __origST = globalThis.setTimeout, __origCT = globalThis.clearTimeout;
globalThis.setTimeout = (fn, ms, ...args) => __origST(() => __runTimedTask(fn, args), ms);
const __origSI = globalThis.setInterval, __origCI = globalThis.clearInterval;
const __intervalHealth = new Map();
globalThis.setInterval = (fn, ms, ...args) => {
	// Bound diagnostics independently of SDK timer lifetime. Retain only cadence
	// and work duration, never callback names or arguments.
	const row = { periodMs: Number(ms), calls: 0, intervals: 0, elapsedMs: 0, maxGapMs: 0, minGapMs: null, gapsUnder20Ms: 0, taskMs: 0, lastAt: undefined };
	const timer = __origSI(() => {
		const at = __healthClock();
		if (row.lastAt !== undefined) {
			const gap = at - row.lastAt;
			row.intervals++; row.elapsedMs += gap; row.maxGapMs = Math.max(row.maxGapMs, gap);
			row.minGapMs = row.minGapMs === null ? gap : Math.min(row.minGapMs, gap);
			if (gap < 20) row.gapsUnder20Ms++;
		}
		row.lastAt = at; row.calls++;
		__runTimedTask(fn, args);
		row.taskMs += __healthClock() - at;
	}, ms);
	if (__intervalHealth.size < 16 && Number.isFinite(row.periodMs)) __intervalHealth.set(timer, row);
	return timer;
};
globalThis.clearTimeout = timer => { __intervalHealth.delete(timer); return __origCT(timer); };
globalThis.clearInterval = timer => { __intervalHealth.delete(timer); return __origCI(timer); };
// Measure the worker itself, including direct codec/network channels that do
// not pass through the publisher. Never include socket URLs or packet content.
const __healthClock = () => typeof performance === "object" ? performance.now() : Date.now();
// Read once at worker startup. The OS thread ID joins these timings to Linux
// schedstat counters without polling procfs on the media callback path.
const __threadId = (() => {
	try {
		const path = globalThis.process?.getBuiltinModule?.("node:fs")?.readlinkSync("/proc/thread-self");
		const id = Number(path?.split("/").at(-1));
		return Number.isSafeInteger(id) && id > 0 ? id : null;
	} catch { return null; }
})();
const __socketHealth = new Set();
// Measure output where decoding finishes. Publisher counters alone cannot
// distinguish a decoder pause from delayed delivery to the publisher.
const __decodedVideo = new Map();
const __workerPostMessage = globalThis.postMessage;
globalThis.postMessage = function(message, ...args) {
	if (message?.status === 0 && message.data instanceof Uint8Array &&
		Number.isInteger(message.video_ssrc) && (message.video_ssrc >>> 0) !== 0) {
		const id = message.video_ssrc >>> 0, tick = __healthClock();
		let row = __decodedVideo.get(id);
		if (!row) {
			if (__decodedVideo.size >= 64) __decodedVideo.delete(__decodedVideo.keys().next().value);
			row = { id, frames: 0, maxGapMs: 0, lastTick: tick, lastFrameAt: 0 };
			__decodedVideo.set(id, row);
		}
		row.maxGapMs = Math.max(row.maxGapMs, tick - row.lastTick);
		row.frames++; row.lastTick = tick; row.lastFrameAt = Date.now();
	}
	return __workerPostMessage.call(this, message, ...args);
};
let __healthTickAt = __healthClock(), __healthReportAt = __healthTickAt;
let __healthMaxLate = 0, __healthTicks = 0, __healthMaxLateAt = null, __healthLongestTask = null;
const __threadCpu = () => {
	try {
		const usage = globalThis.process?.threadCpuUsage?.();
		return usage ? (usage.user + usage.system) / 1000 : null;
	} catch { return null; }
};
function __runTimedTask(fn, args) {
	const started = __healthClock(), cpu = __threadCpu();
	try { if (typeof fn === "function") fn(...args); } catch {}
	finally {
		const durationMs = __healthClock() - started;
		if (!__healthLongestTask || durationMs > __healthLongestTask.durationMs) {
			const endedCpu = __threadCpu();
			__healthLongestTask = { durationMs, cpuMs: cpu === null || endedCpu === null ? null : endedCpu - cpu, at: Date.now() };
		}
	}
}
self.addEventListener("message", event => {
	if (!event.data?.__agentBrowserResetWorkerHealth) return;
	event.stopImmediatePropagation();
	__healthMaxLate = __healthTicks = 0;
	__healthMaxLateAt = __healthLongestTask = null;
	__healthTickAt = __healthClock();
	__decodedVideo.clear();
	for (const row of __intervalHealth.values()) Object.assign(row,
		{ calls: 0, intervals: 0, elapsedMs: 0, maxGapMs: 0, minGapMs: null, gapsUnder20Ms: 0, taskMs: 0, lastAt: undefined });
	for (const row of __socketHealth) {
		row.sent = row.received = row.sendGapMs = row.receiveGapMs = row.bufferedBytes = 0;
		row.mediaReceived = row.mediaReceiveGapMs = 0;
		row.mediaReceiveGapAt = null;
		row.receivedKinds = {};
		row.lastSent = row.lastReceived = row.lastMediaReceived = undefined;
	}
});
__origSI(() => {
	const now = __healthClock();
	const lateMs = now - __healthTickAt - 20;
	if (lateMs > __healthMaxLate) { __healthMaxLate = lateMs; __healthMaxLateAt = Date.now(); }
	__healthTickAt = now; __healthTicks++;
	if (now - __healthReportAt < 250) return;
	__healthReportAt = now;
	try { postMessage({ __agentBrowserWorkerHealth: {
		at: Date.now(), threadId: __threadId, ticks: __healthTicks, maxTimerLateMs: __healthMaxLate,
		maxTimerLateAt: __healthMaxLateAt, longestTask: __healthLongestTask,
		decodedVideo: [...__decodedVideo.values()].map(({ lastTick, ...row }) => row),
		intervals: [...__intervalHealth.values()].map(({ lastAt, ...row }) => row),
		sockets: [...__socketHealth].slice(0, 4).map(({ lastSent, lastReceived, lastMediaReceived, ...row }) => ({ ...row,
			lastSendAgeMs: lastSent === undefined ? null : now - lastSent,
			lastReceiveAgeMs: lastReceived === undefined ? null : now - lastReceived,
			lastMediaReceiveAgeMs: lastMediaReceived === undefined ? null : now - lastMediaReceived })),
	} }); } catch {}
}, 20);
self.addEventListener("unhandledrejection", ev => { try { ev.preventDefault(); } catch {} });
globalThis.caches = globalThis.caches || {
	open: async () => ({
		keys: async () => [],
		match: async () => undefined,
		put: async () => undefined,
		delete: async () => false,
	}),
	match: async () => undefined,
	has: async () => false,
	delete: async () => false,
	keys: async () => [],
};
const __NativeWS = globalThis.WebSocket;
let __wsSentCount = 0;
let __wsRecvCount = 0;
globalThis.WebSocket = class extends __NativeWS {
	constructor(url, protocols) {
		super(url, {
			headers: {
				Origin: "https://app.zoom.us",
				"User-Agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
			}
		});
		const mode = new URL(url).searchParams.get("mode");
		this.__health = { mode: /^[0-9]{1,2}$/.test(mode || "") ? Number(mode) : null,
			sent: 0, received: 0, sendGapMs: 0, receiveGapMs: 0, bufferedBytes: 0,
			mediaReceived: 0, mediaReceiveGapMs: 0, mediaReceiveGapAt: null, receivedKinds: {} };
		__socketHealth.add(this.__health);
		try { postMessage({ status: 35, data: "WS_MODE=" + new URL(url).searchParams.get("mode") }); } catch {}
		this.addEventListener("close", ev => {
			__socketHealth.delete(this.__health);
			postMessage({ status: 35, data: "WS_CLOSE code=" + ev.code + " reason=" + ev.reason });
		});
		this.addEventListener("error", () => {
			postMessage({ status: 35, data: "WS_ERROR" });
		});
		this.addEventListener("message", ev => {
			const row = this.__health, now = __healthClock();
			row.received++;
			if (row.lastReceived !== undefined) row.receiveGapMs = Math.max(row.receiveGapMs, now - row.lastReceived);
			row.lastReceived = now;
			__wsRecvCount++;
			const len = ev.data?.byteLength ?? ev.data?.length ?? 0;
			const u8 = ev.data instanceof ArrayBuffer ? new Uint8Array(ev.data) : (ev.data instanceof Uint8Array ? ev.data : null);
			// Only the packet type byte, never payload or routing identifiers.
			if (u8?.length) row.receivedKinds[u8[0]] = (row.receivedKinds[u8[0]] || 0) + 1;
			// The SDK echoes packets beginning with zero as keepalives. Those
			// can remain healthy while actual media delivery pauses.
			if (u8?.length && u8[0] !== 0) {
				row.mediaReceived++;
				if (row.lastMediaReceived !== undefined && now - row.lastMediaReceived > row.mediaReceiveGapMs) {
					row.mediaReceiveGapMs = now - row.lastMediaReceived;
					row.mediaReceiveGapAt = Date.now();
				}
				row.lastMediaReceived = now;
			}
			if (__wsRecvCount <= 25 || __wsRecvCount % 50 === 0) {
				const head = u8 ? Array.from(u8.subarray(0, 4)).map(b => b.toString(16).padStart(2, "0")).join("") : "type=" + typeof ev.data;
				postMessage({ status: 35, data: "WS_RECV#" + __wsRecvCount + " len=" + len + " kind=" + head });
			}
		});
	}
	send(data) {
		if (this.readyState !== 1) return;
		// Diagnostics must never stop media packets or keepalive replies.
		const result = super.send(data);
		try {
			const row = this.__health, now = __healthClock();
			row.sent++;
			if (row.lastSent !== undefined) row.sendGapMs = Math.max(row.sendGapMs, now - row.lastSent);
			row.lastSent = now;
			row.bufferedBytes = Math.max(row.bufferedBytes, Number(this.bufferedAmount) || 0);
			__wsSentCount++;
			const len = data?.byteLength ?? data?.length ?? 0;
			if (__wsSentCount <= 25 || __wsSentCount % 250 === 0 || (String(this.url).includes("type=a") && len > 92 && __wsSentCount % 20 === 0)) {
				const u8 = data instanceof ArrayBuffer ? new Uint8Array(data) : (ArrayBuffer.isView(data) ? new Uint8Array(data.buffer, data.byteOffset, data.byteLength) : null);
				const head = u8 ? Array.from(u8.subarray(0, 4)).map(b => b.toString(16).padStart(2, "0")).join("") : "";
				postMessage({ status: 35, data: "WS_SEND#" + __wsSentCount + " len=" + len + " kind=" + head.slice(0, 8) });
			}
		} catch {}
		return result;
	}
};
`;

/** The SDK monitor-panel message contains codec QoS, not camera input cadence.
 * Keep only the documented numerical fields; arbitrary SDK content is private. */
export function readVideoQos(message, now = Date.now()) {
	if (message?.status !== "VIDEO_QOS_DATA" || !message.data) return undefined;
	const result = { at: now };
	for (const field of ["width", "height", "fps", "rtt", "jitter", "avg_loss", "max_loss", "bandwidth", "rate"]) {
		const value = message.data[field];
		if (typeof value !== "number" || !Number.isFinite(value) || value < 0) return undefined;
		result[field] = value;
	}
	return result;
}

/** Standard RTP-style codec counters exposed by the SDK statistics command. */
export function readVideoEncoderStats(message, now = Date.now()) {
	if (message?.status !== 202 || message.kind !== "video" || message.type !== "outbound-rtp") return undefined;
	const result = { at: now };
	for (const field of ["timestamp", "roundTripTime", "jitter", "frameWidthInput", "frameHeightInput",
		"frameWidthSent", "frameHeightSent", "frameRateInput", "framesPerSecond", "bytesSent",
		"packetsSent", "totalPacketSendDelay", "totalEncodeTime", "framesEncoded"]) {
		// SDK timestamps can be signed 32-bit milliseconds; counters remain nonnegative.
		const value = message[field];
		if (typeof value !== "number" || !Number.isFinite(value) || (field !== "timestamp" && value < 0)) return undefined;
		result[field] = value;
	}
	return result;
}

/** Per-source decoder totals separate transport/codec progress from painted frames. */
export function readVideoDecoderStats(message, now = Date.now()) {
	if (message?.status !== 203 || message.kind !== "video" || message.type !== "inbound-rtp" ||
		!Number.isInteger(message.nodeId) || message.nodeId < 1024 || message.nodeId > 0xffffffff) return undefined;
	// Decoder reports use a stream SSRC; roster and painted frames use its participant ID.
	const result = { at: now, id: (message.nodeId & ~1023) >>> 0, ssrc: message.nodeId };
	for (const field of ["timestamp", "rtt", "jitter", "frameWidth", "frameHeight", "framesPerSecond",
		"packetsLost", "packetsReceived", "framesDecoded"]) {
		const value = message[field];
		if (typeof value !== "number" || !Number.isFinite(value) ||
			(value < 0 && field !== "timestamp")) return undefined;
		result[field] = value;
	}
	return result;
}

/** The SDK capture report precedes its native encoder's frame filtering. */
export function readVideoCaptureStats(message, now = Date.now()) {
	if (message?.status !== 21 || typeof message.data !== "string" || message.data.length > 1024) return undefined;
	const match = /^WCL_M,VCAPTURE:(\d+)-(\d+)-(\d+)-(\d+)-(\d+)-((?:\d+(?:\|\d+)*)?)$/.exec(message.data);
	if (!match) return undefined;
	const fields = match.slice(1, 6).map(Number);
	const history = match[6] ? match[6].split("|").map(Number) : [];
	if (history.length !== fields[4] || history.length > 120 || ![...fields, ...history].every(Number.isSafeInteger)) return undefined;
	return { at: now, reportedAt: fields[0], timerCalls: fields[1], capturedFrames: fields[2], framesPerSecond: history };
}

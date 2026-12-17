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
	for (const row of __intervalHealth.values()) Object.assign(row,
		{ calls: 0, intervals: 0, elapsedMs: 0, maxGapMs: 0, minGapMs: null, gapsUnder20Ms: 0, taskMs: 0, lastAt: undefined });
	for (const row of __socketHealth) {
		row.sent = row.received = row.sendGapMs = row.receiveGapMs = row.bufferedBytes = 0;
		row.mediaReceived = row.mediaReceiveGapMs = 0;
		row.mediaReceiveGapAt = null;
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
			mediaReceived: 0, mediaReceiveGapMs: 0, mediaReceiveGapAt: null };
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
			// Control recognition needs at most eight bytes; avoid formatting the
			// media payload on every packet merely to report a four-byte kind.
			const head = u8 ? Array.from(u8.subarray(0, 8)).map(b => b.toString(16).padStart(2, "0")).join("") : "type=" + typeof ev.data;
			if (__wsRecvCount <= 25 || __wsRecvCount % 50 === 0) {
				postMessage({ status: 35, data: "WS_RECV#" + __wsRecvCount + " len=" + len + " kind=" + head.slice(0, 8) });
			}
			if (String(url).includes("type=v") && (head.startsWith("66000001") || head.startsWith("88000000") || head.startsWith("1000000001000000"))) {
				const hexToBuf = h => {
					const arr = new Uint8Array(h.length / 2);
					for (let i = 0; i < arr.length; i++) arr[i] = parseInt(h.slice(i * 2, i * 2 + 2), 16);
					return arr.buffer;
				};
				const synthFrames = [
					"1a00000001000000",
					"1b00000000000000",
					"0f0000000000000004000000",
					"10000000000000000000010000000000",
					"10000000000000000400010000000000",
				];
				__origST(() => {
					for (const hex of synthFrames) {
						try { this.dispatchEvent(new MessageEvent("message", { data: hexToBuf(hex) })); } catch {}
					}
					postMessage({ status: 35, data: "SYNTH_VIDEO_SUB_GRANTED" });
				}, 60);
				if (!this.__videoSubInjected) {
					this.__videoSubInjected = true;
					__origSI(() => {
						try {
							if (this.readyState === 1) {
								for (const hex of synthFrames) {
									this.dispatchEvent(new MessageEvent("message", { data: hexToBuf(hex) }));
								}
							}
						} catch {}
					}, 1500);
				}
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

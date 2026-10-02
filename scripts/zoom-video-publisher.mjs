import { existsSync, mkdirSync, readFileSync, writeFileSync, appendFileSync, renameSync } from "node:fs";
import { resolve } from "node:path";

const CDN_BASE = "https://st1.zoom.us/web-media/ufb8n9u";
const CACHE_DIR = resolve(import.meta.dir, "../tmp/zoom-media-cache");
const LOG_PATH = "/tmp/zoom-video-publisher.log";

function log(msg) {
	try {
		appendFileSync(LOG_PATH, `[${new Date().toISOString()}] ${msg}\n`);
	} catch {}
}

function parseArgs(argv) {
	const out = {};
	for (let i = 0; i < argv.length; i++) {
		const arg = argv[i];
		if (arg.startsWith("--")) {
			const key = arg.slice(2);
			const val = argv[i + 1] !== undefined && !argv[i + 1].startsWith("--") ? argv[++i] : "true";
			out[key] = val;
		}
	}
	return out;
}

function decodeBase64Flexible(str) {
	if (!str) return new Uint8Array(0);
	const normalized = str.replace(/-/g, "+").replace(/_/g, "/").replace(/\./g, "=");
	const pad = normalized.length % 4 === 0 ? "" : "=".repeat(4 - (normalized.length % 4));
	return new Uint8Array(Buffer.from(normalized + pad, "base64"));
}


function decodeZoomName(str) {
	if (!str) return "";
	try {
		const normalized = str.replace(/-/g, "+").replace(/_/g, "/").replace(/\./g, "=");
		const pad = normalized.length % 4 === 0 ? "" : "=".repeat(4 - (normalized.length % 4));
		return Buffer.from(normalized + pad, "base64").toString("utf8");
	} catch {
		return str;
	}
}

async function deriveZoomChatKey(encryptKeyBytes, zoomIdBytes) {
	const data = new Uint8Array(zoomIdBytes.length + 4);
	data.set(zoomIdBytes, 0);
	new DataView(data.buffer).setUint32(zoomIdBytes.length, 10, true);
	const hmacKey = await crypto.subtle.importKey("raw", encryptKeyBytes, { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
	const derivedRaw = await crypto.subtle.sign("HMAC", hmacKey, data);
	return crypto.subtle.importKey("raw", derivedRaw, "AES-GCM", false, ["encrypt", "decrypt"]);
}

async function encryptZoomChat(plainText, encryptKeyBytes, zoomIdBytes) {
	const key = await deriveZoomChatKey(encryptKeyBytes, zoomIdBytes);
	const iv = crypto.getRandomValues(new Uint8Array(12));
	const plainBytes = new TextEncoder().encode(plainText);
	const encryptedBuf = new Uint8Array(
		await crypto.subtle.encrypt({ name: "AES-GCM", iv, additionalData: new Uint8Array(0), tagLength: 128 }, key, plainBytes),
	);
	const cipherLen = encryptedBuf.length - 16;
	const out = new Uint8Array(1 + 12 + 2 + 4 + encryptedBuf.length);
	const dv = new DataView(out.buffer);
	dv.setUint8(0, 12);
	out.set(iv, 1);
	dv.setUint16(13, 0, true);
	dv.setUint32(15, cipherLen, true);
	out.set(encryptedBuf, 19);
	return Buffer.from(out).toString("base64");
}

async function decryptZoomChat(b64Text, encryptKeyBytes, senderZoomIdBytes) {
	const raw = decodeBase64Flexible(b64Text);
	if (raw.length < 35) return b64Text;
	const dv = new DataView(raw.buffer, raw.byteOffset, raw.byteLength);
	const ivLen = dv.getUint8(0);
	const iv = raw.subarray(1, 1 + ivLen);
	const aadLen = dv.getUint16(1 + ivLen, true);
	const cipherLen = dv.getUint32(3 + ivLen, true);
	const aad = raw.subarray(7 + ivLen, 7 + ivLen + aadLen);
	const cipherAndTag = raw.subarray(7 + ivLen + aadLen, 7 + ivLen + aadLen + cipherLen + 16);
	const key = await deriveZoomChatKey(encryptKeyBytes, senderZoomIdBytes);
	const plainBuf = await crypto.subtle.decrypt({ name: "AES-GCM", iv, additionalData: aad, tagLength: 128 }, key, cipherAndTag);
	return new TextDecoder().decode(plainBuf);
}

const speechFloat32Chunks = [];
let isSpeakingNow = false;

function loadOpenAiKey() {
	if (process.env.OPENAI_API_KEY) return process.env.OPENAI_API_KEY;
	try {
		const proc = Bun.spawnSync(["pass", "show", "configs/env/OPENAI_API_KEY"]);
		const key = proc.stdout.toString("utf8").trim();
		if (key) return key;
	} catch {}
	return "";
}

async function speakTextInZoom(text) {
	if (!existsSync("/tmp/zoom-rwg-live-voice-enabled")) {
		speechFloat32Chunks.length = 0;
		return;
	}
	try {
		const apiKey = loadOpenAiKey();
		if (!apiKey) {
			log("[speech] no OPENAI_API_KEY found, using synthesized chime");
			for (let f = 0; f < 80; f++) {
				const chunk = new Float32Array(480);
				const freq = f < 40 ? 440 : 554.37;
				for (let i = 0; i < 480; i++) {
					chunk[i] = Math.sin(((f * 480 + i) / 48000) * 2 * Math.PI * freq) * 0.25;
				}
				speechFloat32Chunks.push(chunk);
			}
			return;
		}
		const res = await fetch("https://api.openai.com/v1/audio/speech", {
			method: "POST",
			headers: {
				Authorization: `Bearer ${apiKey}`,
				"Content-Type": "application/json",
			},
			body: JSON.stringify({
				model: "gpt-4o-mini-tts",
				voice: "alloy",
				input: text,
				response_format: "pcm",
			}),
		});
		if (!res.ok) throw new Error(`TTS HTTP ${res.status}`);
		const pcm24k = new Int16Array(await res.arrayBuffer());
		const float48k = new Float32Array(pcm24k.length * 2);
		for (let i = 0; i < pcm24k.length; i++) {
			const s = pcm24k[i] / 32768;
			const next = i + 1 < pcm24k.length ? pcm24k[i + 1] / 32768 : s;
			float48k[i * 2] = s;
			float48k[i * 2 + 1] = (s + next) * 0.5;
		}
		for (let offset = 0; offset + 480 <= float48k.length; offset += 480) {
			speechFloat32Chunks.push(float48k.subarray(offset, offset + 480));
		}
		log(`[speech] queued ${pcm24k.byteLength} bytes of 24kHz PCM (${speechFloat32Chunks.length} 10ms frames) for: "${text}"`);
	} catch (err) {
		log(`[speech] error: ${err?.message || err}`);
	}
}

async function ensureAsset(filename) {
	mkdirSync(CACHE_DIR, { recursive: true });
	const fullPath = resolve(CACHE_DIR, filename);
	if (existsSync(fullPath)) {
		return readFileSync(fullPath);
	}
	const res = await fetch(`${CDN_BASE}/${filename}`);
	if (!res.ok) throw new Error(`Failed to fetch ${filename}: ${res.status}`);
	const buf = Buffer.from(await res.arrayBuffer());
	writeFileSync(fullPath, buf);
	return buf;
}

const WIDTH = 640;
const HEIGHT = 360;
const baseTemplate = new Uint8Array(WIDTH * HEIGHT * 4);

function setPixel(buf, x, y, r, g, b, a = 255) {
	if (x < 0 || x >= WIDTH || y < 0 || y >= HEIGHT) return;
	const idx = (y * WIDTH + x) * 4;
	buf[idx] = r;
	buf[idx + 1] = g;
	buf[idx + 2] = b;
	buf[idx + 3] = a;
}

function fillRect(buf, x0, y0, w, h, r, g, b) {
	for (let y = y0; y < y0 + h; y++) {
		for (let x = x0; x < x0 + w; x++) {
			setPixel(buf, x, y, r, g, b);
		}
	}
}

function fillCircle(buf, cx, cy, radius, r, g, b) {
	const r2 = radius * radius;
	for (let dy = -radius; dy <= radius; dy++) {
		for (let dx = -radius; dx <= radius; dx++) {
			if (dx * dx + dy * dy <= r2) {
				setPixel(buf, cx + dx, cy + dy, r, g, b);
			}
		}
	}
}

const FONT_5X7 = {
	P: ["11110", "10001", "10001", "11110", "10000", "10000", "10000"],
	O: ["01110", "10001", "10001", "10001", "10001", "10001", "01110"],
	E: ["11111", "10000", "10000", "11110", "10000", "10000", "11111"],
	T: ["11111", "00100", "00100", "00100", "00100", "00100", "00100"],
	A: ["01110", "10001", "10001", "11111", "10001", "10001", "10001"],
	M: ["10001", "11011", "10101", "10101", "10001", "10001", "10001"],
	B: ["11110", "10001", "10001", "11110", "10001", "10001", "11110"],
	L: ["10000", "10000", "10000", "10000", "10000", "10000", "11111"],
	I: ["11111", "00100", "00100", "00100", "00100", "00100", "11111"],
	V: ["10001", "10001", "10001", "10001", "10001", "01010", "00100"],
	" ": ["00000", "00000", "00000", "00000", "00000", "00000", "00000"],
};

function drawText(buf, text, startX, startY, scale, r, g, b) {
	let cursorX = startX;
	for (const ch of text) {
		const glyph = FONT_5X7[ch] || FONT_5X7[" "];
		for (let row = 0; row < 7; row++) {
			for (let col = 0; col < 5; col++) {
				if (glyph[row][col] === "1") {
					fillRect(buf, cursorX + col * scale, startY + row * scale, scale, scale, r, g, b);
				}
			}
		}
		cursorX += 6 * scale;
	}
}

let currentSpeechRms = 0;
let speechPrebufferReady = false;
let latestSpokenPcm16Bytes = new Uint8Array(0);
const emptyPcm16Bytes = new Uint8Array(0);
let prevVisemeId = 0;
let prevVisemeRms = 0;

let cachedAvatarSelection = { animalId: "red-panda", backgroundId: "sunburst-gold" };
let lastAvatarReadMs = 0;
const ffiScratchRgba = new Uint8Array(WIDTH * HEIGHT * 4);
const avatarFrameCache = new Map();

function readSelectedAvatar() {
	const now = Date.now();
	if (now - lastAvatarReadMs < 2000) return cachedAvatarSelection;
	lastAvatarReadMs = now;
	try {
		const raw = JSON.parse(readFileSync("/tmp/zoom-rwg-avatar-selection.json", "utf8"));
		cachedAvatarSelection = {
			animalId: raw.animalId || "red-panda",
			backgroundId: raw.backgroundId || "sunburst-gold",
		};
	} catch {}
	return cachedAvatarSelection;
}

const AVATAR_PACK_CACHE_DIR = "/tmp/zoom-avatar-pack-cache";
const loadedAvatarPacks = new Set();

function ensureAvatarPackLoaded(backgroundId, animalId) {
	const packKey = `${backgroundId}:${animalId}`;
	if (loadedAvatarPacks.has(packKey)) return;
	loadedAvatarPacks.add(packKey);
	try {
		mkdirSync(AVATAR_PACK_CACHE_DIR, { recursive: true });
		const safeBg = backgroundId.replace(/[^a-zA-Z0-9_-]/g, "_");
		const safeAn = animalId.replace(/[^a-zA-Z0-9_-]/g, "_");
		const packPath = `${AVATAR_PACK_CACHE_DIR}/${safeBg}__${safeAn}.rgba`;
		const frameSize = WIDTH * HEIGHT * 4;
		const expectedBytes = 27 * frameSize;
		if (!existsSync(packPath) || readFileSync(packPath).byteLength !== expectedBytes) {
			const genScript = `
				import { compositeAvatarFrameRgbaRs } from "/home/kjopek/automations/packages/notetaker-avatar/src/rust-avatar-ffi.ts";
				import { writeFileSync, renameSync } from "node:fs";
				const frameSize = 640 * 360 * 4;
				const out = new Uint8Array(27 * frameSize);
				let idx = 0;
				for (let h = 0; h < 3; h++) {
					for (let v = 0; v < 9; v++) {
						const sub = out.subarray(idx * frameSize, (idx + 1) * frameSize);
						compositeAvatarFrameRgbaRs(${JSON.stringify(backgroundId)}, ${JSON.stringify(animalId)}, h, v, sub);
						idx++;
					}
				}
				const tmp = ${JSON.stringify(packPath + ".tmp")};
				writeFileSync(tmp, out);
				renameSync(tmp, ${JSON.stringify(packPath)});
			`;
			Bun.spawnSync(["bun", "-e", genScript]);
		}
		const buf = readFileSync(packPath);
		if (buf.byteLength === expectedBytes) {
			let idx = 0;
			for (let h = 0; h < 3; h++) {
				for (let v = 0; v < 9; v++) {
					const slice = new Uint8Array(frameSize);
					slice.set(buf.subarray(idx * frameSize, (idx + 1) * frameSize));
					avatarFrameCache.set(`${backgroundId}:${animalId}:${h}:${v}`, slice);
					idx++;
				}
			}
			log(`[avatar] loaded 27 pre-baked RGBA frames for ${packKey}`);
		}
	} catch (err) {
		log(`[avatar] pack load error: ${err?.message || err}`);
	}
}

let visemeHoldTicks = 0;

function renderAnimatedFrame(tick) {
	try {
		const { animalId, backgroundId } = readSelectedAvatar();
		ensureAvatarPackLoaded(backgroundId, animalId);
		const isBlink = (tick % 75 === 30 || tick % 75 === 31);
		const isSubtleNod = (!isSpeakingNow && tick % 180 >= 90 && tick % 180 < 94);
		const headFrame = isBlink ? 1 : (isSubtleNod ? 2 : 0);
		let visemeId = 0;
		if (isSpeakingNow && currentSpeechRms >= 0.008) {
			const rms = prevVisemeRms * 0.35 + currentSpeechRms * 0.65;
			prevVisemeRms = rms;
			if (visemeHoldTicks > 0 && prevVisemeId > 0 && rms >= 0.012) {
				visemeHoldTicks--;
				visemeId = prevVisemeId;
			} else {
				let zcr = 0;
				const pcm = latestSpokenPcm16Bytes;
				if (pcm.byteLength >= 64) {
					const dv = new DataView(pcm.buffer, pcm.byteOffset, pcm.byteLength);
					const samples = Math.min(240, pcm.byteLength >> 1);
					let crossings = 0;
					let prev = dv.getInt16(0, true);
					for (let i = 1; i < samples; i++) {
						const cur = dv.getInt16(i * 2, true);
						if ((prev < 0 && cur >= 0) || (prev >= 0 && cur < 0)) crossings++;
						prev = cur;
					}
					zcr = crossings / samples;
				}
				if (rms < 0.014) visemeId = 0;
				else if (rms < 0.032) visemeId = 1;
				else if (zcr > 0.22) visemeId = (tick & 1) ? 8 : 6;
				else if (rms > 0.11) visemeId = (tick % 3 === 0) ? 4 : 2;
				else {
					const vowels = [3, 4, 5, 7, 2];
					visemeId = vowels[Math.floor(tick / 2) % vowels.length];
				}
				prevVisemeId = visemeId;
				visemeHoldTicks = 1;
			}
		} else {
			prevVisemeId = 0;
			prevVisemeRms = 0;
			visemeHoldTicks = 0;
		}
		const key = `${backgroundId}:${animalId}:${headFrame}:${visemeId}`;
		return avatarFrameCache.get(key) || avatarFrameCache.get(`${backgroundId}:${animalId}:0:0`) || ffiScratchRgba;
	} catch {
		return ffiScratchRgba;
	}
}

async function main() {
	const args = parseArgs(process.argv.slice(2));
const filePrefix = String(args["file-prefix"] || "/tmp/zoom-rwg");
const rosterState = new Map();
let activeSpeakerNodeId = 0;
let activeSpeakerUntil = 0;
let speechPcmOffset = 0;
let processedRosterLines = 0;
let processedBreakoutActionLines = 0;
let lastBreakoutControlSeq = 0;
const breakoutState = {
	available: false,
	active: false,
	invited: false,
	closing: false,
	inRoom: false,
	roomName: "Breakout Room 1",
	roomParticipants: null,
	notice: false,
};
	const wsUrl = args["ws-url"];
	const nodeId = Number(args["node-id"] || 0);
	const ssrc = Number(args["ssrc"] || 0);
	const meetingNumber = String(args["meeting-number"] || "");
	const zoomIdBytes = decodeBase64Flexible(args["zoom-id"] || "");
	const encryptKeyBytes = decodeBase64Flexible(args["encrypt-key"] || "");
	const gatewayKey = args["gateway-key"] || "";

	log(`starting publisher nodeId=${nodeId} ssrc=${ssrc} zoomIdLen=${zoomIdBytes.length} kkLen=${encryptKeyBytes.length} wsUrl=${wsUrl}`);
	if (!wsUrl || !nodeId || !ssrc) {
		log("missing required arguments, exiting");
		process.exit(1);
	}

	const netWasm = new Uint8Array(await ensureAsset("net.wasm"));
	const videoWasm = new Uint8Array(await ensureAsset("video.decode.wasm"));
	const netRaw = (await ensureAsset("net_thread.min.js")).toString("utf8");
	const videoRaw = (await ensureAsset("video_s.min.js")).toString("utf8");

	const wsShim = `
self.addEventListener("error", ev => { try { ev.preventDefault(); } catch {} });
const __origST = globalThis.setTimeout;
globalThis.setTimeout = (fn, ms, ...args) => __origST(() => { try { if (typeof fn === "function") fn(...args); } catch {} }, ms);
const __origSI = globalThis.setInterval;
globalThis.setInterval = (fn, ms, ...args) => __origSI(() => { try { if (typeof fn === "function") fn(...args); } catch {} }, ms);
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
		this.addEventListener("close", ev => {
			postMessage({ status: 35, data: "WS_CLOSE code=" + ev.code + " reason=" + ev.reason });
		});
		this.addEventListener("error", () => {
			postMessage({ status: 35, data: "WS_ERROR" });
		});
		this.addEventListener("message", ev => {
			__wsRecvCount++;
			const len = ev.data?.byteLength ?? ev.data?.length ?? 0;
			const u8 = ev.data instanceof ArrayBuffer ? new Uint8Array(ev.data) : (ev.data instanceof Uint8Array ? ev.data : null);
			const head = u8 ? Array.from(u8.subarray(0, 64)).map(b => b.toString(16).padStart(2, "0")).join("") : ("type=" + typeof ev.data + " ctor=" + (ev.data?.constructor?.name) + " str=" + (typeof ev.data === "string" ? ev.data.slice(0, 60) : ""));
			if (__wsRecvCount <= 25 || __wsRecvCount % 50 === 0) {
				postMessage({ status: 35, data: "WS_RECV#" + __wsRecvCount + " len=" + len + " head=" + head });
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
		__wsSentCount++;
		const len = data?.byteLength ?? data?.length ?? 0;
		const u8 = data instanceof ArrayBuffer ? new Uint8Array(data) : (ArrayBuffer.isView(data) ? new Uint8Array(data.buffer, data.byteOffset, data.byteLength) : null);
		const head = u8 ? Array.from(u8.subarray(0, 64)).map(b => b.toString(16).padStart(2, "0")).join("") : "";
		if (__wsSentCount <= 25 || __wsSentCount % 250 === 0 || (String(url).includes("type=a") && len > 92 && __wsSentCount % 20 === 0)) {
			postMessage({ status: 35, data: "WS_SEND#" + __wsSentCount + " len=" + len + " head=" + head });
		}
		try {
			if (this.readyState === 1) return super.send(data);
		} catch (err) {
			postMessage({ status: 35, data: "WS_SEND_ERR " + String(err) });
		}
	}
};
`;

	const wrapWorkerCode = (raw, url) =>
		`${wsShim}\nvar DedicatedWorkerGlobalScope = globalThis.constructor; var wasmUrl = "${url}", wasmExURL = "", isZoomWasm32Bit = false, shouldLimitWasmMemoryWithoutSAB = false, zoomWasmMaxPages = 4096, zoomWasmInitialPages = 512, nonsabVB = false;\n` +
		raw;

	const netWorker = new Worker(
		URL.createObjectURL(new Blob([wrapWorkerCode(netRaw, "/tmp/net.wasm")], { type: "application/javascript" })),
	);
	const videoWorker = new Worker(
		URL.createObjectURL(new Blob([wrapWorkerCode(videoRaw, "/tmp/video.decode.wasm")], { type: "application/javascript" })),
	);

	let netReady = false;
	let videoReady = false;
	let encodeLoopStarted = false;

	function startMediaSession() {
		if (!netReady || !videoReady) return;
		log("both workers ready, sending START_MEDIA");
		netWorker.postMessage({ command: 136, useTransferRTC: false, isSafar: false, qosoptions: { send: true, recv: true } });
		videoWorker.postMessage({ command: 136, workerType: "0" });
		videoWorker.postMessage({
			command: 1,
			_id: 1,
			websocket_ip_address: wsUrl,
			confId: nodeId,
			confKey: "",
			logon: true,
			sendvideo: true,
			isChromeOrEdge: true,
			isArmSafari: false,
			isFirefox: false,
			mtu_size: 1070,
			meetingid: "",
			meetingnumb: meetingNumber,
			videoencodethreadnumb: 1,
			videodecodethreadnumb: 1,
			isSupportMultiThread: false,
			isSupportVirtualBackground: false,
			uplimit: 0,
			isSupportWebCodecEnocde: false,
			initWebCodecFlag: false,
			is360penablehwenc: false,
			is360penablehwdec: false,
			enable720p: false,
			enableOptCopyFrame: false,
			isPreviewMode: false,
			platformType: 1,
			rendererType: 1,
			graphicalname: "ANGLE",
			vendorname: "Google",
			enableMultiDecodeVideoWithoutSAB: false,
			IsRenderInWorker: false,
			enableVBWasmBackend: false,
			webrtcvideo: false,
			isEnableCanvasAlphaChannel: false,
			renderUserAgentInfo: {
				browser: { brand: "chrome", isBlink: true, isWebkit: false },
				sysinfo: { os: "linux" },
				gpuinfo: { vendor: "Google", renderInfo: "ANGLE" },
			},
			renderCapabilitiesDesc: {},
			renderConfigDesc: {},
			MaskFlag: false,
			isSafari: false,
			isVDIWebview: false,
			currentTime: Date.now(),
			globalVideoTimestampUs: Date.now() * 1000,
			orientation: "landscape-primary",
			enableMobileVB: false,
			wasmMemorySaveMode: 0,
		});
	}

	function triggerEncodeParams() {
		const userNodeList = [];
		if (zoomIdBytes.length === 16 || zoomIdBytes.length === 32) {
			userNodeList.push({ userid: nodeId, sn: zoomIdBytes });
		}
		if (gatewayKey) {
			const parts = gatewayKey.split(".");
			if (parts.length >= 3 && parts[1] && parts[2]) {
				const gwSn = decodeBase64Flexible(parts[2]);
				if (gwSn.length === 16 || gwSn.length === 32) {
					userNodeList.push({ userid: Number(parts[1]), sn: gwSn });
				}
			}
		}
		const sendKeysAndEncrypt = () => {
			if (encryptKeyBytes.length === 32) {
				videoWorker.postMessage({ command: 156, data: { KK: encryptKeyBytes } });
			}
			if (userNodeList.length > 0) {
				videoWorker.postMessage({ command: 129, data: { userNodeList } });
			}
			videoWorker.postMessage({ command: "ENCRYPT", encrypt: true });
		};
		sendKeysAndEncrypt();
		setTimeout(sendKeysAndEncrypt, 50);
		setTimeout(sendKeysAndEncrypt, 250);
		setTimeout(sendKeysAndEncrypt, 1000);
		if (!encodeLoopStarted) {
			encodeLoopStarted = true;
			let tick = 0;
			let wasVideoOn = false;
			setInterval(() => {
				let videoOn = wasVideoOn;
				try {
					const raw = readFileSync(`${filePrefix}-video-state.json`, "utf8");
					if (raw.includes('"videoOn":true')) videoOn = true;
					else if (raw.includes('"videoOn":false')) videoOn = false;
				} catch {}
				if (!videoOn) {
					if (wasVideoOn) {
						wasVideoOn = false;
						log("[video] stopping video encode (videoOn=false)");
						try {
							videoWorker.postMessage({ command: "stopVideoEncode", ssid: ssrc });
						} catch {}
					}
					return;
				}
				if (!wasVideoOn) {
					wasVideoOn = true;
					log("[video] starting video encode (videoOn=true)");
					sendKeysAndEncrypt();
					try { writeFileSync(`${filePrefix}-mute.signal`, "unmute\n"); } catch {}
					videoWorker.postMessage({
						command: "startVideoEncode",
						width: WIDTH,
						height: HEIGHT,
						fps: 15,
						ssid: ssrc,
						mtu_size: 1070,
						isSupportMediaStreamTrackProcessor: false,
						isSupportVideoFrame: false,
						isSupport2DCanvasDrawFrame: false,
						disableOriginalRatio: false,
					});
				}
				const rgba = renderAnimatedFrame(tick++);
				videoWorker.postMessage({
					command: "encodeVideoFrame",
					data: rgba,
					stride: WIDTH,
					x: 0,
					y: 0,
					frame_width: WIDTH,
					frame_height: HEIGHT,
					rotation: 0,
				});
			}, 66);
		}
	}

	netWorker.onmessage = e => {
		if (e.data?.status === 30) {
			netWorker.postMessage({ command: "DOWNLOAD_WASM_FROM_MAIN_THREAD_OK", data: netWasm });
		} else if (e.data?.status === 7) {
			netReady = true;
			startMediaSession();
		} else if (e.data?.status === 35 && typeof e.data.data === "string") {
			log(`[net] ${e.data.data}`);
			if (e.data.data === "VESE") {
				triggerEncodeParams();
			} else if (e.data.data.startsWith("WS_CLOSE")) {
				log("media websocket closed: " + e.data.data);
			}
		}
	};

	videoWorker.onmessage = e => {
		if (e.data?.status === 30) {
			videoWorker.postMessage({ command: "DOWNLOAD_WASM_FROM_MAIN_THREAD_OK", data: videoWasm });
		} else if (e.data?.status === 7) {
			videoReady = true;
			startMediaSession();
		} else if (e.data?.cmd === 133 && e.data?.transportType === 12) {
			log(`bridging transportId=${e.data.transportId}`);
			const ch = new MessageChannel();
			videoWorker.postMessage({ cmd: 136, transportId: e.data.transportId, data: ch.port2 }, [ch.port2]);
			netWorker.postMessage(
				{ cmd: 133, transportType: e.data.transportType, transportId: e.data.transportId, port: ch.port1 },
				[ch.port1],
			);
		} else if (e.data?.status === 56) {
			log(`videoWorker SAVE_IV len=${e.data?.data?.length}`);
		} else if (e.data?.status === 8 || e.data?.status === 2) {
			log(`videoWorker status=${e.data.status}, triggering encode`);
			triggerEncodeParams();
		}
	};
	const ignoreWorkerErr = name => err => { try { err?.preventDefault?.(); } catch {} log(`${name} error: ${err?.message || err}`); };
	netWorker.onerror = ignoreWorkerErr("netWorker");
	videoWorker.onerror = ignoreWorkerErr("videoWorker");

	const rosterNames = new Map();
	const rosterZoomIds = new Map();
	const greetedNames = new Set(["PoeTeamBot"]);

	// Start Audio Encoder & Decoder Workers sharing the single netWorker (bs[1][0] & bs[1][1])
	let audioDecodeWorkerRef = null;
	let audioEncodeWorkerRef = null;
	const audioWasm = new Uint8Array(await ensureAsset("audio.encode.wasm"));
	const audioRaw = (await ensureAsset("js_audio_process.min.js")).toString("utf8");
	try {
		const audioWsUrl = wsUrl.replace("type=v", "type=a");
		const audioSsrc = nodeId + 1;
		const audioNetWorker = new Worker(
			URL.createObjectURL(new Blob([wrapWorkerCode(netRaw, "/tmp/net.wasm")], { type: "application/javascript" })),
		);
		let audioNetReady = false;
		let syncAudioEncodeKeysAndUnmute = () => {};
		let syncAudioDecodeKeys = () => {};
		audioNetWorker.onmessage = e => {
			if (e.data?.status === 30) {
				audioNetWorker.postMessage({ command: "DOWNLOAD_WASM_FROM_MAIN_THREAD_OK", data: netWasm });
			} else if (e.data?.status === 7) {
				audioNetReady = true;
				audioNetWorker.postMessage({ command: 136, useTransferRTC: false, isSafar: false, qosoptions: { send: true, recv: true } });
			} else if (e.data?.status === 35 && typeof e.data.data === "string") {
				log(`[audio-net] ${e.data.data}`);
				if (e.data.data === "AESE" || e.data.data === "AE-DWSSE" || e.data.data === "ADSE" || e.data.data === "AD-DWSSE") {
					syncAudioEncodeKeysAndUnmute();
					syncAudioDecodeKeys();
				}
			}
		};
		const audioWorker = new Worker(
			URL.createObjectURL(new Blob([wrapWorkerCode(audioRaw, "/tmp/audio.encode.wasm")], { type: "application/javascript" })),
		);
		const audioDecodeWorker = new Worker(
			URL.createObjectURL(new Blob([wrapWorkerCode(audioRaw, "/tmp/audio.encode.wasm")], { type: "application/javascript" })),
		);
		audioWorker.onerror = ignoreWorkerErr("audioWorker");
		audioDecodeWorker.onerror = ignoreWorkerErr("audioDecodeWorker");

		let audioEncReady = false;
		let audioDecReady = false;
		let audioEncodeStarted = false;
		let audioDecodeStarted = false;
		const encodeAudioCh = new MessageChannel();
		const decodeAudioCh = new MessageChannel();

		let lastRwgAudibleAt = 0;
		decodeAudioCh.port1.onmessage = ev => {
			if (ev.data?.status === 0 && ev.data.data instanceof Float32Array) {
				const f32 = ev.data.data;
				const outLen = Math.floor(f32.length / 3);
				if (outLen > 0) {
					const pcm16 = new Int16Array(outLen);
					for (let i = 0; i < outLen; i++) {
						const s = Math.max(-1, Math.min(1, (f32[i * 3] + f32[i * 3 + 1] + f32[i * 3 + 2]) / 3));
						pcm16[i] = Math.round(s * (s < 0 ? 32768 : 32767));
					}
					try {
					let sumAbs = 0;
					for (let k = 0; k < outLen; k++) sumAbs += Math.abs(pcm16[k]);
					if (sumAbs / outLen > 25) {
						lastRwgAudibleAt = Date.now();
					}
					appendFileSync(`${filePrefix}-pcm-in.raw`, Buffer.from(pcm16.buffer, pcm16.byteOffset, pcm16.byteLength));
					if (sumAbs / outLen > 120) {
						activeSpeakerUntil = Date.now() + 6000;
						for (const [uid, info] of rosterState.entries()) {
							if (!info.isSelf && !info.muted && info.name && info.name !== "PoeTeamBot" && info.name !== "Agent Notetaker") {
								activeSpeakerNodeId = uid;
								break;
							}
						}
					}
					} catch {}
				}
			}
		};

		const buildCurrentUserNodeList = () => {
			const userNodeList = [];
			if (zoomIdBytes.length === 16 || zoomIdBytes.length === 32) {
				userNodeList.push({ userid: nodeId, sn: zoomIdBytes });
			}
			if (gatewayKey) {
				const parts = gatewayKey.split(".");
				if (parts.length >= 3 && parts[1] && parts[2]) {
					const gwSn = decodeBase64Flexible(parts[2]);
					if (gwSn.length === 16 || gwSn.length === 32) {
						userNodeList.push({ userid: Number(parts[1]), sn: gwSn });
					}
				}
			}
			for (const [uid, zid] of rosterZoomIds.entries()) {
				const sn = decodeBase64Flexible(zid);
				if (sn.length === 16 || sn.length === 32) userNodeList.push({ userid: uid, sn });
			}
			return userNodeList;
		};

		syncAudioEncodeKeysAndUnmute = () => {
			try {
				const userNodeList = buildCurrentUserNodeList();
				if (encryptKeyBytes.length === 32) {
					const gcmKey = new Uint8Array(44);
					gcmKey[0] = 102;
					gcmKey[4] = 2;
					gcmKey[8] = 32;
					gcmKey.set(encryptKeyBytes, 12);
					audioWorker.postMessage({ command: 156, data: { KK: encryptKeyBytes } });
					audioWorker.postMessage({ command: 1147, data: new Uint8Array([0x92, 0, 0, 0, 0x2f, 0, 0, 0]) });
					audioWorker.postMessage({ command: 1147, data: gcmKey });
				}
				if (userNodeList.length > 0) {
					audioWorker.postMessage({ command: 129, data: { userNodeList } });
				}
				audioWorker.postMessage({ command: "ENCRYPT", encrypt: true });
				audioWorker.postMessage({ command: "mute", bOn: 1, sharing: false });
			} catch {}
		};

		const triggerAudioEncodeParams = () => {
			if (audioEncodeStarted) {
				syncAudioEncodeKeysAndUnmute();
				return;
			}
			audioEncodeStarted = true;
			audioEncodeWorkerRef = audioWorker;
			audioWorker.postMessage({ command: "encodeAudioPort" }, [encodeAudioCh.port2]);
			audioWorker.postMessage({ command: "startAudioEncode", ssid: audioSsrc, audioMode: 1 });
			syncAudioEncodeKeysAndUnmute();
			setTimeout(syncAudioEncodeKeysAndUnmute, 100);
			setTimeout(syncAudioEncodeKeysAndUnmute, 500);
			setTimeout(syncAudioEncodeKeysAndUnmute, 1500);
			let silentTailTicks = 0;
			setInterval(() => {
				if (!speechPrebufferReady) {
					if (speechFloat32Chunks.length >= 4) {
						speechPrebufferReady = true;
						try { audioWorker.postMessage({ command: "mute", bOn: 1, sharing: false }); } catch {}
						try { writeFileSync(`${filePrefix}-mute.signal`, "unmute\n"); } catch {}
					} else {
						isSpeakingNow = false;
						currentSpeechRms = 0;
						encodeAudioCh.port1.postMessage({ command: 2, buffer: new Float32Array(480) });
						return;
					}
				}
				const chunk = speechFloat32Chunks.shift();
				if (chunk) {
					silentTailTicks = 0;
					isSpeakingNow = true;
					let sumSq = 0;
					const pcm16 = new Int16Array(chunk.length);
					for (let i = 0; i < chunk.length; i++) {
						const s = Math.max(-1, Math.min(1, chunk[i]));
						pcm16[i] = s < 0 ? Math.round(s * 32768) : Math.round(s * 32767);
						if ((i & 3) === 0) sumSq += s * s;
					}
					latestSpokenPcm16Bytes = new Uint8Array(pcm16.buffer);
					currentSpeechRms = Math.sqrt(sumSq / (chunk.length / 4));
					encodeAudioCh.port1.postMessage({ command: 2, buffer: chunk });
				} else {
					silentTailTicks++;
					if (silentTailTicks > 18) {
						speechPrebufferReady = false;
						if (isSpeakingNow) {
							isSpeakingNow = false;
							currentSpeechRms = 0;
							let keepUnmuted = false;
							try {
								keepUnmuted = readFileSync(`${filePrefix}-video-state.json`, "utf8").includes('"videoOn":true');
							} catch {}
							if (!keepUnmuted) {
								try { writeFileSync(`${filePrefix}-mute.signal`, "mute\n"); } catch {}
							}
						}
					}
					encodeAudioCh.port1.postMessage({ command: 2, buffer: new Float32Array(480) });
				}
			}, 10);
		};

		syncAudioDecodeKeys = () => {
			try {
				const userNodeList = buildCurrentUserNodeList();
				if (encryptKeyBytes.length === 32) {
					const gcmKey = new Uint8Array(44);
					gcmKey[0] = 102;
					gcmKey[4] = 2;
					gcmKey[8] = 32;
					gcmKey.set(encryptKeyBytes, 12);
					audioDecodeWorker.postMessage({ command: 156, data: { KK: encryptKeyBytes } });
					audioDecodeWorker.postMessage({ command: 1147, data: new Uint8Array([0x92, 0, 0, 0, 0x2f, 0, 0, 0]) });
					audioDecodeWorker.postMessage({ command: 1147, data: gcmKey });
				}
				if (userNodeList.length > 0) {
					audioDecodeWorker.postMessage({ command: 129, data: { userNodeList } });
				}
				audioDecodeWorker.postMessage({ command: "ENCRYPT", encrypt: true });
			} catch {}
		};

		const triggerAudioDecodeParams = () => {
			if (audioDecodeStarted) {
				syncAudioDecodeKeys();
				return;
			}
			audioDecodeStarted = true;
			audioDecodeWorkerRef = audioDecodeWorker;
			audioDecodeWorker.postMessage({ command: "decodeAudioPort" }, [decodeAudioCh.port2]);
			syncAudioDecodeKeys();
			setTimeout(syncAudioDecodeKeys, 100);
			setTimeout(syncAudioDecodeKeys, 500);
			setTimeout(syncAudioDecodeKeys, 1500);
			setInterval(() => {
				decodeAudioCh.port1.postMessage({ status: 1 });
			}, 10);
		};

		audioWorker.onmessage = e => {
			if (e.data?.status === 30) {
				audioWorker.postMessage({ command: "DOWNLOAD_WASM_FROM_MAIN_THREAD_OK", data: audioWasm });
			} else if (e.data?.status === 1 || e.data?.status === 7) {
				audioEncReady = true;
				const waitNet = setInterval(() => {
					if (!audioNetReady || !encodeLoopStarted) return;
					clearInterval(waitNet);
					log(`starting audio encode session ssrc=${audioSsrc} wsUrl=${audioWsUrl}`);
					audioWorker.postMessage({ command: 136, workerType: "2" });
					audioWorker.postMessage({
						command: 1,
						_id: 1,
						websocket_ip_address: audioWsUrl,
						userid: nodeId,
						meetingid: "",
						meetingnumb: meetingNumber,
						encode: true,
						sampleRate: 48000,
						shouldNotChangeSampleRate: true,
						audioEncodeChannelsNum: 1,
						audioDecodeChannelsNum: 1,
						isPreviewMode: false,
						currentTime: Date.now(),
					});
				}, 50);
			} else if (e.data?.cmd === 133) {
				log(`bridging audio encode transportId=${e.data.transportId} type=${e.data.transportType}`);
				const ch = new MessageChannel();
				audioWorker.postMessage({ cmd: 136, transportId: e.data.transportId, data: ch.port2 }, [ch.port2]);
				audioNetWorker.postMessage({ cmd: 133, transportType: e.data.transportType, transportId: e.data.transportId, port: ch.port1 }, [ch.port1]);
			} else if (e.data?.status === 2 || e.data?.status === 8) {
				triggerAudioEncodeParams();
			}
		};

		audioDecodeWorker.onmessage = e => {
			if (e.data?.status === 30) {
				audioDecodeWorker.postMessage({ command: "DOWNLOAD_WASM_FROM_MAIN_THREAD_OK", data: audioWasm });
			} else if (e.data?.status === 1 || e.data?.status === 7) {
				audioDecReady = true;
				const waitNet = setInterval(() => {
					if (!audioNetReady || !encodeLoopStarted) return;
					clearInterval(waitNet);
					const audioDecWsUrl = audioWsUrl.replace("mode=2", "mode=5");
					log(`starting audio decode session wsUrl=${audioDecWsUrl}`);
					audioDecodeWorker.postMessage({ command: 136, workerType: "3" });
					audioDecodeWorker.postMessage({
						command: 1,
						_id: 3,
						websocket_ip_address: audioDecWsUrl,
						userid: nodeId,
						meetingid: "",
						meetingnumb: meetingNumber,
						decode: 1,
						sampleRate: 48000,
						shouldNotChangeSampleRate: true,
						audioDecodeChannelsNum: 1,
						decoderInWorklet: false,
						isSupportMultiThread: false,
						isSafari: false,
						isPreviewMode: false,
						currentTime: Date.now(),
					});
				}, 50);
			} else if (e.data?.cmd === 133) {
				log(`bridging audio decode transportId=${e.data.transportId} type=${e.data.transportType}`);
				const ch = new MessageChannel();
				audioDecodeWorker.postMessage({ cmd: 136, transportId: e.data.transportId, data: ch.port2 }, [ch.port2]);
				audioNetWorker.postMessage({ cmd: 133, transportType: e.data.transportType, transportId: e.data.transportId, port: ch.port1 }, [ch.port1]);
			} else if (e.data?.status === 2 || e.data?.status === 8) {
				triggerAudioDecodeParams();
			}
		};
	} catch (err) {
		log(`audio init warn: ${err?.message || err}`);
	}

	// RWG Chat Encryption/Decryption + Live Bot Reply Bridge
	const myZoomIdStr = args["zoom-id"] || "";
	let isRespawn = false;
	let processedRawInLines = 0;
	let processedPlainOutLines = 0;
	try {
		if (existsSync(`${filePrefix}-chat-out-encrypted.jsonl`) && readFileSync(`${filePrefix}-chat-out-encrypted.jsonl`, "utf8").trim().length > 0) {
			isRespawn = true;
		}
		if (existsSync(`${filePrefix}-raw-in.jsonl`)) {
			processedRawInLines = readFileSync(`${filePrefix}-raw-in.jsonl`, "utf8").split("\n").filter(Boolean).length;
		}
		if (existsSync(`${filePrefix}-chat-out-plain.jsonl`)) {
			processedPlainOutLines = readFileSync(`${filePrefix}-chat-out-plain.jsonl`, "utf8").split("\n").filter(Boolean).length;
		}
	} catch {}

	const queueOutgoingPlainChat = (text) => {
		if (!existsSync("/tmp/zoom-rwg-live-voice-enabled")) return;
		try {
			appendFileSync(`${filePrefix}-chat-out-plain.jsonl`, JSON.stringify({ text }) + "\n");
		} catch {}
	};

	


	let speech24kOffset = (() => {
		try {
			const p = `${filePrefix}-speech-24k.pcm`;
			return existsSync(p) ? readFileSync(p).length & ~1 : 0;
		} catch {
			return 0;
		}
	})();
	setInterval(() => {
		try {
			const clearPath = `${filePrefix}-speech-clear.signal`;
			if (existsSync(clearPath)) {
				const sig = readFileSync(clearPath, "utf8").trim();
				if (sig.length > 0) {
					writeFileSync(clearPath, "");
					const humanBargeIn = (Date.now() - lastRwgAudibleAt) < 2500;
					if (humanBargeIn && speechFloat32Chunks.length > 0) {
						log(`[speech-clear] barge-in cleared ${speechFloat32Chunks.length} queued frames`);
						speechFloat32Chunks.length = 0;
						speechPrebufferReady = false;
						isSpeakingNow = false;
						currentSpeechRms = 0;
					} else if (speechFloat32Chunks.length > 0) {
						log(`[speech-clear] preserving ${speechFloat32Chunks.length} trailing frames (no human barge-in)`);
					}
				}
			}
			const speech24kPath = `${filePrefix}-speech-24k.pcm`;
			if (existsSync(speech24kPath)) {
				const buf = readFileSync(speech24kPath);
				if (buf.length < speech24kOffset) speech24kOffset = 0;
				const avail = (buf.length - speech24kOffset) & ~1;
				if (avail >= 480) {
					const samples24k = avail / 2;
					const out48k = new Float32Array(samples24k * 2);
					for (let i = 0; i < samples24k; i++) {
						const s0 = buf.readInt16LE(speech24kOffset + i * 2) / 32768.0;
						const s1 = (i + 1 < samples24k ? buf.readInt16LE(speech24kOffset + (i + 1) * 2) : buf.readInt16LE(speech24kOffset + i * 2)) / 32768.0;
						out48k[i * 2] = s0;
						out48k[i * 2 + 1] = 0.5 * (s0 + s1);
					}
					if (filePrefix !== "/tmp/zoom-rwg") {
						// Also downsample 24kHz -> 16kHz and tee into primary bot /tmp/zoom-rwg-pcm-in.raw for multi-bot Live API testing
						const samples16k = Math.floor((samples24k * 2) / 3);
						const pcm16k = new Int16Array(samples16k);
						for (let k = 0; k < samples16k; k++) {
							const srcIdx = Math.min(out48k.length - 1, k * 3);
							const v = Math.max(-1, Math.min(1, out48k[srcIdx]));
							pcm16k[k] = Math.round(v * (v < 0 ? 32768 : 32767));
						}
						try { appendFileSync("/tmp/zoom-rwg-pcm-in.raw", Buffer.from(pcm16k.buffer)); } catch {}
					}
					speech24kOffset += avail;
					let added = 0;
					for (let j = 0; j + 480 <= out48k.length; j += 480) {
						speechFloat32Chunks.push(out48k.slice(j, j + 480));
						added++;
					}
					log(`[speech-24k] queued ${added} frames (total=${speechFloat32Chunks.length})`);
				}
			}
			const speechInPath = `${filePrefix}-speech-in.pcm`;
			if (existsSync(speechInPath)) {
				const buf = readFileSync(speechInPath);
				if (buf.length < speechPcmOffset) speechPcmOffset = 0;
				const avail = (buf.length - speechPcmOffset) & ~1;
				if (avail >= 320) {
					const samples16k = avail / 2;
					const out48k = new Float32Array(samples16k * 3);
					for (let i = 0; i < samples16k; i++) {
						const s0 = buf.readInt16LE(speechPcmOffset + i * 2) / 32768.0;
						const s1 = (i + 1 < samples16k ? buf.readInt16LE(speechPcmOffset + (i + 1) * 2) : buf.readInt16LE(speechPcmOffset + i * 2)) / 32768.0;
						out48k[i * 3] = s0;
						out48k[i * 3 + 1] = (2 * s0 + s1) / 3;
						out48k[i * 3 + 2] = (s0 + 2 * s1) / 3;
					}
					if (filePrefix !== "/tmp/zoom-rwg") {
						try { appendFileSync("/tmp/zoom-rwg-pcm-in.raw", buf.subarray(speechPcmOffset, speechPcmOffset + avail)); } catch {}
					}
					speechPcmOffset += avail;
					for (let j = 0; j + 480 <= out48k.length; j += 480) {
						speechFloat32Chunks.push(out48k.subarray(j, j + 480));
					}
				}
			}
		} catch {}
	}, 20);

	setInterval(async () => {
		try {
			if (existsSync(`${filePrefix}-roster.jsonl`)) {
				const rLines = readFileSync(`${filePrefix}-roster.jsonl`, "utf8").split("\n").filter(Boolean);
				if (rLines.length < processedRosterLines) processedRosterLines = 0;
				while (processedRosterLines < rLines.length) {
					const rl = rLines[processedRosterLines++];
					try {
						const obj = JSON.parse(rl);
						for (const list of [obj?.body?.add, obj?.body?.update]) {
							if (Array.isArray(list)) {
								for (const u of list) {
									if (u?.id) {
										if (u.dn2) {
		const rawName = decodeZoomName(u.dn2);
		const dName = u.id === nodeId ? "PoeTeamBot" : rawName;
		rosterNames.set(u.id, dName);
		const prevInfo = rosterState.get(u.id) || { id: "user-" + u.id, nodeId: u.id, name: dName, muted: true, isSelf: u.id === nodeId };
		prevInfo.name = u.id === nodeId ? "PoeTeamBot" : (dName || prevInfo.name);
		if (typeof u.muted === "boolean") prevInfo.muted = u.muted;
		if (typeof u.bMuted === "boolean") prevInfo.muted = u.bMuted;
		prevInfo.isSelf = u.id === nodeId;
		if (u.id === nodeId && typeof u.bid === "string" && u.bid.length > 0 && !breakoutState.inRoom) {
			breakoutState.available = true;
			breakoutState.active = true;
			breakoutState.invited = true;
			breakoutState.closing = false;
			breakoutState.targetBid = u.bid;
			breakoutState.roomName = u.boName || breakoutState.roomName || "Breakout Room 1";
		}
		rosterState.set(u.id, prevInfo);
		
	}
										if (typeof u.muted === "boolean" || typeof u.bMuted === "boolean") {
											const prevInfo = rosterState.get(u.id) || { id: "user-" + u.id, nodeId: u.id, name: rosterNames.get(u.id) || "", muted: true, isSelf: u.id === nodeId, lastUnmutedAt: 0 };
											const newMuted = typeof u.muted === "boolean" ? u.muted : u.bMuted;
											prevInfo.muted = newMuted;
											if (!prevInfo.isSelf && !newMuted) {
												prevInfo.lastUnmutedAt = Date.now();
												activeSpeakerNodeId = u.id;
												activeSpeakerUntil = Date.now() + 6000;
											} else if (newMuted && activeSpeakerNodeId === u.id) {
												activeSpeakerNodeId = 0;
												activeSpeakerUntil = 0;
											}
											rosterState.set(u.id, prevInfo);
										}
										if (u.zoomID) {
			const prev = rosterZoomIds.get(u.id);
			rosterZoomIds.set(u.id, u.zoomID);
			if (prev !== u.zoomID) {
				syncAudioEncodeKeysAndUnmute();
				syncAudioDecodeKeys();
			}
		}
									}
								}
							}
						}
						if (Array.isArray(obj?.body?.remove)) {
							for (const u of obj.body.remove) {
								if (u?.id) {
		const oldName = rosterNames.get(u.id);
		if (oldName) greetedNames.delete(oldName);
		rosterNames.delete(u.id);
		rosterState.delete(u.id);
	}
							}
						}
					} catch {}
				}
			}
			if (existsSync(`${filePrefix}-raw-in.jsonl`) && encryptKeyBytes.length === 32) {
				const inLines = readFileSync(`${filePrefix}-raw-in.jsonl`, "utf8").split("\n").filter(Boolean);
				while (processedRawInLines < inLines.length) {
					const rawLine = inLines[processedRawInLines++];
					const parsed = JSON.parse(rawLine);
					const body = parsed?.body || {};
					const senderNodeId = body.destNodeID || 0;
					if (senderNodeId === nodeId) continue;
					const senderSnStr = body.sn || rosterZoomIds.get(senderNodeId) || "";
					const senderSnBytes = decodeBase64Flexible(senderSnStr);
					const senderName = decodeZoomName(body.senderName) || rosterNames.get(senderNodeId) || "Participant";
					if (body.text && (senderSnBytes.length === 16 || senderSnBytes.length === 32)) {
						const plain = await decryptZoomChat(body.text, encryptKeyBytes, senderSnBytes);
						const msgId = body.msgID || `rwg-${Date.now()}-${processedRawInLines}`;
						log(`[chat-in] ${senderName}: ${plain}`);
						appendFileSync(`${filePrefix}-chat-in.jsonl`, JSON.stringify({ id: msgId, sender: senderName, receiver: "Everyone", text: plain }) + "\n");
						
					}
				}
			}
			if (existsSync(`${filePrefix}-chat-out-plain.jsonl`) && encryptKeyBytes.length === 32 && (zoomIdBytes.length === 16 || zoomIdBytes.length === 32)) {
				const outLines = readFileSync(`${filePrefix}-chat-out-plain.jsonl`, "utf8").split("\n").filter(Boolean);
				while (processedPlainOutLines < outLines.length) {
					const item = JSON.parse(outLines[processedPlainOutLines++]);
					if (item?.text) {
						const encText = await encryptZoomChat(item.text, encryptKeyBytes, zoomIdBytes);
						const payload = JSON.stringify({ text: encText, destNodeID: 0, sn: myZoomIdStr });
						appendFileSync(`${filePrefix}-chat-out-encrypted.jsonl`, payload + "\n");
						log(`[chat-out] encrypted and queued: ${item.text}`);
					}
				}
			}
		if (filePrefix === "/tmp/zoom-rwg") {
				try {
					if (existsSync("/tmp/zoom-rwg-breakout-control.json")) {
						const ctrl = JSON.parse(readFileSync("/tmp/zoom-rwg-breakout-control.json", "utf8"));
						if (ctrl && ctrl.seq && ctrl.seq !== lastBreakoutControlSeq) {
							lastBreakoutControlSeq = ctrl.seq;
							if (ctrl.command === "invite") {
								breakoutState.available = true;
								breakoutState.active = true;
								breakoutState.invited = true;
								breakoutState.closing = false;
								breakoutState.inRoom = false;
								breakoutState.roomName = ctrl.roomName || "Breakout Room 1";
								breakoutState.roomParticipants = Array.isArray(ctrl.participants) ? ctrl.participants : null;
							} else if (ctrl.command === "close") {
								breakoutState.invited = false;
								breakoutState.closing = true;
							} else if (ctrl.command === "notice") {
								breakoutState.notice = true;
							} else if (ctrl.command === "reset") {
								breakoutState.available = false;
								breakoutState.active = false;
								breakoutState.invited = false;
								breakoutState.closing = false;
								breakoutState.inRoom = false;
								breakoutState.roomParticipants = null;
								breakoutState.notice = false;
							}
						}
					}
				} catch {}
				try {
					if (existsSync("/tmp/zoom-rwg-breakout-actions.jsonl")) {
						const aLines = readFileSync("/tmp/zoom-rwg-breakout-actions.jsonl", "utf8").split("\n").filter(Boolean);
						if (aLines.length < processedBreakoutActionLines) processedBreakoutActionLines = 0;
						while (processedBreakoutActionLines < aLines.length) {
							const act = JSON.parse(aLines[processedBreakoutActionLines++]);
							if (act?.action === "join_breakout") {
								breakoutState.invited = false;
								breakoutState.closing = false;
								breakoutState.inRoom = true;
								breakoutState.active = true;
								breakoutState.available = true;
								if (act.roomName) breakoutState.roomName = act.roomName;
							} else if (act?.action === "return_main") {
								breakoutState.invited = false;
								breakoutState.closing = false;
								breakoutState.inRoom = false;
								breakoutState.active = false;
								breakoutState.available = false;
								breakoutState.roomParticipants = null;
							} else if (act?.action === "dismiss_notice") {
								breakoutState.notice = false;
							}
						}
					}
				} catch {}
				const participants = [];
				for (const [, info] of rosterState.entries()) {
					if (!info.name) continue;
					if (!info.isSelf && (info.name === "PoeTeamBot" || info.name === "Agent Notetaker")) continue;
					if (breakoutState.inRoom && Array.isArray(breakoutState.roomParticipants) && !info.isSelf) {
						if (!breakoutState.roomParticipants.includes(info.name)) continue;
					}
					participants.push(info);
				}
				let activeSpeaker = null;
				for (const [, info] of rosterState.entries()) {
					if (!info.isSelf && !info.muted && info.name) {
						if (breakoutState.inRoom && Array.isArray(breakoutState.roomParticipants) && !breakoutState.roomParticipants.includes(info.name)) continue;
						activeSpeaker = { id: info.id, name: info.name };
						break;
					}
				}
				if (!activeSpeaker && Date.now() < activeSpeakerUntil && activeSpeakerNodeId && rosterState.has(activeSpeakerNodeId)) {
					const sp = rosterState.get(activeSpeakerNodeId);
					if (sp && !sp.isSelf && sp.name) {
						if (!breakoutState.inRoom || !Array.isArray(breakoutState.roomParticipants) || breakoutState.roomParticipants.includes(sp.name)) {
							activeSpeaker = { id: sp.id, name: sp.name };
						}
					}
				}
				const domTmp = "/tmp/zoom-rwg-dom-state.json.tmp";
				writeFileSync(domTmp, JSON.stringify({
					participants,
					activeSpeaker,
					breakout: {
						available: breakoutState.available,
						active: breakoutState.active,
						invited: breakoutState.invited,
						closing: breakoutState.closing,
						inRoom: breakoutState.inRoom,
						roomName: breakoutState.roomName,
					},
					notice: breakoutState.notice,
				}));
				renameSync(domTmp, "/tmp/zoom-rwg-dom-state.json");
			}
			// Fast 20ms speech feeder runs in dedicated interval below
		} catch (err) {
			log(`[chat-bridge] err: ${err?.message || err}`);
		}
	}, 150);
}

process.on("uncaughtException", err => log(`uncaughtException: ${err?.stack || err}`));
process.on("unhandledRejection", err => log(`unhandledRejection: ${err?.stack || err}`));

main().catch(err => {
	log(`fatal error: ${err?.stack || err}`);
	process.exit(1);
});

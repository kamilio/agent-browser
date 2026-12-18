import { installZoomDataChannel, zoomDataChannel } from "./zoom-data-channel.mjs";
import { ParticipantAudio, tapParticipantAudio } from "./zoom-participant-audio.mjs";
import { zoomVideoState } from "./zoom-video-state.mjs";
import { receivedVideoFrames } from "./received-video-frames.mjs";
import { watchParent } from "./parent-lifetime.mjs";
import { startMediaClock } from "./media-clock.mjs";
import { audioReadiness, codecConfiguration } from "./audio-readiness.mjs";
import { PcmPlayout } from "./pcm-playout.mjs";
import { createZoomSpeechSource } from "./zoom-speech-source.mjs";
import { cleanupMediaNamespace, validateMediaPrefix } from "./media-ipc.mjs";
import { readOptionalText, latestTextFile, startAsyncPoll } from "./media-files.mjs";
import { appendFile, writeFile, rename } from "node:fs/promises";
import { mediaLog } from "./media-log.mjs";
import { MediaDecoder, MediaMessage, mediaWriter } from "./media-pipe.mjs";
import { audioKeyPdu } from "./zoom-media-protocol.mjs";
import { MediaPortRouter, mediaPortBootstrap } from "./zoom-media-ports.mjs";
import { mediaWorkerBootstrap, readVideoQos, readVideoEncoderStats, readVideoDecoderStats, readVideoCaptureStats } from "./zoom-media-worker.mjs";
import { workerAudioCommands } from "./worker-audio-clock.mjs";
import { existsSync, mkdirSync, readFileSync, writeFileSync, appendFileSync } from "node:fs";
import { resolve } from "node:path";
import { homedir } from "node:os";

const SDK_VERSION = "wbvwjpv";
const CDN_BASE = `https://st1.zoom.us/web-media/${SDK_VERSION}`;
const CACHE_DIR = resolve(homedir(), ".cache/agent-browser/zoom-media", SDK_VERSION);
const LOG_PATH = "/tmp/zoom-video-publisher.log";

const writeLog = mediaLog(LOG_PATH);
const log = message => writeLog(`[pid=${process.pid}] ${message}`);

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

const speechPlayout = new PcmPlayout();
const videoStats = { frames: 0, skippedTicks: 0, repeatedFrames: 0, maxLateMs: 0,
	maxSourceAgeMs: 0, maxFrameGapMs: 0, sourceFailed: false, lastFrameAt: 0,
	intervals: 0, activeMs: 0 };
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
		speechPlayout.cancel();
		return;
	}
	try {
		const apiKey = loadOpenAiKey();
		if (!apiKey) {
			log("[speech] no OPENAI_API_KEY found, using synthesized chime");
			const chime = new Float32Array(80 * 480);
			for (let f = 0; f < 80; f++) {
				const chunk = chime.subarray(f * 480, (f + 1) * 480);
				const freq = f < 40 ? 440 : 554.37;
				for (let i = 0; i < 480; i++) {
					chunk[i] = Math.sin(((f * 480 + i) / 48000) * 2 * Math.PI * freq) * 0.25;
				}
			}
			speechPlayout.enqueue(chime);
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
		speechPlayout.enqueue(float48k);
		log(`[speech] queued ${pcm24k.byteLength} bytes of 24kHz PCM`);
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

const VIDEO_FPS = 30;
const WIDTH = 640;
const HEIGHT = 360;


async function main() {
	const args = parseArgs(process.argv.slice(2));
const filePrefix = String(args["file-prefix"]);
const parentPid = Number(args["parent-pid"]);
validateMediaPrefix(filePrefix, parentPid);
watchParent(parentPid, () => {
	cleanupMediaNamespace(filePrefix, parentPid);
	process.exit(0);
});
const muteSignal = latestTextFile(`${filePrefix}-mute.signal`);
const videoSubscriptions = latestTextFile(`${filePrefix}-video-subscriptions`);
const speechProtocol = args["speech-protocol"] ?? "raw-v0";
let pipeVideoState = { videoOn: false };
const lowMemory = process.env.AGENT_BROWSER_ZOOM_PRESET === "low-memory";
const workerOptions = lowMemory ? { smol: true } : undefined;
async function wasmAsset(filename) {
	const bytes = await ensureAsset(filename);
	if (!lowMemory) return new Uint8Array(bytes);
	// All codec instances read the same module bytes; their linear memories stay private.
	const shared = new Uint8Array(new SharedArrayBuffer(bytes.byteLength));
	shared.set(bytes);
	return shared;
}
function mediaWorker(parts) {
	const url = URL.createObjectURL(new Blob(parts, { type: "application/javascript" }));
	try {
		const worker = new Worker(url, workerOptions);
		const release = () => URL.revokeObjectURL(url);
		worker.addEventListener("message", release, { once:true });
		worker.addEventListener("error", release, { once:true });
		return worker;
	} catch (error) { URL.revokeObjectURL(url); throw error; }
}
let videoInputControl, videoDataChannel;
let audioInputCommand, audioInputStats, participantAudio, trackOwner;
const pipeOutput = speechProtocol === "pipe-v1" ? mediaWriter(process.stdout) : null;
const audioState = audioReadiness(() => {
	ports.snapshot(true);
	pipeOutput?.(MediaMessage.READY, "pipe-v1");
	log("audio encoder and decoder ready");
});
const speechCommands = pipeOutput ? { failed: false } : createZoomSpeechSource(filePrefix, speechPlayout, {
	protocol: speechProtocol,
	offset: args["speech-offset"] === undefined ? undefined : Number(args["speech-offset"]),
	humanAudible: () => Date.now() - lastRwgAudibleAt < 2500,
});
if (pipeOutput) {
    const failPipe = () => { speechCommands.failed = true; speechPlayout.cancel(); process.exit(1); };
    const decoder = new MediaDecoder((kind, data) => {
        if (kind === MediaMessage.STOP && data.toString() === "host-ended") {
            if (trackOwner && trackOwner !== "stop") {
                participantAudio?.finish();
                pipeOutput(MediaMessage.TRACK, trackOwner+JSON.stringify({ended:true}));
            }
            process.stdout.once("finish", () => process.exit(0));
            pipeOutput(MediaMessage.ENDED, "host-ended");
        }
        else if (kind === MediaMessage.TRACK_CONTROL) {
            const owner=data.toString();
            if (owner === "finish") {
                participantAudio?.finish();
                if (trackOwner && trackOwner !== "stop") pipeOutput(MediaMessage.TRACK,trackOwner+JSON.stringify({ended:true}));
            } else {
                trackOwner=owner;
                if (participantAudio) participantAudio.control(owner!=="stop");
                else if (owner!=="stop") pipeOutput(MediaMessage.TRACK, owner+JSON.stringify({failure:"TRACK_CODEC_UNAVAILABLE"}));
            }
        }
        else if (kind === MediaMessage.RTC_ANSWER) {
            const value = JSON.parse(data.toString());
            const answer = (value.body ?? value).answer;
            if (answer?.type === 2 && typeof answer.sdp === "string") videoDataChannel?.answer(answer.sdp);
        }
        else if (kind === MediaMessage.SPEECH) {
            if (!audioInputCommand) throw Error("Audio worker not initialized");
            audioInputCommand(data);
        }
        else if (kind === MediaMessage.VIDEO_STATE && data.length <= 1024) {
            const value = JSON.parse(data.toString());
            if (typeof value.videoOn !== "boolean") throw Error("Invalid video state");
            pipeVideoState = value;
            videoInputControl?.(value.videoOn);
        } else throw Error("Unknown media message");
    });
    process.stdin.on("data", bytes => { try { decoder.push(bytes); } catch { failPipe(); } });
    process.stdin.on("end", failPipe);
    process.stdin.on("error", failPipe);
    process.stdout.on("error", failPipe);
}
const rosterState = new Map();
const cameraStates = zoomVideoState();
let processedVideoStateLines = 0;
const retainVideoFrame = receivedVideoFrames(filePrefix, id => rosterState.has(id), cameraStates);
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
	const e2eEncrypt = args["e2e-encrypt"] === "true";
	const audioKey = audioKeyPdu(decodeBase64Flexible(args["audio-encrypt-key"] || ""), Number(args["audio-key-type"]));
	const gatewayKey = args["gateway-key"] || "";

	log(`starting publisher nodeId=${nodeId} ssrc=${ssrc} zoomIdLen=${zoomIdBytes.length} kkLen=${encryptKeyBytes.length}`);
	if (!wsUrl || !nodeId || !ssrc) {
		log("missing required arguments, exiting");
		process.exit(1);
	}

	const cameraFramePath = args["camera-frame"];
	let refreshVideoKeys;

	const netWasm = await wasmAsset("net.wasm");
	const netRaw = (await ensureAsset("net_thread.min.js")).toString("utf8");

	const ports = new MediaPortRouter();
	const wsShim = mediaPortBootstrap + mediaWorkerBootstrap;

	const wrapWorkerCode = (raw, url) =>
		`${wsShim}\nvar DedicatedWorkerGlobalScope = globalThis.constructor; var wasmUrl = "${url}", wasmExURL = "", isZoomWasm32Bit = false, shouldLimitWasmMemoryWithoutSAB = false, zoomWasmMaxPages = 4096, zoomWasmInitialPages = 512, nonsabVB = false;\n` +
		raw;

	const rosterNames = new Map();
	const rosterZoomIds = new Map();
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
	const ignoreWorkerErr = name => err => { try { err?.preventDefault?.(); } catch {} log(`${name} error: ${err?.message || err}`); };
	const videoDecoders = new Map();
	let videoReceiveReady = false, videoReceiveFrames = 0, videoReceiveErrors = 0, lastReceivedFrameAt = 0;
	let videoQos, videoReceiveQos, videoEncoderStats, videoCaptureStats;
	let videoReceiveConfiguration;
	// The SDK uses separate network, encoder and decoder workers for video.
	// Both directions share the network worker; each codec starts on first use.
	let encodeLoopStarted = false, videoStartup, needDecoder = !lowMemory;
	let openDecoder;
	function requestGallery() {
		needDecoder = true;
		if (openDecoder) openDecoder();
		else requestVideo();
	}
	function requestVideo() {
		return videoStartup ??= startVideo().catch(error => {
			log("video startup failed: " + error.message);
			process.exit(1);
		});
	}
	async function startVideo() {
		const videoWasm = await wasmAsset("video.decode.wasm");
		const videoRaw = (await ensureAsset("video_s.min.js")).toString("utf8");
		const netWorker = ports.attach(mediaWorker([`(${installZoomDataChannel.toString()})();\n`, wrapWorkerCode(netRaw, "/tmp/net.wasm")]), "video-network");
		const videoInputModule = `import { installWorkerVideoInput } from ${JSON.stringify(new URL("./worker-video-input.mjs", import.meta.url).href)};\ninstallWorkerVideoInput();\n`;
		let videoWorker, videoReceiveWorker;
		let openEncoder;
		videoInputControl = enabled => {
			if (enabled) {
				openEncoder();
				refreshVideoKeys?.();
			}
			videoWorker?.postMessage({ __agentBrowserVideoInput: { enabled } });
		};

		// Receive video through an independent SDK decoder. Its decoded I420 output
		// is handled in native code instead of an unavailable worker WebGL surface.
		let receiveStart, receiveStarted = false;
		const startVideoReceive = () => {
			if (!videoReceiveReady || !receiveStart || receiveStarted) return;
			receiveStarted = true;
			videoReceiveWorker.postMessage({ command: 136, workerType: "1" });
			videoReceiveWorker.postMessage(receiveStart);
		};


		videoReceiveConfiguration = codecConfiguration(() => {
			if (encryptKeyBytes.length === 32) videoReceiveWorker.postMessage({ command: 156, data: { KK: encryptKeyBytes } });
			videoReceiveWorker.postMessage({ command: 129, data: { userNodeList: buildCurrentUserNodeList() } });
			videoReceiveWorker.postMessage({ command: "ENCRYPT", encrypt: e2eEncrypt });
			videoSubscriptions.set([...rosterState.keys()].filter(id => id !== nodeId).sort((a,b) => a-b).join("\n"));
		});
		openDecoder = () => {
			if (videoReceiveWorker) return;
			videoReceiveWorker = ports.attach(mediaWorker([wrapWorkerCode(videoRaw, "/tmp/video.decode.wasm")]), "video-decode");
			videoReceiveWorker.onmessage = e => {
				const qos = readVideoQos(e.data);
				if (qos) { videoReceiveQos = qos; return; }
				const decoder = readVideoDecoderStats(e.data);
				if (decoder && rosterState.has(decoder.id)) { videoDecoders.set(decoder.id, decoder); return; }
				if (e.data?.status === 30) videoReceiveWorker.postMessage({ command: "DOWNLOAD_WASM_FROM_MAIN_THREAD_OK", data: videoWasm });
				else if (e.data?.status === 7) { videoReceiveReady = true; startVideoReceive(); }
				else if (e.data?.cmd === 133) {
					log(`[video-decode] bridge type=${e.data.transportType}`);
					ports.bridge(videoReceiveWorker, { cmd: 136, transportId: e.data.transportId }, "data",
						netWorker, { cmd: 133, transportType: e.data.transportType, transportId: e.data.transportId }, "port");
				} else if (e.data?.status === 8 || e.data?.status === 2) {
					log(`[video-decode] ready status=${e.data.status}`);
					videoReceiveWorker.postMessage({ command: "RenderInMain" });
					videoReceiveWorker.postMessage({ command: "VideoPlayStatus", data: { isVideoPlayWork: true } });
					videoReceiveConfiguration.start();
					// RenderInMain does not start the SDK canvas renderer's QoS timer.
					// Request QoS independently and retain per-source decoder counters.
					videoReceiveWorker.postMessage({ command: 11, data: { enable: true, pollingInterval: 1000 } });
					videoReceiveWorker.postMessage({ command: 160, data: { isVideo: true, enable: true } });
				} else if (e.data?.status === 0 && e.data.data instanceof Uint8Array) {
					const frame = e.data;
					retainVideoFrame(frame); lastReceivedFrameAt = Date.now();
					if (++videoReceiveFrames % 900 === 1) log(`[video-decode] frames=${videoReceiveFrames} ssrc=${frame.video_ssrc} width=${frame.video_width} height=${frame.video_height} bytes=${frame.data.length}`);
				} else if (e.data?.status === 35 && typeof e.data.data === "string" && !/WSURL|wss?:|https?:|key|token|encrypt/i.test(e.data.data)) {
					log(`[video-decode] ${e.data.data.slice(0, 200)}`);
				} else if (typeof e.data?.status === "number" && e.data.status < 0) log(`[video-decode] error status=${e.data.status}`);
			};
			videoReceiveWorker.onerror = error => { try { error.preventDefault(); } catch {} videoReceiveErrors++; log("[video-decode] worker error"); };
		};
		let encoderStarted = false;
		let netReady = false;
		let videoReady = false;

		function startMediaSession() {
			if (!netReady) return;
			const videoStart = {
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
				platformType: 0, // SDK desktop platform.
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
			};
			if (videoReady && !encoderStarted) {
				encoderStarted = true;
				videoWorker.postMessage({ command: 136, workerType: "0" });
				videoWorker.postMessage(videoStart);
			}
			receiveStart = {
				...videoStart, sendvideo: false, mtu_size: 0,
				websocket_ip_address: wsUrl.replace("mode=2", "mode=5"),
			};
			startVideoReceive();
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
				videoWorker.postMessage({ command: "ENCRYPT", encrypt: e2eEncrypt });
			};
			refreshVideoKeys = sendKeysAndEncrypt;
			sendKeysAndEncrypt();
			setTimeout(sendKeysAndEncrypt, 50);
			setTimeout(sendKeysAndEncrypt, 250);
			setTimeout(sendKeysAndEncrypt, 1000);
			if (!encodeLoopStarted) {
				encodeLoopStarted = true;
				videoWorker.postMessage({ command: 11, data: { enable: true, pollingInterval: 1000 } });
				videoWorker.postMessage({ command: 160, data: { isVideo: true, enable: true } });
				videoWorker.postMessage({ __agentBrowserVideoInput: {
					source: cameraFramePath, snapshotPrefix: filePrefix, enabled: pipeVideoState.videoOn,
					configuration: { width: WIDTH, height: HEIGHT, fps: VIDEO_FPS, ssid: ssrc,
						mtu_size: 1070, isSupportMediaStreamTrackProcessor: false,
						isSupportVideoFrame: false, isSupport2DCanvasDrawFrame: false,
						disableOriginalRatio: false },
				} });
			}
		}

		netWorker.onmessage = e => {
			if (e.data?.status === 30) {
				netWorker.postMessage({ command: "DOWNLOAD_WASM_FROM_MAIN_THREAD_OK", data: netWasm });
			} else if (e.data?.status === 7) {
				netReady = true;
				if (pipeOutput && args["browser-executable"] && !videoDataChannel) {
					videoDataChannel = zoomDataChannel(args["browser-executable"], new URL(wsUrl).hostname, netWorker,
						sdp => pipeOutput(MediaMessage.RTC_OFFER, JSON.stringify({ sdp, type: 2 })),
						() => pipeOutput(MediaMessage.RTC_CLOSED, "video"), log);
				}
				netWorker.postMessage({ command: 136, useTransferRTC: false, isSafar: false, qosoptions: { send: true, recv: true } });
				startMediaSession();
			} else if (e.data?.status === 35 && typeof e.data.data === "string") {
				log(`[net] ${e.data.data}`);
				if (encoderStarted && e.data.data === "VESE") {
					triggerEncodeParams();
				} else if (e.data.data.startsWith("WS_CLOSE")) {
					log("media websocket closed: " + e.data.data);
				}
			}
		};

		openEncoder = () => {
			if (videoWorker) return;
			videoWorker = ports.attach(mediaWorker([videoInputModule, wrapWorkerCode(videoRaw, "/tmp/video.decode.wasm")]), "video-codec");
			videoWorker.onmessage = e => {
				const capture = readVideoCaptureStats(e.data);
				if (capture) { videoCaptureStats = capture; return; }
				const encoder = readVideoEncoderStats(e.data);
				if (encoder) { videoEncoderStats = encoder; return; }
				const qos = readVideoQos(e.data);
				if (qos) { videoQos = qos; return; }
				if (e.data?.__agentBrowserVideoInputStats) {
					Object.assign(videoStats, e.data.__agentBrowserVideoInputStats);
				} else if (e.data?.__agentBrowserVideoInputError) {
					log(`[camera] ${e.data.__agentBrowserVideoInputError}`);
				} else if (e.data?.status === 30) {
					videoWorker.postMessage({ command: "DOWNLOAD_WASM_FROM_MAIN_THREAD_OK", data: videoWasm });
				} else if (e.data?.status === 7) {
					videoReady = true;
					startMediaSession();
				} else if (e.data?.cmd === 133 && e.data?.transportType === 12) {
					log(`bridging transportId=${e.data.transportId}`);
					ports.bridge(
						videoWorker, { cmd: 136, transportId: e.data.transportId }, "data",
						netWorker, { cmd: 133, transportType: e.data.transportType, transportId: e.data.transportId }, "port",
					);
				} else if (e.data?.status === 56) {
					log(`videoWorker SAVE_IV len=${e.data?.data?.length}`);
				} else if (e.data?.status === 8 || e.data?.status === 2) {
					log(`videoWorker status=${e.data.status}, triggering encode`);
					triggerEncodeParams();
				}
			};
			videoWorker.onerror = ignoreWorkerErr("videoWorker");
		};
		netWorker.onerror = ignoreWorkerErr("netWorker");
		if (!lowMemory) openEncoder();
		videoInputControl(pipeVideoState.videoOn);
		if (needDecoder) openDecoder();
	}
	videoInputControl = enabled => { if (enabled) requestVideo(); };
	if (!lowMemory || pipeVideoState.videoOn) await requestVideo();


	const greetedNames = new Set(["PoeTeamBot"]);

	// Start Audio Encoder & Decoder Workers sharing the single netWorker (bs[1][0] & bs[1][1])
	// Roster updates and speech cancellation run outside the audio setup block.
	let lastRwgAudibleAt = 0;
	let syncAudioEncodeKeysAndUnmute = () => {};
	let syncAudioDecodeKeys = () => {};
	const audioWasm = await wasmAsset("audio.encode.wasm");
	const audioRaw = (await ensureAsset("js_audio_process.min.js")).toString("utf8");
	try {
		const audioWsUrl = wsUrl.replace("type=v", "type=a");
		const audioSsrc = Number(args["audio-ssrc"] || 0);
		if (!audioSsrc) throw new Error("Zoom has not assigned an audio SSRC");
		const audioNetWorker = ports.attach(mediaWorker([wrapWorkerCode(netRaw, "/tmp/net.wasm")]), "audio-network");
		let audioNetReady = false;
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
		const audioClockModule = `import { installWorkerAudioClock } from ${JSON.stringify(new URL("./worker-audio-clock.mjs", import.meta.url).href)};\ninstallWorkerAudioClock();\n`;
		const audioWorker = ports.attach(mediaWorker([audioClockModule, wrapWorkerCode(audioRaw, "/tmp/audio.encode.wasm")]), "audio-encode");
		const tapped = pipeOutput ? tapParticipantAudio(audioRaw) : audioRaw;
		const audioDecodeWorker = ports.attach(mediaWorker([audioClockModule, wrapWorkerCode(tapped, "/tmp/audio.encode.wasm")]), "audio-decode");
		if (tapped !== audioRaw) participantAudio = new ParticipantAudio({
			primary:audioDecodeWorker, wasm:audioWasm, selfId:nodeId,
			output:m=>pipeOutput(MediaMessage.TRACK,trackOwner+JSON.stringify(m)),
			createWorker:()=>{
				const code = wrapWorkerCode('globalThis.WebSocket=class {constructor(){throw Error("Offline decoder")}};'+audioRaw,"/tmp/audio.encode.wasm")
					+'\nself.addEventListener("message",({data})=>{if(data.sourcePacket)self.audio_websocket_on_message(data.sourcePacket);});';
				return mediaWorker([audioClockModule,code]);
			}
		});
		if (pipeOutput) audioInputCommand = workerAudioCommands(audioWorker);
		audioWorker.onerror = ignoreWorkerErr("audioWorker");
		audioDecodeWorker.onerror = ignoreWorkerErr("audioDecodeWorker");

		const logAudioWorker = (name, data) => {
			if ([1, 2, 7, 8].includes(data?.status)) log(`[${name}] lifecycle status=${data.status}`);
			const message = typeof data?.data === "string" ? data.data : data?.errorMessage;
			if (message && !/WSURL|wss?:|https?:|key|token|encrypt/i.test(message)) {
				log(`[${name}] status=${data.status} ${message.slice(0, 250)}`);
			} else if (typeof data?.status === "number" && data.status < 0) {
				log(`[${name}] error status=${data.status}`);
			}
		};

		let audioEncodeStarted = false;
		let audioDecodeStarted = false;
		let encodeAudioPort;
		let decodeAudioPort;

		let decodedFrames = 0, decodedPeak = 0;
		const receiveDecodedAudio = ev => {
			if (ev.data?.status === 0 && ev.data.data instanceof Float32Array) {
				audioState.decodedFrame();
				if (!audioState.ready) return;
				const f32 = ev.data.data;
				decodedFrames++;
				for (const sample of f32) decodedPeak = Math.max(decodedPeak, Math.abs(sample));
				if (decodedFrames % 500 === 0) {
					log(`[audio-decode] frames=${decodedFrames} samples=${f32.length} sampleHz=${ev.data.sampleHz} peak=${decodedPeak}`);
					decodedPeak = 0;
				}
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
					const bytes = Buffer.from(pcm16.buffer, pcm16.byteOffset, pcm16.byteLength);
                    if (pipeOutput) pipeOutput(MediaMessage.PCM, bytes);
                    else appendFileSync(`${filePrefix}-pcm-in.raw`, bytes);
					} catch { if (pipeOutput) { speechCommands.failed = true; process.exit(1); } }
				}
			}
		};

		const encodeConfiguration = codecConfiguration(() => {
			try {
				const userNodeList = buildCurrentUserNodeList();
				if (encryptKeyBytes.length === 32) {
					// Apply the signaling server's negotiated key to both codec workers.
					// The combined media socket does not forward its key to both handles.
					audioWorker.postMessage({ command: 156, data: { KK: encryptKeyBytes } });
					audioWorker.postMessage({ command: 133, data: { content_type: "PDU", type: 1, master: false, cmd: Buffer.from(audioKey).toString("base64") } });
				}
				if (userNodeList.length > 0) {
					audioWorker.postMessage({ command: 129, data: { userNodeList } });
				}
				audioWorker.postMessage({ command: "ENCRYPT", encrypt: e2eEncrypt });
				audioWorker.postMessage({ command: "mute", bOn: 1, sharing: false });
			} catch {}
		});
		syncAudioEncodeKeysAndUnmute = encodeConfiguration.update;

		const triggerAudioEncodeParams = () => {
			if (audioEncodeStarted) {
				syncAudioEncodeKeysAndUnmute();
				return;
			}
			audioEncodeStarted = true;
			if (!pipeOutput) encodeAudioPort = ports.open(audioWorker, { command: "encodeAudioPort" });
			audioWorker.postMessage({ command: "startAudioEncode", ssid: audioSsrc, audioMode: 1 });
			// The source is generated PCM; microphone noise suppression can erase tones and speech.
			audioWorker.postMessage({ command: "original_sound_switch", enable: true, highfidelity: false, stereo: false });
			encodeConfiguration.start();
			setTimeout(syncAudioEncodeKeysAndUnmute, 100);
			setTimeout(syncAudioEncodeKeysAndUnmute, 500);
			setTimeout(syncAudioEncodeKeysAndUnmute, 1500);
			if (pipeOutput) {
				audioWorker.postMessage({ __agentBrowserAudioClock: { mode: "encode" } });
				return;
			}
			audioState.encoderStarted();
			let silentTailTicks = 0;
			const stopAudioClock = startMediaClock(lateMs => {
				try { speechPlayout.tick(lateMs, frame => {
				if (frame.kind === "speech") {
					silentTailTicks = 0;
					if (!isSpeakingNow && !pipeOutput) {
						try { audioWorker.postMessage({ command: "mute", bOn: 1, sharing: false }); } catch {}
						muteSignal.set("unmute\n");
					}
					isSpeakingNow = true;
				} else if (frame.kind === "idle" && ++silentTailTicks > 18 && isSpeakingNow) {
					isSpeakingNow = false;
					if (!pipeOutput && !pipeVideoState.videoOn) muteSignal.set("mute\n");
				}
				if (encodeAudioPort.closed) throw new Error("PCM encoder port closed");
				encodeAudioPort.postMessage({ command: 2, buffer: frame.samples });
				}); } catch {
					speechCommands.failed = true;
					stopAudioClock();
					log("[audio-playout] PCM encoder handoff failed; speech output stopped");
				}
			}, 10);
		};

		const configureDecoder = message => { audioDecodeWorker.postMessage(message); participantAudio?.config(message); };
		const decodeConfiguration = codecConfiguration(() => {
			try {
				const userNodeList = buildCurrentUserNodeList();
				if (encryptKeyBytes.length === 32) {
					// Apply the signaling server's negotiated key to both codec workers.
					// The combined media socket does not forward its key to both handles.
					configureDecoder({ command: 156, data: { KK: encryptKeyBytes } });
					configureDecoder({ command: 133, data: { content_type: "PDU", type: 1, master: false, cmd: Buffer.from(audioKey).toString("base64") } });
				}
				if (userNodeList.length > 0) {
					configureDecoder({ command: 129, data: { userNodeList } });
				}
				configureDecoder({ command: "ENCRYPT", encrypt: e2eEncrypt });
			} catch {}
		});
		syncAudioDecodeKeys = decodeConfiguration.update;

		const triggerAudioDecodeParams = () => {
			if (audioDecodeStarted) {
				syncAudioDecodeKeys();
				return;
			}
			audioDecodeStarted = true;
			if (!pipeOutput) {
				decodeAudioPort = ports.open(audioDecodeWorker, { command: "decodeAudioPort" });
				decodeAudioPort.onmessage = receiveDecodedAudio;
			}
			decodeConfiguration.start();
			setTimeout(syncAudioDecodeKeys, 100);
			setTimeout(syncAudioDecodeKeys, 500);
			setTimeout(syncAudioDecodeKeys, 1500);
			if (pipeOutput) {
				audioDecodeWorker.postMessage({ __agentBrowserAudioClock: { mode: "decode" } });
				return;
			}
			startMediaClock(() => {
				decodeAudioPort.postMessage({ status: 1 });
			}, 10);
		};

		audioWorker.onmessage = e => {
			if (e.data?.__agentBrowserAudioClockReady === "encode") { audioState.encoderStarted(); return; }
			if (e.data?.__agentBrowserAudioClockStats) { audioInputStats = e.data.__agentBrowserAudioClockStats; return; }
			if (e.data?.__agentBrowserAudioClockError) { speechCommands.failed = true; log("[audio-playout] worker clock failed"); process.exit(1); }
			logAudioWorker("audioWorker", e.data);
			if (e.data?.status === 30) {
				audioWorker.postMessage({ command: "DOWNLOAD_WASM_FROM_MAIN_THREAD_OK", data: audioWasm });
			} else if (e.data?.status === 1 || e.data?.status === 7) {
				const waitNet = setInterval(() => {
					if (!audioNetReady || (!lowMemory && !encodeLoopStarted)) return;
					clearInterval(waitNet);
					log(`starting audio encode session ssrc=${audioSsrc}`);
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
				ports.bridge(
					audioWorker, { cmd: 136, transportId: e.data.transportId }, "data",
					audioNetWorker, { cmd: 133, transportType: e.data.transportType, transportId: e.data.transportId }, "port",
				);
			} else if (e.data?.status === 2 || e.data?.status === 8) {
				triggerAudioEncodeParams();
			}
		};

		audioDecodeWorker.onmessage = e => {
			if (participantAudio?.receive(e.data)) return;
			if (e.data?.__agentBrowserDecodedAudio) { receiveDecodedAudio({ data: e.data.__agentBrowserDecodedAudio }); return; }
			if (e.data?.__agentBrowserAudioClockError) { speechCommands.failed = true; log("[audio-decode] worker clock failed"); process.exit(1); }
			logAudioWorker("audioDecodeWorker", e.data);
			if (e.data?.status === 30) {
				audioDecodeWorker.postMessage({ command: "DOWNLOAD_WASM_FROM_MAIN_THREAD_OK", data: audioWasm });
			} else if (e.data?.status === 1 || e.data?.status === 7) {
				const waitNet = setInterval(() => {
					if (!audioNetReady || (!lowMemory && !encodeLoopStarted)) return;
					clearInterval(waitNet);
					const audioDecWsUrl = audioWsUrl.replace("mode=2", "mode=5");
					log(`starting audio decode session`);
					audioDecodeWorker.postMessage({ command: 136, workerType: "3" });
					const decodeStart = {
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
					};
					if (participantAudio) participantAudio.begin=decodeStart;
					audioDecodeWorker.postMessage(decodeStart);
				}, 50);
			} else if (e.data?.cmd === 133) {
				log(`bridging audio decode transportId=${e.data.transportId} type=${e.data.transportType}`);
				ports.bridge(
					audioDecodeWorker, { cmd: 136, transportId: e.data.transportId }, "data",
					audioNetWorker, { cmd: 133, transportType: e.data.transportType, transportId: e.data.transportId }, "port",
				);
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
		isRespawn = (await readOptionalText(`${filePrefix}-chat-out-encrypted.jsonl`)).trim().length > 0;
		processedRawInLines = (await readOptionalText(`${filePrefix}-raw-in.jsonl`)).split("\n").filter(Boolean).length;
		processedPlainOutLines = (await readOptionalText(`${filePrefix}-chat-out-plain.jsonl`)).split("\n").filter(Boolean).length;
	} catch {}

	const queueOutgoingPlainChat = (text) => {
		if (!existsSync("/tmp/zoom-rwg-live-voice-enabled")) return;
		try {
			appendFileSync(`${filePrefix}-chat-out-plain.jsonl`, JSON.stringify({ text }) + "\n");
		} catch {}
	};

	


	setInterval(() => {
		try { speechCommands.poll?.(); }
		catch { log("[audio-playout] PCM command stream failed; speech output stopped"); }
	}, 10);
	let previousFaults = "", lastFaultLog = 0, diagnosticWriteFailed = false;
	startAsyncPoll(async () => {
		for (const id of videoDecoders.keys()) if (!rosterState.has(id) || !cameraStates.get(id)) videoDecoders.delete(id);
		const stats = { ...(audioInputStats ?? speechPlayout.snapshot()), at: Date.now(), protocol: speechProtocol,
			workerTransport: ports.nativeBridges ? "message-channel" : "publisher-relay",
			workerHandoffs: ports.snapshot(),
			inferredBoundaries: speechCommands.inferredBoundaries ?? false,
			sourceFailed: speechCommands.failed || audioInputStats?.sourceFailed === true,
			videoTransport: videoDataChannel?.stats ?? { state: "websocket" },
			videoReceive: { frames: videoReceiveFrames, errors: videoReceiveErrors, lastFrameAt: lastReceivedFrameAt,
				ready: videoReceiveReady, qos: videoReceiveQos, sources: retainVideoFrame.stats(), decoders: [...videoDecoders.values()] },
            video: { ...videoStats, qos: videoQos, encoder: videoEncoderStats, capture: videoCaptureStats, enabled: pipeOutput ? pipeVideoState.videoOn : false,
				frameRate: videoStats.activeMs > 0 ? videoStats.intervals * 1000 / videoStats.activeMs : 0 } };
		try {
            if (pipeOutput) { if (audioState.ready) pipeOutput(MediaMessage.STATS, JSON.stringify(stats)); }
            else {
                const path = `${filePrefix}-audio-playout.json`;
                await writeFile(`${path}.tmp`, JSON.stringify(stats), { mode: 0o600 });
                await rename(`${path}.tmp`, path);
            }
			diagnosticWriteFailed = false;
		} catch {
			if (!diagnosticWriteFailed) log("[audio-playout] diagnostic write failed");
			diagnosticWriteFailed = true;
		}
		const faults = JSON.stringify([stats.underruns, stats.lateTicks, stats.errors]);
		if (faults !== previousFaults && (stats.underruns || stats.lateTicks || stats.errors) && Date.now() - lastFaultLog >= 2000) {
			log(`[audio-playout] ${JSON.stringify(stats)}`);
			previousFaults = faults;
			lastFaultLog = Date.now();
		}
	}, 250);

	startAsyncPoll(async () => {
		try {
			if (!pipeOutput) {
				const state = await readOptionalText(`${filePrefix}-video-state.json`);
				if (state) {
					const value = JSON.parse(state);
					if (typeof value?.videoOn === "boolean" && value.videoOn !== pipeVideoState.videoOn) {
						pipeVideoState = value; videoInputControl?.(value.videoOn);
					}
				}
			}
			const rosterText = await readOptionalText(`${filePrefix}-roster.jsonl`);
			if (rosterText) {
				const rLines = rosterText.split("\n").filter(Boolean);
				if (rLines.length < processedRosterLines) processedRosterLines = 0;
				while (processedRosterLines < rLines.length) {
					const rl = rLines[processedRosterLines++];
					try {
						const obj = JSON.parse(rl);
						for (const list of [obj?.body?.add, obj?.body?.update]) {
							if (Array.isArray(list)) {
								for (const u of list) {
									if (u?.id) {
										// Unknown means the client may already be sending video.
										if (!needDecoder && u.id !== nodeId && (u.bVideoOn === true ||
											(u.bVideoOn !== false && (list === obj.body.add || !rosterState.has(u.id))))) requestGallery();
										participantAudio?.update(u, u.dn2 ? decodeZoomName(u.dn2) : undefined);
										if (u.dn2) {
		const rawName = decodeZoomName(u.dn2);
		const dName = rawName;
		rosterNames.set(u.id, dName);
		const prevInfo = rosterState.get(u.id) || { id: "user-" + u.id, nodeId: u.id, name: dName, muted: true, isSelf: u.id === nodeId };
		prevInfo.name = dName || prevInfo.name;
		if (typeof u.muted === "boolean") prevInfo.muted = u.muted;
		if (typeof u.bMuted === "boolean") prevInfo.muted = u.bMuted;
		if (typeof u.bVideoOn === "boolean") prevInfo.videoOn = u.bVideoOn;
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
											const prevInfo = rosterState.get(u.id) || { id: "user-" + u.id, nodeId: u.id, name: rosterNames.get(u.id) || "", muted: true, isSelf: u.id === nodeId };
											const newMuted = typeof u.muted === "boolean" ? u.muted : u.bMuted;
											prevInfo.muted = newMuted;
											rosterState.set(u.id, prevInfo);
										}
										if (u.zoomID) {
			const prev = rosterZoomIds.get(u.id);
			rosterZoomIds.set(u.id, u.zoomID);
			if (prev !== u.zoomID) {
				syncAudioEncodeKeysAndUnmute();
				syncAudioDecodeKeys();
				videoReceiveConfiguration?.update();
			}
		}
									}
								}
							}
						}
						if (Array.isArray(obj?.body?.remove)) {
							for (const u of obj.body.remove) {
								if (u?.id) {
		participantAudio?.remove(u.id);
		const oldName = rosterNames.get(u.id);
		if (oldName) greetedNames.delete(oldName);
		rosterNames.delete(u.id);
		rosterState.delete(u.id);
        cameraStates.remove(u.id);
		rosterZoomIds.delete(u.id);
		videoReceiveConfiguration?.update();
	}
							}
						}
					} catch {}
				}
			}
            const videoStateText = await readOptionalText(`${filePrefix}-video-state.jsonl`);
            const videoLines = videoStateText.split("\n").filter(Boolean);
            if (videoLines.length < processedVideoStateLines) processedVideoStateLines = 0;
            while (processedVideoStateLines < videoLines.length) {
                try {
                    const e = JSON.parse(videoLines[processedVideoStateLines++]);
                    if (cameraStates.apply(e)) {
                        const id = (e.body.id & ~1023) >>> 0;
                        if (!e.body.bVideoOn) retainVideoFrame.pause(id);
                        else if (!needDecoder && id !== nodeId) requestGallery();
                    }
                } catch {}
            }
			const incomingText = await readOptionalText(`${filePrefix}-raw-in.jsonl`);
			if (incomingText && encryptKeyBytes.length === 32) {
				const inLines = incomingText.split("\n").filter(Boolean);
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
						await appendFile(`${filePrefix}-chat-in.jsonl`, JSON.stringify({ id: msgId, sender: senderName, receiver: "Everyone", text: plain }) + "\n");
						
					}
				}
			}
			const outgoingText = await readOptionalText(`${filePrefix}-chat-out-plain.jsonl`);
			if (outgoingText && encryptKeyBytes.length === 32 && (zoomIdBytes.length === 16 || zoomIdBytes.length === 32)) {
				const outLines = outgoingText.split("\n").filter(Boolean);
				while (processedPlainOutLines < outLines.length) {
					const item = JSON.parse(outLines[processedPlainOutLines++]);
					if (item?.text) {
						const encText = await encryptZoomChat(item.text, encryptKeyBytes, zoomIdBytes);
						const payload = JSON.stringify({ text: encText, destNodeID: 0, sn: myZoomIdStr });
						await appendFile(`${filePrefix}-chat-out-encrypted.jsonl`, payload + "\n");
						log(`[chat-out] encrypted and queued: ${item.text}`);
					}
				}
			}
		if (args.primary === "true") {
				try {
					const breakoutControl = await readOptionalText(`${filePrefix}-breakout-control.json`);
					if (breakoutControl) {
						const ctrl = JSON.parse(breakoutControl);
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
					const breakoutActions = await readOptionalText(`${filePrefix}-breakout-actions.jsonl`);
					if (breakoutActions) {
						const aLines = breakoutActions.split("\n").filter(Boolean);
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
					
					if (breakoutState.inRoom && Array.isArray(breakoutState.roomParticipants) && !info.isSelf) {
						if (!breakoutState.roomParticipants.includes(info.name)) continue;
					}
					participants.push({ ...info, videoOn: info.isSelf ? pipeVideoState.videoOn : cameraStates.get(info.nodeId) });
				}
				const domTmp = `${filePrefix}-dom-state.json.tmp`;
				await writeFile(domTmp, JSON.stringify({
					participants,
					// The decoded mix and mute flags do not identify a speaker.
					activeSpeaker: null,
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
				await rename(domTmp, `${filePrefix}-dom-state.json`);
			}
			// Speech arrives asynchronously over the browser media pipe.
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

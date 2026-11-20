import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { codecConfiguration } from "./audio-readiness.mjs";
import { mediaPortBootstrap } from "./zoom-media-ports.mjs";
import { mediaWorkerBootstrap } from "./zoom-media-worker.mjs";

// Use explicitly supplied, already downloaded Zoom assets. This regression
// starts the real codec but never joins a meeting or opens a network connection.
const assets = process.env.ZOOM_CODEC_ASSETS;
for (const [codec, script, binary] of [
    ["audio", "js_audio_process.min.js", "audio.encode.wasm"],
    ["video", "video_s.min.js", "video.decode.wasm"],
]) test.skipIf(!assets)(`holds early roster updates until the real Zoom ${codec} codec has initialized`, async () => {
    const wasm = new Uint8Array(readFileSync(join(assets, binary)));
    const raw = readFileSync(join(assets, script), "utf8");
	const source = mediaPortBootstrap + mediaWorkerBootstrap + `
globalThis.fetch = () => { throw Error('Network disabled in codec regression'); };
globalThis.WebSocket = class { constructor() { throw Error('Network disabled in codec regression'); } };
var DedicatedWorkerGlobalScope = globalThis.constructor;
var wasmUrl = '/tmp/${binary}', wasmExURL = '', isZoomWasm32Bit = false,
shouldLimitWasmMemoryWithoutSAB = false, zoomWasmMaxPages = 4096,
zoomWasmInitialPages = 512, nonsabVB = false;
` + raw;

	async function run(gated) {
		const url = URL.createObjectURL(new Blob([source], { type: "application/javascript" }));
		const worker = new Worker(url);
		const errors = [];
		let ready = false, roster = 1, applied = [], timer;
		const configure = () => {
			applied.push(roster);
			worker.postMessage({ command: 129, data: {
				userNodeList: [{ userid: roster, sn: new Uint8Array(16) }],
			} });
		};
		const configuration = codecConfiguration(configure);
		let complete;
		const done = new Promise(resolve => { complete = resolve; });
		worker.onerror = event => {
			event.preventDefault();
			errors.push(String(event.message).includes("Module._malloc") ? "Module._malloc is not a function" : "Unexpected codec failure");
			complete();
		};
		worker.onmessage = ({ data }) => {
			if (data?.status === 30) {
				// Roster and encoder/socket updates arrive before decoder WASM.
				for (roster = 1; roster <= 3; roster++) {
					if (gated) configuration.update(); else configure();
				}
				roster = 3;
				timer = setTimeout(() => worker.postMessage({ command: "DOWNLOAD_WASM_FROM_MAIN_THREAD_OK", data: wasm }), 100);
			} else if (codec === "video" && data?.status === 7) {
                worker.postMessage({command:136, workerType:"1"});
                worker.postMessage({command:1, sendvideo:false, confId:1, wasmMemorySaveMode:0,
                    isChromeOrEdge:true, renderCapabilitiesDesc:{}, renderConfigDesc:{},
                    renderUserAgentInfo:{browser:{brand:"chrome"},sysinfo:{os:"linux"},gpuinfo:{vendor:"Google"}}});
            } else if (codec === "video" ? data?.status === 8 : data?.status === 1 || data?.status === 7) {
				ready = true;
				if (gated) configuration.start();
				complete();
			}
		};
		const timeout = setTimeout(() => { errors.push("Codec initialization timed out"); complete(); }, 3000);
		try {
			await done;
			await Bun.sleep(100); // Deliver the queued post-initialization roster.
			return { ready, applied, errors };
		} finally {
			clearTimeout(timer); clearTimeout(timeout);
			worker.terminate(); URL.revokeObjectURL(url);
		}
	}

	const unguarded = await run(false);
	expect(unguarded.errors).toContain("Module._malloc is not a function");
	const guarded = await run(true);
	expect(guarded).toEqual({ ready: true, applied: [3], errors: [] });
}, 10000);

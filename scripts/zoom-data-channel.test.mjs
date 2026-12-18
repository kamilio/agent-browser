import { test, expect } from "bun:test";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import {
	installZoomDataChannel,
	zoomDataChannel,
} from "./zoom-data-channel.mjs";
import { mediaPortBootstrap } from "./zoom-media-ports.mjs";
import { mediaWorkerBootstrap } from "./zoom-media-worker.mjs";

test("a failed child closes Zoom signaling before reconnecting and shutdown releases its child", async () => {
	const dir = mkdtempSync(resolve(".channel-test-"));
	const binary = join(dir, "peer.mjs");
	const protocol = pathToFileURL(
		resolve(import.meta.dir, "media-pipe.mjs"),
	).href;
	writeFileSync(
		binary,
		`#!${process.execPath}
import { MediaDecoder, mediaWriter } from ${JSON.stringify(protocol)};
const write = mediaWriter(process.stdout);
write(4, Buffer.from([0, 1, 0, 0, 0]));
write(3, String(process.pid));
const decoder = new MediaDecoder((kind, data) => {
  if (kind === 3) {
    write(4, Buffer.from([6, 2, 0, 0, 0]));
    write(2, "open");
  } else {
    write(4, Buffer.from([7, 3, 0, 0, 0]));
    write(1, data);
  }
});
process.stdin.on("data", bytes => decoder.push(bytes));
process.stdin.on("end", () => process.exit());
`,
		{ mode: 0o700 },
	);
	const worker = new EventTarget();
	const events = [],
		pids = [],
		packets = [];
	worker.postMessage = ({ __agentBrowserDataChannel: message }) => {
		if (message.kind === "data") packets.push(Buffer.from(message.data));
		else events.push(message.kind);
	};
	const wait = async (check) => {
		const until = Date.now() + 2500;
		while (!check()) {
			if (Date.now() > until) throw Error("Transport lifecycle timed out");
			await Bun.sleep(5);
		}
	};
	const alive = (pid) => {
		try {
			process.kill(pid, 0);
			return true;
		} catch {
			return false;
		}
	};
	const listeners = process.listenerCount("exit");
	let transport;
	try {
		transport = zoomDataChannel(
			binary,
			"127.0.0.1",
			worker,
			(offer) => {
				pids.push(Number(offer));
				events.push("offer");
				transport.answer("synthetic-answer");
			},
			() => events.push("signaling-close"),
			() => {},
		);
		await wait(() => transport.stats.state === "open");
		expect(transport.stats.timing.native).toEqual({ route: 1, open: 2 });
		worker.dispatchEvent(new MessageEvent("message", {
			data: { __agentBrowserDataChannel: { kind: "data", data: new Uint8Array([42]) } },
		}));
		await wait(() => packets.length === 1);
		expect(transport.stats.timing.native.firstData).toBe(3);
		expect(transport.stats.receivedKinds).toEqual({ 42: 1 });
		expect(transport.stats.timing.firstData).toBeGreaterThanOrEqual(transport.stats.timing.open);
		packets.length = 0;
		process.kill(pids[0]);
		await wait(() => pids.length === 2 && transport.stats.state === "open");
		expect(transport.stats.timing.native).toEqual({ route: 1, open: 2 });
		expect(transport.stats.timing.firstData).toBeUndefined();
		expect(transport.stats.receivedKinds).toEqual({});
		expect(transport.stats.timing.answer).toBeGreaterThanOrEqual(transport.stats.timing.offer);
		expect(transport.stats.timing.open).toBeGreaterThanOrEqual(transport.stats.timing.answer);
		expect(events).toEqual([
			"offer",
			"open",
			"signaling-close",
			"close",
			"offer",
			"open",
		]);
		expect(transport.stats.reconnects).toBe(1);
		const bytes = new Uint8Array([0, 1, 127, 255]);
		worker.dispatchEvent(
			new MessageEvent("message", {
				data: { __agentBrowserDataChannel: { kind: "data", data: bytes } },
			}),
		);
		await wait(() => packets.length === 1);
		expect(packets[0]).toEqual(Buffer.from(bytes));
		transport.close();
		transport.close();
		await wait(() => pids.every((pid) => !alive(pid)));
		expect(transport.stats.state).toBe("closed");
		expect(events.at(-1)).toBe("close");
		expect(process.listenerCount("exit")).toBe(listeners);
		await Bun.sleep(50);
		expect(pids).toHaveLength(2);
	} finally {
		transport?.close();
		for (const pid of pids) if (alive(pid)) process.kill(pid);
		rmSync(dir, { recursive: true, force: true });
	}
});

test("a missing helper retains WebSocket fallback and can stop during retry", async () => {
	const worker = new EventTarget();
	worker.postMessage = () => {
		throw Error("No channel should open");
	};
	const dir = mkdtempSync(resolve(".channel-test-"));
	const listeners = process.listenerCount("exit");
	const transport = zoomDataChannel(
		join(dir, "missing"),
		"127.0.0.1",
		worker,
		() => {},
		() => {},
		() => {},
	);
	try {
		for (let n = 0; n < 100 && !transport.stats.reconnects; n++)
			await Bun.sleep(5);
		expect(transport.stats.state).toBe("websocket");
		expect(transport.stats.offers).toBe(0);
		expect(transport.stats.reconnects).toBe(1);
	} finally {
		transport.close();
		rmSync(dir, { recursive: true, force: true });
	}
	expect(process.listenerCount("exit")).toBe(listeners);
});

const assets = process.env.ZOOM_CODEC_ASSETS;
test.skipIf(!assets)(
	"the real Zoom network worker opens, closes and reopens the native video transport",
	async () => {
		const wasm = new Uint8Array(readFileSync(join(assets, "net.wasm")));
		const script = readFileSync(join(assets, "net_thread.min.js"), "utf8");
		const source =
			mediaPortBootstrap +
			mediaWorkerBootstrap +
			`
        (${installZoomDataChannel.toString()})();
        globalThis.fetch=()=>{throw Error('Network disabled in codec regression');};
        globalThis.WebSocket=class {constructor(){throw Error('Network disabled in codec regression');}};
        var DedicatedWorkerGlobalScope=globalThis.constructor;
        var wasmUrl='/tmp/net.wasm',wasmExURL='',isZoomWasm32Bit=false,
        shouldLimitWasmMemoryWithoutSAB=false,zoomWasmMaxPages=4096,zoomWasmInitialPages=512,nonsabVB=false;
    ` +
			script;
		const url = URL.createObjectURL(
			new Blob([source], { type: "application/javascript" }),
		);
		const worker = new Worker(url);
		let timeout;
		try {
			const events = [];
			await new Promise((resolve, reject) => {
				timeout = setTimeout(
					() => reject(Error("Native transport worker lifecycle timed out")),
					5000,
				);
				worker.onerror = (e) => {
					e.preventDefault();
					reject(Error("Native transport worker failed"));
				};
				worker.onmessage = ({ data }) => {
					if (data.status === 30)
						worker.postMessage({
							command: "DOWNLOAD_WASM_FROM_MAIN_THREAD_OK",
							data: wasm,
						});
					if (data.status === 7) {
						worker.postMessage({
							command: 136,
							useTransferRTC: false,
							isSafar: false,
							qosoptions: { send: true, recv: true },
						});
						worker.postMessage({ __agentBrowserDataChannel: { kind: "open" } });
					}
					if (data.id !== "native-video") return;
					if (data.cmd === 124) {
						events.push("open");
						if (events.length === 3) resolve();
						else
							worker.postMessage({
								__agentBrowserDataChannel: { kind: "close" },
							});
					}
					if (data.cmd === 126) {
						events.push("close");
						worker.postMessage({ __agentBrowserDataChannel: { kind: "open" } });
					}
				};
			});
			expect(events).toEqual(["open", "close", "open"]);
		} finally {
			clearTimeout(timeout);
			worker.terminate();
			URL.revokeObjectURL(url);
		}
	},
);

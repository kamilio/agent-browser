import assert from "node:assert/strict";
import test from "node:test";
import vm from "node:vm";
import { mediaWorkerBootstrap } from "./zoom-media-worker.mjs";

function transport({ failDiagnostics = false } = {}) {
	const packets = [];
	const diagnostics = [];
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
		setTimeout() {},
		setInterval() {},
		Uint8Array, ArrayBuffer, MessageEvent,
		postMessage(message) {
			if (failDiagnostics) throw new Error("diagnostics unavailable");
			diagnostics.push(message);
		},
	});
	vm.runInContext(mediaWorkerBootstrap, context);
	return { socket: new context.WebSocket("wss://example.test/media?type=a"), packets, diagnostics };
}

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

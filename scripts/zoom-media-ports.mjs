// Native channels connect codec and network workers without forwarding through
// the publisher. Older Bun runtimes keep the Worker.postMessage compatibility
// path because Bun 1.3.8's concurrent MessagePortChannel queue could race.
const TAG = "__agentBrowserMediaPort";

// Keep the old task-queue transport for runtimes with the known native-port
// race. The installed 1.4.2 runtime passes concurrent native-port stress.
export function nativeMediaBridgesAvailable() {
	const version = globalThis.Bun?.version?.match(/^(\d+)\.(\d+)\.(\d+)/)?.slice(1).map(Number);
	return Boolean(version && (version[0] > 1 || version[0] === 1 &&
		(version[1] > 4 || version[1] === 4 && version[2] >= 2)));
}

function installMediaPorts() {
	const tag = "__agentBrowserMediaPort";
	const ports = new Map();
	const clock = () => performance.timeOrigin + performance.now();
	let receiveDelayMs = 0;
	class MediaPort extends EventTarget {
		constructor(id) {
			super();
			this.id = id;
			this.started = false;
			this.closed = false;
			this.pending = [];
			this.handler = null;
		}
		set onmessage(handler) { this.handler = handler; if (handler) this.start(); }
		get onmessage() { return this.handler; }
		postMessage(data) {
			if (!this.closed) {
				self.postMessage({ [tag]: { id: this.id, data, sentAt: clock(), receiveDelayMs } });
				receiveDelayMs = 0;
			}
		}
		start() {
			if (this.closed) return;
			this.started = true;
			for (const data of this.pending.splice(0)) this.deliver(data);
		}
		close() {
			if (this.closed) return;
			this.closed = true;
			this.pending.length = 0;
			ports.delete(this.id);
			self.postMessage({ [tag]: { id: this.id, close: true } });
		}
		deliver(data) {
			if (this.closed) return;
			if (!this.started) { this.pending.push(data); return; }
			const event = new MessageEvent("message", { data });
			this.handler?.call(this, event);
			this.dispatchEvent(event);
		}
	}
	self.addEventListener("message", event => {
		const packet = event.data?.[tag];
		if (!packet) return;
		event.stopImmediatePropagation();
		if (Number.isFinite(packet.sentAt)) receiveDelayMs = Math.max(receiveDelayMs, clock() - packet.sentAt);
		if (packet.bind) {
			const port = packet.port ?? new MediaPort(packet.id);
			ports.set(packet.id, port);
			if (packet.port) port.addEventListener("close", () => ports.delete(packet.id));
			const message = packet.bind.message;
			if (packet.bind.field) message[packet.bind.field] = port;
			const bound = new MessageEvent("message", { data: message });
			Object.defineProperty(bound, "ports", { value: [port] });
			self.dispatchEvent(bound);
		} else {
			const port = ports.get(packet.id);
			if (packet.close) port?.close();
			else port?.deliver(packet.data);
		}
	});
}

export const mediaPortBootstrap = `(${installMediaPorts.toString()})();\n`;

export class MediaPortRouter {
	#nextId = 0;
	#workers = new WeakMap();
	#timings = new Set();
	constructor({ nativeBridges = nativeMediaBridgesAvailable() } = {}) {
		this.nativeBridges = nativeBridges;
	}
	attach(worker, label = `worker-${this.#timings.size + 1}`) {
		if (this.#workers.has(worker)) return worker;
		const ports = new Map();
		this.#workers.set(worker, ports);
		const timing = { worker: label, messages: 0, maxFromWorkerMs: 0, maxToWorkerMs: 0 };
		this.#timings.add({ reference: new WeakRef(worker), timing });
		worker.addEventListener("message", event => {
			if (event.data?.__agentBrowserWorkerHealth) {
				event.stopImmediatePropagation();
				timing.health = event.data.__agentBrowserWorkerHealth;
				return;
			}
			const packet = event.data?.[TAG];
			if (!packet) return;
			event.stopImmediatePropagation();
			timing.messages++;
			if (Number.isFinite(packet.sentAt)) timing.maxFromWorkerMs = Math.max(timing.maxFromWorkerMs,
				performance.timeOrigin + performance.now() - packet.sentAt);
			if (Number.isFinite(packet.receiveDelayMs)) timing.maxToWorkerMs = Math.max(timing.maxToWorkerMs, packet.receiveDelayMs);
			const port = ports.get(packet.id);
			if (port && !port.closed) {
				if (packet.close) port.close();
				else port.onmessage?.({ data: packet.data });
			}
		});
		return worker;
	}
	/** Handoff delays across actual worker queues. Reset after codec startup so
	 * initialization does not hide a later stall during speech. */
	snapshot(reset = false) {
		const rows = [];
		for (const entry of this.#timings) {
			if (!entry.reference.deref()) { this.#timings.delete(entry); continue; }
			const { timing } = entry;
			const result = { ...timing };
			if (reset) {
				timing.messages = timing.maxFromWorkerMs = timing.maxToWorkerMs = 0;
				delete timing.health;
				try { entry.reference.deref()?.postMessage({ __agentBrowserResetWorkerHealth: true }); } catch {}
			}
			rows.push(result);
		}
		return rows;
	}
	open(worker, message, field) {
		this.attach(worker);
		const id = ++this.#nextId;
		const ports = this.#workers.get(worker);
		const port = {
			onmessage: null,
			onclose: null,
			closed: false,
			postMessage(data) {
				if (!port.closed) worker.postMessage({ [TAG]: { id, data, sentAt: performance.timeOrigin + performance.now() } });
			},
			close() {
				if (port.closed) return;
				port.closed = true;
				ports.delete(id);
				worker.postMessage({ [TAG]: { id, close: true } });
				port.onclose?.();
			},
		};
		ports.set(id, port);
		worker.postMessage({ [TAG]: { id, bind: { message, field } } });
		return port;
	}
	bridge(leftWorker, leftMessage, leftField, rightWorker, rightMessage, rightField) {
		if (this.nativeBridges) {
			// Media packets travel directly between codec and network workers.
			// The publisher owns only lifecycle control, never the data forwarding.
			const channel = new MessageChannel();
			const endpoints = [];
			let closed = false;
			const close = () => {
				if (closed) return;
				closed = true;
				for (const { worker, id } of endpoints) {
					try { worker.postMessage({ [TAG]: { id, close: true } }); } catch { /* Worker already exited. */ }
				}
			};
			try {
				for (const [worker, message, field, port] of [[leftWorker, leftMessage, leftField, channel.port1],
					[rightWorker, rightMessage, rightField, channel.port2]]) {
					const id = ++this.#nextId;
					worker.postMessage({ [TAG]: { id, bind: { message, field }, port } }, [port]);
					endpoints.push({ worker, id });
				}
			} catch (error) {
				close(); channel.port1.close(); channel.port2.close();
				throw error;
			}
			return { close };
		}
		const left = this.open(leftWorker, leftMessage, leftField);
		const right = this.open(rightWorker, rightMessage, rightField);
		left.onmessage = event => right.postMessage(event.data);
		right.onmessage = event => left.postMessage(event.data);
		left.onclose = () => right.close();
		right.onclose = () => left.close();
		return { close() { left.close(); right.close(); } };
	}
}

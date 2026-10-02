// Bun 1.3.8's native MessagePortChannel queue can race when media workers
// append and drain it concurrently. Keep codec and socket workers separate,
// but route their data over Worker.postMessage, whose task queue is thread-safe.
const TAG = "__agentBrowserMediaPort";

function installMediaPorts() {
	const tag = "__agentBrowserMediaPort";
	const ports = new Map();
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
			if (!this.closed) self.postMessage({ [tag]: { id: this.id, data } });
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
		if (packet.bind) {
			const port = new MediaPort(packet.id);
			ports.set(packet.id, port);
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
	attach(worker) {
		if (this.#workers.has(worker)) return worker;
		const ports = new Map();
		this.#workers.set(worker, ports);
		worker.addEventListener("message", event => {
			const packet = event.data?.[TAG];
			if (!packet) return;
			event.stopImmediatePropagation();
			const port = ports.get(packet.id);
			if (port && !port.closed) {
				if (packet.close) port.close();
				else port.onmessage?.({ data: packet.data });
			}
		});
		return worker;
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
				if (!port.closed) worker.postMessage({ [TAG]: { id, data } });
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
		const left = this.open(leftWorker, leftMessage, leftField);
		const right = this.open(rightWorker, rightMessage, rightField);
		left.onmessage = event => right.postMessage(event.data);
		right.onmessage = event => left.postMessage(event.data);
		left.onclose = () => right.close();
		right.onclose = () => left.close();
		return { close() { left.close(); right.close(); } };
	}
}

import { spawn } from "node:child_process";
import { MediaDecoder, mediaWriter } from "./media-pipe.mjs";

// Runs before the SDK network worker. The SDK's existing channel adapter owns
// packet routing, bandwidth feedback and switching away from WebSockets.
export function installZoomDataChannel() {
	let channel;
	self.addEventListener("message", ({ data }) => {
		const message = data?.__agentBrowserDataChannel;
		if (!message) return;
		if (message.kind === "open") {
			if (channel)
				self.onmessage({ data: { command: 135, id: "native-video" } });
			channel = {
				readyState: "connecting",
				bufferedAmount: 0,
				send(bytes) {
					self.postMessage({
						__agentBrowserDataChannel: {
							kind: "data",
							data: new Uint8Array(bytes).slice(),
						},
					});
				},
				close() {
					if (this.readyState === "closed") return;
					this.readyState = "closed";
					this.onclose?.({ type: "close" });
				},
			};
			self.onmessage({
				data: {
					command: 134,
					id: "native-video",
					type: 3,
					channel,
					transportlists: [128],
					tag: "",
				},
			});
			channel.readyState = "open";
			channel.onopen?.({ type: "open" });
		} else if (message.kind === "data" && channel?.readyState === "open") {
			const bytes = message.data;
			channel.onmessage?.({
				data: bytes.buffer.slice(
					bytes.byteOffset,
					bytes.byteOffset + bytes.byteLength,
				),
			});
		} else if (message.kind === "close" && channel) {
			self.onmessage({ data: { command: 135, id: "native-video" } });
			channel = undefined;
		}
	});
}

export function zoomDataChannel(binary, gateway, worker, offer, closed, log) {
	let child,
		write,
		opened = false,
		stopped = false,
		retry,
		deadline;
	const stats = {
		state: "connecting",
		received: 0,
		sent: 0,
		reconnects: 0,
		offers: 0,
		answers: 0,
		timing: {},
	};
	const phases = ["route", "offer", "answer", "ice", "dtls", "sctp", "open", "firstData"];
	let started;
	const post = (kind, data) =>
		worker.postMessage({ __agentBrowserDataChannel: { kind, data } });
	const start = () => {
		if (stopped) return;
		opened = false;
		stats.state = "connecting";
		started = performance.now();
		stats.timing = { native: {} };
		stats.receivedKinds = {};
		let offered = false;
		const process = (child = spawn(binary, ["--zoom-data-channel", gateway], {
			stdio: ["pipe", "pipe", "ignore"],
		}));
		write = mediaWriter(process.stdin);
		const decoder = new MediaDecoder((kind, bytes) => {
			if (kind === 3) {
				stats.timing.offer = performance.now() - started;
				offered = true;
				stats.offers++;
				offer(bytes.toString());
			} else if (kind === 2 && bytes.toString() === "open") {
				stats.timing.open = performance.now() - started;
				clearTimeout(deadline);
				opened = true;
				stats.state = "open";
				post("open");
				log("native video data channel opened");
			} else if (kind === 1 && opened) {
				stats.timing.firstData ??= performance.now() - started;
				stats.received++;
				if (bytes.length) stats.receivedKinds[bytes[0]] = (stats.receivedKinds[bytes[0]] || 0) + 1;
				post("data", bytes);
			} else if (kind === 4 && bytes.length === 5 && bytes[0] < phases.length) {
				stats.timing.native[phases[bytes[0]]] = bytes.readUInt32LE(1);
			} else throw Error("Invalid data-channel response");
		});
		process.stdout.on("data", (bytes) => {
			if (child !== process) return;
			try {
				decoder.push(bytes);
			} catch {
				process.kill();
			}
		});
		process.stdout.on("error", () => process.kill());
		process.on("error", () => {});
		process.on("close", () => {
			clearTimeout(deadline);
			if (child !== process) return;
			child = undefined;
			write = undefined;
			const wasOpen = opened;
			if (offered) closed();
			if (opened) post("close");
			opened = false;
			stats.state = "websocket";
			if (!stopped) {
				log("native video data channel closed; reconnecting");
				stats.reconnects++;
				retry = setTimeout(
					start,
					wasOpen ? 0 : Math.min(30000, stats.reconnects * 2000),
				);
			}
		});
		deadline = setTimeout(() => process.kill(), 15000);
	};
	const onMessage = ({ data }) => {
		const message = data?.__agentBrowserDataChannel;
		if (message?.kind === "data" && opened) {
			try {
				write(1, message.data);
				stats.sent++;
			} catch {
				child?.kill();
			}
		}
	};
	worker.addEventListener("message", onMessage);
	const close = () => {
		if (stopped) return;
		stopped = true;
		clearTimeout(retry);
		clearTimeout(deadline);
		worker.removeEventListener("message", onMessage);
		process.removeListener("exit", close);
		if (opened) post("close");
		opened = false;
		stats.state = "closed";
		child?.kill();
		child = undefined;
		write = undefined;
	};
	process.once("exit", close);
	start();
	return {
		stats,
		close,
		answer(sdp) {
			if (!opened && write) {
				try {
					write(3, sdp);
					stats.timing.answer = performance.now() - started;
					stats.answers++;
				} catch {
					child?.kill();
				}
			}
		},
	};
}

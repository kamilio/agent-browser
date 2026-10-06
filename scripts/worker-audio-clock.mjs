import { startMediaClock } from "./media-clock.mjs";
import { PcmPlayout } from "./pcm-playout.mjs";
import { applySpeechCommand } from "./media-pipe.mjs";

/** Own the audio sample clock beside the codec. Publisher stalls may delay new
 * commands or diagnostics, but cannot interrupt already buffered PCM. */
export function installWorkerAudioClock() {
	const emit = self.postMessage.bind(self);
	let mode, channel, stopClock, statsTimer, playout, failed = false, closed = false;
	const snapshot = () => {
		if (playout) emit({ __agentBrowserAudioClockStats: { ...playout.snapshot(), sourceFailed: failed } });
	};
	const close = () => {
		closed = true;
		stopClock?.(); clearInterval(statsTimer);
		channel?.port1.close(); channel?.port2.close();
		playout?.cancel();
	};
	const fail = () => {
		if (failed) return;
		failed = true; close(); snapshot();
		emit({ __agentBrowserAudioClockError: "Audio worker command or codec handoff failed" });
	};
	self.addEventListener("message", event => {
		const control = event.data?.__agentBrowserAudioClock;
		if (!control) return;
		event.stopImmediatePropagation();
		if (failed) return;
		try {
			if (control.close) { close(); snapshot(); return; }
			if (closed) throw Error("Audio clock closed");
			if (control.mode) {
				if (mode || !["encode", "decode"].includes(control.mode)) throw Error("Invalid audio clock mode");
				mode = control.mode; channel = new MessageChannel();
				channel.port1.addEventListener("close", () => { if (!closed) fail(); });
				channel.port1.addEventListener("messageerror", fail);
				const bound = new MessageEvent("message", { data: {
					command: mode === "encode" ? "encodeAudioPort" : "decodeAudioPort",
				} });
				Object.defineProperty(bound, "ports", { value: [channel.port2] });
				self.dispatchEvent(bound);
				if (mode === "encode") {
					playout = new PcmPlayout();
					stopClock = startMediaClock(lateMs => {
						try { playout.tick(lateMs, frame => channel.port1.postMessage({ command: 2, buffer: frame.samples })); }
						catch { fail(); }
					}, 10);
					statsTimer = setInterval(snapshot, 250);
					snapshot();
				} else {
					channel.port1.onmessage = ({ data }) => {
						try { if (!closed) emit({ __agentBrowserDecodedAudio: data }); } catch { fail(); }
					};
					stopClock = startMediaClock(() => {
						try { channel.port1.postMessage({ status: 1 }); } catch { fail(); }
					}, 10);
				}
				emit({ __agentBrowserAudioClockReady: mode });
			} else if (control.command && playout) {
				applySpeechCommand(playout, Buffer.from(control.command));
				emit({ __agentBrowserAudioCommandAck: control.id });
			} else throw Error("Audio clock not initialized");
		} catch { fail(); }
	});
}

/** Bound commands in flight even if a codec worker stops consuming messages. */
export function workerAudioCommands(worker, maxPending = 32) {
	let next = 0, failed = false;
	const pending = new Set();
	worker.addEventListener("message", event => {
		if (event.data?.__agentBrowserAudioClockError) failed = true;
		const id = event.data?.__agentBrowserAudioCommandAck;
		if (Number.isInteger(id)) { pending.delete(id); event.stopImmediatePropagation(); }
	});
	return command => {
		if (failed || pending.size >= maxPending) throw Error("Audio worker stopped consuming commands");
		const id = ++next; pending.add(id);
		try { worker.postMessage({ __agentBrowserAudioClock: { id, command } }); }
		catch (error) { pending.delete(id); failed = true; throw error; }
	};
}

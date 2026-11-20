import { selfVideoFrames } from "./received-video-frames.mjs";
import { cameraFrameSource } from "./camera-frame-source.mjs";
import { startVideoClock } from "./video-clock.mjs";

/** Keep camera receipt and encoder submission on the codec worker. The publisher
 * owns controls and small diagnostics, but never forwards RGBA frame buffers. */
export function installWorkerVideoInput() {
	const emit = self.postMessage.bind(self);
	const ownedBuffers = new WeakSet();
	const dispatch = data => self.dispatchEvent(new MessageEvent("message", { data }));
	const stats = { frames: 0, skippedTicks: 0, repeatedFrames: 0, maxLateMs: 0,
		maxSourceAgeMs: 0, maxFrameGapMs: 0, longestFrameGap: null, sourceFailed: false, lastFrameAt: 0,
		intervals: 0, activeMs: 0, releasedBuffers: 0 };
	let preview;
	let source, stopClock, configuration, enabled = false, encoding = false, lastFrame, lastSample, lastFrameAt, lastError;
	const publish = () => emit({ __agentBrowserVideoInputStats: { ...stats, enabled } });
	const stopEncoding = (resetClock = true) => {
		if (encoding) dispatch({ command: "stopVideoEncode", ssid: configuration.ssid });
		encoding = false; lastFrame = undefined;
		if (resetClock) { lastFrameAt = undefined; lastSample = undefined; }
	};
	const pump = ({ lateMs = 0, skipped = 0 } = {}) => {
		if (!enabled || !configuration) return;
		try {
			if (!source) throw Error("No external camera frame source configured");
			const sample = source.read({ consume: true });
			stats.skippedTicks += skipped;
			stats.maxLateMs = Math.max(stats.maxLateMs, lateMs);
			stats.maxSourceAgeMs = Math.max(stats.maxSourceAgeMs, sample.ageMs);
			if (sample.sequence === lastFrame) { stats.repeatedFrames++; publish(); return; }
			lastFrame = sample.sequence;
			stats.sourceFailed = false;
			lastError = undefined;
			if (!encoding) {
				dispatch({ command: "startVideoEncode", ...configuration });
				encoding = true;
			}
			preview?.(sample.rgba, configuration.width, configuration.height, sample.at);
			ownedBuffers.add(sample.rgba.buffer);
			dispatch({ command: "encodeVideoFrame", data: sample.rgba,
				stride: configuration.width, x: 0, y: 0,
				frame_width: configuration.width, frame_height: configuration.height, rotation: 0 });
			const now = performance.now();
			if (lastFrameAt !== undefined) {
				const interval = now - lastFrameAt;
				if (interval > stats.maxFrameGapMs) {
					stats.maxFrameGapMs = interval;
					stats.longestFrameGap = { at: Date.now(), durationMs: interval,
						sourceIntervalMs: sample.at - lastSample.at,
						sourceSequenceDelta: Number(sample.sequence - lastSample.sequence),
						sourceAgeMs: sample.ageMs, previousSourceAgeMs: lastSample.ageMs };
				}
				stats.activeMs += interval; stats.intervals++;
			}
			lastSample = { at: sample.at, sequence: sample.sequence, ageMs: sample.ageMs };
			lastFrameAt = now; stats.lastFrameAt = Date.now(); stats.frames++;
		} catch (error) {
			if (error.message === "Camera stream awaiting first frame") { publish(); return; }
			stats.sourceFailed = true;
			stopEncoding(false);
			if (lastError !== error.message) emit({ __agentBrowserVideoInputError: error.message });
			lastError = error.message;
		}
		publish();
	};
	self.addEventListener("message", event => {
		const control = event.data?.__agentBrowserVideoInput;
		if (!control) return;
		event.stopImmediatePropagation();
		if (control.configuration) {
			stopEncoding(); stopClock?.(); source?.close();
			configuration = control.configuration;
			preview = control.snapshotPrefix ? selfVideoFrames(control.snapshotPrefix, (configuration.ssid & ~1023) >>> 0) : undefined;
			source = control.source ? cameraFrameSource(control.source) : undefined;
			if (source?.watch) source.watch(() => pump());
			else if (source) stopClock = startVideoClock(pump, configuration.fps);
		}
		if (typeof control.enabled === "boolean") enabled = control.enabled;
		if (control.close) {
			enabled = false; stopClock?.(); source?.close(); source = undefined;
		}
		if (!enabled) stopEncoding();
		else pump();
		publish();
	});
	// Some SDK paths return consumed/dropped RGBA buffers to the capture owner;
	// its current Chrome path leaves them to GC. Own the original buffer in both
	// cases. A return preserves detachment locally, without forwarding megabytes
	// to the publisher. Weak ownership also avoids retaining unreturned buffers.
	self.postMessage = (message, transfer) => {
		const bytes = message?.data;
		const buffers = Array.isArray(transfer) ? transfer : transfer?.transfer;
		if (ArrayBuffer.isView(bytes) && ownedBuffers.has(bytes.buffer) && buffers?.includes(bytes.buffer)) {
			ownedBuffers.delete(bytes.buffer);
			structuredClone(null, { transfer: [bytes.buffer] });
			stats.releasedBuffers++;
			return;
		}
		return emit(message, transfer);
	};
}

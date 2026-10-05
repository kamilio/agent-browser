import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { AppendedPcmSource } from "./appended-pcm-source.mjs";

/** New publishers must still accept the raw PCM written by an installed older
 * browser. Select the protocol explicitly; do not silently wait on the wrong file. */
export function createZoomSpeechSource(prefix, playout, {
	protocol = "raw-v0", now = () => performance.now(), humanAudible = () => false,
} = {}) {
	if (protocol !== "raw-v0") throw new Error("Unsupported Zoom speech protocol");
	const sources = [
		[24000, new AppendedPcmSource(`${prefix}-speech-24k.pcm`, 2, { skipExisting: true, maxBytes: 24000 })],
		[16000, new AppendedPcmSource(`${prefix}-speech-in.pcm`, 2, { skipExisting: true, maxBytes: 24000 })],
	];
	let lastAppend = 0, rate = null;
	return {
		failed: false,
		// Raw PCM has no reply boundaries. Its inferred underrun counts must
		// never be presented as equivalent to the pipe protocol's continuity checks.
		inferredBoundaries: true,
		poll() {
			if (this.failed) return;
			try {
				const clear = `${prefix}-speech-clear.signal`;
				if (existsSync(clear) && readFileSync(clear, "utf8").trim()) {
					writeFileSync(clear, "");
					if (humanAudible()) { playout.cancel(); rate = null; }
				}
				for (const [sampleRate, source] of sources) {
					const pcm = source.read();
					if (!pcm) continue;
					if (rate !== sampleRate) {
						if (playout.input) playout.finish();
						playout.begin(sampleRate);
						rate = sampleRate;
					}
					playout.append(pcm);
					lastAppend = now();
				}
				if (playout.input && now() - lastAppend >= 250) { playout.finish(); rate = null; }
			} catch {
				this.failed = true;
				playout.stats.errors++;
				playout.cancel();
				throw new Error("Legacy PCM source failed; speech output stopped");
			}
		},
	};
}

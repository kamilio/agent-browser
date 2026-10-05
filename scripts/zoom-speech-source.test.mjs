import { expect, test } from "bun:test";
import { appendFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createZoomSpeechSource } from "./zoom-speech-source.mjs";
import { PcmPlayout } from "./pcm-playout.mjs";

test("the publisher receives speech from an older raw-v0 browser", () => {
	const protocol = "raw-v0";
	const directory = mkdtempSync(join(tmpdir(), "zoom-protocol-"));
	try {
		const prefix = join(directory, "media"), playout = new PcmPlayout();
		let now = 0;
		const source = createZoomSpeechSource(prefix, playout, { protocol, now: () => now, offset: 0 });
		const pcm = Buffer.alloc(4800);
		for (let i = 0; i < 2400; i++) pcm.writeInt16LE(2000, i * 2);
		appendFileSync(`${prefix}-speech-24k.pcm`, pcm);
		let samples = 0;
		for (; now < 500; now += 10) { source.poll(); samples += playout.tick().valid; }
		expect(samples).toBe(4800);
		expect(playout.snapshot()).toMatchObject({ emittedSamples: 4800, queuedMs: 0, completedStreams: 1 });
	} finally { rmSync(directory, { recursive: true, force: true }); }
});

test("unknown speech protocols fail clearly instead of producing silence", () => {
	expect(() => createZoomSpeechSource("unused", new PcmPlayout(), { protocol: "other" })).toThrow("Unsupported Zoom speech protocol");
});

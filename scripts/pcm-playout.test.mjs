import { expect, test } from "bun:test";
import { PcmPlayout } from "./pcm-playout.mjs";

function pcm(count, offset = 0) {
	const bytes = Buffer.alloc(count * 2);
	for (let i = 0; i < count; i++) bytes.writeInt16LE(4000 + (i + offset) % 8000, i * 2);
	return bytes;
}

function replay(options) {
	const output = new PcmPlayout(options);
	output.begin(24000);
	const rendered = [];
	let next = 0, first = null, last = null, gaps = 0;
	// Actual 100 ms source packets, with alternating delivery delays and a 20 ms
	// file poll. This is deliberately different from the encoder's 10 ms clock.
	const arrivals = Array.from({ length: 30 }, (_, i) => Math.ceil((i * 100 + (i % 2 ? 70 : 0)) / 20) * 20);
	for (let time = 0; time <= 3500; time += 10) {
		while (next < arrivals.length && arrivals[next] <= time) {
			output.append(pcm(2400, next * 2400));
			if (++next === arrivals.length) output.finish();
		}
		const frame = output.tick();
		if (frame.kind === "speech") {
			first ??= time;
			last = time;
			rendered.push(...frame.samples.subarray(0, frame.valid));
		} else if (first !== null && next < arrivals.length) gaps++;
	}
	return { output, rendered, first, last, gaps };
}

test("the encoder receives continuous speech despite delayed 100 ms source chunks", () => {
	const { output, rendered, first, last, gaps } = replay();
	expect(gaps).toBe(0);
	expect(first).toBeLessThanOrEqual(400);
	expect(last - first + 10).toBe(3000);
	expect(rendered).toHaveLength(144000);
	expect(rendered.every(sample => sample > 0)).toBe(true);
	expect(output.snapshot()).toMatchObject({ underruns: 0, gapMs: 0,
		acceptedSamples: 144000, emittedSamples: 144000, queuedMs: 0, completedStreams: 1 });
});

test("the regression check detects the previous 40 ms encoder buffer", () => {
	const { output, gaps } = replay({ bufferMs: 40 });
	expect(gaps).toBeGreaterThan(0);
	expect(output.snapshot().underruns).toBeGreaterThan(0);
});

test("covers the observed speech-producer stall without inserting silence into a word", () => {
	// Relative arrivals from the failed live speech handoff: a 242 ms interval
	// between 100 ms packets. Browser calls took only 3-7 ms during this stall.
	const arrivals = [0, 87, 187, 288, 387, 487, 729, 829, 929, 1029];
	const replay = options => {
		const output = new PcmPlayout(options);
		output.begin(24000);
		let next = 0;
		for (let time = 0; time < 2000; time += 10) {
			while (next < arrivals.length && arrivals[next] <= time) {
				output.append(pcm(2400));
				if (++next === arrivals.length) output.finish();
			}
			output.tick();
		}
		return output.snapshot();
	};
	expect(replay({ bufferMs: 200 }).audibleUnderruns).toBe(1);
	expect(replay()).toMatchObject({ audibleUnderruns: 0, gapMs: 0,
		acceptedSamples: 48000, emittedSamples: 48000, cancelledSamples: 0, queuedMs: 0 });
});

test("keeps a full packet of margin when a 298 ms producer pause coincides with handoff jitter", () => {
	const arrivals = Array.from({ length: 32 }, (_, i) =>
		(i === 0 ? 11 : i * 100 - 1) + (i >= 22 ? 200 : 0) + (i === 22 ? 20 : 0));
	const replay = bufferMs => {
		const output = new PcmPlayout(bufferMs ? { bufferMs } : undefined);
		output.begin(24000);
		let next = 0;
		for (let time = 0; time < 4200; time += 10) {
			while (next < arrivals.length && arrivals[next] <= time) {
				output.append(pcm(2400));
				if (++next === arrivals.length) output.finish();
			}
			output.tick();
		}
		return output.snapshot();
	};
	expect(replay(300).audibleUnderruns).toBe(1);
	expect(replay()).toMatchObject({ audibleUnderruns: 0, gapMs: 0,
		acceptedSamples: 153600, emittedSamples: 153600, queuedMs: 0 });
});

test("restores jitter margin during suppressed silence before the next word starts", () => {
	const output = new PcmPlayout(); output.begin(24000);
	// 400 ms speech, 500 ms quiet, omitted source silence, then another word.
	// Its first packet arrives just before the previous quiet tail drains.
	const arrivals = [0, 100, 200, 300, 400, 500, 600, 700, 800, 1190, 1310, 1390, 1490, 1590, 1690];
	let next = 0;
	for (let time = 0; time < 2600; time += 10) {
		while (next < arrivals.length && arrivals[next] <= time) {
			output.append(next >= 4 && next < 9 ? Buffer.alloc(4800) : pcm(2400));
			if (++next === arrivals.length) output.finish();
		}
		output.tick();
	}
	expect(output.snapshot()).toMatchObject({ silenceRebuffers: 1, audibleUnderruns: 0,
		acceptedSamples: 72000, emittedSamples: 72000, cancelledSamples: 0, queuedMs: 0 });
});

test("genuine starvation is reported, rebuffered, and never drops accepted speech", () => {
	const output = new PcmPlayout({ bufferMs: 200 });
	output.begin(24000);
	output.append(pcm(7200));
	for (let i = 0; i < 50; i++) output.tick();
	expect(output.snapshot().pendingGapMs).toBeGreaterThanOrEqual(200);
	output.append(pcm(2400));
	output.finish();
	for (let i = 0; i < 20; i++) output.tick();
	expect(output.snapshot()).toMatchObject({ acceptedSamples: 19200,
		emittedSamples: 19200, cancelledSamples: 0, queuedMs: 0, underruns: 1, gapMs: 200,
		audibleUnderruns: 1, audibleGapMs: 200 });
});

test("suppressed source silence remains visible without classifying it as broken speech", () => {
	const output = new PcmPlayout();
	output.begin(24000); output.append(pcm(7200)); output.append(Buffer.alloc(19200));
	for (let i = 0; i < 120; i++) output.tick();
	output.append(pcm(2400)); output.finish();
	for (let i = 0; i < 20; i++) output.tick();
	expect(output.snapshot()).toMatchObject({ underruns: 1, gapMs: 500, audibleUnderruns: 0, audibleGapMs: 0 });
});

test("a delayed finish never detaches the last frame or reports trailing silence as a dropout", () => {
	const output = new PcmPlayout({ bufferMs: 200 });
	output.begin(24000); output.append(pcm(7200));
	let lastSpeech = -1;
	for (let tick = 0; tick < 100; tick++) {
		const frame = output.tick();
		if (frame.valid) { lastSpeech = tick; expect(frame.valid).toBe(480); }
	}
	expect(lastSpeech).toBe(29);
	expect(output.snapshot()).toMatchObject({ emittedSamples: 14400, queuedMs: 0, underruns: 0, pendingGapMs: 700 });
	output.finish();
	expect(output.tick().valid).toBe(0);
	expect(output.snapshot()).toMatchObject({ underruns: 0, gapMs: 0, trailingWaitMs: 700, completedStreams: 1 });
});

test.each([8000, 12000, 16000, 22050, 24000, 44100, 48000])("short replies and partial tails survive at %i Hz", rate => {
	const output = new PcmPlayout();
	output.begin(rate);
	output.append(pcm(37));
	output.append(pcm(65, 37));
	output.finish();
	let emitted = 0;
	for (let i = 0; i < 10; i++) emitted += output.tick().valid;
	expect(emitted).toBe(Math.ceil(102 * 48000 / rate));
	expect(output.snapshot()).toMatchObject({ queuedMs: 0, underruns: 0, completedStreams: 1 });
});

test("complete replies longer than the streaming backlog retain their full tail", () => {
	const output = new PcmPlayout();
	const reply = new Float32Array(48000 * 7 + 19).fill(0.25);
	output.enqueue(reply);
	let count = 0;
	for (let i = 0; i < 705; i++) {
		const frame = output.tick();
		if (frame.valid) expect(frame.samples[frame.valid - 1]).toBe(0.25);
		count += frame.valid;
	}
	expect(count).toBe(reply.length);
	expect(output.snapshot()).toMatchObject({ underruns: 0, completedStreams: 1, queuedMs: 0 });
	expect(() => output.enqueue(new Float32Array([NaN]))).toThrow("Invalid complete PCM reply");
});

test("consecutive completed replies preserve order and do not insert whole silent frames", () => {
	const output = new PcmPlayout();
	for (const value of [1000, 2000]) {
		output.begin(48000, 0.5);
		const bytes = Buffer.alloc(480 * 2);
		for (let i = 0; i < 480; i++) bytes.writeInt16LE(value, i * 2);
		output.append(bytes); output.finish();
	}
	expect(output.tick().samples[479]).toBe(500 / 32768);
	expect(output.tick().samples[0]).toBe(1000 / 32768);
	expect(output.tick().kind).toBe("idle");
	expect(output.snapshot()).toMatchObject({ completedStreams: 2, underruns: 0 });
});

test("a failed encoder handoff is visible and never counted as emitted speech", () => {
	const output = new PcmPlayout();
	output.begin(24000); output.append(pcm(7200)); output.finish();
	expect(() => output.tick(0, () => { throw Error("Closed port"); })).toThrow("PCM encoder handoff failed");
	expect(output.snapshot()).toMatchObject({ errors: 1, emittedSamples: 0, cancelledSamples: 14400, queuedMs: 0 });
});

test("cancellation accounts for discarded samples and the next reply starts cleanly", () => {
	const output = new PcmPlayout();
	output.begin(24000);
	output.append(pcm(7200));
	output.tick();
	output.cancel();
	expect(output.tick().kind).toBe("idle");
	output.begin(24000);
	output.append(pcm(2400));
	output.finish();
	for (let i = 0; i < 20; i++) output.tick();
	const stats = output.snapshot();
	expect(stats.acceptedSamples).toBe(stats.emittedSamples + stats.cancelledSamples);
	expect(stats.queuedMs).toBe(0);
	expect(stats.cancelledStreams).toBe(1);
});

test("idle silence is healthy; late encoder ticks and excessive backlog are visible", () => {
	const output = new PcmPlayout({ bufferMs: 200, maxQueueMs: 300 });
	for (let i = 0; i < 100; i++) output.tick(50);
	expect(output.snapshot()).toMatchObject({ underruns: 0, lateTicks: 0 });
	output.begin(24000);
	output.append(pcm(7200));
	expect(() => output.append(pcm(480))).toThrow("queue limit");
	output.tick(35);
	expect(output.snapshot()).toMatchObject({ lateTicks: 1, maxLateMs: 35 });
});

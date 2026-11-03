import { expect, test } from "bun:test";
import { PassThrough } from "node:stream";
import { MediaDecoder, MediaMessage as M, mediaPacket, mediaWriter, applySpeechCommand } from "./media-pipe.mjs";
import { PcmPlayout } from "./pcm-playout.mjs";

test("real speech crosses fragmented/coalesced pipe writes in order without file offsets", () => {
	const playout = new PcmPlayout();
	const pcm = Buffer.alloc(4800); for (let i = 0; i < 2400; i++) pcm.writeInt16LE(4000, i * 2);
	const commands = [{ command: "start", sampleRate: 24000 }, { command: "append", data: pcm.toString("base64") }, { command: "finish" }];
	const bytes = Buffer.concat(commands.map(command => mediaPacket(M.SPEECH, JSON.stringify(command))));
	const decoder = new MediaDecoder((kind, data) => { expect(kind).toBe(M.SPEECH); applySpeechCommand(playout, data); });
	for (let offset = 0; offset < bytes.length; offset += 137) decoder.push(bytes.subarray(offset, offset + 137));
	decoder.end();
	for (let i = 0; i < 11; i++) playout.tick();
	expect(playout.snapshot()).toMatchObject({ acceptedSamples: 4800, emittedSamples: 4800, queuedMs: 0, completedStreams: 1 });
});

test("pipe framing rejects invalid lengths, truncation and commands without retaining private data", () => {
	const decoder = new MediaDecoder(() => {});
	expect(() => decoder.push(Buffer.from([1, 255, 255, 255, 127]))).toThrow("Media pipe protocol failed");
	expect(decoder.pending.length).toBe(0);
	expect(() => decoder.push(Buffer.from([1]))).toThrow("closed");
	const partial = new MediaDecoder(() => {});
	partial.push(mediaPacket(M.READY, "pipe-v1").subarray(0, 6));
	expect(() => partial.end()).toThrow("mid-message");
	const malformed = new MediaDecoder((_, bytes) => applySpeechCommand(new PcmPlayout(), bytes));
	expect(() => malformed.push(mediaPacket(M.SPEECH, "private-invalid-json"))).toThrow("Media pipe protocol failed");
	expect(malformed.pending.length).toBe(0);
});

test("slow or disconnected pipe readers cause bounded explicit backpressure", () => {
	const output = new PassThrough({ highWaterMark: 8 });
	const write = mediaWriter(output, 100);
	write(M.PCM, Buffer.alloc(80));
	expect(() => write(M.PCM, Buffer.alloc(80))).toThrow("consumer fell behind");
	output.destroy();
	expect(() => write(M.READY, "pipe-v1")).toThrow("closed");
});

test("host-end acknowledgement follows the final PCM and finishes the output", async () => {
	const output = new PassThrough();
	const messages = [];
	const decoder = new MediaDecoder((kind, bytes) => messages.push([kind, Buffer.from(bytes)]));
	output.on("data", bytes => decoder.push(bytes));
	const ended = new Promise(resolve => output.on("end", resolve));
	const write = mediaWriter(output);
	write(M.PCM, Buffer.from([1, 0, 2, 0, 3, 0]));
	write(M.ENDED, "host-ended");
	write(M.PCM, Buffer.from([4, 0]));
	await ended;
	decoder.end();
	expect(messages).toEqual([[M.PCM, Buffer.from([1, 0, 2, 0, 3, 0])], [M.ENDED, Buffer.from("host-ended")]]);
});


test("sixteen synchronized participant chunks fit without crashing the publisher", () => {
	const output = new PassThrough({ highWaterMark: 8 });
	const write = mediaWriter(output);
	const chunk = Buffer.alloc(22000, 1);
	for (let i = 0; i < 16; i++) write(M.TRACK, chunk);
	write(M.PCM, Buffer.alloc(3200));
	expect(output.writableLength).toBeGreaterThan(192000);
	// The bound still protects against an indefinitely stalled native reader.
	expect(() => { for (let i = 0; i < 64; i++) write(M.TRACK, chunk); }).toThrow("consumer fell behind");
	output.destroy();
});

import { expect, test } from "bun:test";
import { audioReadiness, codecConfiguration } from "./audio-readiness.mjs";
import { MediaDecoder, MediaMessage, mediaPacket } from "./media-pipe.mjs";

test.each([true, false])("announces audio only after both codecs work, encoder first=%s", encoderFirst => {
	const received = [];
	const pipe = new MediaDecoder((kind, bytes) => received.push([kind, bytes.toString()]));
	const state = audioReadiness(() => pipe.push(mediaPacket(MediaMessage.READY, "pipe-v1")));
	expect(state.ready).toBe(false);
	const first = encoderFirst ? state.encoderStarted : state.decodedFrame;
	const second = encoderFirst ? state.decodedFrame : state.encoderStarted;
	first(); first();
	expect(received).toEqual([]);
	expect(state.ready).toBe(false);
	second(); first(); second();
	expect(received).toEqual([[MediaMessage.READY, "pipe-v1"]]);
	expect(state.ready).toBe(true);
});

test("a failed readiness delivery never reports audio as usable", () => {
	const state = audioReadiness(() => { throw Error("disconnected"); });
	state.encoderStarted();
	expect(() => state.decodedFrame()).toThrow("disconnected");
	expect(state.ready).toBe(false);
});

test("a slower decoder receives the current roster only after its own session starts", () => {
	let roster = [1];
	const encoded = [], decoded = [];
	const encode = codecConfiguration(() => encoded.push([...roster]));
	const decode = codecConfiguration(() => decoded.push([...roster]));
	encode.update(); decode.update();
	encode.start();
	roster = [1, 2]; encode.update(); decode.update();
	roster = [2, 3]; encode.update(); decode.update();
	expect(decoded).toEqual([]);
	decode.start();
	expect(decoded).toEqual([[2, 3]]);
	roster = [3]; encode.update(); decode.update();
	expect(encoded).toEqual([[1], [1, 2], [2, 3], [3]]);
	expect(decoded).toEqual([[2, 3], [3]]);
});

import { expect, test } from "bun:test";
import { audioReadiness } from "./audio-readiness.mjs";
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

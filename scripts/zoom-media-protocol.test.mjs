import assert from "node:assert/strict";
import test from "node:test";
import { audioKeyPdu } from "./zoom-media-protocol.mjs";

test("audio key PDU matches the negotiated Chromium/Zoom wire format", () => {
	const key = Uint8Array.from({ length: 32 }, (_, i) => i);
	const pdu = audioKeyPdu(key, 1);
	assert.deepEqual([...pdu.subarray(0, 12)], [102, 0, 0, 1, 1, 0, 0, 0, 32, 0, 0, 0]);
	assert.deepEqual(pdu.subarray(12), key);
	// A new negotiated type must not be silently replaced with a hardcoded one.
	assert.equal(new DataView(audioKeyPdu(key, 2).buffer).getUint32(4, true), 2);
});

test("invalid signaling cannot initialize a codec with a missing key or type", () => {
	assert.throws(() => audioKeyPdu(new Uint8Array(31), 1));
	for (const type of [undefined, NaN, -1, 0x100000000]) assert.throws(() => audioKeyPdu(new Uint8Array(32), type));
});

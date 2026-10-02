// Zoom AUDIO_ENCRYPT_KEY_INDICATION (12039) becomes the codec's key PDU.
// additionalType is negotiated by the server; it is not the SDK's fallback type.
export function audioKeyPdu(key, additionalType) {
	if (!(key instanceof Uint8Array) || key.length !== 32) throw new Error("Invalid Zoom audio key length");
	if (!Number.isSafeInteger(additionalType) || additionalType < 0 || additionalType > 0xffffffff) throw new Error("Missing or invalid Zoom audio key type");
	const pdu = new Uint8Array(44);
	const view = new DataView(pdu.buffer);
	view.setUint32(0, 0x01000066, true);
	view.setUint32(4, additionalType, true);
	view.setUint32(8, key.length, true);
	pdu.set(key, 12);
	return pdu;
}

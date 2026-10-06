/** A connected command pipe does not mean Zoom's codecs can carry audio yet.
 * Wait for both the encoder session and a decoded frame (silence is valid). */
export function audioReadiness(notify) {
	let encoder = false, decoder = false, ready = false;
	const update = () => {
		if (!ready && encoder && decoder) {
			notify();
			ready = true;
		}
	};
	return {
		get ready() { return ready; },
		encoderStarted() { encoder = true; update(); },
		decodedFrame() { decoder = true; update(); },
	};
}

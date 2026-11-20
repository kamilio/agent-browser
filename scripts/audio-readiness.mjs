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

/** Roster/socket updates can arrive while a codec is still loading WASM.
 * Read the latest configuration once its session exists; never send commands
 * into an uninitialized codec or accumulate stale participant/key snapshots. */
export function codecConfiguration(apply) {
	let started = false;
	return {
		update() { if (started) apply(); },
		start() { started = true; apply(); },
	};
}

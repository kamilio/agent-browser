/** Framed binary messages over ordinary child stdin/stdout pipes. The length
 * prefix handles partial/coalesced reads; limits apply before allocation. */
export const MediaMessage = Object.freeze({ SPEECH: 1, VIDEO_STATE: 2, STOP: 3, TRACK_CONTROL: 4, RTC_ANSWER: 5, RTC_OFFER: 21, RTC_CLOSED: 22, TRACK: 20, PCM: 16, STATS: 17, READY: 18, ENDED: 19 });
const LIMIT = 32768;

export class MediaDecoder {
	constructor(receive) { this.receive = receive; this.pending = Buffer.alloc(0); this.failed = false; }
	push(bytes) {
		if (this.failed) throw Error("Media pipe is closed");
		try {
			let offset = 0;
			// Never retain an unbounded chunk even if the peer sends many messages.
			while (offset < bytes.length) {
				const need = this.pending.length < 5 ? 5 : 5 + this.pending.readUInt32LE(1);
				const take = Math.min(need - this.pending.length, bytes.length - offset);
				this.pending = Buffer.concat([this.pending, bytes.subarray(offset, offset + take)]);
				offset += take;
				if (this.pending.length < 5) continue;
				const size = this.pending.readUInt32LE(1);
				if (!size || size > LIMIT) throw Error("Invalid media pipe message length");
				if (this.pending.length === size + 5) {
					const message = this.pending;
					this.pending = Buffer.alloc(0);
					this.receive(message[0], message.subarray(5));
				}
			}
		} catch {
			this.failed = true; this.pending = Buffer.alloc(0);
			throw Error("Media pipe protocol failed");
		}
	}
	end() {
		this.failed = true;
		if (this.pending.length) { this.pending = Buffer.alloc(0); throw Error("Media pipe ended mid-message"); }
	}
}

export function mediaPacket(kind, bytes) {
	if (typeof bytes === "string") bytes = Buffer.from(bytes);
	if (!(bytes instanceof Uint8Array) || !bytes.length || bytes.length > LIMIT || !Number.isInteger(kind) || kind < 1 || kind > 255)
		throw Error("Invalid media pipe message");
	const packet = Buffer.allocUnsafe(5 + bytes.length);
	packet[0] = kind; packet.writeUInt32LE(bytes.length, 1); packet.set(bytes, 5);
	return packet;
}

/** Node/Bun streams handle EAGAIN asynchronously. Refuse a stalled consumer
 * before it can grow memory indefinitely or block the publisher's timers. */
export function mediaWriter(output, maxPendingBytes = 1024 * 1024) {
	let failed = false;
	let ended = false;
	output.on("error", () => { failed = true; });
	return (kind, bytes) => {
		if (ended) return;
		const packet = mediaPacket(kind, bytes);
		if (failed || output.destroyed || output.writableLength + packet.length > maxPendingBytes)
			throw Error("Media pipe closed or consumer fell behind");
		output.write(packet);
		if (kind === MediaMessage.ENDED) { ended = true; output.end(); }
	};
}

export function applySpeechCommand(playout, data) {
	if (data.length > 32100) throw Error("PCM command exceeds limit");
	const value = JSON.parse(data.toString());
	if (!value || typeof value !== "object" || Array.isArray(value)) throw Error("Invalid PCM command");
	switch (value.command) {
		case "start": playout.begin(value.sampleRate, value.volume); break;
		case "append": {
			if (typeof value.data !== "string" || !value.data.length || value.data.length > 32000)
				throw Error("Invalid PCM command data");
			const pcm = Buffer.from(value.data, "base64");
			if (pcm.toString("base64") !== value.data) throw Error("Invalid PCM command encoding");
			playout.append(pcm); break;
		}
		case "finish": playout.finish(); break;
		case "cancel": playout.cancel(); break;
		default: throw Error("Unknown PCM command");
	}
}

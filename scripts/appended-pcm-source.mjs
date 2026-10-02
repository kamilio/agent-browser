import { closeSync, fstatSync, openSync, readSync, statSync } from "node:fs";

/** Bounded, frame-aligned reads from a PCM producer that appends to a file. */
export class AppendedPcmSource {
	constructor(path, frameBytes, { skipExisting = false, maxBytes = 48000 } = {}) {
		if (!Number.isSafeInteger(frameBytes) || frameBytes < 2 || frameBytes % 2 || maxBytes < frameBytes) throw new Error("Invalid PCM frame size");
		this.path = path;
		this.frameBytes = frameBytes;
		this.maxBytes = Math.floor(maxBytes / frameBytes) * frameBytes;
		this.offset = 0;
		if (skipExisting) {
			try { this.offset = statSync(path).size & ~1; } catch (error) { if (error.code !== "ENOENT") throw error; }
		}
	}
	read() {
		let fd;
		try {
			fd = openSync(this.path, "r");
			const size = fstatSync(fd).size;
			if (size < this.offset) this.offset = 0;
			const count = Math.min(this.maxBytes, Math.floor((size - this.offset) / this.frameBytes) * this.frameBytes);
			if (!count) return null;
			const pcm = Buffer.allocUnsafe(count);
			const read = readSync(fd, pcm, 0, count, this.offset);
			const complete = Math.floor(read / this.frameBytes) * this.frameBytes;
			this.offset += complete;
			return complete ? pcm.subarray(0, complete) : null;
		} catch (error) {
			if (error.code === "ENOENT") return null;
			throw error;
		} finally { if (fd !== undefined) closeSync(fd); }
	}
}

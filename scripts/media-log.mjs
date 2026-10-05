import { appendFile } from "node:fs/promises";

/** Disk diagnostics must never block the audio/video timer, even if storage is
 * stalled. Bound queued text and preserve order with one asynchronous writer. */
export function mediaLog(path, { append = appendFile, maxBytes = 65536 } = {}) {
	let pending = "", writing = false, dropped = 0;
	async function flush() {
		if (writing) return;
		writing = true;
		while (pending) {
			const batch = pending;
			pending = "";
			try { await append(path, batch, { mode: 0o600 }); } catch {}
		}
		writing = false;
	}
	return message => {
		const line = `[${new Date().toISOString()}] ${message}\n`;
		const notice = dropped ? `[media-log] dropped ${dropped} messages during storage backpressure\n` : "";
		if (Buffer.byteLength(pending) + Buffer.byteLength(notice) + Buffer.byteLength(line) > maxBytes) { dropped++; return; }
		pending += notice + line;
		dropped = 0;
		void flush();
	};
}

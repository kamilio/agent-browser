import { expect, test } from "bun:test";
import { mediaLog } from "./media-log.mjs";

test("blocked disk logging does not block media callbacks or grow without bound", async () => {
	const writes = []; let unblock;
	const log = mediaLog("unused", { maxBytes: 1024, append: async (_, text) => {
		writes.push(text); await new Promise(resolve => { unblock = resolve; });
	} });
	log("first");
	let frames = 0;
	for (let i = 0; i < 10000; i++) { log("frame " + i); frames++; }
	expect(frames).toBe(10000);
	expect(writes).toHaveLength(1);
	unblock(); await Promise.resolve(); await Promise.resolve();
	expect(writes).toHaveLength(2);
	expect(Buffer.byteLength(writes[1])).toBeLessThanOrEqual(1024);
	unblock(); await Promise.resolve(); await Promise.resolve();
	log("resumed");
	expect(writes[2]).toContain("dropped");
	expect(writes[2]).toContain("resumed");
	unblock();
});

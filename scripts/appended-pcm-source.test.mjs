import { test, expect } from "bun:test";
import { appendFileSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { AppendedPcmSource } from "./appended-pcm-source.mjs";

test("reads only new complete PCM frames, retains partial tails, and bounds backlog memory", () => {
	const dir = mkdtempSync(join(tmpdir(), "pcm-source-")), path = join(dir, "speech.pcm");
	try {
		const source = new AppendedPcmSource(path, 4, { maxBytes: 8 });
		expect(source.read()).toBeNull();
		writeFileSync(path, Buffer.from([1,2,3])); expect(source.read()).toBeNull();
		appendFileSync(path, Buffer.from([4,5,6,7,8,9,10]));
		expect([...source.read()]).toEqual([1,2,3,4,5,6,7,8]);
		expect(source.read()).toBeNull();
		appendFileSync(path, Buffer.from([11,12]));
		expect([...source.read()]).toEqual([9,10,11,12]);
		writeFileSync(path, Buffer.from([21,22,23,24]));
		expect([...source.read()]).toEqual([21,22,23,24]);
		const next = new AppendedPcmSource(path, 4, { skipExisting: true });
		expect(next.read()).toBeNull();
		appendFileSync(path, Buffer.from([31,32,33,34]));
		expect([...next.read()]).toEqual([31,32,33,34]);
	} finally { rmSync(dir, { recursive: true, force: true }); }
});

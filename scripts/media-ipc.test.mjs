import { expect, test } from "bun:test";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { cleanupMediaNamespace, validateMediaPrefix } from "./media-ipc.mjs";

test("media namespaces are bound to their browser, including old installed browsers", () => {
	validateMediaPrefix("/dev/shm/agent-browser-zoom-42-123/media", 42);
	validateMediaPrefix("/tmp/agent-browser-zoom-42", 42);
	for (const prefix of ["/tmp/agent-browser-zoom-420", "/dev/shm/agent-browser-zoom-43-123/media",
		"/dev/shm/agent-browser-zoom-42-123/../../other", "/tmp/arbitrary"]) {
		expect(() => validateMediaPrefix(prefix, 42)).toThrow("media namespace");
	}
});

test.skipIf(process.platform !== "linux")("publisher cleanup removes its private memory spool", () => {
	const directory = `/dev/shm/agent-browser-zoom-${process.pid}-${Date.now()}`;
	mkdirSync(directory, { mode: 0o700 });
	try {
		writeFileSync(`${directory}/media-pcm-in.raw`, new Uint8Array(320));
		cleanupMediaNamespace(`${directory}/media`, process.pid);
		expect(existsSync(directory)).toBe(false);
	} finally { cleanupMediaNamespace(`${directory}/media`, process.pid); }
});

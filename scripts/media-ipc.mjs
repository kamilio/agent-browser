import { rmSync } from "node:fs";
import { dirname } from "node:path";

export function validateMediaPrefix(prefix, parentPid) {
	const modern = new RegExp(`^/dev/shm/agent-browser-zoom-${parentPid}-[0-9]+/media(?:-sim-[a-z0-9_]+)?$`);
	const legacy = new RegExp(`^/tmp/agent-browser-zoom-${parentPid}(?:-sim-[a-z0-9_]+)?$`);
	if (!Number.isSafeInteger(parentPid) || parentPid <= 1 ||
		!modern.test(prefix) && !legacy.test(prefix)) throw new Error("Missing browser media namespace");
}

export function cleanupMediaNamespace(prefix, parentPid) {
	validateMediaPrefix(prefix, parentPid);
	if (prefix.startsWith("/dev/shm/")) rmSync(dirname(prefix), { recursive: true, force: true });
}

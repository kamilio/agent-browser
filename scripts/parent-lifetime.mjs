import { readFileSync } from "node:fs";

function processIdentity(pid) {
	try {
		const stat = readFileSync(`/proc/${pid}/stat`, "utf8");
		const fields = stat.slice(stat.lastIndexOf(")") + 2).trim().split(/\s+/);
		return ["Z", "X"].includes(fields[0]) ? undefined : fields[19];
	} catch { return undefined; }
}

/** Close network workers when their browser exits, including abrupt parent exit. */
export function watchParent(pid, onExit, { identity = processIdentity, schedule = setInterval, cancel = clearInterval } = {}) {
	if (!Number.isSafeInteger(pid) || pid <= 1) throw new Error("Missing browser parent PID");
	const original = identity(pid);
	if (!original) { onExit(); return () => {}; }
	let ended = false;
	const timer = schedule(() => {
		if (!ended && identity(pid) !== original) { ended = true; cancel(timer); onExit(); }
	}, 500);
	timer?.unref?.();
	return () => { ended = true; cancel(timer); };
}

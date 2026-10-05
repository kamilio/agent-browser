import { readFile, writeFile, rename } from "node:fs/promises";

export async function readOptionalText(path) {
	try { return await readFile(path, "utf8"); }
	catch (error) { if (error.code === "ENOENT") return ""; throw error; }
}

/** Control state has last-write-wins semantics. Keep only one pending value
 * while storage is stalled, without ever blocking the media clock. */
async function atomicWrite(path, text) {
	const temporary = `${path}.pending`;
	await writeFile(temporary, text, { mode: 0o600 });
	await rename(temporary, path);
}

export function latestTextFile(path, { write = atomicWrite } = {}) {
	let pending, writing = false;
	const waiters = [];
	async function flush() {
		writing = true;
		while (pending !== undefined) {
			const text = pending; pending = undefined;
			try { await write(path, text, { mode: 0o600 }); } catch {}
		}
		writing = false;
		for (const resolve of waiters.splice(0)) resolve();
	}
	return {
		set(text) { pending = text; if (!writing) void flush(); },
		drain() { return writing ? new Promise(resolve => waiters.push(resolve)) : Promise.resolve(); },
	};
}

/** Schedule the next poll only after the previous asynchronous read completes. */
export function startAsyncPoll(action, interval, { schedule = setTimeout, cancel = clearTimeout } = {}) {
	let stopped = false, timer;
	const run = async () => {
		if (stopped) return;
		try { await action(); }
		finally { if (!stopped) timer = schedule(run, interval); }
	};
	timer = schedule(run, interval);
	return () => { stopped = true; cancel(timer); };
}

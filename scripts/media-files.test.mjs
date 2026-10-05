import { expect, test } from "bun:test";
import { latestTextFile, startAsyncPoll } from "./media-files.mjs";

test("stalled control writes preserve only the latest state while media keeps running", async () => {
	let unblock;
	const writes = [];
	const output = latestTextFile("unused", { write: async (_, text) => {
		writes.push(text); await new Promise(resolve => { unblock = resolve; });
	} });
	output.set("unmute");
	let frames = 0;
	for (let i = 0; i < 10000; i++) { output.set(i % 2 ? "mute" : "unmute"); frames++; }
	expect(frames).toBe(10000);
	expect(writes).toEqual(["unmute"]);
	unblock(); await Promise.resolve(); await Promise.resolve();
	expect(writes).toEqual(["unmute", "mute"]);
	unblock(); await output.drain();
});

test("asynchronous polling never overlaps or schedules after shutdown", async () => {
	let unblock, calls = 0;
	const scheduled = [];
	const stop = startAsyncPoll(async () => { calls++; await new Promise(resolve => { unblock = resolve; }); }, 150, {
		schedule: callback => { scheduled.push(callback); return scheduled.length; }, cancel: () => {},
	});
	const first = scheduled.shift()();
	expect(calls).toBe(1); expect(scheduled).toHaveLength(0);
	unblock(); await first;
	expect(scheduled).toHaveLength(1);
	const second = scheduled.shift()();
	stop(); unblock(); await second;
	expect(calls).toBe(2); expect(scheduled).toHaveLength(0);
});

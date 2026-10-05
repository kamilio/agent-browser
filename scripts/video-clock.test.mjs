import { expect, test } from "bun:test";
import { startVideoClock } from "./video-clock.mjs";

test("video retains 30 fps without accumulating callback time", () => {
	let now = 0, task, frames = 0;
	const stop = startVideoClock(() => { frames++; now += 4; }, 30, {
		now: () => now, schedule: (run, delay) => { task = { run, at: now + delay + 0.7 }; }, cancel() { task = null; },
	});
	while (task.at < 10000) { now = task.at; task.run(); }
	expect(frames).toBe(299);
	stop(); expect(task).toBeNull();
});

test("a stalled video clock skips old frames instead of replaying a backlog", () => {
	let now = 0, task;
	const frames = [];
	const stop = startVideoClock(frame => frames.push(frame), 30, {
		now: () => now, schedule: (run, delay) => { task = { run, at: now + delay }; }, cancel() {},
	});
	now = 210; task.run();
	expect(frames).toHaveLength(1);
	expect(frames[0].skipped).toBe(5);
	expect(task.at).toBeGreaterThan(now);
	stop(); task.run(); expect(frames).toHaveLength(1);
});

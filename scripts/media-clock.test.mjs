import { test, expect } from "bun:test";
import { startMediaClock } from "./media-clock.mjs";

test("timer lateness does not slow a 48 kHz PCM sample clock", () => {
	let now = 0, pending, ticks = 0, id = 0;
	const stop = startMediaClock(() => { ticks++; now += .35; }, 10, {
		now: () => now,
		schedule: (callback, delay) => { pending = { callback, at: now + delay + .7 }; return ++id; },
		cancel: () => { pending = undefined; },
	});
	while (pending?.at <= 10_000) { const task = pending; pending = undefined; now = task.at; task.callback(); }
	expect(ticks).toBe(999);
	stop(); expect(pending).toBeUndefined();
});

test("a temporary stall catches up in bounded bursts", () => {
	let now = 0, pending, ticks = 0;
	const lateness = [];
	const stop = startMediaClock(lateMs => { ticks++; lateness.push(lateMs); }, 10, {
		now: () => now,
		schedule: callback => { pending = callback; return 1; }, cancel: () => {},
	});
	now = 100; pending(); expect(ticks).toBe(8);
	pending(); expect(ticks).toBe(10);
	stop(); pending(); expect(ticks).toBe(10);
	expect(lateness).toEqual([90, 80, 70, 60, 50, 40, 30, 20, 10, 0]);
});

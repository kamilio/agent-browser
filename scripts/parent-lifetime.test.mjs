import { test, expect } from "bun:test";
import { watchParent } from "./parent-lifetime.mjs";

test("publisher exits when its browser disappears or its PID is reused", () => {
	for (const replacement of [undefined, "replacement-process"]) {
		let current = "browser", poll, exits = 0;
		watchParent(42, () => exits++, { identity: () => current, schedule: fn => { poll = fn; }, cancel() {} });
		poll(); expect(exits).toBe(0);
		current = replacement; poll(); poll(); expect(exits).toBe(1);
	}
});

test("a publisher cannot start for an already dead browser", () => {
	let exits = 0;
	watchParent(42, () => exits++, { identity: () => undefined, schedule() { throw Error("Scheduled for a dead parent"); } });
	expect(exits).toBe(1);
	expect(() => watchParent(0, () => {})).toThrow("parent PID");
});

/** Pace PCM from a monotonic sample clock, without accumulating timer lateness. */
export function startMediaClock(tick, periodMs, { now = () => performance.now(), schedule = setTimeout, cancel = clearTimeout } = {}) {
	let next = now() + periodMs, stopped = false, timer;
	const pump = () => {
		if (stopped) return;
		// Bound each catch-up burst so other media and shutdown work still run.
		const due = Math.min(8, Math.max(0, Math.floor((now() - next) / periodMs) + 1));
		for (let i = 0; i < due && !stopped; i++) {
			const lateMs = Math.max(0, now() - next);
			next += periodMs;
			tick(lateMs);
		}
		if (!stopped) timer = schedule(pump, Math.max(1, next - now()));
	};
	timer = schedule(pump, periodMs);
	return () => { stopped = true; cancel(timer); };
}

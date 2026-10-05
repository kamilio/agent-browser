/** Video uses the newest frame after a stall; replaying missed frames creates
 * visible slow motion and competes with the audio clock. */
export function startVideoClock(tick, fps, {
	now = () => performance.now(), schedule = setTimeout, cancel = clearTimeout,
} = {}) {
	const period = 1000 / fps;
	let next = now() + period, stopped = false, timer;
	const pump = () => {
		if (stopped) return;
		const lateMs = Math.max(0, now() - next);
		const skipped = Math.floor(lateMs / period);
		next += (skipped + 1) * period;
		tick({ lateMs, skipped });
		if (!stopped) timer = schedule(pump, Math.max(1, next - now()));
	};
	timer = schedule(pump, period);
	return () => { stopped = true; cancel(timer); };
}

// Zoom announces camera state on the video SSRC (participant ID + stream bits).
// An unannounced stream starts off. A decoded frame can establish an active
// stream, but must never override an explicit camera-off event with a late frame.
export function zoomVideoState() {
  const states = new Map();
  return {
    apply(event) {
      if (event?.evt !== 16129 || !Number.isSafeInteger(event.body?.id) ||
          event.body.id < 1 || event.body.id > 0xffffffff || typeof event.body.bVideoOn !== 'boolean') return false;
      states.set((event.body.id & ~1023) >>> 0, event.body.bVideoOn); return true;
    },
    received(id) { if (!states.has(id)) states.set(id,true); },
    get(id) { return states.get(id) ?? false; },
    remove(id) { states.delete(id); },
  };
}

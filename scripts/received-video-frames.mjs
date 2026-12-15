import { latestTextFile } from "./media-files.mjs";

// One replaceable snapshot per participant; never queue video behind audio.
export function receivedVideoFrames(prefix, member, camera, now = Date.now) {
  const writers = new Map();
  const receive = frame => {
    const id = frame.video_ssrc >>> 0, width = frame.video_width, height = frame.video_height;
    const x = frame.rendering_x, y = frame.rendering_y, w = frame.rendering_w, h = frame.rendering_h;
    if (!id || !member(id) || ![width,height,x,y,w,h].every(Number.isInteger) ||
        width < 1 || height < 1 || width > 4096 || height > 4096 || x < 0 || y < 0 ||
        w < 1 || h < 1 || x+w > width || y+h > height ||
        !(frame.data instanceof Uint8Array) || frame.data.length !== width*height + 2*Math.ceil(width/2)*Math.ceil(height/2)) return false;
    camera.received(id);
    if (!camera.get(id)) return false;
    const at = now(), tick = performance.now();
    let entry = writers.get(id);
    if (!entry) {
      entry = { writtenAt: -Infinity, frames: 0, maxGapMs: 0, lastFrameAt: at, lastFrameTick: tick,
        writer: latestTextFile(`${prefix}-video-${id}.frame`) };
      writers.set(id, entry);
    }
    // Count validated decoder output even when disk snapshots are throttled.
    // Keep each participant separate so a healthy camera cannot hide a stalled one.
    if (entry.lastFrameTick !== undefined) entry.maxGapMs = Math.max(entry.maxGapMs, tick-entry.lastFrameTick);
    entry.lastFrameAt = at; entry.lastFrameTick = tick; entry.frames++;
    if (tick-entry.writtenAt < 200) return false;
    entry.writtenAt = tick;
    const header = Buffer.alloc(48);
    header.write('ZVF1');
    [id,width,height,x,y,w,h,frame.rotation || 0,frame.yuv_limited ? 1 : 0].forEach((v,i) => header.writeUInt32LE(v>>>0,4+i*4));
    header.writeBigUInt64LE(BigInt(at),40);
    entry.writer.set(Buffer.concat([header,frame.data]));
    for (const key of writers.keys()) if (!member(key)) writers.delete(key);
    return true;
  };
  // Only an explicit camera-off signal ends a continuity interval. Keep the
  // frame count and real stalls already observed; an on event cannot erase them.
  receive.pause = id => {
    const entry = writers.get(id);
    if (entry) entry.lastFrameTick = undefined;
  };
  receive.stats = () => {
    for (const id of writers.keys()) if (!member(id)) writers.delete(id);
    return [...writers].filter(([id]) => camera.get(id)).map(([id, { frames, maxGapMs, lastFrameAt }]) => ({ id, frames, maxGapMs, lastFrameAt }));
  };
  return receive;
}

// The preview comes from the same source buffer handed to the camera encoder.
// Copy before the SDK can transfer/detach that buffer. No raw frames cross the
// publisher message channel.
export function selfVideoFrames(prefix, id, now = Date.now) {
  const writer = latestTextFile(`${prefix}-video-${id}.frame`);
  let last = -Infinity;
  return (rgba, width, height, at) => {
    const time = now(), tick = performance.now();
    if (tick-last < 200 || !Number.isSafeInteger(at) || at>time || time-at>3000 ||
        !Number.isInteger(width) || !Number.isInteger(height) || width<1 || height<1 ||
        width>4096 || height>4096 || rgba.length!==width*height*4) return false;
    const header=Buffer.alloc(48); header.write('ZVR1');
    [id,width,height,0,0,width,height,0,0].forEach((v,i)=>header.writeUInt32LE(v>>>0,4+i*4));
    header.writeBigUInt64LE(BigInt(at),40);
    writer.set(Buffer.concat([header,rgba])); last=tick;
    return true;
  };
}

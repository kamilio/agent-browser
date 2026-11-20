import { latestTextFile } from "./media-files.mjs";

// One replaceable snapshot per participant; never queue video behind audio.
export function receivedVideoFrames(prefix, member, now = Date.now) {
  const writers = new Map();
  return frame => {
    const id = frame.video_ssrc >>> 0, width = frame.video_width, height = frame.video_height;
    const x = frame.rendering_x, y = frame.rendering_y, w = frame.rendering_w, h = frame.rendering_h;
    if (!id || !member(id) || ![width,height,x,y,w,h].every(Number.isInteger) ||
        width < 1 || height < 1 || width > 4096 || height > 4096 || x < 0 || y < 0 ||
        w < 1 || h < 1 || x+w > width || y+h > height ||
        !(frame.data instanceof Uint8Array) || frame.data.length !== width*height + 2*Math.ceil(width/2)*Math.ceil(height/2)) return false;
    const at = now();
    let entry = writers.get(id);
    if (entry && at-entry.at < 200) return false;
    if (!entry) { entry = { at: 0, writer: latestTextFile(`${prefix}-video-${id}.frame`) }; writers.set(id, entry); }
    entry.at = at;
    const header = Buffer.alloc(48);
    header.write('ZVF1');
    [id,width,height,x,y,w,h,frame.rotation || 0,frame.yuv_limited ? 1 : 0].forEach((v,i) => header.writeUInt32LE(v>>>0,4+i*4));
    header.writeBigUInt64LE(BigInt(at),40);
    entry.writer.set(Buffer.concat([header,frame.data]));
    for (const key of writers.keys()) if (!member(key)) writers.delete(key);
    return true;
  };
}

// The preview comes from the same source buffer handed to the camera encoder.
// Copy before the SDK can transfer/detach that buffer. No raw frames cross the
// publisher message channel.
export function selfVideoFrames(prefix, id, now = Date.now) {
  const writer = latestTextFile(`${prefix}-video-${id}.frame`);
  let last = -Infinity;
  return (rgba, width, height, at) => {
    const time = now();
    if (time-last < 200 || !Number.isSafeInteger(at) || at>time || time-at>3000 ||
        !Number.isInteger(width) || !Number.isInteger(height) || width<1 || height<1 ||
        width>4096 || height>4096 || rgba.length!==width*height*4) return false;
    const header=Buffer.alloc(48); header.write('ZVR1');
    [id,width,height,0,0,width,height,0,0].forEach((v,i)=>header.writeUInt32LE(v>>>0,4+i*4));
    header.writeBigUInt64LE(BigInt(at),40);
    writer.set(Buffer.concat([header,rgba])); last=time;
    return true;
  };
}

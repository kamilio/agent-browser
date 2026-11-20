import { test, expect } from 'bun:test';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { receivedVideoFrames, selfVideoFrames } from './received-video-frames.mjs';

test('decoded and self camera snapshots preserve pixels, throttle writes and reject invalid or departed frames', async () => {
  const dir=await mkdtemp('/tmp/zoom-frames-'); let now=1000, member=true;
  const prefix=dir+'/media', receive=receivedVideoFrames(prefix,()=>member,()=>now);
  const path=prefix+'-video-42.frame';
  const frame={ video_ssrc:42,video_width:4,video_height:2,rendering_x:0,rendering_y:0,
    rendering_w:4,rendering_h:2,rotation:0,yuv_limited:true,data:new Uint8Array(12).fill(81) };
  const wait=async predicate=>{ for(let n=0;n<100;n++) { try { if(await predicate()) return; } catch {} await Bun.sleep(5); } throw Error('snapshot did not arrive'); };
  try {
    expect(receive({...frame,data:new Uint8Array(11)})).toBe(false);
    expect(receive({...frame,rendering_w:5})).toBe(false);
    expect(receive(frame)).toBe(true); frame.data.fill(20);
    await wait(async()=> (await readFile(path)).length===60);
    let bytes=await readFile(path); expect(bytes.subarray(48)).toEqual(Buffer.alloc(12,81));
    expect(bytes.readBigUInt64LE(40)).toBe(1000n);
    expect(receive(frame)).toBe(false); now=1300; member=false;
    expect(receive(frame)).toBe(false);
    const self=selfVideoFrames(prefix,99,()=>now), rgba=new Uint8Array(32).fill(211);
    expect(self(rgba,4,2,now)).toBe(true); rgba.fill(0);
    await wait(async()=> (await readFile(prefix+'-video-99.frame')).length===80);
    bytes=await readFile(prefix+'-video-99.frame');
    expect(bytes.subarray(0,4).toString()).toBe('ZVR1');
    expect(bytes.subarray(48)).toEqual(Buffer.alloc(32,211));
    now=5000; expect(self(rgba,4,2,1300)).toBe(false);
    expect(self(rgba,4,2,5001)).toBe(false);
  } finally { await rm(dir,{recursive:true,force:true}); }
});

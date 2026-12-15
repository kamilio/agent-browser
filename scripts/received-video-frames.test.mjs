import { test, expect, spyOn } from 'bun:test';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { zoomVideoState } from './zoom-video-state.mjs';
import { receivedVideoFrames, selfVideoFrames } from './received-video-frames.mjs';

test('decoded and self camera snapshots preserve pixels, throttle writes and reject invalid or departed frames', async () => {
  const dir=await mkdtemp(join(tmpdir(),'zoom-frames-')); let now=1000, tick=1000, member=true;
  const clock=spyOn(performance,'now').mockImplementation(()=>tick);
  const prefix=dir+'/media', receive=receivedVideoFrames(prefix,()=>member,zoomVideoState(),()=>now);
  const path=prefix+'-video-42.frame';
  const frame={ video_ssrc:42,video_width:4,video_height:2,rendering_x:0,rendering_y:0,
    rendering_w:4,rendering_h:2,rotation:0,yuv_limited:true,data:new Uint8Array(12).fill(81) };
  const wait=async predicate=>{ for(let n=0;n<100;n++) { try { if(await predicate()) return; } catch {} await Bun.sleep(5); } throw Error('snapshot did not arrive'); };
  try {
    expect(receive({...frame,data:new Uint8Array(11)})).toBe(false);
    expect(receive({...frame,rendering_w:5})).toBe(false);
    expect(receive.stats()).toEqual([]);
    expect(receive(frame)).toBe(true); frame.data.fill(20);
    await wait(async()=> (await readFile(path)).length===60);
    let bytes=await readFile(path); expect(bytes.subarray(48)).toEqual(Buffer.alloc(12,81));
    expect(bytes.readBigUInt64LE(40)).toBe(1000n);
    now=tick=1033; expect(receive(frame)).toBe(false);
    expect(receive.stats()).toEqual([{id:42,frames:2,maxGapMs:33,lastFrameAt:1033}]);
    now=tick=1600;
    expect(receive({...frame,rendering_w:5})).toBe(false);
    expect(receive.stats()[0].lastFrameAt).toBe(1033);
    expect(receive({...frame,video_ssrc:43})).toBe(true);
    await wait(async()=> (await readFile(prefix+'-video-43.frame')).length===60);
    expect(receive.stats()[0].lastFrameAt).toBe(1033);
    expect(receive(frame)).toBe(true);
    await wait(async()=> (await readFile(path)).readBigUInt64LE(40)===1600n);
    expect(receive.stats()[0]).toEqual({id:42,frames:3,maxGapMs:567,lastFrameAt:1600});
    // Clock correction must not invent a gap or freeze snapshot publication.
    now=900; tick=1633; expect(receive(frame)).toBe(false);
    now=1087; tick=1820; expect(receive(frame)).toBe(true);
    await wait(async()=> (await readFile(path)).readBigUInt64LE(40)===1087n);
    expect(receive.stats()[0]).toEqual({id:42,frames:5,maxGapMs:567,lastFrameAt:1087});
    member=false;
    expect(receive(frame)).toBe(false);
    expect(receive.stats()).toEqual([]);
    now=1300;
    const self=selfVideoFrames(prefix,99,()=>now), rgba=new Uint8Array(32).fill(211);
    expect(self(rgba,4,2,now)).toBe(true); rgba.fill(0);
    await wait(async()=> (await readFile(prefix+'-video-99.frame')).length===80);
    bytes=await readFile(prefix+'-video-99.frame');
    expect(bytes.subarray(0,4).toString()).toBe('ZVR1');
    expect(bytes.subarray(48)).toEqual(Buffer.alloc(32,211));
    now=1100; tick=2100; expect(self(rgba,4,2,now)).toBe(true);
    await wait(async()=> (await readFile(prefix+'-video-99.frame')).readBigUInt64LE(40)===1100n);
    now=tick=5000; expect(self(rgba,4,2,1300)).toBe(false);
    expect(self(rgba,4,2,5001)).toBe(false);
  } finally { clock.mockRestore(); await rm(dir,{recursive:true,force:true}); }
});


test('confirmed camera pauses exclude off time and late frames without hiding active-stream stalls', async () => {
  const dir=await mkdtemp(join(tmpdir(),'zoom-frame-pauses-'));
  let now=1000, tick=1000;
  const clock=spyOn(performance,'now').mockImplementation(()=>tick);
  const camera=zoomVideoState(), id=16778240, other=id+1024;
  const receive=receivedVideoFrames(dir+'/media',()=>true,camera,()=>now);
  const frame={video_ssrc:id,video_width:4,video_height:2,rendering_x:0,rendering_y:0,
    rendering_w:4,rendering_h:2,data:new Uint8Array(12).fill(81)};
  const signal=on=>{
    expect(camera.apply({evt:16129,body:{id:id+2,bVideoOn:on}})).toBe(true);
    if (!on) receive.pause(id);
  };
  try {
    // Invalid frames cannot establish an unannounced camera as active.
    receive({...frame,data:new Uint8Array(1)}); expect(camera.get(id)).toBe(false);
    receive(frame); now=tick=1033;receive(frame);
    expect(receive.stats()).toEqual([{id,frames:2,maxGapMs:33,lastFrameAt:1033}]);
    signal(false); now=tick=2000;
    expect(receive(frame)).toBe(false);expect(camera.get(id)).toBe(false);
    receive({...frame,video_ssrc:other});
    expect(receive.stats().map(s=>s.id)).toEqual([other]);
    signal(true);now=tick=6000;receive(frame);
    expect(receive.stats().find(s=>s.id===id)).toEqual({id,frames:3,maxGapMs:33,lastFrameAt:6000});
    now=tick=6033;receive(frame);
    // A repeated on announcement must not erase a genuine active-camera gap.
    signal(true);now=tick=6633;receive(frame);
    expect(receive.stats().find(s=>s.id===id).maxGapMs).toBe(600);
    signal(false);signal(true);now=tick=12000;receive(frame);
    expect(receive.stats().find(s=>s.id===id)).toEqual({id,frames:6,maxGapMs:600,lastFrameAt:12000});
    // Off before the first frame must also suppress late decoder output.
    const never=id+2048;camera.apply({evt:16129,body:{id:never,bVideoOn:false}});receive.pause(never);
    expect(receive({...frame,video_ssrc:never})).toBe(false);
    expect(receive.stats().some(s=>s.id===never)).toBe(false);
    for (let i=0;i<100;i++) {
      try { if ((await readFile(dir+'/media-video-'+id+'.frame')).readBigUInt64LE(40)===12000n &&
          (await readFile(dir+'/media-video-'+other+'.frame')).readBigUInt64LE(40)===2000n) return; } catch {}
      await Bun.sleep(5);
    }
    throw Error('snapshot did not arrive');
  } finally {clock.mockRestore();await rm(dir,{recursive:true,force:true});}
});

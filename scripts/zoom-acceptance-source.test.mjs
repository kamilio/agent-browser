import assert from "node:assert/strict";
import { test } from "bun:test";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { installZoomAcceptanceSource } from "./zoom-acceptance-source.mjs";

test.skipIf(process.env.ZOOM_SOURCE_TEST !== "1")(
  "independent media source delivers continuous PCM and changing video through getUserMedia",
  async () => {
    const automations = resolve(process.env.AUTOMATIONS_REPO ?? resolve(import.meta.dir, "../../../automations"));
    const [{ Cdp }, audio] = await Promise.all([
      import(pathToFileURL(resolve(automations, "packages/browser/src/cdp.ts")).href),
      import(pathToFileURL(resolve(automations, "packages/native/src/audio.ts")).href),
    ]);
    const server = Bun.serve({
      hostname: "127.0.0.1",
      port: 0,
      fetch: () =>
        new Response("<!doctype html><title>Media source fixture</title>", {
          headers: { "content-type": "text/html" },
        }),
    });
    let browser;
    try {
      browser = await Cdp.launch(undefined, {
        backend: "chromium",
        syntheticAudioInput: true,
        captureTestTabTitle: "Source fixture",
      });
      const { targetId } = await browser.send("Target.createTarget", { url: server.url.href });
      const { sessionId } = await browser.send("Target.attachToTarget", { targetId, flatten: true });
      const evaluate = async (expression) => {
        const reply = await browser.send(
          "Runtime.evaluate",
          { expression, awaitPromise: true, returnByValue: true, userGesture: true },
          sessionId,
        );
        assert(!reply.exceptionDetails, JSON.stringify(reply.exceptionDetails));
        return reply.result.value;
      };
      const until = Date.now() + 5000;
      while ((await evaluate("document.title")) !== "Media source fixture") {
        assert(Date.now() < until, "Fixture navigation timed out");
        await Bun.sleep(20);
      }
      // Select the initial stimulus before a timer can enqueue an animated frame.
      await evaluate(`(${installZoomAcceptanceSource.toString()})(); __zoomAcceptance.fullFrame=false`);
      const result = await evaluate(`(async () => {
      const stream = await navigator.mediaDevices.getUserMedia({audio:true,video:true});
      const context = new AudioContext({sampleRate:48000}); await context.resume();
      const input = context.createMediaStreamSource(stream), processor = context.createScriptProcessor(2048,1,1);
      const samples = [];
      processor.onaudioprocess = event => samples.push(...event.inputBuffer.getChannelData(0));
      input.connect(processor); processor.connect(context.destination);
      const video = document.createElement('video'); video.muted = true; video.srcObject = stream; await video.play();
      const canvas = document.createElement('canvas'); canvas.width=640; canvas.height=360;
      const paint = canvas.getContext('2d');
      const pixel = () => {paint.drawImage(video,0,0);return paint.getImageData(0,0,640,360).data;};
      const changed = (a,b) => {
        let count=0;
        for(let i=0;i<a.length;i+=4) if(a[i]!==b[i] || a[i+1]!==b[i+1] || a[i+2]!==b[i+2]) count++;
        return count;
      };
      // Observe fresh captured frames, not the initial refresh frame, which can
      // use a different pixel format from subsequent canvas captures.
      const nextFrame = () => new Promise(resolve => video.requestVideoFrameCallback(resolve));
      await nextFrame(); await nextFrame();
      const before=pixel();
      await __zoomAcceptance.play(${JSON.stringify(audio.playoutTonePcm(733, 2).toString("base64"))});
      await new Promise(resolve => setTimeout(resolve,200));
      const after=pixel();
      processor.disconnect(); input.disconnect(); await context.close();
      __zoomAcceptance.fullFrame=true;
      await new Promise(resolve => setTimeout(resolve,1000));
      const full=pixel(), state=__zoomAcceptance.snapshot();
      stream.getTracks().forEach(track => track.stop()); await __zoomAcceptance.close();
      const pcm = new Uint8Array(Math.floor(samples.length/3)*2), view = new DataView(pcm.buffer);
      for(let i=0;i<pcm.length/2;i++) view.setInt16(i*2,Math.round(Math.max(-1,Math.min(1,(samples[i*3]+samples[i*3+1]+samples[i*3+2])/3))*32767),true);
      return {pcm: btoa(String.fromCharCode(...pcm)), patchPixels: changed(before,after), fullPixels: changed(after,full), state};
    })()`);
      audio.assertContinuousTone(audio.toneStats([Buffer.from(result.pcm, "base64")], 733), 2);
      // A moving 32×40 patch changes at most its old and new positions.
      assert(result.patchPixels > 0 && result.patchPixels <= 32 * 40 * 2, `Unexpected patch pixel count: ${result.patchPixels}`);
      assert(result.fullPixels > 640 * 360 * 0.95, "Full-frame stimulus must change the whole grid");
      assert(result.state.frames >= 60);
      assert.equal(result.state.audioState, "running");
    } finally {
      try {
        await browser?.close();
      } finally {
        server.stop(true);
      }
    }
  },
  15000,
);

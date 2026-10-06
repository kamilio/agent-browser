import { expect, test } from "bun:test";
import { mediaWorkerBootstrap } from "./zoom-media-worker.mjs";
import { mediaPortBootstrap } from "./zoom-media-ports.mjs";

const moduleUrl = new URL("./worker-video-input.mjs", import.meta.url).href;
function worker(source) {
	const url = URL.createObjectURL(new Blob([source], { type: "application/javascript" }));
	return { instance: new Worker(url), url };
}
const producerScript = `
const clients=new Set();let sequence=0n;
const server=Bun.serve({hostname:'127.0.0.1',port:0,
 fetch(request,server){return server.upgrade(request)?undefined:new Response(null,{status:400})},
 websocket:{open(socket){socket.ready=true;clients.add(socket)},message(socket){socket.ready=true},close(socket){clients.delete(socket)}}});
setInterval(()=>{
 const frame=Buffer.alloc(32+640*360*4);
 frame.write('POECAM01');frame.writeUInt32LE(640,8);frame.writeUInt32LE(360,12);
 frame.writeBigUInt64LE(++sequence,16);frame.writeBigUInt64LE(BigInt(Date.now()),24);
 frame.fill(Number(sequence%256n),32);
 for(const socket of clients)if(socket.ready){socket.ready=false;socket.sendBinary(frame)}
},1000/30);
self.onmessage=event=>{if(event.data.corrupt)for(const socket of clients)socket.sendBinary(Buffer.from('bad frame'))};
self.postMessage({port:server.port});`;
const codecScript = `
import {installWorkerVideoInput} from ${JSON.stringify(moduleUrl)};
installWorkerVideoInput();
${mediaPortBootstrap + mediaWorkerBootstrap}
let encoding=false;
self.addEventListener('message',event=>{
 const message=event.data;
 if(message.command==='startVideoEncode')encoding=true;
 if(message.command==='stopVideoEncode')encoding=false;
 if(message.command==='encodeVideoFrame'){
  if(!encoding)throw Error('frame before encoder activation');
  const frame=message.data;
  const header=Buffer.from(frame.buffer,frame.byteOffset-32,32);
  const value=Number(header.readBigUInt64LE(16)%256n);
  if(frame[0]!==value||frame[frame.length-1]!==value)throw Error('RGBA changed during handoff');
  postMessage({status:9,data:frame},[frame.buffer]);
  if(frame.byteLength!==0)throw Error('SDK buffer ownership was not released');
 }
 if(message.command==='foreign-frame'){
  const foreign=Buffer.alloc(32+640*360*4);foreign.write('POECAM01');
  const pixels=new Uint8Array(foreign.buffer,foreign.byteOffset+32,640*360*4);
  postMessage({data:pixels},[pixels.buffer]);
 }
 if(message.command==='ping')self.postMessage({pong:true});
});`;

test("camera frames survive publisher stalls without forwarding or returning RGBA buffers", async () => {
	const producer = worker(producerScript), codec = worker(codecScript);
	let latest, failure, rawBuffers = 0, pong = false;
	codec.instance.onerror = event => { failure = event.message || "codec worker failed"; };
	producer.instance.onerror = event => { failure = event.message || "producer worker failed"; };
	codec.instance.onmessage = event => {
		if (event.data.__agentBrowserVideoInputStats) latest = event.data.__agentBrowserVideoInputStats;
		if (ArrayBuffer.isView(event.data.data)) rawBuffers++;
		if (event.data.pong) pong = true;
	};
	const wait = async predicate => {
		const deadline = performance.now() + 3000;
		while (!predicate()) {
			if (failure) throw Error(failure);
			if (performance.now() > deadline) throw Error("Video worker test timed out");
			await Bun.sleep(5);
		}
	};
	try {
		let port;
		producer.instance.onmessage = event => { port = event.data.port; };
		await wait(() => port);
		codec.instance.postMessage({ __agentBrowserVideoInput: {
			source: `ws://127.0.0.1:${port}/camera`, enabled: true,
			configuration: { width: 640, height: 360, fps: 30, ssid: 1 },
		} });
		await wait(() => latest?.frames >= 5);
		for (let stall = 0; stall < 4; stall++) {
			const until = performance.now() + 250;
			while (performance.now() < until) {}
			await Bun.sleep(100);
		}
		expect(latest.frames).toBeGreaterThan(40);
		expect(latest.maxFrameGapMs).toBeLessThan(150);
		expect(latest.maxSourceAgeMs).toBeLessThan(100);
		expect(latest.longestFrameGap.durationMs).toBe(latest.maxFrameGapMs);
		expect(latest.longestFrameGap.sourceSequenceDelta).toBeGreaterThan(0);
		expect(latest.longestFrameGap.sourceIntervalMs).toBeGreaterThan(0);
		expect(Math.abs(latest.longestFrameGap.durationMs - latest.longestFrameGap.sourceIntervalMs
			- latest.longestFrameGap.sourceAgeMs + latest.longestFrameGap.previousSourceAgeMs)).toBeLessThan(10);
		expect(latest.sourceFailed).toBe(false);
		expect(latest.releasedBuffers).toBe(latest.frames);
		expect(rawBuffers).toBe(0);
		// Similar-looking SDK messages that do not own an input frame must pass.
		codec.instance.postMessage({ command: "foreign-frame" });
		await wait(() => rawBuffers === 1);
		codec.instance.postMessage({ __agentBrowserVideoInput: { enabled: false } });
		await wait(() => latest?.enabled === false);
		const before = latest.frames;
		await Bun.sleep(250);
		expect(latest.frames).toBe(before);
		codec.instance.postMessage({ __agentBrowserVideoInput: { enabled: true } });
		await wait(() => latest.frames > before + 3);
		producer.instance.postMessage({ corrupt: true });
		await wait(() => latest.sourceFailed);
		codec.instance.postMessage({ command: "ping" });
		await wait(() => pong);
		expect(failure).toBeUndefined();
	} finally {
		for (const entry of [codec, producer]) { entry.instance.terminate(); URL.revokeObjectURL(entry.url); }
	}
}, 10000);

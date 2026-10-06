import { expect, test } from "bun:test";
import { workerAudioCommands } from "./worker-audio-clock.mjs";
import { mediaWorkerBootstrap } from "./zoom-media-worker.mjs";

const moduleUrl = new URL("./worker-audio-clock.mjs", import.meta.url).href;
function codec() {
	const url = URL.createObjectURL(new Blob([`
import { installWorkerAudioClock } from ${JSON.stringify(moduleUrl)};
installWorkerAudioClock();
${mediaWorkerBootstrap}
let frames=0,audibleFrames=0,maxGapMs=0,lastAt,invalid=false,codecPort;
self.addEventListener('message',event=>{
 if(event.data.closeCodecPort){codecPort?.close();return}
 if(event.data.command==='encodeAudioPort'||event.data.command==='decodeAudioPort'){
  const encode=event.data.command==='encodeAudioPort',port=event.ports[0];
  codecPort=port;
  port.onmessage=({data})=>{
   const now=performance.now();if(lastAt!==undefined)maxGapMs=Math.max(maxGapMs,now-lastAt);lastAt=now;frames++;
   if(encode){
    if(data.command!==2||!(data.buffer instanceof Float32Array)||data.buffer.length!==480)invalid=true;
    if(data.buffer.some(x=>x!==0)){audibleFrames++;if(!data.buffer.every(x=>x===.25))invalid=true}
   }else{if(data.status!==1)invalid=true;port.postMessage({status:0,data:new Float32Array(480).fill(.25),sampleHz:48000})}
   postMessage({codec:{frames,audibleFrames,maxGapMs,invalid}});
  };
 }
});`], { type: "application/javascript" }));
	const worker = new Worker(url), state = {};
	worker.onmessage = ({ data }) => {
		if (data.__agentBrowserAudioClockReady) state.ready = data.__agentBrowserAudioClockReady;
		if (data.__agentBrowserAudioClockStats) state.stats = data.__agentBrowserAudioClockStats;
		if (data.__agentBrowserAudioClockError) state.error = data.__agentBrowserAudioClockError;
		if (data.codec) state.codec = data.codec;
		if (data.__agentBrowserDecodedAudio) {
			const frame = data.__agentBrowserDecodedAudio;
			state.decoded = (state.decoded ?? 0) + 1;
			state.invalidDecoded ||= frame.sampleHz !== 48000 || frame.data.length !== 480 || !frame.data.every(x => x === .25);
		}
	};
	worker.onerror = event => { event.preventDefault(); state.error = "Unexpected worker failure"; };
	const send = workerAudioCommands(worker);
	return { worker, state, command: value => send(Buffer.from(JSON.stringify(value))),
		close() { worker.terminate(); URL.revokeObjectURL(url); } };
}
async function wait(predicate) {
	const until = performance.now() + 4000;
	while (!predicate()) {
		if (performance.now() > until) throw Error("Audio worker condition timed out");
		await Bun.sleep(5);
	}
}
function blockPublisher(ms) { const until = performance.now() + ms; while (performance.now() < until) {} }

test("buffered audio keeps its sample clock while the publisher is blocked", async () => {
	const probe = codec();
	try {
		probe.worker.postMessage({ __agentBrowserAudioClock: { mode: "encode" } });
		await wait(() => probe.state.ready === "encode");
		const pcm = Buffer.alloc(9600);
		for (let offset = 0; offset < pcm.length; offset += 2) pcm.writeInt16LE(8192, offset);
		probe.command({ command: "start", sampleRate: 48000, volume: 1 });
		for (let i = 0; i < 20; i++) probe.command({ command: "append", data: pcm.toString("base64") });
		probe.command({ command: "finish" });
		await wait(() => probe.state.codec?.audibleFrames >= 5);
		blockPublisher(600);
		await wait(() => probe.state.codec?.audibleFrames >= 60);
		await wait(() => probe.state.stats?.completedStreams === 1);
		expect(probe.state.stats).toMatchObject({ acceptedSamples: 96000, emittedSamples: 96000,
			cancelledSamples: 0, audibleUnderruns: 0, sourceFailed: false, queuedMs: 0 });
		expect(probe.state.codec.audibleFrames).toBe(200);
		expect(probe.state.codec.maxGapMs).toBeLessThan(150);
		expect(probe.state.codec.invalid).toBe(false);
		// Cancellation stays on that same worker and releases all queued PCM.
		probe.command({ command: "start", sampleRate: 48000, volume: 1 });
		probe.command({ command: "append", data: pcm.toString("base64") });
		probe.command({ command: "cancel" });
		await wait(() => probe.state.stats?.cancelledSamples === 4800);
		expect(probe.state.stats).toMatchObject({ acceptedSamples: 100800, emittedSamples: 96000, queuedMs: 0 });
		expect(probe.state.error).toBeUndefined();
	} finally { probe.close(); }
}, 7000);

test("decoder requests continue independently and stop when their worker clock closes", async () => {
	const probe = codec();
	try {
		probe.worker.postMessage({ __agentBrowserAudioClock: { mode: "decode" } });
		await wait(() => probe.state.decoded >= 5);
		blockPublisher(600);
		await wait(() => probe.state.decoded >= 60);
		expect(probe.state.codec.maxGapMs).toBeLessThan(150);
		expect(probe.state.codec.invalid).toBe(false);
		expect(probe.state.invalidDecoded).toBe(false);
		probe.worker.postMessage({ __agentBrowserAudioClock: { close: true } });
		await Bun.sleep(100);
		const before = probe.state.decoded;
		await Bun.sleep(100);
		expect(probe.state.decoded).toBe(before);
		expect(probe.state.error).toBeUndefined();
	} finally { probe.close(); }
}, 5000);

test("malformed commands fail the worker and bounded commands cannot accumulate behind a stalled codec", async () => {
	const probe = codec();
	try {
		probe.worker.postMessage({ __agentBrowserAudioClock: { mode: "encode" } });
		await wait(() => probe.state.ready === "encode");
		probe.command({ command: "append", data: "AQACAA==" });
		await wait(() => probe.state.error);
		expect(probe.state.stats).toMatchObject({ sourceFailed: true, queuedMs: 0 });
		expect(() => probe.command({ command: "start", sampleRate: 24000 })).toThrow("stopped consuming");
	} finally { probe.close(); }
	class StalledWorker extends EventTarget { postMessage() {} }
	const worker = new StalledWorker(), send = workerAudioCommands(worker, 2);
	send(Buffer.from("first")); send(Buffer.from("second"));
	expect(() => send(Buffer.from("third"))).toThrow("stopped consuming");
	worker.dispatchEvent(new MessageEvent("message", { data: { __agentBrowserAudioCommandAck: 1 } }));
	expect(() => send(Buffer.from("third"))).not.toThrow();
});

test("a closed codec port fails the audio clock instead of silently discarding PCM", async () => {
	for (const mode of ["encode", "decode"]) {
		const probe = codec();
		try {
			probe.worker.postMessage({ __agentBrowserAudioClock: { mode } });
			await wait(() => probe.state.ready === mode);
			probe.worker.postMessage({ closeCodecPort: true });
			await wait(() => probe.state.error);
			if (mode === "encode") expect(probe.state.stats).toMatchObject({ sourceFailed: true, queuedMs: 0 });
			const before = probe.state.codec?.frames ?? 0;
			await Bun.sleep(100);
			expect(probe.state.codec?.frames ?? 0).toBe(before);
		} finally { probe.close(); }
	}
});

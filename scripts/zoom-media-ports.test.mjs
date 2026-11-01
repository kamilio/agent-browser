import { expect, test } from "bun:test";
import { MediaPortRouter, mediaPortBootstrap, nativeMediaBridgesAvailable } from "./zoom-media-ports.mjs";
import { mediaWorkerBootstrap } from "./zoom-media-worker.mjs";

function worker(source) {
	const url = URL.createObjectURL(new Blob([mediaPortBootstrap + source], { type: "application/javascript" }));
	const instance = new Worker(url);
	const terminate = instance.terminate.bind(instance);
	instance.terminate = () => { URL.revokeObjectURL(url); return terminate(); };
	return instance;
}

const echoSource = `
self.addEventListener("message", event => {
 if (event.data.command !== "echo") return;
 const port = event.data.port || event.ports[0];
 port.onmessage = message => port.postMessage(message.data);
});`;

test("reports codec worker stalls even when no packets use the publisher relay", async () => {
	const router = new MediaPortRouter();
	const instance = worker(mediaWorkerBootstrap + `
self.addEventListener('message', event => {
 if (!event.data.block) return;
 const until=performance.now()+100; while(performance.now()<until) {}
});`);
	try {
		router.attach(instance, "independent-codec");
		await Bun.sleep(300);
		router.snapshot(true);
		instance.postMessage({ block: true });
		await Bun.sleep(350);
		const timing = router.snapshot()[0];
		expect(timing.messages).toBe(0);
		expect(timing.health.maxTimerLateMs).toBeGreaterThan(60);
		expect(timing.health.sockets).toEqual([]);
		router.snapshot(true);
		await Bun.sleep(300);
		expect(router.snapshot()[0].health.maxTimerLateMs).toBeLessThan(60);
	} finally { instance.terminate(); }
}, 5000);

test("routes concurrent ordered PCM packets without native MessagePorts", async () => {
	const router = new MediaPortRouter();
	const workers = [worker(echoSource), worker(echoSource), worker(echoSource)];
	try {
		await Promise.all(workers.map(async (instance, index) => {
			const port = router.open(instance, { command: "echo" }, index === 1 ? "port" : undefined);
			let received = 0;
			const done = new Promise((resolve, reject) => {
				instance.onerror = reject;
				port.onmessage = event => {
					try {
						expect(event.data).toBeInstanceOf(Float32Array);
						expect(event.data[0]).toBe(received);
						expect(event.data[479]).toBe(index);
						if (++received === 12000) resolve();
					} catch (error) { reject(error); }
				};
			});
			for (let sequence = 0; sequence < 12000; sequence++) {
				const pcm = new Float32Array(480);
				pcm[0] = sequence;
				pcm[479] = index;
				port.postMessage(pcm);
				if (sequence % 100 === 0) await Bun.sleep(1);
			}
			await done;
			port.close();
		}));
	} finally { for (const instance of workers) instance.terminate(); }
}, 20000);

for (const nativeBridges of [false, ...(nativeMediaBridgesAvailable() ? [true] : [])])
test(`bridges codec and network workers in both directions, native=${nativeBridges}`, async () => {
	const router = new MediaPortRouter({ nativeBridges });
	const producer = worker(`
self.addEventListener("message", event => {
 if(event.data.command !== "produce") return;
 const port=event.data.data;
 let received=0;
 port.onmessage=message=>{
  if(message.data.sequence !== received) throw new Error("reordered bridge packet");
  if(++received===2000) self.postMessage({done:true});
 };
 for(let i=0;i<2000;i++) port.postMessage({sequence:i,bytes:new Uint8Array(1032)});
});`);
	const consumer = worker(echoSource);
	try {
		const done = new Promise((resolve, reject) => {
			producer.onmessage = event => { if (event.data.done) resolve(); };
			producer.onerror = reject;
			consumer.onerror = reject;
		});
		router.bridge(producer, { command: "produce" }, "data", consumer, { command: "echo" }, "port");
		await done;
	} finally { producer.terminate(); consumer.terminate(); }
}, 10000);


test("worker port closure releases its routed endpoint", async () => {
	const router = new MediaPortRouter();
	const instance = worker(`
self.addEventListener("message", event => {
 if(event.data.command !== "close") return;
 const port=event.ports[0];
 port.onmessage=()=>port.close();
});`);
	try {
		const port = router.open(instance, { command: "close" });
		let received = 0;
		port.onmessage = () => received++;
		const closed = new Promise(resolve => { port.onclose = resolve; });
		port.postMessage(new Float32Array(480));
		await closed;
		expect(port.closed).toBe(true);
		port.postMessage(new Float32Array(480));
		port.close();
		expect(received).toBe(0);
	} finally { instance.terminate(); }
}, 10000);

test("attributes task-queue stalls to the worker or router without changing PCM", async () => {
	const router = new MediaPortRouter();
	const instance = worker(`
let port;
self.addEventListener("message", event => {
 if(event.data.command === "echo") {
  port=event.ports[0]; port.onmessage=message=>port.postMessage(message.data);
 } else if(event.data.block) {
  const until=performance.now()+80; while(performance.now()<until) {}
 } else if(event.data.sent) {
  port.postMessage(new Float32Array([3,4]));
  Atomics.store(event.data.sent,0,1);
  Atomics.notify(event.data.sent,0);
 }
});`);
	try {
		router.attach(instance, "probe-codec");
		const port = router.open(instance, { command: "echo" });
		const receive = () => new Promise(resolve => { port.onmessage = event => resolve(event.data); });
		let received = receive();
		port.postMessage(new Float32Array([1, 2]));
		await received;
		router.snapshot(true);
		received = receive();
		instance.postMessage({ block: true });
		port.postMessage(new Float32Array([1, 2]));
		expect(await received).toEqual(new Float32Array([1, 2]));
		const workerStall = router.snapshot(true)[0];
		expect(workerStall.worker).toBe("probe-codec");
		expect(workerStall.maxToWorkerMs).toBeGreaterThan(60);
		expect(router.snapshot()[0].messages).toBe(0);
		received = receive();
		// Hold the publisher event loop until the worker has actually queued its PCM.
		const sent = new Int32Array(new SharedArrayBuffer(4));
		instance.postMessage({ sent });
		expect(Atomics.wait(sent, 0, 0, 2000)).not.toBe("timed-out");
		Bun.sleepSync(80);
		expect(await received).toEqual(new Float32Array([3, 4]));
		expect(router.snapshot()[0].maxFromWorkerMs).toBeGreaterThan(60);
		port.close();
	} finally { instance.terminate(); }
}, 10000);

test.skipIf(!nativeMediaBridgesAvailable())("direct codec/network traffic survives a blocked publisher loop", async () => {
	const measure = async nativeBridges => {
		const router = new MediaPortRouter({ nativeBridges });
		const producer = worker(`
let port;
self.addEventListener('message',event=>{
 if(event.data.command==='source') port=event.ports[0];
 if(event.data.command==='go') {
  let sequence=0;
  const timer=setInterval(()=>{port.postMessage(sequence++);if(sequence===120)clearInterval(timer)},10);
 }
});`);
		const consumer = worker(`
self.addEventListener('message',event=>{
 if(event.data.command!=='sink')return;
 const port=event.ports[0];let count=0,last,maxGapMs=0;
 port.onmessage=message=>{
  if(message.data!==count)throw Error('media packet lost or reordered');
  const now=performance.now();if(last!==undefined)maxGapMs=Math.max(maxGapMs,now-last);last=now;
  if(++count===10)self.postMessage({started:true});
  if(count===120)self.postMessage({done:true,maxGapMs});
 };
});`);
		try {
			let start, finish, fail;
			const started = new Promise(resolve => { start = resolve; });
			const done = new Promise((resolve, reject) => { finish = resolve; fail = reject; });
			producer.onerror = consumer.onerror = fail;
			consumer.onmessage = event => {
				if (event.data.started) start();
				if (event.data.done) finish(event.data.maxGapMs);
			};
			const bridge = router.bridge(producer, { command: "source" }, undefined, consumer, { command: "sink" }, undefined);
			producer.postMessage({ command: "go" });
			await started;
			for (let stall = 0; stall < 3; stall++) {
				const until = performance.now() + 250;
				while (performance.now() < until) {}
				await Bun.sleep(50);
			}
			const maxGapMs = await done;
			bridge.close(); bridge.close();
			return maxGapMs;
		} finally { producer.terminate(); consumer.terminate(); }
	};
	expect(await measure(false)).toBeGreaterThan(200);
	expect(await measure(true)).toBeLessThan(150);
}, 10000);

test.skipIf(!nativeMediaBridgesAvailable())("closing a direct bridge closes both owned worker endpoints", async () => {
	const router = new MediaPortRouter({ nativeBridges: true });
	const source = `self.addEventListener('message',event=>{
 if(event.data.command!=='bind')return;
 event.ports[0].addEventListener('close',()=>self.postMessage({closed:true}));
 self.postMessage({bound:true});
});`;
	const workers = [worker(source), worker(source)];
	try {
		const bound = [], closed = [];
		for (const instance of workers) {
			let bind, close;
			bound.push(new Promise(resolve => { bind = resolve; }));
			closed.push(new Promise(resolve => { close = resolve; }));
			instance.onmessage = event => {
				if (event.data.bound) bind();
				if (event.data.closed) close();
			};
		}
		const bridge = router.bridge(workers[0], { command: "bind" }, undefined,
			workers[1], { command: "bind" }, undefined);
		await Promise.all(bound);
		bridge.close(); bridge.close();
		await Promise.all(closed);
	} finally { for (const instance of workers) instance.terminate(); }
}, 5000);

test.skipIf(!nativeMediaBridgesAvailable())("a failed second bridge handoff closes the first worker's port", async () => {
	const router = new MediaPortRouter({ nativeBridges: true });
	const instance = worker(`self.addEventListener('message',event=>{
 if(event.data.command==='bind')event.ports[0].addEventListener('close',()=>self.postMessage({closed:true}));
});`);
	try {
		const closed = new Promise(resolve => {
			instance.onmessage = event => { if (event.data.closed) resolve(); };
		});
		expect(() => router.bridge(instance, { command: "bind" }, undefined,
			{ postMessage() { throw Error("worker unavailable"); } }, {}, undefined)).toThrow("worker unavailable");
		await closed;
	} finally { instance.terminate(); }
}, 5000);

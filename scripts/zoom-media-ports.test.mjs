import { expect, test } from "bun:test";
import { MediaPortRouter, mediaPortBootstrap } from "./zoom-media-ports.mjs";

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

test("bridges codec and network workers in both directions", async () => {
	const router = new MediaPortRouter();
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
 } else if(event.data.sendLater) {
  self.postMessage({scheduled:true});
  setTimeout(()=>port.postMessage(new Float32Array([3,4])),10);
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
		const scheduled = new Promise(resolve => {
			instance.onmessage = event => { if (event.data.scheduled) resolve(); };
		});
		instance.postMessage({ sendLater: true });
		await scheduled;
		const until = performance.now() + 100;
		while (performance.now() < until) {}
		expect(await received).toEqual(new Float32Array([3, 4]));
		expect(router.snapshot()[0].maxFromWorkerMs).toBeGreaterThan(60);
		port.close();
	} finally { instance.terminate(); }
}, 10000);

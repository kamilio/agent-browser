// Independent local Chromium peer; the candidate owns the native transport.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
assert.equal(process.env.NODE_ENV, "test", "Run with NODE_ENV=test");
assert(
	process.env.AGENT_BROWSER_TEST_BINARY,
	"Set AGENT_BROWSER_TEST_BINARY to a separate candidate",
);
const automations = resolve(
	process.env.AUTOMATIONS_REPO ??
		resolve(import.meta.dir, "../../../automations"),
);
const { Cdp } = await import(
	pathToFileURL(resolve(automations, "packages/browser/src/cdp.ts")).href
);
import { MediaDecoder, mediaWriter } from "./media-pipe.mjs";
async function run(active) {
	const previousTmp = process.env.TMPDIR;
	const dir = mkdtempSync(resolve(".rtc-"));
	process.env.TMPDIR = dir;
	let browser, native, exited;
	const offer = Promise.withResolvers(),
		done = Promise.withResolvers();
	offer.promise.catch(() => {});
	done.promise.catch(() => {});
	const fail = (error) => {
		offer.reject(error);
		done.reject(error);
	};
	const timer = setTimeout(
		() => fail(Error("candidate channel timed out")),
		20000,
	);
	try {
		native = spawn(
			resolve(process.env.AGENT_BROWSER_TEST_BINARY),
			["--zoom-data-channel", "127.0.0.1"],
			{ stdio: ["pipe", "pipe", "ignore"] },
		);
		exited = new Promise((resolve) => native.on("close", resolve));
		native.on("error", () => fail(Error("candidate could not start")));
		const write = mediaWriter(native.stdin),
			received = [],
			phases = [];
		const sizes = [1, 300, 1100, 4096, 32768];
		const decoder = new MediaDecoder((kind, data) => {
			if (kind === 3) offer.resolve(data.toString());
			else if (kind === 2)
				for (const len of sizes) write(1, Buffer.alloc(len, len % 251));
			else if (kind === 1) {
				assert(data.every((b) => b === data.length % 251));
				received.push(data.length);
				if (received.length === 5) done.resolve();
			} else if (kind === 4) {
				assert.equal(data.length, 5);
				assert.equal(data[0], phases.length);
				const milliseconds = data.readUInt32LE(1);
				assert(milliseconds >= (phases.at(-1) ?? 0));
				phases.push(milliseconds);
			}
		});
		native.stdout.on("data", (b) => {
			try {
				decoder.push(b);
			} catch (e) {
				fail(e);
			}
		});
		native.on("exit", () => {
			if (received.length !== 5) fail(Error("candidate exited early"));
		});
		browser = await Cdp.launch(undefined, {
			backend: "chromium",
			ephemeralProfileRoot: dir,
		});
		const { targetId } = await browser.send("Target.createTarget", {
			url: "about:blank",
		});
		const { sessionId } = await browser.send("Target.attachToTarget", {
			targetId,
			flatten: true,
		});
		const r = await browser.send(
			"Runtime.evaluate",
			{
				expression: `(async()=>{
    const pc=globalThis.pc=new RTCPeerConnection({iceServers:[]});
    globalThis.bad=false;
    pc.ondatachannel=({channel})=>{if(channel.ordered || channel.maxRetransmits!==0)bad=true;channel.binaryType='arraybuffer';channel.onmessage=({data})=>channel.send(data);};
    await pc.setRemoteDescription({type:'offer',sdp:${JSON.stringify(await offer.promise)}});
    const answer=await pc.createAnswer();
    if(${active})answer.sdp=answer.sdp.replace('a=setup:active','a=setup:passive');
    await pc.setLocalDescription(answer);
    if(pc.iceGatheringState!=='complete')await new Promise(resolve=>pc.onicegatheringstatechange=()=>{if(pc.iceGatheringState==='complete')resolve()});
    return pc.localDescription.sdp;
  })()`,
				awaitPromise: true,
				returnByValue: true,
			},
			sessionId,
		);
		assert(!r.exceptionDetails);
		write(3, r.result.value);
		await done.promise;
		assert.equal(phases.length, 8);
		assert.deepEqual(
			received.sort((a, b) => a - b),
			sizes,
		);
		const state = await browser.send(
			"Runtime.evaluate",
			{ expression: "bad", returnByValue: true },
			sessionId,
		);
		assert.equal(state.result.value, false);
		console.log(
			JSON.stringify({
				role: active ? "active" : "passive",
				passed: true,
				messages: 5,
				maximumBytes: 32768,
				unordered: true,
				maxRetransmits: 0,
			}),
		);
	} finally {
		clearTimeout(timer);
		native?.kill();
		try {
			await exited;
			await browser?.close();
		} finally {
			rmSync(dir, { recursive: true, force: true });
			if (previousTmp === undefined) delete process.env.TMPDIR;
			else process.env.TMPDIR = previousTmp;
		}
	}
}
for (const active of [false, true]) await run(active);

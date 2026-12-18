import { expect, test } from "bun:test";
import { mkdtemp, mkdir, readFile, rm, symlink, writeFile, appendFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { mediaPacket, MediaMessage } from "./media-pipe.mjs";

// Run the publisher and the real SDK workers, with sockets disabled in every realm.
const assets = process.env.ZOOM_CODEC_ASSETS;
for (const trigger of ["camera", "gallery", "unknown camera state"]) test.skipIf(!assets)(`low-memory Zoom starts audio before ${trigger} and starts video only once`, async () => {
    const dir = await mkdtemp(resolve(".zoom-low-memory-"));
    const source = name => fileURLToPath(new URL(name, import.meta.url));
    const prefix = join(dir, "media");
    const read = path => readFile(path, "utf8").catch(() => "");
    let child;
    try {
        const cache = join(dir, ".cache/agent-browser/zoom-media/wbvwjpv");
        await mkdir(cache, { recursive:true });
        // An older release's unversioned cache must never supply this release's codecs.
        for (const name of ["net.wasm", "net_thread.min.js", "audio.encode.wasm", "js_audio_process.min.js", "video.decode.wasm", "video_s.min.js"])
            await writeFile(join(cache, "..", name), "obsolete SDK asset");
        for (const name of ["net.wasm", "net_thread.min.js", "audio.encode.wasm", "js_audio_process.min.js"])
            await symlink(resolve(assets, name), join(cache, name));
        await writeFile(join(dir,"offline.mjs"), `
globalThis.WebSocket = class extends EventTarget { send() {} close() {} };
globalThis.fetch = () => { throw Error("unexpected network request") };
`);
        // Redirect just the filesystem namespace and diagnostics into the test directory.
        await writeFile(join(dir,"setup.mjs"), `
import { mock } from "bun:test";
import { appendFileSync } from "node:fs";
import os from "node:os";
import "./offline.mjs";
mock.module("node:os", () => ({...os, homedir:()=>import.meta.dir}));
mock.module(${JSON.stringify(source("./media-ipc.mjs"))}, () => ({
 validateMediaPrefix(p) { if (p!==import.meta.dir+"/media") throw Error("unexpected test prefix"); },
 cleanupMediaNamespace() {}
}));
mock.module(${JSON.stringify(source("./media-log.mjs"))}, () => ({mediaLog:()=>line=>appendFileSync(import.meta.dir+"/log",line+"\\n")}));
globalThis.Worker = class extends Worker {
 constructor(url, opts) {
  super(url, {...opts, preload:[import.meta.dir+"/offline.mjs"]});
  appendFileSync(import.meta.dir+"/workers","start\\n");
 }
};`);
        child = Bun.spawn([process.execPath, "--preload", join(dir,"setup.mjs"), source("./zoom-video-publisher.mjs"),
            "--parent-pid", String(process.pid), "--file-prefix", prefix, "--ws-url", "wss://localhost/unused?type=v&mode=2",
            "--node-id","1024","--ssrc","1026","--audio-ssrc","1025","--audio-key-type","1",
            "--audio-encrypt-key",Buffer.alloc(32).toString("base64"),"--encrypt-key",Buffer.alloc(32,1).toString("base64"),
            "--zoom-id",Buffer.alloc(16,2).toString("base64"),"--speech-protocol","pipe-v1","--primary","true"],
            {env:{...process.env,AGENT_BROWSER_ZOOM_PRESET:"low-memory"}, stdin:"pipe", stdout:"ignore", stderr:"ignore"});
        async function until(fn) {
            const end=Date.now()+6000;
            while (!await fn()) {
                if (child.exitCode!==null || Date.now()>end) throw Error((await read(join(dir,"log"))).slice(-1500));
                await Bun.sleep(25);
            }
        }
        const workerCount = async () => (await read(join(dir,"workers"))).trim().split("\n").length;
        await until(async () => (await read(join(dir,"log"))).includes("starting audio decode session") &&
            (await read(join(dir,"log"))).includes("starting audio encode session"));
        await writeFile(prefix+"-roster.jsonl", JSON.stringify({body:{add:[{id:2048,dn2:"VGVzdA==",bVideoOn:false}]}})+"\n");
        await until(async () => (await read(prefix+"-dom-state.json")).includes("Test"));
        expect(await workerCount()).toBe(3);
        if(trigger==="gallery") {
            // Loop the outgoing chat record back as a remote event without a meeting socket.
            await writeFile(prefix+"-chat-out-plain.jsonl", '{"text":"preset chat"}\n');
            await until(async () => !!(await read(prefix+"-chat-out-encrypted.jsonl")).trim());
            const body=JSON.parse((await read(prefix+"-chat-out-encrypted.jsonl")).trim());
            body.destNodeID=2048;
            await writeFile(prefix+"-raw-in.jsonl",JSON.stringify({evt:7944,body})+"\n");
            await until(async () => (await read(prefix+"-chat-in.jsonl")).includes('"text":"preset chat"'));
        }
        for (const name of ["video.decode.wasm", "video_s.min.js"])
            await symlink(resolve(assets, name), join(cache, name));
        if(trigger==="camera") {
            child.stdin.write(mediaPacket(MediaMessage.VIDEO_STATE,'{"videoOn":true}')); await child.stdin.flush();
        } else {
            await appendFile(prefix+"-roster.jsonl", JSON.stringify(trigger==="gallery" ? {body:{update:[{id:2048,bVideoOn:true}]}} : {body:{add:[{id:3072,dn2:"UmVtb3Rl"}]}})+"\n");
        }
        const logContains = async text => (await read(join(dir,"log"))).includes(text);
        await until(() => logContains(trigger === "camera" ? "triggering encode" : "[video-decode] ready status="));
        expect(await workerCount()).toBe(5);
        if (trigger === "camera")
            await appendFile(prefix+"-roster.jsonl", '{"body":{"update":[{"id":2048,"bVideoOn":true}]}}\n');
        else {
            child.stdin.write(mediaPacket(MediaMessage.VIDEO_STATE,'{"videoOn":true}')); await child.stdin.flush();
        }
        await until(async () => await logContains("triggering encode") && await logContains("[video-decode] ready status="));
        expect(await workerCount()).toBe(6);
        child.stdin.write(mediaPacket(MediaMessage.STOP,"host-ended")); await child.stdin.flush();
        await until(() => child.exitCode!==null);
        expect(await child.exited).toBe(0);
    } finally {
        if (child && child.exitCode===null) { child.kill(); await child.exited; }
        await rm(dir,{recursive:true,force:true});
    }
},15000);

import { test, expect } from "bun:test";
import { mkdtempSync, writeFileSync, renameSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { cameraFrameSource, readCameraFrame, readCameraSample } from "./camera-frame-source.mjs";

test("accepts whole Rust frames and rejects truncated, stale or incompatible input", () => {
    const dir = mkdtempSync(join(tmpdir(), "camera-reader-"));
    const path = join(dir, "frame.rgba");
    const bytes = Buffer.alloc(32 + 640 * 360 * 4, 127);
    bytes.write("POECAM01", 0);
    bytes.writeUInt32LE(640, 8); bytes.writeUInt32LE(360, 12);
    bytes.writeBigUInt64LE(1n, 16); bytes.writeBigUInt64LE(10000n, 24);
    try {
        writeFileSync(path, bytes);
        const sample = readCameraSample(path, 10017);
        expect({ at: sample.at, ageMs: sample.ageMs, sequence: sample.sequence }).toEqual({ at: 10000, ageMs: 17, sequence: 1n });
        expect(readCameraFrame(path, 10000).length).toBe(640 * 360 * 4);
        expect(() => readCameraFrame(path, 13000)).toThrow("stale");
        expect(() => readCameraFrame(path, 8000)).toThrow("stale");
        writeFileSync(path, bytes.subarray(0, 100));
        expect(() => readCameraFrame(path, 10000)).toThrow("Invalid");
        bytes.writeUInt32LE(1280, 8); writeFileSync(path, bytes);
        expect(() => readCameraFrame(path, 10000)).toThrow("Invalid");
        bytes.writeUInt32LE(640, 8); writeFileSync(path + ".tmp", bytes); renameSync(path + ".tmp", path);
        expect(readCameraFrame(path, 10000)[0]).toBe(127);
    } finally { rmSync(dir, { recursive: true, force: true }); }
});


test("Rust frame storage transfers to a real worker without another RGBA copy", async () => {
    const dir = mkdtempSync(join(tmpdir(), "camera-transfer-"));
    const path = join(dir, "frame.rgba");
    const bytes = Buffer.alloc(32 + 640 * 360 * 4, 127);
    bytes.write("POECAM01", 0);
    bytes.writeUInt32LE(640, 8); bytes.writeUInt32LE(360, 12);
    bytes.writeBigUInt64LE(1n, 16); bytes.writeBigUInt64LE(10000n, 24);
    const url = URL.createObjectURL(new Blob(["self.onmessage = event => self.postMessage({length:event.data.length,first:event.data[0],last:event.data[event.data.length-1]});"], {type:"application/javascript"}));
    const worker = new Worker(url);
    try {
        writeFileSync(path, bytes);
        const frame = readCameraFrame(path, 10000);
        const received = new Promise((resolve, reject) => { worker.onmessage = event => resolve(event.data); worker.onerror = reject; });
        worker.postMessage(frame, [frame.buffer]);
        expect(frame.byteLength).toBe(0);
        expect(await received).toEqual({length:640*360*4,first:127,last:127});
    } finally { worker.terminate(); URL.revokeObjectURL(url); rmSync(dir, {recursive:true,force:true}); }
});

test("streamed frames survive encoder transfers and a corrupt frame stops the source", async () => {
    let peer;
    const server = Bun.serve({ hostname: "127.0.0.1", port: 0,
        fetch(request, server) { return server.upgrade(request) ? undefined : new Response(null, { status: 400 }); },
        websocket: { open(socket) { peer = socket; }, message() {} },
    });
    const source = cameraFrameSource(`ws://127.0.0.1:${server.port}/camera`);
    const delivered = [], failures = [];
    source.watch(() => {
        try { delivered.push(source.read().sequence); } catch (error) { failures.push(error.message); }
    });
    try {
        const deadline = Date.now() + 2000;
        while (!peer) { if (Date.now() > deadline) throw Error("Camera test connection timed out"); await Bun.sleep(5); }
        const frame = Buffer.alloc(32 + 640 * 360 * 4, 127);
        frame.write("POECAM01"); frame.writeUInt32LE(640, 8); frame.writeUInt32LE(360, 12);
        frame.writeBigUInt64LE(1n, 16); frame.writeBigUInt64LE(BigInt(Date.now()), 24);
        peer.sendBinary(frame);
        let sample;
        while (!sample) {
            try { sample = source.read(); } catch { if (Date.now() > deadline) throw Error("Camera test frame timed out"); await Bun.sleep(5); }
        }
        const transferred = structuredClone(sample.rgba, { transfer: [sample.rgba.buffer] });
        expect(sample.rgba.byteLength).toBe(0);
        expect(transferred[0]).toBe(127);
        expect(source.read().rgba[0]).toBe(127);
        expect(delivered).toEqual([1n]);
        await Bun.sleep(50);
        expect(delivered).toEqual([1n]);
        frame.writeBigUInt64LE(2n, 16);
        peer.sendBinary(frame);
        while (delivered.length < 2) {
            if (Date.now() > deadline) throw Error("Camera did not push its next frame");
            await Bun.sleep(5);
        }
        expect(delivered).toEqual([1n, 2n]);
        peer.sendBinary(Buffer.from("bad frame"));
        let failed = false;
        while (!failed) {
            try { source.read(); } catch (error) { expect(error.message).toContain("Invalid camera stream frame"); failed = true; }
            if (Date.now() > deadline) throw Error("Camera did not reject corrupt frame");
            await Bun.sleep(5);
        }
        expect(failures.length).toBeGreaterThan(0);
    } finally { source.close(); await server.stop(true); }
});

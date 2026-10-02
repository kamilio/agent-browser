import { test, expect } from "bun:test";
import { mkdtempSync, writeFileSync, renameSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { readCameraFrame } from "./camera-frame-source.mjs";

test("accepts whole Rust frames and rejects truncated, stale or incompatible input", () => {
    const dir = mkdtempSync(join(tmpdir(), "camera-reader-"));
    const path = join(dir, "frame.rgba");
    const bytes = Buffer.alloc(32 + 640 * 360 * 4, 127);
    bytes.write("POECAM01", 0);
    bytes.writeUInt32LE(640, 8); bytes.writeUInt32LE(360, 12);
    bytes.writeBigUInt64LE(1n, 16); bytes.writeBigUInt64LE(10000n, 24);
    try {
        writeFileSync(path, bytes);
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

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

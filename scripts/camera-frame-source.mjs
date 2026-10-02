import { readFileSync } from "node:fs";

/** Read one complete frame from an independent producer. No animation in this adapter. */
export function readCameraFrame(path, now = Date.now()) {
    const data = readFileSync(path);
    if (data.length !== 32 + 640 * 360 * 4 || data.subarray(0, 8).toString() !== "POECAM01" || data.readUInt32LE(8) !== 640 || data.readUInt32LE(12) !== 360) {
        throw new Error("Invalid external camera frame");
    }
    const at = Number(data.readBigUInt64LE(24));
    if (!Number.isSafeInteger(at) || now - at > 2000 || at > now + 1000) throw new Error("External camera frame is stale");
    return new Uint8Array(data.buffer, data.byteOffset + 32, data.length - 32);
}

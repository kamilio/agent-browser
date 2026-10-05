import { readFileSync } from "node:fs";

/** Read one complete frame from an independent producer. No animation in this adapter. */
export function readCameraFrame(path, now = Date.now()) {
    return readCameraSample(path, now).rgba;
}

export function readCameraSample(path, now = Date.now()) {
    const data = readFileSync(path);
    return decodeCameraSample(data, now);
}

export function decodeCameraSample(data, now = Date.now()) {
    if (data.length !== 32 + 640 * 360 * 4 || data.subarray(0, 8).toString() !== "POECAM01" || data.readUInt32LE(8) !== 640 || data.readUInt32LE(12) !== 360) {
        throw new Error("Invalid external camera frame");
    }
    const at = Number(data.readBigUInt64LE(24));
    if (!Number.isSafeInteger(at) || now - at > 2000 || at > now + 1000) throw new Error("External camera frame is stale");
    return { rgba: new Uint8Array(data.buffer, data.byteOffset + 32, data.length - 32),
        sequence: data.readBigUInt64LE(16), ageMs: now - at };
}

/** The renderer streams over an ordinary stdout pipe, relayed by the existing
 * loopback WebSocket camera service. Keep only the newest complete frame. */
export function cameraFrameSource(source) {
    if (!source.startsWith("ws://")) return { read: () => readCameraSample(source), close() {} };
    const url = new URL(source);
    if (url.hostname !== "127.0.0.1" || url.username || url.password) throw Error("Camera stream must be loopback");
    const socket = new WebSocket(source, { headers: { origin: "https://app.zoom.us" } });
    socket.binaryType = "arraybuffer";
    let latest, failure;
    socket.onmessage = event => {
        try {
            latest = Buffer.from(event.data);
            decodeCameraSample(latest);
            socket.send("next");
        } catch { failure = "Invalid camera stream frame"; socket.close(); }
    };
    socket.onerror = () => { failure = "Camera stream failed"; };
    socket.onclose = () => { failure ??= "Camera stream disconnected"; };
    return {
        read() {
            if (failure) throw Error(failure);
            if (!latest) throw Error("Camera stream awaiting first frame");
            // The encoder transfers the frame's ArrayBuffer to its worker.
            // Retain our latest frame and transfer a bounded copy.
            return decodeCameraSample(Buffer.from(latest));
        },
        close() { socket.close(); latest = undefined; },
    };
}

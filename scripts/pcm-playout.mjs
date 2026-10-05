const RATE = 48000;
const FRAME = 480;

/** The queue immediately before Zoom's encoder. Keep stream boundaries so
 * ordinary silence after a reply cannot hide a mid-reply underrun. */
export class PcmPlayout {
	// Source packets contain 100 ms of speech. Four packets provide 300 ms of
	// arrival margin, covering the measured 298 ms interval plus handoff jitter.
	constructor({ bufferMs = 400, maxQueueMs = 6000 } = {}) {
		if (!Number.isInteger(bufferMs) || bufferMs < 10 || bufferMs > 1000 ||
			!Number.isInteger(maxQueueMs) || maxQueueMs < bufferMs || maxQueueMs > 30000)
			throw new Error("Invalid PCM playout limits");
		this.bufferFrames = Math.ceil(bufferMs / 10);
		this.maxSamples = maxQueueMs * 48;
		this.queue = [];
		this.input = null;
		this.recentGaps = [];
		this.queuedSamples = 0;
		this.stats = { acceptedSamples: 0, emittedSamples: 0, cancelledSamples: 0,
			underruns: 0, gapMs: 0, maxGapMs: 0, lateTicks: 0, maxLateMs: 0,
			audibleUnderruns: 0, audibleGapMs: 0, maxAudibleGapMs: 0,
			completedStreams: 0, cancelledStreams: 0, trailingWaitMs: 0, silenceRebuffers: 0, errors: 0 };
	}
	begin(sampleRate, volume = 1) {
		if (this.input || this.queue.length >= 32 || !Number.isInteger(sampleRate) || sampleRate < 8000 ||
			sampleRate > RATE || !Number.isFinite(volume) || volume < 0 || volume > 1)
			throw new Error("Invalid PCM stream start");
		const stream = { sampleRate, volume, received: 0, nextSample: 0,
			frames: [], frame: new Float32Array(FRAME),
			used: 0, last: null, closed: false, playing: false, gapMs: 0, quietFrames: 0 };
		this.queue.push(stream);
		this.input = stream;
	}
	append(pcm) {
		const stream = this.input;
		if (!stream || !(pcm instanceof Uint8Array) || !pcm.length || pcm.length % 2 || pcm.length > 24000)
			throw new Error("Invalid PCM stream chunk");
		const received = stream.received + pcm.length / 2;
		const samples = Math.ceil(received * RATE / stream.sampleRate) -
			Math.ceil(stream.received * RATE / stream.sampleRate);
		if (this.queuedSamples + samples > this.maxSamples) throw new Error("PCM playout queue limit exceeded");
		this.stats.acceptedSamples += samples;
		this.queuedSamples += samples;
		const view = new DataView(pcm.buffer, pcm.byteOffset, pcm.byteLength);
		for (let offset = 0; offset < pcm.length; offset += 2) {
			const sample = view.getInt16(offset, true) / 32768 * stream.volume;
			if (stream.last !== null) {
				while (stream.nextSample < stream.received * RATE) {
					const phase = (stream.nextSample - (stream.received - 1) * RATE) / RATE;
					this.sample(stream, stream.last + (sample - stream.last) * phase);
					stream.nextSample += stream.sampleRate;
				}
			}
			stream.last = sample;
			stream.received++;
		}
	}
	finish() {
		const stream = this.input;
		if (!stream) throw new Error("No PCM stream to finish");
		this.flushTail(stream);
		// A delayed finish signal is normal. Only resumed PCM makes a gap an
		// interior dropout; trailing quiet time is not an audio underrun.
		if (!stream.frames.length) {
			this.stats.trailingWaitMs += stream.gapMs;
			stream.gapMs = 0;
		}
		stream.closed = true;
		this.input = null;
	}
	flushTail(stream) {
		// At the playback deadline, use the last known value for the resampler's
		// sub-sample tail. Do not hold the final partial frame until finish().
		while (stream.nextSample < stream.received * RATE) {
			this.sample(stream, stream.last);
			stream.nextSample += stream.sampleRate;
		}
		if (stream.used) {
			stream.frames.push({ samples: stream.frame, valid: stream.used });
			stream.frame = new Float32Array(FRAME);
		}
		stream.used = 0;
	}
	/** Already decoded complete 48 kHz replies use the same clock and accounting. */
	enqueue(samples) {
		// Complete standalone replies are already downloaded, so they need a
		// duration bound rather than the streaming producer's six-second backlog.
		if (!(samples instanceof Float32Array) || !samples.length || this.queue.length ||
			samples.length > RATE * 300 || !samples.every(Number.isFinite))
			throw new Error("Invalid complete PCM reply");
		this.begin(RATE);
		this.stats.acceptedSamples += samples.length;
		this.queuedSamples += samples.length;
		for (const sample of samples) this.sample(this.input, sample);
		this.finish();
	}
	sample(stream, sample) {
		stream.frame[stream.used++] = sample;
		if (stream.used === FRAME) {
			stream.frames.push({ samples: stream.frame, valid: FRAME });
			stream.frame = new Float32Array(FRAME);
			stream.used = 0;
		}
	}
	cancel() {
		this.stats.cancelledSamples += this.queuedSamples;
		this.stats.cancelledStreams += this.queue.length;
		this.queue.length = 0;
		this.queuedSamples = 0;
		this.input = null;
	}
	tick(lateMs = 0, submit = () => {}) {
		const frame = this.next(lateMs);
		try { submit(frame); }
		catch {
			this.stats.errors++;
			// The frame is still accounted as queued until the encoder accepts it.
			this.cancel();
			throw new Error("PCM encoder handoff failed; speech output stopped");
		}
		this.queuedSamples -= frame.valid;
		this.stats.emittedSamples += frame.valid;
		return frame;
	}
	next(lateMs) {
		while (this.queue[0]?.closed && !this.queue[0].frames.length) {
			this.queue.shift();
			this.stats.completedStreams++;
		}
		const stream = this.queue[0];
		if (!stream) return { samples: new Float32Array(FRAME), kind: "idle", valid: 0 };
		if (lateMs >= 20) {
			this.stats.lateTicks++;
			this.stats.maxLateMs = Math.max(this.stats.maxLateMs, lateMs);
		}
		const available = stream.frames.length * FRAME + stream.used +
			Math.ceil((stream.received * RATE - stream.nextSample) / stream.sampleRate);
		if (!stream.playing && (stream.closed || available >= this.bufferFrames * FRAME))
			stream.playing = true;
		if (stream.playing && !stream.frames.length) this.flushTail(stream);
		if (stream.playing && stream.frames.length) {
			const frame = stream.frames[0];
			let sum = 0;
			for (let i = 0; i < frame.valid; i++) sum += frame.samples[i] ** 2;
			const quiet = sum / frame.valid < 0.002 ** 2;
			// The producer suppresses long silence. That spends the jitter margin
			// without ending the stream. Refill during a >=200 ms pause, before
			// starting the next word; otherwise its first packet can play just as
			// the queue empties and turn a tiny arrival delay into a broken word.
			if (!quiet && !stream.closed && stream.quietFrames >= 20 &&
				available < this.bufferFrames * FRAME) {
				stream.playing = false;
				stream.gapMs += 10;
				this.stats.silenceRebuffers++;
				return { samples: new Float32Array(FRAME), kind: "waiting", valid: 0 };
			}
			if (stream.gapMs) {
				this.recentGaps.push({ at: Date.now(), gapMs: stream.gapMs, quietFrames: stream.quietFrames,
					emittedSamples: this.stats.emittedSamples });
				if (this.recentGaps.length > 8) this.recentGaps.shift();
				this.stats.underruns++;
				this.stats.gapMs += stream.gapMs;
				this.stats.maxGapMs = Math.max(this.stats.maxGapMs, stream.gapMs);
				// Live producers may suppress sustained silence. Keep raw starvation
				// counts, but distinguish a gap following >=100 ms below -54 dB RMS
				// from a gap that interrupts speech. Tone/received-audio gates remain
				// necessary; this metric alone cannot prove recipient quality.
				if (stream.quietFrames < 10) {
					this.stats.audibleUnderruns++;
					this.stats.audibleGapMs += stream.gapMs;
					this.stats.maxAudibleGapMs = Math.max(this.stats.maxAudibleGapMs, stream.gapMs);
				}
			}
			stream.gapMs = 0;
			stream.frames.shift();
			stream.quietFrames = quiet ? stream.quietFrames + 1 : 0;
			return { ...frame, kind: "speech" };
		}
		if (stream.playing || stream.gapMs) {
			stream.playing = false;
			stream.gapMs += 10;
			return { samples: new Float32Array(FRAME), kind: "waiting", valid: 0 };
		}
		return { samples: new Float32Array(FRAME), kind: "buffering", valid: 0 };
	}
	snapshot() {
		return { ...this.stats, queuedMs: this.queuedSamples / 48,
			recentGaps: this.recentGaps,
			pendingStreams: this.queue.length, pendingGapMs: this.queue[0]?.gapMs ?? 0,
			inputOpen: Boolean(this.input), bufferMs: this.bufferFrames * 10 };
	}
}

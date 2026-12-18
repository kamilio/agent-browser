import { createHash, randomUUID } from "node:crypto";

// The CDN worker is versioned, but this packet layout is not a public SDK ABI.
// Unknown builds still decode the mix; never guess a participant from an offset.
const codecCallbacks = {
	"45f506785ca8d575c29d171c7b48dd75072f891abda03dc6863bb0561cec3d74": "gn", // ufb8n9u
	"287637f13576343c843baa8e4c58df6550034609acb3f0de884e962c0dbb3409": "kn", // wbvwjpv
};
export function tapParticipantAudio(raw) {
	const callback = codecCallbacks[createHash("sha256").update(raw).digest("hex")];
	if (!callback) return raw;
	const declaration = `function ${callback}(e,t){`;
	return raw.replace(declaration, declaration + "if([102,146,9].includes(e[0]))self.postMessage({trackConfig:e});else if(self.__trackCapture&&e[0]===107&&e.length>=35)self.postMessage({trackPacket:e});")
		+ '\nself.addEventListener("message",({data})=>{if(typeof data.trackCapture==="boolean")self.__trackCapture=data.trackCapture;});';
}

export class ParticipantAudio {
	constructor({ createWorker, wasm, primary, output, selfId }) {
		Object.assign(this, { createWorker, wasm, primary, output, selfId });
		this.roster = new Map();
		this.decoders = new Map();
		this.configs = new Map();
		this.headers = new Map();
		this.document = randomUUID();
		this.next = 0;
	}
	control(enabled) {
		this.enabled = enabled;
		this.primary.postMessage({trackCapture: enabled});
		for (const id of this.decoders.keys()) this.retire(id);
	}
	finish() {
		if (this.enabled) for (const d of this.decoders.values()) this.flush(d);
		this.control(false);
	}
	retire(id) {
		const d = this.decoders.get(id);
		if (!d) return;
		if (this.enabled) this.flush(d);
		this.decoders.delete(id);
		d.port?.close();
		d.worker.terminate();
	}
	remove(id) { this.retire(id); this.roster.delete(id); }
	update(user, name) {
		const id = user.id;
		if (!Number.isSafeInteger(id) || id <= 0 || id === this.selfId) return;
		const prev = this.roster.get(id);
		const ssrc = Object.hasOwn(user, "audioSsrc") ? user.audioSsrc : prev?.ssrc;
		if (ssrc !== prev?.ssrc) this.retire(id);
		this.roster.set(id, {ssrc:Number.isInteger(ssrc) && ssrc>0 && ssrc<=0xffffffff ? ssrc : undefined,
			name:name || prev?.name || ""});
	}
	config(message) {
		this.configs.set(message.command, message);
		for (const d of this.decoders.values()) if(d.ready) d.worker.postMessage(message);
	}
	receive({trackConfig, trackPacket}) {
		if (trackConfig) {
			this.headers.set(trackConfig[0], trackConfig);
			for (const d of this.decoders.values()) if(d.ready) d.worker.postMessage({sourcePacket:trackConfig});
			return true;
		}
		if (!trackPacket) return false;
		if (!this.enabled || !this.begin || trackPacket.byteLength < 35 || trackPacket.byteLength > 65535) return true;
		const ssrc = new DataView(trackPacket.buffer,trackPacket.byteOffset,trackPacket.byteLength).getUint32(31);
		let id;
		for (const [candidate, source] of this.roster) if (source.ssrc === ssrc) {
			if (id !== undefined) return true; // contradictory roster; don't attach a name
			id = candidate;
		}
		if (id === undefined) return true;
		let d = this.decoders.get(id);
		if (d?.failed) {
			if (Date.now() < d.retryAt) return true;
			d = this.start(id, d);
		}
		if (!d) {
			if (this.decoders.size >= 16 || this.next >= 64) { this.degraded("TRACK_CHANNEL_LIMIT"); return true; }
			d = this.start(id);
		}
		if (d.ready) d.worker.postMessage({sourcePacket:trackPacket});
		else if (d.queue.length < 100) d.queue.push(trackPacket);
		else this.recover(d, "TRACK_DECODER_QUEUE_FULL");
		return true;
	}
	degraded(code) {
		if (!this.enabled) return;
		this.control(false);
		this.output({failure:code});
	}
	recover(d, code) {
		if (d.failed || this.decoders.get(d.id)!==d) return;
		d.failed=true; d.ready=false; d.retryAt=Date.now()+1000;
		// Save already decoded audio before replacing a failed worker. A warning
		// still marks any undecoded packets as incomplete.
		this.flush(d); d.queue=[];
		d.port?.close(); d.worker.terminate();
		this.output({warning:code});
	}
	start(id, previous) {
		const worker = this.createWorker();
		const d = {worker, id, channel:previous?.channel ?? this.document+":"+(++this.next), seq:previous?.seq ?? 0, frames:[], queue:[], ready:false};
		this.decoders.set(id,d);
		worker.onerror = e => { e.preventDefault(); this.recover(d, "TRACK_DECODER_ERROR"); };
		worker.onmessage = ({data:m}) => {
			if (!this.enabled || d.failed || this.decoders.get(id)!==d) return;
			if (m.status===30) worker.postMessage({command:"DOWNLOAD_WASM_FROM_MAIN_THREAD_OK",data:this.wasm});
			if (m.status===1 || m.status===7) {
				worker.postMessage({command:136,workerType:"3"});
				// Only create the codec's transport handle. Its output port has no peer on the network.
				worker.postMessage({...this.begin,websocket_ip_address:"wss://localhost/unused?mode=5"});
			}
			if (m.cmd===133) {
				const channel = new MessageChannel();
				d.port?.close(); d.port=channel.port1; d.port.onmessage=()=>{};
				worker.postMessage({cmd:136,transportId:m.transportId,data:channel.port2},[channel.port2]);
			}
			if (!d.ready && (m.status===2 || m.status===8)) {
				d.ready=true;
				for (const message of this.configs.values()) worker.postMessage(message);
				worker.postMessage({__agentBrowserAudioClock:{mode:"decode"}});
				for (const packet of [...this.headers.values(),...d.queue]) worker.postMessage({sourcePacket:packet});
				d.queue=[];
			}
			if (m.__agentBrowserAudioClockError) return this.recover(d, "TRACK_DECODER_CLOCK_FAILED");
			if (m.status<0) return this.recover(d, "TRACK_DECODER_STATUS_FAILED");
			const audio=m.__agentBrowserDecodedAudio;
			if (audio?.status===0 && audio.data instanceof Float32Array) {
				if (audio.data.length!==480) return this.recover(d, "TRACK_DECODER_FRAME_INVALID");
				const pcm=Buffer.allocUnsafe(320);
				for(let i=0;i<160;i++) {
					const value=Math.max(-1,Math.min(1,(audio.data[3*i]+audio.data[3*i+1]+audio.data[3*i+2])/3));
					pcm.writeInt16LE(Math.round(value*(value<0?32768:32767)),2*i);
				}
				d.frames.push(pcm);
				if(d.frames.length===50) this.flush(d);
			}
		};
		return d;
	}
	flush(d) {
		if(!d.frames.length) return;
		const pcm=Buffer.concat(d.frames); d.frames=[];
		// Omit digital silence only. Preserve quiet speech and the clock gap it follows.
		if (!pcm.some(v=>v!==0)) return;
		this.output({documentId:this.document,channel:d.channel,sequence:d.seq++,participantId:"user-"+d.id,
			displayName:this.roster.get(d.id)?.name || "Participant "+d.id,pageAt:Date.now(),data:pcm.toString("base64")});
	}
}

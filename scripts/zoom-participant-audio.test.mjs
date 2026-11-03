import test from "node:test";
import assert from "node:assert/strict";
import {ParticipantAudio, tapParticipantAudio} from "./zoom-participant-audio.mjs";

test("unknown codec is unchanged; roster updates can precede the audio source and names can collide",()=>{
	assert.equal(tapParticipantAudio("function gn(e,t){"),"function gn(e,t){");
	const tracks=new ParticipantAudio({primary:{postMessage(){}},selfId:3});
	const delivered=[];
	tracks.start=id=>({ready:true,worker:{postMessage(){delivered.push(id)}}});
	tracks.begin={};tracks.control(true);
	const packet=new Uint8Array(36);packet[0]=107;
	const send=ssrc=>{new DataView(packet.buffer).setUint32(31,ssrc);tracks.receive({trackPacket:packet});};
	tracks.update({id:1},"Adam");tracks.update({id:1,audioSsrc:111});
	assert.equal(tracks.roster.get(1).name,"Adam");
	tracks.update({id:2,audioSsrc:222},"Adam");
	send(111);send(222);
	tracks.update({id:2,audioSsrc:111});send(111); // ambiguous
	tracks.remove(1);send(111);send(222); // stale source is gone
	tracks.control(false);send(111);
	assert.deepEqual(delivered,[1,2,2]);
});

function receiver() {
	const workers = [], output = [];
	const tracks = new ParticipantAudio({
		primary: {postMessage() {}}, selfId: 99, output: m => output.push(m),
		createWorker() {
			const w = { messages: [], postMessage(m) { this.messages.push(m); }, terminate() { this.closed = true; } };
			workers.push(w);
			return w;
		},
	});
	tracks.begin = {}; tracks.control(true);
	function send(ssrc) {
		const buf = new Uint8Array(40).subarray(3);
		buf[0] = 107; new DataView(buf.buffer, buf.byteOffset).setUint32(31, ssrc);
		tracks.receive({trackPacket: buf});
	}
	function decoded(w, value, frames) {
		for (let i = 0; i < frames; i++)
			w.onmessage({data: {__agentBrowserDecodedAudio: {status: 0, data: new Float32Array(480).fill(value)}}});
	}
	return {tracks, workers, output, send, decoded};
}

test("decoded chunks remain independent through silence, duplicate names, source replacement and leave", () => {
	const {tracks,workers,output,send,decoded} = receiver();
	tracks.update({id:99,audioSsrc:222},"recorder"); send(222); send(17);
	assert.equal(workers.length,0);
	tracks.update({id:1,audioSsrc:4000000000},"Alex"); tracks.update({id:2,audioSsrc:22},"Alex");
	send(4000000000); send(22);
	for(const w of workers) w.onmessage({data:{status:2}});
	const packets = w => w.messages.filter(m=>m.sourcePacket).map(m=>new DataView(m.sourcePacket.buffer,m.sourcePacket.byteOffset).getUint32(31));
	assert.deepEqual(workers.map(packets),[[4000000000],[22]]);
	decoded(workers[0],0,50); assert.equal(output.length,0);
	decoded(workers[0],1/32767,50); decoded(workers[1],-1,50);
	tracks.update({id:1,audioSsrc:33},"Renamed");
	send(4000000000); send(33); assert.equal(workers.length,3);
	decoded(workers[0],1,50); // delayed callback for retired decoder
	workers[2].onmessage({data:{status:2}}); decoded(workers[2],0.5,3); tracks.remove(1);
	assert.deepEqual(output.map(m=>[m.participantId,m.displayName,m.sequence,Buffer.from(m.data,"base64").length]),
		[["user-1","Alex",0,16000],["user-2","Alex",0,16000],["user-1","Renamed",0,960]]);
	assert.equal(new Set(output.map(m=>m.channel)).size,3);
	for(const [i,value] of [1,-32768,16384].entries()) {
		const pcm=Buffer.from(output[i].data,"base64");
		for(let j=0;j<pcm.length;j+=2) assert.equal(pcm.readInt16LE(j),value);
	}
});

test("pause drops a partial chunk and prevents delayed audio reaching a new owner",()=>{
	const {tracks,workers,output,send,decoded}=receiver();
	tracks.update({id:1,audioSsrc:11},"Adam"); send(11); workers[0].onmessage({data:{status:2}});
	decoded(workers[0],1,49); tracks.control(false); send(11); tracks.control(true); send(11);
	workers[1].onmessage({data:{status:2}}); decoded(workers[0],1,50); decoded(workers[1],-1,50);
	assert.equal(output.length,1);
	assert.equal(Buffer.from(output[0].data,"base64").readInt16LE(),-32768);
});

for(const limit of ["concurrent","lifetimes"]) test(limit+" stops named decoding without emitting another participant's samples",()=>{
	const {tracks,workers,output,send,decoded}=receiver();
	const max=limit==="concurrent"?16:64;
	for(let id=1;id<=max+1;id++){
		tracks.update({id,audioSsrc:id},"P"+id);send(id);
		if(limit==="lifetimes")tracks.remove(id);
	}
	assert.equal(tracks.enabled,false); assert(workers.every(w=>w.closed));
	decoded(workers[0],1,50);assert.deepEqual(output,[{failure:"TRACK_CHANNEL_LIMIT"}]);
});

test("an omitted source is unchanged, but an explicitly cleared source cannot receive more named packets",()=>{
	const {tracks,workers,send}=receiver();
	tracks.update({id:1,audioSsrc:11},"Adam"); send(11);
	workers[0].onmessage({data:{status:2}});
	tracks.update({id:1},"Renamed"); send(11);
	tracks.update({id:1,audioSsrc:null}); send(11);
	assert.equal(workers[0].closed,true);
	assert.equal(workers[0].messages.filter(m=>m.sourcePacket).length,2);
	tracks.update({id:2,audioSsrc:11},"Chris"); send(11);
	assert.equal(workers.length,2);
});

test("one failed decoder recovers on its own source while the other participant keeps recording",()=>{
	const {tracks,workers,output,send,decoded}=receiver();
	tracks.update({id:1,audioSsrc:11},"Adam");tracks.update({id:2,audioSsrc:22},"Chris");
	send(11);send(22);for(const w of workers)w.onmessage({data:{status:2}});
	decoded(workers[0],1,50);decoded(workers[0],1,20);
	workers[0].onerror({preventDefault(){}});
	const stoppedMessages=workers[0].messages.length;
	tracks.config({command:123});tracks.receive({trackConfig:new Uint8Array([102])});
	assert.equal(workers[0].messages.length,stoppedMessages);
	decoded(workers[1],-1,50);
	assert.equal(tracks.enabled,true);
	assert.equal(workers[1].closed,undefined);
	send(11);assert.equal(workers.length,2); // bounded retry rate
	tracks.decoders.get(1).retryAt=0;
	send(11);workers[2].onmessage({data:{status:2}});
	decoded(workers[0],1,50); // late output from old decoder
	decoded(workers[2],0.5,50);
	const chunks=output.filter(m=>m.data);
	assert.deepEqual(chunks.map(m=>[m.participantId,m.sequence,Buffer.from(m.data,"base64").readInt16LE()]),
		[["user-1",0,32767],["user-1",1,32767],["user-2",0,-32768],["user-1",2,16384]]);
	assert.equal(chunks[0].channel,chunks[3].channel);
	assert.deepEqual(output.filter(m=>m.warning),[{warning:"TRACK_DECODER_ERROR"}]);
});

for (const failure of ["queue", "clock", "status", "frame"]) test(failure+" recovery keeps source replacement and pause boundaries",()=>{
	const {tracks,workers,output,send,decoded}=receiver();
	tracks.update({id:1,audioSsrc:11},"Adam");send(11);
	if(failure==="queue") for(let i=0;i<100;i++)send(11);
	else {
		workers[0].onmessage({data:{status:2}});
		const data=failure==="clock"?{__agentBrowserAudioClockError:"failed"}:failure==="status"?{status:-1}:
			{__agentBrowserDecodedAudio:{status:0,data:new Float32Array(240)}};
		workers[0].onmessage({data});
	}
	assert(tracks.enabled);assert.equal(output.length,1);assert(output[0].warning);
	tracks.update({id:1,audioSsrc:33},"Adam");send(11);assert.equal(workers.length,1);
	send(33);workers[1].onmessage({data:{status:2}});decoded(workers[1],.5,50);
	assert.equal(output[1].channel,tracks.document+":2");
	tracks.control(false);workers[1].onerror({preventDefault(){}});decoded(workers[1],1,50);
	assert.equal(output.length,2);
});

test("finish preserves a decoded partial tail exactly once before stopping the owner", () => {
	const {tracks,workers,output,send,decoded}=receiver();
	tracks.update({id:1,audioSsrc:11},"Alex"); send(11); workers[0].onmessage({data:{status:2}});
	decoded(workers[0],.5,17); tracks.finish(); tracks.finish();
	decoded(workers[0],1,50);
	assert.equal(output.length,1);
	assert.equal(Buffer.from(output[0].data,"base64").length,17*320);
	assert.equal(tracks.enabled,false); assert.equal(workers[0].closed,true);
});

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

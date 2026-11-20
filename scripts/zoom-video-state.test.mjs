import {test,expect} from 'bun:test';
import {zoomVideoState} from './zoom-video-state.mjs';
test('camera signaling preserves stream identity and does not revive stopped video from a late frame',()=>{
 const state=zoomVideoState(),id=16778240;
 expect(state.get(id)).toBe(false);
 state.received(id);expect(state.get(id)).toBe(true);
 expect(state.apply({evt:16129,body:{id:id+2,bVideoOn:false}})).toBe(true);
 state.received(id);expect(state.get(id)).toBe(false);
 state.apply({evt:16129,body:{id:id+2,bVideoOn:true}});expect(state.get(id)).toBe(true);
 expect(state.apply({evt:16129,body:{id:-1,bVideoOn:false}})).toBe(false);
 state.remove(id);expect(state.get(id)).toBe(false);
});

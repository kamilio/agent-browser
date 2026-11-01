// Evaluated in the window that owns these interfaces. Queue state is shared across realms.
((EventTarget, TypeError, ops, frame) => {
    class MessagePort extends EventTarget {
        constructor(key = undefined, state) {
            if (key !== ops) throw new TypeError('Illegal constructor');
            super();
            state ??= {__proto__:null, peer:null, started:false, scheduled:false, first:null, last:null, detached:false};
            state.port = this;
            state.frame = frame;
            ops.set(this, state);
        }
        postMessage(data, options = undefined) {
            const state = ops.get(this);
            if (!arguments.length || state === undefined) throw new TypeError('Expected a MessagePort and a message');
            ops.post(this, state, data, options, frame);
        }
        get onmessage() {
            if (!ops.has(this)) throw new TypeError('Expected a MessagePort');
            return ops.handler(this)?.fn ?? null;
        }
        set onmessage(fn) {
            if (!ops.has(this)) throw new TypeError('Expected a MessagePort');
            ops.setHandler(this, fn);
        }
        start() {
            if (!ops.has(this)) throw new TypeError('Expected a MessagePort');
            ops.start(this);
        }
        close() {
            const state = ops.get(this);
            if (state === undefined) throw new TypeError('Expected a MessagePort');
            if (!state) return;
            state.detached = true;
            if (state.peer) { state.peer.peer = null; state.peer = null; }
        }
    }
    class MessageChannel {
        constructor() {
            const port1 = new MessagePort(ops), port2 = new MessagePort(ops);
            ops.setChannel(this, [port1, port2]);
            const a = ops.get(port1), b = ops.get(port2);
            a.peer = b; b.peer = a;
        }
        get port1() { return ops.channel(this)[0]; }
        get port2() { return ops.channel(this)[1]; }
    }
    return {__proto__:null, MessagePort, MessageChannel};
})

// Evaluated in the owning window. Signals from all windows share the dependency graph.
((EventTarget, Event, errors, schedule, ops) => {
    const {TypeError, DOMException} = errors;
    const signalState = signal => {
        const state = ops.get(signal);
        if (!state) throw new TypeError('Expected an AbortSignal');
        return state;
    };
    const abortError = () => new DOMException('The operation was aborted', 'AbortError');
    class AbortSignal extends EventTarget {
        constructor(key = undefined) {
            if (key !== ops) throw new TypeError('Illegal constructor');
            super();
            ops.set(this, {__proto__:null, reason:undefined, Event, abortError});
        }
        get aborted() { return signalState(this).reason !== undefined; }
        get reason() { return signalState(this).reason; }
        throwIfAborted() {
            const reason = signalState(this).reason;
            if (reason !== undefined) throw reason;
        }
        get onabort() { return signalState(this).handler?.fn ?? null; }
        set onabort(fn) { ops.handler(this, signalState(this), fn); }
        static abort(reason = undefined) {
            const signal = new AbortSignal(ops);
            ops.get(signal).reason = reason === undefined ? abortError() : reason;
            return signal;
        }
        static any(signals) {
            if (signals == null || (typeof signals !== 'object' && typeof signals !== 'function'))
                throw new TypeError('Expected a sequence of signals');
            // Web IDL finishes converting the entire sequence before examining any reason.
            const list = [];
            for (const source of signals) {
                signalState(source);
                ops.append(list, source);
            }
            const result = new AbortSignal(ops);
            ops.follow(result, list);
            return result;
        }
        static timeout(milliseconds) {
            const ms = ops.trunc(+milliseconds);
            if (!(ms >= 0 && ms <= 9007199254740991)) throw new TypeError('Invalid timeout');
            const signal = new AbortSignal(ops);
            function wait(left) {
                // The underlying Window timer takes a signed 32-bit delay.
                const delay = left > 2147483647 ? 2147483647 : left;
                schedule(() => {
                    if (left > delay) wait(left - delay);
                    else ops.abort(signal, new DOMException('The operation timed out', 'TimeoutError'));
                }, delay);
            }
            wait(ms);
            return signal;
        }
    }
    class AbortController {
        constructor() { ops.setController(this, new AbortSignal(ops)); }
        get signal() {
            const signal = ops.controller(this);
            if (!signal) throw new TypeError('Expected an AbortController');
            return signal;
        }
        abort(reason = undefined) {
            const signal = ops.controller(this);
            if (!signal) throw new TypeError('Expected an AbortController');
            ops.abort(signal, reason);
        }
    }
    for (const key of ['abort', 'any', 'timeout']) ops.define(AbortSignal, key, {__proto__:null, enumerable:true});
    for (const key of ['aborted', 'reason', 'throwIfAborted', 'onabort'])
        ops.define(AbortSignal.prototype, key, {__proto__:null, enumerable:true});
    for (const key of ['signal', 'abort']) ops.define(AbortController.prototype, key, {__proto__:null, enumerable:true});
    ops.define(AbortSignal.prototype, ops.tag, {__proto__:null, value:'AbortSignal', configurable:true});
    ops.define(AbortController.prototype, ops.tag, {__proto__:null, value:'AbortController', configurable:true});
    return {__proto__:null, AbortSignal, AbortController, createSignal:() => new AbortSignal(ops)};
})

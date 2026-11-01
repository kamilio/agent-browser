(({
    host, pageWindow, ID, JS_LISTENERS, setOwner, Map, captureTargets, bubbleTargets, markCapture,
    getCallbackKey, callbackIds, setListenerDocuments, Event, messages, isChildEvent, EV_STATE, dispatchJsTarget, dispatchOnTarget, dispatchMouseClick
}, eventWindow, frame, errors) => {
    const TypeError = errors?.TypeError ?? globalThis.TypeError;
    function callObject(listener, event) { listener.handleEvent(event); }
    function checkListener(listener) {
        if (listener != null && typeof listener !== 'object' && typeof listener !== 'function') {
            throw new TypeError('Expected an event listener');
        }
    }

    return class EventTarget {
        constructor() { if (frame) setOwner(this, frame); }
        addEventListener(type, listener, options = undefined) {
            if (arguments.length < 2) throw new TypeError('Expected a type and listener');
            if (typeof type !== 'string') type = `${type}`;
            checkListener(listener);
            let capture, once = false, passive, signal;
            if (options != null && (typeof options === 'object' || typeof options === 'function')) {
                capture = !!options.capture;
                once = !!options.once;
                passive = options.passive;
                signal = options.signal;
                if (signal !== undefined && !host.isAbortSignal(signal)) throw new TypeError('Expected an AbortSignal');
            } else {
                capture = !!options;
            }
            if (listener == null || signal?.aborted) return;
            const selfObj = this ?? eventWindow;
            const targetId = selfObj === pageWindow ? 0 : selfObj[ID];
            if (passive !== undefined) passive = !!passive;
            if (signal) {
                signal.addEventListener('abort', () => {
                    selfObj.removeEventListener(type, listener, capture);
                }, { once: true });
            }
            if (targetId === undefined) {
                const listeners = selfObj[JS_LISTENERS] ??= new Map();
                const list = listeners.get(type);
                if (list?.some(e => e.listener === listener && e.capture === capture)) return;
                if (capture) captureTargets.add(selfObj);
                const entry = {__proto__:null, listener, capture, once, passive: !!passive};
                if (frame && typeof listener !== 'function') entry.callObject = callObject;
                setListenerDocuments(entry, selfObj, listener);
                if (list?.length) list.push(entry);
                else {
                    listeners.set(type, [entry]);
                    if (type === 'abort') host.observeAbort(selfObj, true);
                    if (type === 'change' || type === 'resize') host.observeViewport?.(selfObj, type, true);
                }
                return;
            }
            if (capture) markCapture(type);
            const key = getCallbackKey(listener);
            passive = host.addListener(targetId, type, key, capture, once, passive);
            (capture ? captureTargets : bubbleTargets).add(selfObj);
            if (!selfObj._listenerRecords) selfObj._listenerRecords = [];
            if (!selfObj._listenerRecords.some(r => r.type === type && r.listener === listener && r.useCapture === capture)) {
                selfObj._listenerRecords.push({
                    type,
                    listener,
                    useCapture: capture,
                    passive,
                    once,
                });
            }
        }
        removeEventListener(type, listener, options = undefined) {
            if (arguments.length < 2) throw new TypeError('Expected a type and listener');
            if (typeof type !== 'string') type = `${type}`;
            checkListener(listener);
            const capture = options != null && (typeof options === 'object' || typeof options === 'function')
                ? !!options.capture : !!options;
            if (listener == null) return;
            const selfObj = this ?? eventWindow;
            const targetId = selfObj === pageWindow ? 0 : selfObj[ID];
            if (selfObj._listenerRecords) {
                selfObj._listenerRecords = selfObj._listenerRecords.filter(
                    r => !(r.type === type && r.listener === listener && r.useCapture === capture)
                );
            }
            if (targetId === undefined) {
                const listeners = selfObj[JS_LISTENERS];
                const list = listeners?.get(type);
                if (!list) return;
                const entry = list.find(e => e.listener === listener && e.capture === capture);
                if (entry) {
                    entry.removed = true;
                    listeners.set(type, list.filter(e => e !== entry));
                    if (list.length === 1) {
                        if (type === 'abort') host.observeAbort(selfObj, false);
                        if (type === 'change' || type === 'resize') host.observeViewport?.(selfObj, type, false);
                    }
                }
                return;
            }
            const key = callbackIds.get(listener);
            if (!key) return;
            host.removeListener(targetId, type, key, capture);
        }
        dispatchEvent(event) {
            if (!(event instanceof Event) && !messages.get(event) && !isChildEvent(event)) {
                throw new TypeError('Expected an Event instance');
            }
            const st = event[EV_STATE];
            if (st.initialized === false || st.dispatching) {
                throw new (errors?.DOMException ?? DOMException)('Event is uninitialized or already dispatching', 'InvalidStateError');
            }
            if (st.isTrusted && st.target != null) st.isTrusted = false;
            const selfObj = this ?? eventWindow;
            const id = selfObj === pageWindow ? 0 : selfObj[ID];
            if (id === undefined) return dispatchJsTarget(selfObj, event, st);
            return st.mouse && st.type === 'click' ? dispatchMouseClick(selfObj, id, event) : dispatchOnTarget(id, event, st);
        }
    };
})

(() => {
    const host = globalThis.__agentBrowserHost;
    delete globalThis.__agentBrowserHost;
    Object.defineProperty(globalThis, '__agentBrowserHostRef', {
        value: host,
        enumerable: false,
        configurable: true,
        writable: false,
    });

    const xmlName = /^[:A-Z_a-z\u00C0-\u00D6\u00D8-\u00F6\u00F8-\u02FF\u0370-\u037D\u037F-\u1FFF\u200C-\u200D\u2070-\u218F\u2C00-\u2FEF\u3001-\uD7FF\uF900-\uFDCF\uFDF0-\uFFFD\u{10000}-\u{EFFFF}][:A-Z_a-z0-9.\-\u00B7\u0300-\u036F\u203F-\u2040\u00C0-\u00D6\u00D8-\u00F6\u00F8-\u02FF\u0370-\u037D\u037F-\u1FFF\u200C-\u200D\u2070-\u218F\u2C00-\u2FEF\u3001-\uD7FF\uF900-\uFDCF\uFDF0-\uFFFD\u{10000}-\u{EFFFF}]*$/u;
    const ID = Symbol('nodeId');
    globalThis.__setHoveredElement = function(el) {
        host.setHoveredNode(el && (ID in el) ? el[ID] : 0);
    };
    globalThis.__setViewportSize = function(w, h) {
        host.setViewportSize(Number(w) || 1280, Number(h) || 720);
    };
    const EV_STATE = Symbol('eventState');
    const nodeCache = new Map();
    let shadowHosts;
    const callbackIds = new WeakMap();
    const callbacksByKey = new Map();
    const compiledHandlers = new WeakMap();
    let nextCallbackKey = 1;

    function getCallbackKey(fnOrObj) {
        let key = callbackIds.get(fnOrObj);
        if (!key) {
            key = nextCallbackKey++;
            callbackIds.set(fnOrObj, key);
            callbacksByKey.set(key, fnOrObj);
        }
        return key;
    }

    function checkListener(listener) {
        if (listener != null && typeof listener !== 'object' && typeof listener !== 'function') {
            throw new TypeError('Expected an event listener');
        }
    }

    const defineEventProperty = Object.defineProperty;
    const trustedDescriptor = {
        __proto__: null,
        enumerable: true,
        get() { return this[EV_STATE].isTrusted; },
    };
    // Check arity before a subclass forwards an omitted type as explicit undefined.
    function defaultEventInit(argumentCount) {
        if (!argumentCount) throw new TypeError('Expected an event type');
        return null;
    }
    class Event {
        constructor(type, init = defaultEventInit(arguments.length)) {
            if (typeof type !== 'string') type = `${type}`;
            if (type.length > 256) throw new TypeError('Invalid event type');
            if (init != null && typeof init !== 'object' && typeof init !== 'function') {
                throw new TypeError('Invalid event init dictionary');
            }
            this[EV_STATE] = {
                __proto__: null,
                type,
                bubbles: Boolean(init?.bubbles),
                cancelable: Boolean(init?.cancelable),
                composed: Boolean(init?.composed),
                isTrusted: Boolean(init?.__trusted),
                timeStamp: host.eventTime(),
            };
            defineEventProperty(this, 'isTrusted', trustedDescriptor);
        }
        get type() { return this[EV_STATE].type; }
        get bubbles() { return this[EV_STATE].bubbles; }
        get cancelable() { return this[EV_STATE].cancelable; }
        get composed() { return this[EV_STATE].composed; }
        get target() { return this[EV_STATE].target ?? null; }
        get currentTarget() { return this[EV_STATE].currentTarget ?? null; }
        get eventPhase() { return this[EV_STATE].eventPhase ?? 0; }
        get defaultPrevented() { return this[EV_STATE].canceled ?? false; }
        get timeStamp() { return this[EV_STATE].timeStamp; }
        get cancelBubble() { return this[EV_STATE].stopped ?? false; }
        set cancelBubble(v) { if (v) this.stopPropagation(); }
        get returnValue() { return !this[EV_STATE].canceled; }
        set returnValue(v) { if (!v) this.preventDefault(); }
        stopPropagation() { this[EV_STATE].stopped = true; }
        stopImmediatePropagation() {
            this[EV_STATE].stopped = true;
            this[EV_STATE].immediate = true;
        }
        preventDefault() {
            const st = this[EV_STATE];
            if (st.cancelable && !st.passive) {
                st.canceled = true;
            }
        }
        composedPath() {
            const st = this[EV_STATE];
            return st.dispatching ? (st.path ? st.path.slice() : [st.target]) : [];
        }
        initEvent(type, bubbles = false, cancelable = false) {
            if (!arguments.length) throw new TypeError('Expected an event type');
            type = `${type}`;
            const st = this[EV_STATE];
            if (st.dispatching) return;
            st.type = type;
            st.initialized = true;
            st.target = null;
            st.isTrusted = false;
            st.bubbles = Boolean(bubbles);
            st.cancelable = Boolean(cancelable);
            st.canceled = false;
            st.stopped = false;
            st.immediate = false;
        }
    }
    Event.NONE = 0;
    Event.CAPTURING_PHASE = 1;
    Event.AT_TARGET = 2;
    Event.BUBBLING_PHASE = 3;
    Event.prototype.NONE = 0;
    Event.prototype.CAPTURING_PHASE = 1;
    Event.prototype.AT_TARGET = 2;
    Event.prototype.BUBBLING_PHASE = 3;
    Object.defineProperty(Event.prototype, 'srcElement', {
        get() { return this.target; },
        configurable: true,
    });

    const violationFields = ['blockedURI', 'columnNumber', 'disposition', 'documentURI',
        'effectiveDirective', 'lineNumber', 'originalPolicy', 'referrer', 'sample', 'sourceFile',
        'statusCode', 'violatedDirective'];
    class SecurityPolicyViolationEvent extends Event {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            const state = this[EV_STATE];
            state.isTrusted = false;
            for (const key of violationFields) {
                const value = init?.[key];
                if (key === 'lineNumber' || key === 'columnNumber') state[key] = value >>> 0;
                else if (key === 'statusCode') state[key] = value & 0xffff;
                else if (key === 'disposition') {
                    const disposition = value === undefined ? 'enforce' : `${value}`;
                    if (disposition !== 'enforce' && disposition !== 'report') throw new TypeError('Invalid disposition');
                    state[key] = disposition;
                } else {
                    const text = value === undefined ? '' : `${value}`;
                    state[key] = key === 'sourceFile' || key === 'referrer' || key.endsWith('URI') ? text.toWellFormed() : text;
                }
            }
        }
    }
    for (const key of violationFields) {
        Object.defineProperty(SecurityPolicyViolationEvent.prototype, key, {configurable: true, enumerable: true,
            get() {
                if (!(this instanceof SecurityPolicyViolationEvent)) throw new TypeError('Invalid receiver');
                return this[EV_STATE][key];
            }});
    }

    class CustomEvent extends Event {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            this[EV_STATE].detail = init?.detail ?? null;
        }
        get detail() { return this[EV_STATE].detail; }
        initCustomEvent(type, bubbles = false, cancelable = false, detail = null) {
            if (this[EV_STATE].dispatching) return;
            this.initEvent(type, bubbles, cancelable);
            this[EV_STATE].detail = detail;
        }
    }

    const frameWindows = new WeakMap();
    host.frameWindows = frameWindows;
    function eventView(view) {
        if (view == null) return null;
        if (view !== globalThis && !frameWindows.has(view)) throw new TypeError('Expected a Window');
        return view;
    }
    const initBaseEvent = Event.prototype.initEvent;
    function initializeUIEvent(event, type, bubbles, cancelable, view, detail) {
        if (event[EV_STATE].dispatching) return false;
        initBaseEvent.call(event, type, bubbles, cancelable);
        event.view = view;
        event.detail = detail;
        return true;
    }
    class UIEvent extends Event {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            this.detail = init?.detail | 0;
            const view = init?.view;
            this.view = view == null ? null : eventView(view);
        }
        initUIEvent(type, bubbles = false, cancelable = false, view = null, detail = 0) {
            if (!(this instanceof UIEvent)) throw new TypeError('Expected a UIEvent');
            if (!arguments.length) throw new TypeError('Expected an event type');
            initializeUIEvent(this, `${type}`, bubbles, cancelable, eventView(view), detail | 0);
        }
    }
    class CompositionEvent extends UIEvent {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            const data = init?.data;
            this[EV_STATE].data = data === undefined ? '' : `${data}`.toWellFormed();
        }
        get data() { return this[EV_STATE].data; }
        initCompositionEvent(type, bubbles = false, cancelable = false, view = null, data = '') {
            if (!(this instanceof CompositionEvent)) throw new TypeError('Expected a CompositionEvent');
            if (!arguments.length) throw new TypeError('Expected an event type');
            type = `${type}`;
            view = eventView(view);
            data = `${data}`.toWellFormed();
            if (initializeUIEvent(this, type, bubbles, cancelable, view, 0)) this[EV_STATE].data = data;
        }
    }
    class TextEvent extends UIEvent {
        constructor() { throw new TypeError('Illegal constructor'); }
        get data() { return this[EV_STATE].data ?? ''; }
        initTextEvent(type, bubbles = false, cancelable = false, view = null, data = 'undefined') {
            if (!(this instanceof TextEvent)) throw new TypeError('Expected a TextEvent');
            if (!arguments.length) throw new TypeError('Expected an event type');
            type = `${type}`;
            view = eventView(view);
            data = `${data}`;
            if (initializeUIEvent(this, type, bubbles, cancelable, view, 0)) this[EV_STATE].data = data;
        }
    }
    class MouseEvent extends UIEvent {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            const clientX = +(init?.clientX ?? 0);
            this.clientX = clientX;
            const clientY = +(init?.clientY ?? 0);
            this.clientY = clientY;
            this.pageX = +(init?.pageX ?? clientX);
            this.pageY = +(init?.pageY ?? clientY);
            this.screenX = +(init?.screenX ?? 0);
            this.screenY = +(init?.screenY ?? 0);
            this.offsetX = +(init?.offsetX ?? clientX);
            this.offsetY = +(init?.offsetY ?? clientY);
            this.button = +(init?.button ?? 0);
            this.buttons = +(init?.buttons ?? 0);
            this.ctrlKey = !!init?.ctrlKey;
            this.shiftKey = !!init?.shiftKey;
            this.altKey = !!init?.altKey;
            this.metaKey = !!init?.metaKey;
            this.relatedTarget = (init && init.relatedTarget) || null;
        }
        initMouseEvent(type, bubbles = false, cancelable = false, view = null, detail = 0,
                       screenX = 0, screenY = 0, clientX = 0, clientY = 0, ctrl = false,
                       alt = false, shift = false, meta = false, button = 0, related = null) {
            if (!(this instanceof MouseEvent)) throw new TypeError('Expected a MouseEvent');
            if (!arguments.length) throw new TypeError('Expected an event type');
            type = `${type}`;
            view = eventView(view);
            detail |= 0;
            screenX |= 0;
            screenY |= 0;
            clientX |= 0;
            clientY |= 0;
            button = button << 16 >> 16;
            if (related !== null && !(related instanceof EventTarget) && !frameWindows.has(related)) {
                throw new TypeError('Expected an EventTarget');
            }
            if (!initializeUIEvent(this, type, bubbles, cancelable, view, detail)) return;
            this.screenX = screenX;
            this.screenY = screenY;
            this.clientX = this.pageX = this.offsetX = clientX;
            this.clientY = this.pageY = this.offsetY = clientY;
            this.ctrlKey = !!ctrl;
            this.altKey = !!alt;
            this.shiftKey = !!shift;
            this.metaKey = !!meta;
            this.button = button;
            this.relatedTarget = related;
        }
        getModifierState(key) {
            if (key === 'Control') return this.ctrlKey;
            if (key === 'Shift') return this.shiftKey;
            if (key === 'Alt') return this.altKey;
            if (key === 'Meta') return this.metaKey;
            return false;
        }
    }
    class PointerEvent extends MouseEvent {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            this.pointerId = +(init?.pointerId ?? 1);
            this.pointerType = (init && 'pointerType' in init) ? String(init.pointerType ?? '') : 'mouse';
            this.isPrimary = init && 'isPrimary' in init ? Boolean(init.isPrimary) : true;
            this.width = +(init?.width ?? 1);
            this.height = +(init?.height ?? 1);
            this.pressure = +(init?.pressure ?? 0);
            this.tangentialPressure = +(init?.tangentialPressure ?? 0);
            this.tiltX = +(init?.tiltX ?? 0);
            this.tiltY = +(init?.tiltY ?? 0);
            this.twist = +(init?.twist ?? 0);
            this._coalescedEvents = (init && Array.isArray(init.coalescedEvents)) ? init.coalescedEvents.slice() : null;
            this._predictedEvents = Array.isArray(init?.predictedEvents) ? init.predictedEvents.slice() : null;
        }
        getCoalescedEvents() {
            return this._coalescedEvents ? this._coalescedEvents.slice() : [this];
        }
        getPredictedEvents() {
            return this._predictedEvents?.slice() ?? [];
        }
    }
    class WheelEvent extends MouseEvent {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            this.deltaX = Number((init && init.deltaX) || 0);
            this.deltaY = Number((init && init.deltaY) || 0);
            this.deltaZ = Number((init && init.deltaZ) || 0);
            this.deltaMode = Number((init && init.deltaMode) || 0);
        }
    }
    class Touch {
        constructor(init = {}) {
            this.identifier = Number((init && (init.identifier ?? init.id)) ?? 0);
            this.target = (init && init.target) || null;
            this.clientX = Number((init && (init.clientX ?? init.x)) ?? 0);
            this.clientY = Number((init && (init.clientY ?? init.y)) ?? 0);
            this.pageX = Number((init && init.pageX) ?? this.clientX);
            this.pageY = Number((init && init.pageY) ?? this.clientY);
            this.screenX = Number((init && init.screenX) ?? this.clientX);
            this.screenY = Number((init && init.screenY) ?? this.clientY);
            this.radiusX = Number((init && init.radiusX) ?? 1);
            this.radiusY = Number((init && init.radiusY) ?? 1);
            this.rotationAngle = Number((init && init.rotationAngle) ?? 0);
            this.force = Number((init && init.force) ?? 1);
        }
    }
    function makeTouchList(items) {
        const arr = Array.from(items || []).map(t => (t instanceof Touch ? t : new Touch(t)));
        arr.item = function(index) { return this[Number(index)] || null; };
        return arr;
    }
    class TouchEvent extends UIEvent {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            this.touches = makeTouchList(init && init.touches);
            this.targetTouches = makeTouchList(init && init.targetTouches);
            this.changedTouches = makeTouchList(init && init.changedTouches);
            this.ctrlKey = Boolean(init && init.ctrlKey);
            this.shiftKey = Boolean(init && init.shiftKey);
            this.altKey = Boolean(init && init.altKey);
            this.metaKey = Boolean(init && init.metaKey);
        }
    }
    class FocusEvent extends UIEvent {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            this.relatedTarget = (init && init.relatedTarget) || null;
        }
    }
    class KeyboardEvent extends UIEvent {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            this.key = String((init && init.key) ?? '');
            this.code = String((init && init.code) ?? '');
            this.keyCode = Number((init && init.keyCode) || 0);
            this.charCode = Number((init && init.charCode) || 0);
            this.which = Number((init && (init.which ?? init.keyCode)) || 0);
            this.location = Number((init && init.location) || 0);
            this.repeat = Boolean(init && init.repeat);
            this.isComposing = Boolean(init && init.isComposing);
            this.ctrlKey = Boolean(init && init.ctrlKey);
            this.shiftKey = Boolean(init && init.shiftKey);
            this.altKey = Boolean(init && init.altKey);
            this.metaKey = Boolean(init && init.metaKey);
        }
        initKeyboardEvent(type, bubbles = false, cancelable = false, view = null, key = '',
                          location = 0, ctrl = false, alt = false, shift = false, meta = false) {
            if (!(this instanceof KeyboardEvent)) throw new TypeError('Expected a KeyboardEvent');
            if (!arguments.length) throw new TypeError('Expected an event type');
            type = `${type}`;
            view = eventView(view);
            key = `${key}`;
            location >>>= 0;
            if (!initializeUIEvent(this, type, bubbles, cancelable, view, 0)) return;
            this.key = key;
            this.location = location;
            this.ctrlKey = !!ctrl;
            this.altKey = !!alt;
            this.shiftKey = !!shift;
            this.metaKey = !!meta;
        }
        getModifierState(key) {
            if (key === 'Control') return this.ctrlKey;
            if (key === 'Shift') return this.shiftKey;
            if (key === 'Alt') return this.altKey;
            if (key === 'Meta') return this.metaKey;
            return false;
        }
    }
    class InputEvent extends UIEvent {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            this.data = init && init.data !== undefined ? init.data : null;
            this.inputType = String((init && init.inputType) || 'insertText');
            this.isComposing = Boolean(init && init.isComposing);
            this.dataTransfer = init?.dataTransfer ?? null;
        }
    }
    class SubmitEvent extends Event {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            this.submitter = (init && init.submitter) || null;
        }
    }
    class ClipboardEvent extends Event {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            this.clipboardData = (init && init.clipboardData) || (globalThis.DataTransfer ? new globalThis.DataTransfer() : null);
        }
    }
    class DragEvent extends MouseEvent {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            this.dataTransfer = (init && init.dataTransfer) || null;
        }
    }
    class MessageEvent extends Event {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            this.data = init && 'data' in init ? init.data : null;
            this.origin = String((init && init.origin) ?? '');
            this.lastEventId = String((init && init.lastEventId) ?? '');
            this.source = (init && init.source) || null;
            this.ports = Array.from((init && init.ports) || []);
        }
    }
    class ErrorEvent extends Event {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            this.message = `${init?.message ?? ''}`;
            this.filename = `${init?.filename ?? ''}`;
            this.lineno = init?.lineno >>> 0;
            this.colno = init?.colno >>> 0;
            this.error = init?.error;
        }
    }
    class PopStateEvent extends Event {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            this.state = init && 'state' in init ? init.state : null;
        }
    }
    class HashChangeEvent extends Event {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            this.oldURL = String((init && init.oldURL) ?? '');
            this.newURL = String((init && init.newURL) ?? '');
        }
    }
    class StorageEvent extends Event {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            this.key = init && init.key !== undefined ? init.key : null;
            this.oldValue = init && init.oldValue !== undefined ? init.oldValue : null;
            this.newValue = init && init.newValue !== undefined ? init.newValue : null;
            this.url = String((init && init.url) ?? '');
            this.storageArea = (init && init.storageArea) || null;
        }
    }
    class PromiseRejectionEvent extends Event {
        constructor(type, init = defaultEventInit(arguments.length)) {
            super(type, init);
            this.promise = (init && init.promise) || Promise.resolve();
            this.reason = init && 'reason' in init ? init.reason : undefined;
        }
    }

    let lastEventSpelling, lastEventInterface;
    const nonASCII = /[^\x00-\x7f]/;
    for (const type of [Event, CustomEvent, UIEvent, CompositionEvent, TextEvent, MouseEvent,
        PointerEvent, WheelEvent, TouchEvent, FocusEvent, KeyboardEvent, InputEvent, SubmitEvent,
        ClipboardEvent, DragEvent, MessageEvent, ErrorEvent, PopStateEvent, HashChangeEvent,
        StorageEvent, PromiseRejectionEvent, SecurityPolicyViolationEvent]) {
        Object.defineProperty(type.prototype, Symbol.toStringTag, {value: type.name, configurable: true});
    }
    const legacyEventInterfaces = {
        __proto__: null,
        Event, Events: Event, HTMLEvents: Event, SVGEvents: Event, CustomEvent,
        UIEvent, UIEvents: UIEvent, MouseEvent, MouseEvents: MouseEvent, CompositionEvent,
        DragEvent, FocusEvent, HashChangeEvent, KeyboardEvent, MessageEvent, StorageEvent, TextEvent,
    };
    for (const name of Object.keys(legacyEventInterfaces)) {
        legacyEventInterfaces[name.toLowerCase()] = legacyEventInterfaces[name];
    }

    // A target absent from a set has never registered a listener for that pass.
    // The host registry still decides which listeners are currently active.
    const captureTargets = new WeakSet(), bubbleTargets = new WeakSet();
    const eventWindow = globalThis;
    const JS_LISTENERS = Symbol('jsListeners');
    host.jsListenerKey = JS_LISTENERS;
    class EventTarget {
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
            const targetId = selfObj === eventWindow ? 0 : selfObj[ID];
            if (passive !== undefined) passive = !!passive;
            if (signal) {
                signal.addEventListener('abort', () => {
                    selfObj.removeEventListener(type, listener, capture);
                }, { once: true });
            }
            if (targetId === undefined) {
                if (!selfObj[JS_LISTENERS]) selfObj[JS_LISTENERS] = new Map();
                const list = selfObj[JS_LISTENERS].get(type) || [];
                if (!list.some(e => e.listener === listener && e.capture === capture)) {
                    if (capture) captureTargets.add(selfObj);
                    list.push({ listener, capture, once, passive: !!passive });
                    selfObj[JS_LISTENERS].set(type, list);
                }
                return;
            }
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
            const targetId = selfObj === eventWindow ? 0 : selfObj[ID];
            if (selfObj._listenerRecords) {
                selfObj._listenerRecords = selfObj._listenerRecords.filter(
                    r => !(r.type === type && r.listener === listener && r.useCapture === capture)
                );
            }
            if (targetId === undefined) {
                if (!selfObj[JS_LISTENERS]) return;
                const list = selfObj[JS_LISTENERS].get(type);
                if (!list) return;
                const entry = list.find(e => e.listener === listener && e.capture === capture);
                if (entry) {
                    entry.removed = true;
                    selfObj[JS_LISTENERS].set(type, list.filter(e => e !== entry));
                }
                return;
            }
            const key = callbackIds.get(listener);
            if (!key) return;
            host.removeListener(targetId, type, key, capture);
        }
        dispatchEvent(event) {
            if (!(event instanceof Event)) {
                throw new TypeError('Expected an Event instance');
            }
            const st = event[EV_STATE];
            if (st.initialized === false || st.dispatching) {
                throw new DOMException('Event is uninitialized or already dispatching', 'InvalidStateError');
            }
            if (st.isTrusted && st.target != null) st.isTrusted = false;
            const selfObj = this ?? eventWindow;
            const targetId = selfObj === eventWindow ? 0 : selfObj[ID];
            if (targetId === undefined) {
                st.target = selfObj;
                const listeners = selfObj[JS_LISTENERS];
                if (st.type === 'error' && (frameWindows.has(selfObj) || workerErrors.has(selfObj)))
                    return dispatchGlobalError(selfObj, listeners, event, st);
                let list = listeners?.get(st.type);
                if (!list?.length) {
                    st.stopped = st.immediate = false;
                    return !st.canceled;
                }
                st.currentTarget = selfObj;
                st.eventPhase = 2;
                st.dispatching = true;
                try {
                    if (!st.stopped && (list.length === 1 ? list[0].capture : captureTargets.has(selfObj))) {
                        invokeJsListeners(selfObj, list, event, st, true);
                        list = listeners.get(st.type);
                    }
                    if (!st.stopped) invokeJsListeners(selfObj, list, event, st, false);
                } finally {
                    st.currentTarget = null;
                    st.eventPhase = 0;
                    st.path = null;
                    st.dispatching = st.stopped = st.immediate = false;
                }
                return !st.canceled;
            }
            return dispatchOnTarget(targetId, event);
        }
    }

    function invokeJsListeners(selfObj, list, event, st, capture) {
        if (!list) return;
        const length = list.length;
        const snapshot = length > 1 ? list.slice() : list;
        for (let i = 0; i < length; i++) {
            const entry = snapshot[i];
            if (st.immediate) break;
            if (entry.removed || !!entry.capture !== capture) continue;
            if (entry.once) {
                selfObj.removeEventListener(st.type, entry.listener, { capture: entry.capture });
            }
            if (entry.passive) st.passive = true;
            try {
                const cb = entry.listener;
                if (typeof cb === 'function') {
                    cb.call(selfObj, event);
                } else if (cb) {
                    cb.handleEvent(event);
                }
            } catch (error) {
                if (error && error.__cdpSuspendForDialog) throw error;
                reportListenerError(error);
            } finally {
                if (entry.passive) st.passive = false;
            }
        }
    }

    function resolveTargetObject(targetId) {
        if (targetId === 0) return globalThis;
        // eventPath has already validated these nodes.
        return nodeCache.get(targetId) ?? wrapNode(targetId);
    }

    globalThis.__agentBrowserBeginHostDispatch = function(id, type, bubbles, cancelable, rawPath, noListeners) {
        // An unwrapped target has no assigned handler. Without an attribute or a
        // capture listener, its non-bubbling event cannot be observed.
        if (noListeners && !bubbles && id && !nodeCache.has(id) && !host.hasAttr(id, 'on' + type)) return null;
        const event = new Event(type, { bubbles, cancelable });
        const st = event[EV_STATE];
        st.path = rawPath.map(resolveTargetObject);
        st.target = st.path[0];
        st.stopped = st.immediate = st.canceled = false;
        st.dispatching = true;
        st.isTrusted = true;
        return event;
    };

    function globalErrorHandlerCanceled(target, handler, event) {
        return event instanceof ErrorEvent
            ? handler.call(target, event.message, event.filename, event.lineno, event.colno, event.error) === true
            : handler.call(target, event) === false;
    }
    function dispatchGlobalError(target, listeners, event, st) {
        st.currentTarget = target;
        st.path = [target];
        st.eventPhase = 2;
        st.dispatching = true;
        try {
            if (listeners && captureTargets.has(target)) invokeJsListeners(target, listeners.get(st.type), event, st, true);
            if (!st.stopped) {
                const handler = target.onerror;
                if (typeof handler === 'function') {
                    try {
                        if (globalErrorHandlerCanceled(target, handler, event)) event.preventDefault();
                    } catch (err) { reportListenerError(err, undefined, false, frameWindows.get(target) ?? workerErrors.get(target)); }
                }
                if (listeners && !st.immediate) invokeJsListeners(target, listeners.get(st.type), event, st, false);
            }
        } finally {
            st.currentTarget = st.path = null;
            st.eventPhase = 0;
            st.dispatching = st.stopped = st.immediate = false;
        }
        return !st.canceled;
    }
    // Diagnostics already have converted fields; only initialize the underlying event.
    const toErrorString = String, constructEvent = Reflect.construct, reportedErrorArgs = ['error', {__proto__: null, cancelable: true, __trusted: true}];
    const workerErrors = new WeakMap(), topErrorState = {window: eventWindow, reporting: false, workerReport: null};
    function reportListenerError(error, location, muted = false, state = topErrorState, caller = false) {
        let message = 'Script error.';
        if (!muted) {
            const details = host.errorDetails(error, caller);
            location ??= details;
            message = typeof details[3] === 'string' && details[3] ? details[3]
                : error !== null && (typeof error === 'object' || typeof error === 'function')
                    ? 'Uncaught exception' : toErrorString(error) || 'Uncaught exception';
        }
        let canceled = false;
        if (!state.reporting) {
            state.reporting = true;
            try {
                const event = constructEvent(Event, reportedErrorArgs, ErrorEvent);
                event.message = message;
                event.filename = location?.[0] ?? '';
                event.lineno = location?.[1] >>> 0;
                event.colno = location?.[2] >>> 0;
                event.error = error;
                if (state === topErrorState) canceled = !dispatchOnTarget(0, event);
                else {
                    const st = event[EV_STATE];
                    st.target = state.window;
                    canceled = !dispatchGlobalError(state.window, state.window[JS_LISTENERS], event, st);
                }
                if (!canceled && state.workerReport) {
                    state.workerReport(message, event.filename, event.lineno, event.colno);
                    return;
                }
            } finally {
                state.reporting = false;
            }
        }
        if (!canceled) {
            try { globalThis.console?.error(message); } catch (_) {}
        }
    }
    host.installReportError = ownState => {
        if (ownState.workerReport) workerErrors.set(ownState.window, ownState);
        return ownState.window.reportError = {reportError(error) {
            'use strict';
            const state = this == null || this === ownState.window ? ownState :
                this === eventWindow ? topErrorState : frameWindows.get(this) ?? workerErrors.get(this);
            if (!state)
                throw new TypeError('Expected a global object');
            if (!arguments.length) throw new TypeError('reportError requires an argument');
            reportListenerError(error, undefined, false, state, true);
        }}.reportError;
    };
    host.installReportError(topErrorState);

    const windowPath = [0];
    function compileHandler(prop, source, windowError) {
        try {
            return windowError && prop === 'onerror'
                ? new HandlerFunction('event', 'source', 'lineno', 'colno', 'error', source)
                : new HandlerFunction('event', source);
        } catch (_) { return null; }
    }

    function attributeHandler(target, prop) {
        const source = host.inlineHandlerSource(target[ID], prop);
        if (source == null) return null;
        // The frame cannot compile a written handler in its own realm yet.
        if (hasSecondaryDocuments) {
            const doc = nodeCache.get(host.navOne(target[ID], 'ownerDocument'));
            if (doc !== docObj && writtenDocuments.has(doc)) return null;
        }
        let cache = compiledHandlers.get(target);
        const cached = cache?.get(prop);
        if (cached?.source === source) return cached.fn;
        const fn = compileHandler(prop, source, false);
        if (!cache) compiledHandlers.set(target, cache = new Map());
        cache.set(prop, {source, fn});
        return fn;
    }

    function dispatchHandler(target, type) {
        const prop = 'on' + type;
        if (target === globalThis) return target[prop];
        if (bodyHandlers.has(target) && reflectedHandlers.has(prop)) return null;
        const fn = target[prop];
        if (fn !== undefined || !(target instanceof Element)) return fn;
        return attributeHandler(target, prop);
    }
    globalThis.__agentBrowserDispatchHandler = dispatchHandler;

    const windowObjects = Object.freeze([globalThis]);
    function invokeFrameWindow(win, event, st, capture) {
        if (capture && !captureTargets.has(win)) return;
        st.currentTarget = win;
        st.eventPhase = capture ? 1 : 3;
        if (!capture) {
            const handler = win['on' + st.type];
            if (typeof handler === 'function') {
                try {
                    if (st.type === 'error' ? globalErrorHandlerCanceled(win, handler, event) : handler.call(win, event) === false)
                        event.preventDefault();
                } catch (error) { reportListenerError(error); }
            }
        }
        const listeners = win[JS_LISTENERS];
        if (listeners && !st.immediate) invokeJsListeners(win, listeners.get(st.type), event, st, capture);
    }

    function dispatchOnTarget(targetId, event) {
        const st = event[EV_STATE];
        if (st.dispatching) throw new Error('Event is already being dispatched');
        const rawPath = targetId === 0 ? windowPath : host.eventPath(targetId, st.type);
        const depth = rawPath.length;
        const objPath = targetId === 0 ? windowObjects : depth === 1 ? rawPath : rawPath.map(resolveTargetObject);
        if (targetId !== 0 && depth === 1) objPath[0] = resolveTargetObject(targetId);
        const targetObj = objPath[0];
        const frame = rawPath[depth - 1] && st.type !== 'load' && streamFrames.get(objPath[depth - 1]);
        if (frame) objPath.push(frame.state.window);

        st.target = targetObj;
        st.path = objPath;
        st.dispatching = true;

        const end = depth + (st.bubbles ? depth : 1);
        try {
            if (frame && !st.stopped) invokeFrameWindow(frame.state.window, event, st, true);
            for (let i = 0; i < end; i++) {
                if (st.stopped) break;
                const capture = i < depth;
                const index = capture ? depth - 1 - i : i - depth;
                const currentTargetObj = objPath[index];
                if (capture && !captureTargets.has(currentTargetObj)) continue;
                const stepTargetId = index === 0 ? targetId : rawPath[index];
                st.currentTarget = currentTargetObj;
                st.eventPhase = index === 0 ? 2 : capture ? 1 : 3;
                const snapshot = capture || bubbleTargets.has(currentTargetObj)
                    ? host.snapshotListeners(stepTargetId, st.type, capture ? 1 : 3) : null;
                if (!capture) {
                    const inlineFn = dispatchHandler(currentTargetObj, st.type);
                    if (typeof inlineFn === 'function') {
                        try {
                            if (stepTargetId === 0 && st.type === 'error'
                                ? globalErrorHandlerCanceled(currentTargetObj, inlineFn, event)
                                : inlineFn.call(currentTargetObj, event) === false) event.preventDefault();
                        } catch (err) {
                            if (err && err.__cdpSuspendForDialog) {
                                err.target = currentTargetObj;
                                err.handler = inlineFn;
                                err.eventType = st.type;
                                if (globalThis.__pendingDialog && !globalThis.__pendingDialog.resumeHandler) {
                                    globalThis.__pendingDialog.resumeTarget = currentTargetObj;
                                    globalThis.__pendingDialog.resumeHandler = inlineFn;
                                }
                                throw err;
                            }
                            reportListenerError(err);
                        }
                        if (st.immediate) continue;
                    }
                }

                if (!snapshot) continue;
                for (let j = 0; j < snapshot.length; j += 4) {
                    if (st.immediate) break;
                    if (!host.consumeListener(stepTargetId, snapshot[j], snapshot[j + 2] !== 0)) continue;
                    const cb = callbacksByKey.get(snapshot[j + 1]);
                    if (!cb) continue;
                    st.passive = snapshot[j + 3] !== 0;
                    try {
                        if (typeof cb === 'function') {
                            cb.call(currentTargetObj, event);
                        } else {
                            cb.handleEvent(event);
                        }
                    } catch (err) {
                        st.passive = false;
                        if (err && err.__cdpSuspendForDialog) {
                            err.target = currentTargetObj;
                            err.handler = cb;
                            err.eventType = st.type;
                            if (globalThis.__pendingDialog && !globalThis.__pendingDialog.resumeHandler) {
                                globalThis.__pendingDialog.resumeTarget = currentTargetObj;
                                globalThis.__pendingDialog.resumeHandler = cb;
                            }
                            throw err;
                        }
                        reportListenerError(err);
                    }
                    st.passive = false;
                }
            }
            if (frame && st.bubbles && !st.stopped) invokeFrameWindow(frame.state.window, event, st, false);
        } finally {
            st.dispatching = st.stopped = st.immediate = false;
            st.eventPhase = 0;
            st.currentTarget = null;
            st.path = null;
        }
        return !st.canceled;
    }

    // These IDs come directly from the tree while it is being edited.
    function mutationNode(id) {
        return id ? nodeCache.get(id) ?? wrapNode(id) : null;
    }
    function detachFrames(frames) {
        for (const id of frames) {
            const f = nodeCache.get(id) ?? wrapNode(id);
            delete f._frameState;
            if (globalThis.__iframeFocusedOwner === f) {
                globalThis.__iframeFocusedOwner = null;
                globalThis.__iframeFocusedElement = null;
            }
            globalThis.__cdpFrameEventsQueue = globalThis.__cdpFrameEventsQueue || [];
            globalThis.__cdpFrameEventsQueue.push({
                type: 'frameDetached',
                frameId: (typeof f.getAttribute === 'function' && f.getAttribute('id')) || 'child-frame-0',
                url: '',
            });
        }
        if (frames.length) host.pruneFrameTimers?.();
    }
    function insertNode(parent, child, op, ref) {
        const childId = child[ID], refId = ref == null ? 0 : ref[ID];
        if (nodeCache.get(childId) !== child || (ref != null && ref !== child && nodeCache.get(refId) !== ref))
            throw new TypeError('Expected a DOM Node');
        let added, position, moved, root, backing=parent;
        if(shadowHosts) {
            backing=shadowHosts.get(parent)??parent;
            root=backing!==parent?parent:parent._shadowRootOwner;
            if(root || child._shadowRootOwner)
                moved=child instanceof DocumentFragment?host.navList(childId,'childNodes').map(wrapNode):[child];
        }
        if (host.childListObservers) {
            added = child instanceof DocumentFragment ? host.navList(childId, 'childNodes').map(wrapNode) : [child];
            position = host.mutationPosition(backing[ID], childId, refId, op === host.replaceChild);
        }
        const inserted = op(backing[ID], childId, refId);
        if(moved) for(const node of moved) setShadowOwner(node,root??null);
        if (added) {
            const source = child instanceof DocumentFragment && added.length ? child : mutationNode(position?.[0]);
            if (source) globalThis.__notifyMutation('childList', source, {
                removedNodes: added, previousSibling: mutationNode(position?.[1]), nextSibling: mutationNode(position?.[2])
            });
            const replaced = op === host.replaceChild && ref !== child;
            if (added.length || replaced) globalThis.__notifyMutation('childList', parent, {
                addedNodes: added, removedNodes: replaced ? [ref] : [],
                previousSibling: mutationNode(position?.[3]), nextSibling: mutationNode(position?.[4])
            });
        }
        if (inserted) finishInsertion(inserted);
    }
    function finishInsertion(work) {
        if (work[0].length) host.prepareScripts(work[0]);
        for (const id of work[1]) {
            const frame = nodeCache.get(id) ?? wrapNode(id);
            // Ordinary DOM insertion removes a connected subtree before inserting it.
            if (frame._frameState !== undefined) detachFrames([id]);
            globalThis.__ensureIframeLoaded?.(frame);
        }
    }

    // Native wrappers remain canonical for the lifetime of their document.
    let positionReference;
    function requireNodeId(node) {
        const id = node?.[ID];
        if (id && nodeCache.get(id) === node) return id;
        if (attrData.has(node)) return 0;
        throw new TypeError('Expected a Node');
    }
    class Node extends EventTarget {
        get nodeType() { return host.nodeType(this[ID]); }
        get nodeName() { return host.getContent(this[ID], 'nodeName'); }
        get parentNode() { return wrapNode(host.navOne(this[ID], 'parentNode')); }
        get parentElement() { return wrapNode(host.navOne(this[ID], 'parentElement')); }
        get firstChild() { return wrapNode(host.navOne(this[ID], 'firstChild')); }
        get lastChild() { return wrapNode(host.navOne(this[ID], 'lastChild')); }
        get previousSibling() { return wrapNode(host.navOne(this[ID], 'previousSibling')); }
        get nextSibling() { return wrapNode(host.navOne(this[ID], 'nextSibling')); }
        get childNodes() { return host.navList(this[ID], 'childNodes').map(wrapNode); }
        get isConnected() { return host.isConnected(this[ID]); }
        get baseURI() { return host.nodeBaseURI(this[ID]); }
        get ownerDocument() {
            return wrapNode(host.navOne(this[ID], 'ownerDocument'));
        }
        getRootNode(options) {
            let cur = this;
            while (cur.parentNode) {
                cur = cur.parentNode;
            }
            if (options && options.composed && cur.nodeType === 11 && cur.host?._attachedShadow === cur) {
                return cur.host.getRootNode(options);
            }
            return cur;
        }
        get textContent() {
            if(shadowHosts?.has(this)) return this.childNodes.filter(n=>n instanceof Element || n instanceof Text).map(n=>n.textContent).join('');
            const nt = this.nodeType;
            if (nt === 9 || nt === 10) return null;
            if (nt === 3 || nt === 4 || nt === 7 || nt === 8) return host.getData(this[ID]);
            return host.textContent(this[ID]);
        }
        set textContent(val) {
            const text = typeof val === 'string' ? val : val == null ? '' : `${val}`;
            if(shadowHosts?.has(this)) {
                if(text) replaceChildren.call(this,text);else replaceChildren.call(this);
                return;
            }
            const nt = this.nodeType;
            if (nt === 9 || nt === 10) return;
            if (nt === 3 || nt === 4 || nt === 7 || nt === 8) {
                setCharacterData(this, text);
                return;
            }
            const removedNodes = host.childListObservers ? this.childNodes : null;
            if (host.rangeTextCheck?.id === this[ID]) host.rangeTextCheck.length = -1;
            const effects = host.setContent(this[ID], 'setText', text, '');
            if (effects & 2) host.pruneFrameTimers?.();
            if (this.__ssrChildren && !this.firstChild && typeof globalThis.__scheduleSsrRestoreCheck === 'function') {
                globalThis.__scheduleSsrRestoreCheck();
            }
            if (removedNodes && (removedNodes.length || text.length)) {
                globalThis.__notifyMutation('childList', this, {
                    addedNodes: this.childNodes,
                    removedNodes,
                });
            }
            if (effects & 1) host.prepareScripts([this[ID]]);
        }
        get nodeValue() {
            const nt = this.nodeType;
            if (nt === 3 || nt === 4 || nt === 7 || nt === 8) return host.getData(this[ID]);
            return null;
        }
        set nodeValue(val) {
            const nt = this.nodeType;
            if (nt === 3 || nt === 4 || nt === 7 || nt === 8) {
                setCharacterData(this, typeof val === 'string' ? val : val == null ? '' : `${val}`);
            }
        }
        hasChildNodes() { return host.navOne(this[ID], 'firstChild') !== 0; }
        isSameNode(other = null) {
            if (other === null || other === undefined) return false;
            if (!(other instanceof Node)) throw new TypeError('Expected a DOM Node');
            return this === other;
        }
        isEqualNode(other = null) {
            if (other === null || other === undefined) return false;
            if (!(other instanceof Node)) throw new TypeError('Expected a DOM Node');
            return !attrData.has(other) && host.nodesEqual(this[ID], other[ID]);
        }
        contains(other) {
            if (!other || typeof other !== 'object' || !(ID in other)) return false;
            return host.contains(this[ID], other[ID]);
        }
        appendChild(child) {
            insertNode(this, child, host.append, null);
            if (child instanceof HTMLLinkElement) queueLinkLoad(child);
            return child;
        }
        insertBefore(child, refNode) {
            if (arguments.length < 2) throw new TypeError('Expected a node and reference');
            insertNode(this, child, host.insertBefore, refNode);
            if (child instanceof HTMLLinkElement) queueLinkLoad(child);
            return child;
        }
        removeChild(child) {
            if (!child || !(ID in child)) throw new TypeError('Expected a DOM Node');
            if (globalThis.__ssrProtectionEnabled && child.localName === 'body' && this.localName === 'html') {
                return child;
            }
            const observed = host.childListObservers;
            const position = observed && host.mutationPosition(0, child[ID], 0, false);
            const removed = host.removeChild(this[ID], child[ID], 0);
            if (observed) globalThis.__notifyMutation('childList', this, {
                removedNodes: [child], previousSibling: mutationNode(position?.[1]), nextSibling: mutationNode(position?.[2])
            });
            if (removed) detachFrames(removed[1]);
            if (this.__ssrChildren && !this.firstChild && typeof globalThis.__scheduleSsrRestoreCheck === 'function') {
                globalThis.__scheduleSsrRestoreCheck();
            }
            return child;
        }
        replaceChild(newChild, oldChild) {
            if (oldChild == null) throw new TypeError('Expected a DOM Node');
            insertNode(this, newChild, host.replaceChild, oldChild);
            host.pruneFrameTimers?.();
            return oldChild;
        }
        cloneNode(deep = false) {
            return wrapNode(host.cloneNode(this[ID], Boolean(deep)));
        }
        compareDocumentPosition(other) {
            if (this === other && this && this === positionReference) return 0;
            const a = this && this === positionReference ? this[ID] : requireNodeId(this);
            if (a) positionReference = this;
            if (this === other) return 0;
            const b = requireNodeId(other);
            return a && b ? host.comparePosition(a, b) : compareAttributePosition(this, other, a, b);
        }
    }
    Object.defineProperty(Node.prototype, 'compareDocumentPosition', {enumerable:true});
    Object.assign(Node, {
        ELEMENT_NODE: 1,
        ATTRIBUTE_NODE: 2,
        TEXT_NODE: 3,
        CDATA_SECTION_NODE: 4,
        PROCESSING_INSTRUCTION_NODE: 7,
        COMMENT_NODE: 8,
        DOCUMENT_NODE: 9,
        DOCUMENT_TYPE_NODE: 10,
        DOCUMENT_FRAGMENT_NODE: 11,
        DOCUMENT_POSITION_DISCONNECTED: 1,
        DOCUMENT_POSITION_PRECEDING: 2,
        DOCUMENT_POSITION_FOLLOWING: 4,
        DOCUMENT_POSITION_CONTAINS: 8,
        DOCUMENT_POSITION_CONTAINED_BY: 16,
        DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC: 32,
    });
    Object.assign(Node.prototype, {
        ELEMENT_NODE: 1,
        ATTRIBUTE_NODE: 2,
        TEXT_NODE: 3,
        CDATA_SECTION_NODE: 4,
        PROCESSING_INSTRUCTION_NODE: 7,
        COMMENT_NODE: 8,
        DOCUMENT_NODE: 9,
        DOCUMENT_TYPE_NODE: 10,
        DOCUMENT_FRAGMENT_NODE: 11,
        DOCUMENT_POSITION_DISCONNECTED: 1,
        DOCUMENT_POSITION_PRECEDING: 2,
        DOCUMENT_POSITION_FOLLOWING: 4,
        DOCUMENT_POSITION_CONTAINS: 8,
        DOCUMENT_POSITION_CONTAINED_BY: 16,
        DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC: 32,
    });

    Node.prototype.normalize = function() {
        const id = requireNodeId(this);
        if (!id) return; // Attr has no children.
        // Shadow fragments use the host for native storage. Visit only the
        // children of the requested tree, even when both trees contain text.
        function childrenOf(parent) {
            const owner = shadowHosts?.get(parent);
            const children = host.navList((owner ?? parent)[ID], 'childNodes');
            const root = owner ? parent : shadowHosts && parent._attachedShadow;
            return root ? children.filter(id =>
                (nodeCache.get(id)?._shadowRootOwner === root) === Boolean(owner)) : children;
        }
        const stack = [];
        let parent = this, children = childrenOf(this), i = 0, index = 0, previous;
        const observed = host.hasMutationObservers;
        function remove(text, previous, next) {
            host.removeChild((shadowHosts?.get(parent) ?? parent)[ID], text[ID], 0);
            if (observed) globalThis.__notifyMutation('childList', parent, {
                removedNodes: [text], previousSibling: wrapNode(previous), nextSibling: wrapNode(next)
            });
        }
        for (;;) {
            if (i === children.length) {
                if (!stack.length) return;
                [parent, children, i, index, previous] = stack.pop();
                continue;
            }
            const child = children[i++], type = host.nodeType(child);
            if (type !== 3) {
                previous = child;
                index++;
                if (type === 1 || type === 11) {
                    stack.push([parent, children, i, index, previous]);
                    parent = nodeCache.get(child) ?? wrapNode(child);
                    children = childrenOf(parent);
                    previous = null;
                    i = index = 0;
                }
                continue;
            }
            const data = host.getData(child);
            if (!data.length) {
                const empty = nodeCache.get(child) ?? wrapNode(child);
                remove(empty, previous, children[i]);
                host.normalizeRangePoints(parent, index, [empty], null, null);
                continue;
            }
            const survivor = nodeCache.get(child) ?? wrapNode(child);
            previous = child;
            index++;
            if (i === children.length || host.nodeType(children[i]) !== 3) {
                if (observed) setCharacterData(survivor, data, data.length, 0, 0);
                continue;
            }
            const parts = [data], removed = [], offsets = [];
            let length = data.length;
            do {
                const sibling = children[i++], part = host.getData(sibling);
                removed.push(nodeCache.get(sibling) ?? wrapNode(sibling));
                offsets.push(length);
                parts.push(part);
                length += part.length;
            } while (i < children.length && host.nodeType(children[i]) === 3);
            setCharacterData(survivor, parts.join(''), data.length, 0, length - data.length);
            host.normalizeRangePoints(parent, index, removed, survivor, offsets, child);
            for (let j = 0; j < removed.length; j++)
                remove(removed[j], child, children[i - removed.length + j + 1]);
        }
    };

    function setCharacterData(node, data, offset, removed, added) {
        const id = node[ID];
        const observed = host.hasMutationObservers;
        const oldValue = host.setData(id, data, observed);
        if (host.rangeTextCheck?.id === id && host.rangeTextCheck.length >= 0) host.rangeTextCheck.length = data.length;
        const points = host.rangeEndpoints?.get(node);
        if (points && !(removed === 0 && offset + added === data.length)) {
            const end = offset + removed;
            for (const ref of points) {
                const point = ref.deref();
                if (!point) continue;
                if (offset === undefined) point.offset = 0;
                else if (point.offset > offset) point.offset = point.offset <= end ? offset : point.offset + added - removed;
            }
        }
        if (observed) globalThis.__notifyMutation('characterData', node, {oldValue});
    }
    function replaceCharacterData(node, offset, count, value) {
        const old = host.getData(node[ID]);
        if (offset > old.length) throw new DOMException('Offset exceeds character data length', 'IndexSizeError');
        const end = Math.min(old.length, offset + count);
        setCharacterData(node, old.slice(0, offset) + value + old.slice(end), offset, end - offset, value.length);
    }
    class CharacterData extends Node {
        get data() { return host.getData(this[ID]); }
        set data(v) { setCharacterData(this, typeof v === 'string' ? v : v === null ? '' : `${v}`); }
        get length() { return host.dataLength(this[ID]); }
        substringData(offset, count) {
            if (arguments.length < 2) throw new TypeError('Expected offset and count');
            offset >>>= 0; count >>>= 0;
            const data = host.getData(this[ID]);
            if (offset > data.length) throw new DOMException('Offset exceeds character data length', 'IndexSizeError');
            return data.slice(offset, offset + count);
        }
        appendData(value) {
            if (!arguments.length) throw new TypeError('Expected data');
            value = `${value}`;
            const old = host.getData(this[ID]);
            setCharacterData(this, old + value, old.length, 0, value.length);
        }
        insertData(offset, value) {
            if (arguments.length < 2) throw new TypeError('Expected offset and data');
            replaceCharacterData(this, offset >>> 0, 0, `${value}`);
        }
        deleteData(offset, count) {
            if (arguments.length < 2) throw new TypeError('Expected offset and count');
            replaceCharacterData(this, offset >>> 0, count >>> 0, '');
        }
        replaceData(offset, count, value) {
            if (arguments.length < 3) throw new TypeError('Expected offset, count and data');
            replaceCharacterData(this, offset >>> 0, count >>> 0, `${value}`);
        }
        remove() {
            if (!host.childListObservers) {
                host.removeSelf(0, this[ID], 0);
                return;
            }
            const parent = this.parentNode;
            if (parent) parent.removeChild(this);
        }
        before(...nodes) {
            const parent = this.parentNode;
            if (!parent) return;
            for (const n of nodes) {
                const child = typeof n === 'object' && n !== null && (ID in n)
                    ? n
                    : new Text(String(n));
                parent.insertBefore(child, this);
            }
        }
        after(...nodes) {
            const parent = this.parentNode;
            if (!parent) return;
            const next = this.nextSibling;
            for (const n of nodes) {
                const child = typeof n === 'object' && n !== null && (ID in n)
                    ? n
                    : new Text(String(n));
                if (next) parent.insertBefore(child, next);
                else parent.appendChild(child);
            }
        }
        replaceWith(...nodes) {
            const parent = this.parentNode;
            if (!parent) return;
            const next = this.nextSibling;
            parent.removeChild(this);
            for (const n of nodes) {
                const child = typeof n === 'object' && n !== null && (ID in n)
                    ? n
                    : new Text(String(n));
                if (next) parent.insertBefore(child, next);
                else parent.appendChild(child);
            }
        }
    }

    class Text extends CharacterData {
        constructor(data = '') {
            super();
            registerNode(this, host.createDataNode(3, typeof data === 'string' ? data : `${data}`));
        }
        splitText(offset) {
            const id = requireNodeId(this), type = id && host.nodeType(id);
            if (type !== 3 && type !== 4) throw new TypeError('Expected a Text node');
            if (!arguments.length) throw new TypeError('Expected a split offset');
            offset >>>= 0;
            const observed = host.hasMutationObservers;
            const oldValue = observed ? host.getData(id) : null;
            const tailId = host.splitText(id, offset), tail = wrapNode(tailId);
            if (host.rangeTextCheck?.id === id) host.rangeTextCheck.length = offset;
            const parent = wrapNode(host.navOne(id, 'parentNode'));
            if (parent && shadowHosts && this._shadowRootOwner) tail._shadowRootOwner = this._shadowRootOwner;
            host.splitRangePoints(this, tail, offset, parent, id, tailId);
            if (observed) {
                if (parent) globalThis.__notifyMutation('childList', parent, {
                    addedNodes: [tail], previousSibling: this, nextSibling: wrapNode(host.navOne(tail[ID], 'nextSibling'))
                });
                globalThis.__notifyMutation('characterData', this, {oldValue});
            }
            return tail;
        }
    }
    class CDATASection extends Text {
        constructor() { throw new TypeError('Illegal constructor'); }
    }
    class ProcessingInstruction extends CharacterData {
        constructor() { throw new TypeError('Illegal constructor'); }
        get target() { return host.getContent(this[ID], 'nodeName'); }
    }
    class Comment extends CharacterData {
        constructor(data = '') {
            super();
            registerNode(this, host.createDataNode(8, typeof data === 'string' ? data : `${data}`));
        }
    }
    class DocumentType extends Node {
        remove() {
            const parent = this.parentNode;
            if (parent) parent.removeChild(this);
        }
        get publicId() { return host.getContent(this[ID], 'publicId'); }
        get systemId() { return host.getContent(this[ID], 'systemId'); }
        get name() { return this.nodeName; }
    }

    const collectionStates = new WeakMap();
    const collectionsByRoot = new WeakMap();
    const getCollectionState = collectionStates.get.bind(collectionStates);
    const arrayIndex = key => {
        if (typeof key !== 'string') return -1;
        const n = key >>> 0;
        return n !== 0xffffffff && String(n) === key ? n : -1;
    };
    function members(state) {
        const revision = host.treeRevision();
        if (state.revision !== revision) {
            state.ids = state.op === 'children' ? host.navList(state.root, 'children') :
                host.queryList(state.root, state.op, state.arg, state.ns);
            state.names = null;
            state.revision = revision;
        }
        return state.ids;
    }
    function collectionNode(id) { return id ? nodeCache.get(id) || wrapNode(id) : null; }
    function names(state) {
        const ids = members(state);
        if (!state.names) {
            state.names = new Map();
            for (const [name, id] of host.collectionNames(ids)) {
                if (!state.names.has(name)) state.names.set(name, id);
            }
        }
        return state.names;
    }
    class HTMLCollection {
        constructor() { throw new TypeError('Illegal constructor'); }
        get length() { return members(getCollectionState(this)).length; }
        item(index) {
            if (!arguments.length) throw new TypeError('Missing index');
            const state = getCollectionState(this);
            if (!state) throw new TypeError('Expected HTMLCollection');
            const n = index >>> 0;
            const ids = members(state);
            return n < ids.length ? collectionNode(ids[n]) : null;
        }
        namedItem(name) {
            if (!arguments.length) throw new TypeError('Missing name');
            const state = getCollectionState(this);
            if (!state) throw new TypeError('Expected HTMLCollection');
            const key = `${name}`;
            return collectionNode(names(state).get(key));
        }
    }
    Object.defineProperties(HTMLCollection.prototype, {
        [Symbol.iterator]: {value: Array.prototype.values, configurable: true, writable: true},
        [Symbol.toStringTag]: {value: 'HTMLCollection', configurable: true},
    });
    for (const key of ['length', 'item', 'namedItem']) {
        Object.defineProperty(HTMLCollection.prototype, key, {enumerable: true});
    }

    function collection(root, op, arg = '', ns = '') {
        // SameObject attributes keep their lists. Only retain the last tag/class query per method.
        let cache = collectionsByRoot.get(root);
        if (!cache) collectionsByRoot.set(root, cache = new Map());
        const slot = op === 'htmlElements' ? arg : op;
        const previous = cache.get(slot);
        if (previous && previous.arg === arg && previous.ns === ns) return previous.list;
        const state = {root:root[ID], op, arg, ns, revision:-1, ids:null, names:null};
        function supported(target, key) {
            const index = arrayIndex(key);
            if (index >= 0) {
                const ids = members(state);
                return index < ids.length ? ids[index] : undefined;
            }
            if (typeof key === 'string' && key && !Reflect.has(target, key)) return names(state).get(key);
        }
        const list = new Proxy(Object.create(HTMLCollection.prototype), {
            get(target, key, receiver) {
                if (key === 'length' && key in target) return Reflect.get(target, key, receiver);
                const id = supported(target, key);
                return id === undefined ? Reflect.get(target, key, receiver) : collectionNode(id);
            },
            has(target, key) { return Reflect.has(target, key) || supported(target, key) !== undefined; },
            getOwnPropertyDescriptor(target, key) {
                const id = supported(target, key);
                return id === undefined ? Reflect.getOwnPropertyDescriptor(target, key) :
                    {value:collectionNode(id), writable:false, configurable:true, enumerable:arrayIndex(key) >= 0};
            },
            ownKeys(target) {
                const ids = members(state);
                const keys = ids.map((_, i) => String(i));
                for (const key of names(state).keys()) {
                    if (arrayIndex(key) < 0 && !Reflect.has(target, key)) keys.push(key);
                }
                return keys.concat(Reflect.ownKeys(target));
            },
            defineProperty(target, key, descriptor) {
                return arrayIndex(key) < 0 && supported(target, key) === undefined &&
                    Reflect.defineProperty(target, key, descriptor);
            },
            deleteProperty(target, key) {
                return supported(target, key) === undefined && Reflect.deleteProperty(target, key);
            },
            preventExtensions() { return false; },
        });
        collectionStates.set(list, state);
        cache.set(slot, {arg, ns, list});
        return list;
    }
    globalThis.HTMLCollection = HTMLCollection;

    class DocumentFragment extends Node {
        constructor() { super(); registerNode(this, host.createNode('fragment', '', '')); }
        get children() { return collection(this, 'children'); }
        get firstElementChild() { return this.children[0] ?? null; }
        get lastElementChild() {
            const c = this.children;
            return c.length ? c[c.length - 1] : null;
        }
        get childElementCount() { return this.children.length; }
        getElementById(id) { return wrapNode(host.queryOne(this[ID], 'getElementById', String(id))); }
        querySelector(sel) { return wrapNode(host.queryOne(this[ID], 'querySelector', String(sel))); }
        querySelectorAll(sel) { return host.queryList(this[ID], 'querySelectorAll', String(sel)).map(wrapNode); }
        append(...nodes) {
            for (const n of nodes) {
                const child = typeof n === 'object' && n !== null && (ID in n)
                    ? n
                    : new Text(String(n));
                this.appendChild(child);
            }
        }
    }

    class DOMTokenList {
        constructor(element) {
            this._el = element;
        }
        get value() { return (this._el && typeof this._el.getAttribute === 'function' ? this._el.getAttribute('class') : '') ?? ''; }
        set value(v) { if (this._el && typeof this._el.setAttribute === 'function') this._el.setAttribute('class', String(v)); }
        get length() {
            const v = this.value.trim();
            return v ? v.split(/\s+/).length : 0;
        }
        item(idx) {
            const v = this.value.trim();
            const parts = v ? v.split(/\s+/) : [];
            return parts[idx] ?? null;
        }
        contains(token) {
            const t = String(token);
            const v = this.value.trim();
            return v ? v.split(/\s+/).includes(t) : false;
        }
        add(...tokens) {
            if (!this._el || typeof this._el.getAttribute !== 'function') return;
            const prev = this._el.getAttribute('class');
            const v = (prev ?? '').trim();
            const parts = v ? v.split(/\s+/) : [];
            let changed = false;
            for (const raw of tokens) {
                const t = String(raw);
                if (t && !parts.includes(t)) {
                    parts.push(t);
                    changed = true;
                }
            }
            if (changed || prev === null) {
                const next = parts.join(' ');
                if (next !== prev) this._el.setAttribute('class', next);
            }
        }
        remove(...tokens) {
            if (!this._el || typeof this._el.getAttribute !== 'function') return;
            const prev = this._el.getAttribute('class');
            if (prev === null) return;
            const removeSet = new Set(tokens.map(String));
            const v = prev.trim();
            const parts = (v ? v.split(/\s+/) : []).filter(p => !removeSet.has(p));
            const next = parts.join(' ');
            if (next !== prev) this._el.setAttribute('class', next);
        }
        toggle(token, force) {
            const t = String(token);
            const has = this.contains(t);
            const shouldHave = force !== undefined ? Boolean(force) : !has;
            if (shouldHave) this.add(t);
            else this.remove(t);
            return shouldHave;
        }
        replace(oldToken, newToken) {
            if (!this._el || typeof this._el.setAttribute !== 'function') return false;
            const o = String(oldToken);
            const n = String(newToken);
            if (!this.contains(o)) return false;
            const parts = this.value.trim().split(/\s+/).map(p => (p === o ? n : p));
            this._el.setAttribute('class', [...new Set(parts)].join(' '));
            return true;
        }
        forEach(cb, thisArg) {
            const v = this.value.trim();
            const parts = v ? v.split(/\s+/) : [];
            parts.forEach((val, idx) => cb.call(thisArg, val, idx, this));
        }
        entries() {
            const v = this.value.trim();
            return (v ? v.split(/\s+/) : []).entries();
        }
        values() {
            const v = this.value.trim();
            return (v ? v.split(/\s+/) : []).values();
        }
        keys() {
            const v = this.value.trim();
            return (v ? v.split(/\s+/) : []).keys();
        }
        [Symbol.iterator]() {
            return this.values();
        }
        toString() {
            return this.value;
        }
    }
    globalThis.DOMTokenList = DOMTokenList;

    function createClassList(element) {
        return new DOMTokenList(element);
    }

    const fontLonghands=host.fontLonghands, fontLonghandSet=new Set(fontLonghands);
    const fontWideLonghands=[0,2,1,3,4,5,12,13,14,15,16,17,18,9,6,8,10,11,7].map(i=>fontLonghands[i]);
    const fontVariants=fontWideLonghands.filter(k=>k.startsWith('font-variant-'));
    const fontVariantOrder=[0,1,4,2,3,5,6].map(i=>fontVariants[i]);
    const fontVariantParsedOrder=[0,2,3,1,4,5,6].map(i=>fontVariants[i]);
    const systemFonts=new Set(['caption','icon','menu','message-box','small-caption','status-bar']);
    const fontDefaults=fontLonghands.map((_,i)=>i===6?'none':i===8||i===9?'auto':'normal');
    const parsedFonts=new Map();
    function parseFont(value) {
        let parsed=parsedFonts.get(value);
        if(parsed)return parsed;
        parsed=host.fontComponents(value,fontDefaults);
        if(parsed) {
            if(parsedFonts.size===16)parsedFonts.delete(parsedFonts.keys().next().value);
            parsedFonts.set(value,parsed);
        }
        return parsed;
    }
    function fontValue(map) {
        const pending=map.get('font');
        if(pending) return !pending.parts?.length && fontLonghands.some(k=>map.has(k))?'':pending.value;
        const first=map.get(fontLonghands[0]);
        if(!first || fontLonghands.some(k=>!map.has(k) || map.get(k).priority!==first.priority)) return '';
        if(first.pending?.name==='font' && fontLonghands.every(k=>map.get(k).pending?.name==='font' && map.get(k).pending.value===first.pending.value))return first.pending.value;
        return host.serializeFont(fontLonghands.map(k=>map.get(k).value)) ?? '';
    }
    function fontVariantValue(map) {
        if(map.has('font-variant')) return map.get('font-variant').value;
        if(systemFonts.has(map.get('font')?.value)) return 'normal';
        const font=map.get('font');
        if(!font && !map.has('font-variant-caps'))return '';
        const entries=fontVariants.map(k=>map.get(k) ?? (font?.parts?.length?{value:font.parts[fontLonghands.indexOf(k)],priority:font.priority}:undefined));
        if(entries.some(e=>!e) || entries.some(e=>e.priority!==entries[0].priority)) return '';
        if(entries[0].pending?.name==='font-variant' && entries.every(e=>e.pending?.name==='font-variant' && e.pending.value===entries[0].pending.value))return entries[0].pending.value;
        const values=entries.map(e=>e.pending?.name==='font' && systemFonts.has(e.pending.value)?'normal':e.value);
        if(values.some(v=>v===''))return '';
        if(values.every(v=>v===values[0])) return values[0];
        if(values.some(v=>['initial','inherit','unset','revert','revert-layer'].includes(v))) return '';
        if(values[0]==='none' && values.slice(1).some(v=>v!=='normal'))return '';
        return values.filter(v=>v!=='normal').join(' ') || 'normal';
    }
    function expandFont(map) {
        const font=map.get('font');
        if(!font)return;
        const entries=[...map];map.clear();
        const pending=!font.parts?.length?{name:'font',value:font.value}:undefined;
        const keys=pending || ['inherit','initial','unset','revert','revert-layer'].includes(font.parts[0])?fontWideLonghands:fontLonghands;
        if(pending)map.pending=true;
        for(const [key,entry] of entries) {
            if(key==='font')for(const k of keys)map.set(k,pending?{value:'',priority:font.priority,pending}:{value:font.parts[fontLonghands.indexOf(k)],priority:font.priority});
            else map.set(key,entry);
        }
    }
    function expandVariant(map) {
        const variant=map.get('font-variant');
        if(!variant)return;
        const entries=[...map],pending={name:'font-variant',value:variant.value};
        map.clear();map.pending=true;
        for(const [key,entry] of entries) {
            if(key==='font-variant')for(const k of fontVariantOrder)map.set(k,{value:'',priority:variant.priority,pending});
            else map.set(key,entry);
        }
    }
    function setStyleEntry(map,k,value,priority,cascade,shorthand=false,pending) {
        const before=map.get(k);
        if(cascade && before?.priority==='important' && priority!=='important') return;
        if(cascade || shorthand && before?.priority==='important' && priority!=='important') map.delete(k);
        const entry={value,priority};
        if(pending){entry.pending=pending;map.pending=true;}
        map.set(k,entry);
    }
    function setStyleDeclaration(map,k,value,priority,cascade) {
        if(k.startsWith('--') && !cascade) {
            if(k.length===2)return false;
            const normalized=host.customPropertyValue(value);
            if(normalized==null)return false;
            value=normalized;
        }
        if(k==='font') {
            const parsed=parseFont(value);
            if(!parsed) return false;
            const [parts,canonical]=parsed;
            if(map.get('font')?.parts?.length || !map.has('font-variant') && !fontLonghands.some(k=>map.has(k))) {
                const before=map.get('font');
                if(!cascade || before?.priority!=='important' || priority==='important') {
                    if(cascade)map.delete('font');
                    map.set('font',{value:canonical,priority,parts});
                    if(!parts.length)map.pending=true;
                }
                return true;
            }
            expandFont(map);expandVariant(map);
            const pending=!parts.length?{name:'font',value:canonical}:undefined;
            const keys=pending || ['inherit','initial','unset','revert','revert-layer'].includes(parts[0])?fontWideLonghands:fontLonghands;
            if(!cascade) for(const key of [...map.keys()]) {
                if(fontLonghandSet.has(key)) setStyleEntry(map,key,pending?'':parts[fontLonghands.indexOf(key)],priority,false,true,pending);
            }
            for(const key of keys) if(cascade || !map.has(key)) setStyleEntry(map,key,pending?'':parts[fontLonghands.indexOf(key)],priority,cascade,true,pending);
            map.delete('font-variant');
            return true;
        }
        if(fontLonghandSet.has(k)) {
            const normalized=host.fontLonghand(k,value);
            if(normalized==null)return false;
            value=normalized;
        }
        if(k==='font-variant') {
            const parsed=host.fontVariantComponents(value);
            if(!parsed)return false;
            const parts=parsed[0];value=parsed[1];
            expandFont(map);expandVariant(map);
            const pending=!parts.length?{name:'font-variant',value}:undefined;
            const order=pending || ['initial','inherit','unset','revert','revert-layer'].includes(parts[0])?fontVariantOrder:parts.every(v=>v==='normal') || parts[0]==='none'?fontVariants:fontVariantParsedOrder;
            for(const key of order)setStyleEntry(map,key,pending?'':parts[fontVariants.indexOf(key)],priority,cascade,false,pending);
            return true;
        }
        if(fontLonghandSet.has(k)) {
            expandFont(map);
            if(fontVariants.includes(k))expandVariant(map);
        }
        setStyleEntry(map,k,value,priority,cascade);
        return true;
    }
    const declarationRules=new WeakMap();
    class CSSStyleDeclaration {
        constructor() { throw new TypeError('Illegal constructor'); }
        [Symbol.iterator]() { return Array.prototype.values.call(this); }
        get [Symbol.toStringTag]() { return 'CSSStyleDeclaration'; }
        get parentRule() {return declarationRules.get(this)??null;}
    }
    globalThis.CSSStyleDeclaration = CSSStyleDeclaration;
    function createStyleDeclaration(element, rule) {
        const toKebab = prop => host.cssPropertyName(String(prop));
        let cachedText,cachedMap;
        const parseMap = element ? raw => {
            const fromAttribute=raw===undefined;
            if(fromAttribute)raw=element.getAttribute('style') || '';
            if(fromAttribute && raw===cachedText && cachedMap) return cachedMap;
            const map=new Map(),saved=fromAttribute?host.inlineStyleDeclarations(element[ID]):null;
            if(saved)for(const [name,value,important,shorthand] of saved) {
                if(shorthand){map.set(name,{value:'',priority:important?'important':'',pending:{name:shorthand,value}});map.pending=true;}
                else setStyleDeclaration(map,name,value,important?'important':'',false);
            }
            else for(const [name,value,important] of host.parseDeclarations(raw).sort((a,b)=>Number(a[2])-Number(b[2]))) {
                if(value || name.startsWith('--')) setStyleDeclaration(map,name,value,important?'important':'',true);
            }
            cachedText=raw;cachedMap=map;
            return map;
        } : (raw=rule.text) => {
            if(raw===cachedText && cachedMap)return cachedMap;
            const map=new Map();
            for(const [name,value,important] of host.parseDeclarations(raw).sort((a,b)=>Number(a[2])-Number(b[2]))) {
                if(value || name.startsWith('--'))setStyleDeclaration(map,name,value,important?'important':'',true);
            }
            cachedText=raw;cachedMap=map;
            return map;
        };
        const serialize = map => {
            const stored=map.get('font');
            if(stored && map.size===1)return `font: ${stored.value}${stored.priority?' !important':''};`;
            const font=stored?'':fontValue(map),variant=stored?'':fontVariantValue(map);
            let text='';
            let emittedFont=false,emittedVariant=false;
            for(const [k,entry] of map) {
                let declaration;
                if(font && fontLonghandSet.has(k)) {
                    if(emittedFont)continue;
                    declaration=`font: ${font}${entry.priority?' !important':''};`;
                    emittedFont=true;
                } else if(variant && fontVariants.includes(k)) {
                    if(emittedVariant)continue;
                    declaration=`font-variant: ${variant}${entry.priority?' !important':''};`;
                    emittedVariant=true;
                } else {
                    if(entry.value==='' && !entry.pending && !k.startsWith('--'))continue;
                    declaration=`${k}: ${entry.value}${entry.priority?' !important':''};`;
                }
                text+=(text?' ':'')+declaration;
            }
            return text;
        };
        const writeMap=element ? (map,previous=cachedText)=>{
            const next=serialize(map);
            if(previous!==next || map.pending) {
                const observed=host.hasMutationObservers,oldValue=observed?element.getAttribute('style'):null;
                if(map.pending)map.pending=[...map.values()].some(e=>e.pending || e.parts && !e.parts.length);
                const declarations=map.pending?[...map].map(([name,e])=>[name,e.pending?.value??e.value,e.priority==='important',e.pending?.name??null]):undefined;
                host.setInlineStyle(element[ID],next,declarations);
                if(observed)globalThis.__notifyMutation('attributes',element,{attributeName:'style',oldValue});
            }
            cachedText=next;cachedMap=map;
        } : (map,previous=cachedText)=>{
            const next=serialize(map);
            cachedText=next;cachedMap=map;
            if(previous!==next || map.pending) {
                rule.text=next;
                if(rule.sheet)writeSheet(rule.sheet);
            }
        };
        const remove=(map,k)=>{
            if(k!=='font' && (fontLonghandSet.has(k) || k==='font-variant'))expandFont(map);
            if(fontVariants.includes(k))expandVariant(map);
            const before=map.size;
            if(k==='font') {map.delete('font');map.delete('font-variant');for(const key of fontLonghands)map.delete(key);}
            else if(k==='font-variant') {map.delete(k);for(const key of fontVariants)map.delete(key);}
            else map.delete(k);
            return map.size!==before;
        };
        const names=()=>{
            const keys=new Set();
            for(const key of parseMap().keys()) {
                if(key==='font') {
                    const parts=parseMap().get(key).parts;
                    const order=!parts?.length || ['inherit','initial','unset','revert','revert-layer'].includes(parts[0])?fontWideLonghands:fontLonghands;
                    for(const k of order)keys.add(k);
                }
                else if(key==='font-variant')for(const k of fontVariantOrder)keys.add(k);
                else keys.add(key);
            }
            return [...keys];
        };
        const base = {
            __proto__: CSSStyleDeclaration.prototype,
            get cssText() { return serialize(parseMap()); },
            set cssText(v) { const raw=String(v??''),previous=element?element.getAttribute('style'):rule.text;writeMap(parseMap(raw),previous); },
            get length() {return names().length;},
            item(index) {return names()[Number(index)>>>0]??'';},
            getPropertyValue(prop) {
                const k=toKebab(prop),map=parseMap();
                if(k==='font')return fontValue(map);
                if(k==='font-variant')return fontVariantValue(map);
                const entry=map.get(k);
                if(entry)return k.startsWith('--') && entry.value===''?' ':entry.value;
                const index=fontLonghands.indexOf(k);
                return index<0?'':map.get('font')?.parts?.[index]??'';
            },
            getPropertyPriority(prop) {
                const k=toKebab(prop),map=parseMap();
                if(k==='font' || k==='font-variant') {
                    const keys=k==='font'?fontLonghands:fontVariants;
                    if(map.has(k))return map.get(k).priority;
                    return keys.every(key=>(map.get(key)??map.get('font'))?.priority==='important')?'important':'';
                }
                return (map.get(k)??(fontLonghandSet.has(k)?map.get('font'):undefined))?.priority??'';
            },
            setProperty(prop, value, priority = '') {
                const k=toKebab(prop),raw=String(value??''),v=raw.trim(),p=String(priority??'').toLowerCase();
                if(raw && (!v && !k.startsWith('--') || p && p!=='important'))return;
                const map=parseMap();
                if(k==='font' && map.get('font')?.value===v && map.get('font').priority===p && (map.get('font').parts?.length || !fontLonghands.some(key=>map.has(key))))return;
                if(!raw) {if(!remove(map,k))return;}
                else if(!setStyleDeclaration(map,k,k.startsWith('--')?raw:v,p,false))return;
                writeMap(map);
            },
            removeProperty(prop) {
                const k=toKebab(prop),map=parseMap();
                const prev=k==='font'?'':this.getPropertyValue(k);
                if(remove(map,k))writeMap(map);return prev;
            },
        };
        return new Proxy(base, {
            has(target, prop) {
                const index = arrayIndex(prop);
                if (index >= 0) return index < names().length;
                return prop in target || typeof prop === 'string' && host.supportsStyleProperty(toKebab(prop));
            },
            ownKeys(target) {
                return names().map((_, i) => String(i)).concat(Reflect.ownKeys(target));
            },
            getOwnPropertyDescriptor(target, prop) {
                const index = arrayIndex(prop);
                if (index >= 0) {
                    const keys = names();
                    if (index < keys.length) return {value:keys[index], writable:false, enumerable:true, configurable:true};
                    return undefined;
                }
                return Reflect.getOwnPropertyDescriptor(target, prop);
            },
            get(target, prop, receiver) {
                if (prop in target) return Reflect.get(target, prop, receiver);
                if (typeof prop === 'string' && /^(0|[1-9][0-9]*)$/.test(prop)) return names()[Number(prop)];
                if (typeof prop === 'string') {
                    return target.getPropertyValue(prop);
                }
                return undefined;
            },
            set(target, prop, value) {
                if (prop === 'cssText') {
                    target.cssText = value;
                    return true;
                }
                if (typeof prop === 'string') {
                    target.setProperty(prop, value);
                    return true;
                }
                return false;
            },
        });
    }

    function createDataset(element) {
        const toAttr = prop => 'data-' + String(prop).replace(/[A-Z]/g, m => '-' + m.toLowerCase());
        const toCamel = attr => attr.slice(5).replace(/-([a-z])/g, (_, l) => l.toUpperCase());
        return new Proxy({}, {
            get(_, prop) {
                if (typeof prop !== 'string') return undefined;
                const val = element.getAttribute(toAttr(prop));
                return val === null || val === undefined ? undefined : val;
            },
            set(_, prop, value) {
                if (typeof prop !== 'string') return false;
                element.setAttribute(toAttr(prop), String(value));
                return true;
            },
            deleteProperty(_, prop) {
                if (typeof prop === 'string') element.removeAttribute(toAttr(prop));
                return true;
            },
            has(_, prop) {
                return typeof prop === 'string' && element.hasAttribute(toAttr(prop));
            },
            ownKeys() {
                return element.getAttributeNames().filter(n => n.startsWith('data-')).map(toCamel);
            },
            getOwnPropertyDescriptor(_, prop) {
                if (typeof prop === 'string' && element.hasAttribute(toAttr(prop))) {
                    return {
                        enumerable: true,
                        configurable: true,
                        writable: true,
                        value: element.getAttribute(toAttr(prop)),
                    };
                }
                return undefined;
            },
        });
    }

    const ClampedPixels = Uint8ClampedArray, HalfPixels = globalThis.Float16Array;
    function pixelCoordinate(value) {
        if (typeof value === 'number' && (value|0) === value) return value;
        const integer = Math.trunc(+value);
        if (!(integer >= -2147483648 && integer <= 2147483647)) throw new TypeError('Invalid pixel coordinate');
        return integer;
    }
    const PageImageData = globalThis.ImageData = class ImageData {
        #width; #height; #data; #space; #format;
        constructor(first,second,third,fourth) {
            if (arguments.length < 2) throw new TypeError('Expected pixel dimensions');
            const array = typeof first === 'object' && (first instanceof ClampedPixels || (HalfPixels && first instanceof HalfPixels));
            const settings = array ? fourth : third;
            if (settings != null && typeof settings !== 'object' && typeof settings !== 'function')
                throw new TypeError('Expected ImageDataSettings');
            this.#space = settings?.colorSpace ?? 'srgb';
            this.#format = settings?.pixelFormat ?? 'rgba-unorm8';
            if (this.#space !== 'srgb' && this.#space !== 'display-p3') throw new TypeError('Invalid color space');
            if (this.#format !== 'rgba-unorm8' && this.#format !== 'rgba-float16') throw new TypeError('Invalid pixel format');
            const C = this.#format === 'rgba-float16' ? HalfPixels : ClampedPixels;
            const width = (array ? second : first) >>> 0;
            if (array && (!first.length || first.length % 4 || !(first instanceof C)))
                throw new DOMException('Pixel data does not match the format','InvalidStateError');
            if (array && typeof SharedArrayBuffer === 'function' && first.buffer instanceof SharedArrayBuffer)
                throw new TypeError('Shared pixel data');
            const height = array && third === undefined ? first.length/(4*width) : (array ? third : second) >>> 0;
            if (!width || !height || !Number.isInteger(height) || width*height > 0x7fffffff ||
                (array && first.length !== width*height*4)) throw new DOMException('Invalid image dimensions','IndexSizeError');
            this.#width = width; this.#height = height;
            this.#data = array ? first : new C(width*height*4);
        }
        get width() { return this.#width; }
        get height() { return this.#height; }
        get data() { return this.#data; }
        get [Symbol.toStringTag]() { return 'ImageData'; }
        get colorSpace() { return this.#space; }
        get pixelFormat() { return this.#format; }
        static {
            host.imageDataView = v => v !== null && typeof v === 'object' && #data in v ? v.#data : undefined;
            host.cloneImageData = (v,pixels) => new ImageData(pixels,v.#width,v.#height,{colorSpace:v.#space,pixelFormat:v.#format});
            host.imageDataBytes = (v,target) => {
                const pixels = host.imageDataView(v);
                if (!pixels) return undefined;
                if (!pixels.byteLength) throw new DOMException('Detached pixel data','InvalidStateError');
                const bytes = v.#format === 'rgba-unorm8' ? pixels : ClampedPixels.from(pixels,x=>x*255);
                return target && target !== v.#space ? host.canvasPixelsIn(bytes,v.#width,v.#height,v.#space,target) : bytes;
            };
        }
    };
    const createTextMetrics = host.createTextMetrics;
    const canvasPaints = new WeakSet();
    const offscreenHosts = new WeakMap(), canvasPlaceholders = new WeakMap();
    host.canvasImageSize = canvas => canvasPlaceholders.get(canvas);
    host.offscreenHost = (width, height, info) => {
        // This new backing canvas has no context, pixels or observers to reset.
        const id=host.createCanvas(width>>>0,height>>>0);
        const canvas=wrapNode(id,'canvas');
        offscreenHosts.set(canvas,info);
        return canvas;
    };
    const pendingCanvasPaints = new Set();
    host.canvasChanged = canvas => {
        const offscreen=offscreenHosts.get(canvas);
        if(offscreen) { offscreen.present?.();return; }
        // OffscreenCanvas wrappers publish through their backing element's setter.
        if(!(canvas instanceof Element) || canvasPlaceholders.has(canvas)) return;
        if(pendingCanvasPaints.has(canvas)) return;
        pendingCanvasPaints.add(canvas);
        if(pendingCanvasPaints.size!==1) return;
        queueMicrotask(()=>{
            for(const canvas of pendingCanvasPaints) {
                if(canvasPlaceholders.has(canvas)) continue;
                const bytes=canvas._pixels && host.imagePixels(canvas,'srgb');
                host.publishCanvas(canvas[ID],canvas._pixelWidth??canvas.width,canvas._pixelHeight??canvas.height,
                    bytes?new Uint8Array(bytes.buffer,bytes.byteOffset,bytes.byteLength):null,false);
            }
            pendingCanvasPaints.clear();
        });
    };
    host.canvasPlaceholder = canvas => {
        canvasPlaceholders.set(canvas,[canvas.width,canvas.height]);
        host.publishCanvas(canvas[ID],canvas.width,canvas.height,null,true);
    };
    host.publishOffscreen = (canvas,source) => {
        const pixels=source._pixels, width=source.width, height=source.height;
        let bytes=pixels && host.imagePixels(source,'srgb');
        const bw=source._pixelWidth??width,bh=source._pixelHeight??height;
        if(bytes && (bw!==width || bh!==height)) {
            const resized=new Uint8Array(width*height*4);
            if(!host.bitmapPixels(new Uint8Array(bytes.buffer,bytes.byteOffset,bytes.byteLength),resized,
                [bw,bh,width,height],[0,0,bw,bh],false,true)) throw new DOMException('Invalid canvas bitmap','InvalidStateError');
            bytes=resized;
        }
        canvas._pixels=bytes?new Uint8ClampedArray(bytes):null;
        canvas._pixelColorSpace='srgb';
        canvasPlaceholders.set(canvas,[width,height]);
        host.publishCanvas(canvas[ID],width,height,bytes?new Uint8Array(bytes.buffer,bytes.byteOffset,bytes.byteLength):null,true);
    };
    const canvasBlack = ['#000000',0xff000000,0xff000000];
    const canvasTextAligns = {__proto__:null,start:true,end:true,left:true,right:true,center:true};
    const canvasTextBaselines = {__proto__:null,top:true,hanging:true,middle:true,alphabetic:true,ideographic:true,bottom:true};
    const canvasText=host.canvasText, canvasRtl=host.canvasRtl;
    const canvasDefaultFont = ['10px sans-serif',0,10,false,'10px sans-serif'];
    const canvasContexts = new WeakMap();
    function parseCanvasStyle(context,value,previous) {
        if (canvasPaints.has(value)) return [value,canvasBlack[1],canvasBlack[2]];
        if (typeof value === 'object' && value !== null && 'r' in value && 'g' in value && 'b' in value)
            value = `rgb(${value.r*100}% ${value.g*100}% ${value.b*100}% / ${value.a ?? 1})`;
        else if(typeof value!=='string') value = `${value}`;
        if (value.toLowerCase() === 'currentcolor') value = canvasContexts.get(context)[7] ? 'black' : getComputedStyle(canvasContexts.get(context)[9]).color || 'black';
        if (value === previous[0]) return previous;
        return host.canvasStyle(value,canvasContexts.get(context)[8]==='display-p3') ?? previous;
    }

    let resetCanvas;
    const PageContext2D = globalThis.CanvasRenderingContext2D = class CanvasRenderingContext2D {
        constructor() { throw new TypeError('Illegal constructor'); }
        static {
            resetCanvas = (canvas,context=canvas._ctx2d) => {
                if(canvasPlaceholders.has(canvas)) return;
                if (context) {
                    const state=canvasContexts.get(context);
                    state[1]=state[2]=canvasBlack;state[3]=1;
                    state[4]='start';state[5]='alphabetic';state[6]='inherit';
                    state[0]=canvasDefaultFont;host.clearCanvasState(context);
                    context._pathShapes=undefined;
                }
                const hadPixels=Boolean(canvas._pixels);
                canvas._pixels=null;
                if(canvas._pixelWidth!==undefined) {
                    delete canvas._pixelWidth;delete canvas._pixelHeight;
                }
                canvas._pixelsDirty=true;
                canvas.removeAttribute('data-canvas-ops');
                if(hadPixels) host.canvasChanged(canvas);
                else offscreenHosts.get(canvas)?.present?.();
            };
        }
        get canvas() { return canvasContexts.get(this)[7] ?? canvasContexts.get(this)[9]; }
        get fillStyle() { return canvasContexts.get(this)[1][0]; }
        set fillStyle(value) { const s=canvasContexts.get(this);s[1]=parseCanvasStyle(this,value,s[1]); }
        get strokeStyle() { return canvasContexts.get(this)[2][0]; }
        set strokeStyle(value) { const s=canvasContexts.get(this);s[2]=parseCanvasStyle(this,value,s[2]); }
        get globalAlpha() { return canvasContexts.get(this)[3]; }
        set globalAlpha(value) { value=+value;if (value>=0 && value<=1) canvasContexts.get(this)[3]=value; }
        get textAlign() { return canvasContexts.get(this)[4]; }
        set textAlign(value) {
            if(typeof value!=='string') value=`${value}`;
            if (canvasTextAligns[value]) canvasContexts.get(this)[4]=value;
        }
        get textBaseline() { return canvasContexts.get(this)[5]; }
        set textBaseline(value) {
            if(typeof value!=='string') value=`${value}`;
            if (canvasTextBaselines[value]) canvasContexts.get(this)[5]=value;
        }
        get direction() { return canvasContexts.get(this)[6]; }
        set direction(value) {
            if(typeof value!=='string') value=`${value}`;
            if(value==='inherit' || value==='ltr' || value==='rtl') canvasContexts.get(this)[6]=value;
        }
        reset() { resetCanvas(canvasContexts.get(this)[9],this); }
        createImageData(w,h,settings) {
            const space = canvasContexts.get(this)[8];
            if (arguments.length === 1 && host.imageDataView(w)) {
                return new PageImageData(w.width,w.height,{colorSpace:w.colorSpace,pixelFormat:w.pixelFormat});
            }
            return new PageImageData(Math.abs(pixelCoordinate(w)),Math.abs(pixelCoordinate(h)),
                {colorSpace:settings?.colorSpace ?? space,pixelFormat:settings?.pixelFormat});
        }
    };
    Object.defineProperties(PageContext2D.prototype,{
        font:{get:host.canvasFontGet,set:host.canvasFontSet,enumerable:true,configurable:true},
        save:{value:host.canvasSave,writable:true,configurable:true},
        restore:{value:host.canvasRestore,writable:true,configurable:true},
    });
    let nextDetachedAttrOrder = 0;
    const attrData = new WeakMap(), mapForElement = new WeakMap(), mapData = new WeakMap();
    const attributeNameInvalid = /[\0\t\n\f\r />=]/;
    const prefixInvalid = /[\0\t\n\f\r />]/;
    function checkAttributeName(name) {
        if (!name || attributeNameInvalid.test(name))
            throw new DOMException('Invalid attribute name', 'InvalidCharacterError');
    }
    function attributeLocalName(ns, name) {
        const colon = name.indexOf(':');
        const prefix = colon < 0 ? null : name.slice(0, colon);
        const local = colon < 0 ? name : name.slice(colon + 1);
        if (prefix === '' || (prefix && prefixInvalid.test(prefix)))
            throw new DOMException('Invalid attribute prefix', 'InvalidCharacterError');
        checkAttributeName(local);
        if ((prefix && !ns) || (prefix === 'xml' && ns !== 'http://www.w3.org/XML/1998/namespace') ||
            ((prefix === 'xmlns' || name === 'xmlns') !== (ns === 'http://www.w3.org/2000/xmlns/')))
            throw new DOMException('Invalid attribute namespace', 'NamespaceError');
        return local;
    }
    const asciiLowerName = name => /[A-Z]/.test(name) ? name.replace(/[A-Z]/g, ch => ch.toLowerCase()) : name;
    function makeAttr(doc, owner, name, value, ns, local, prefix) {
        const attr = Object.create(Attr.prototype);
        attrData.set(attr, {doc, owner, name, value, ns, local, prefix});
        return attr;
    }
    class Attr extends Node {
        constructor() { throw new TypeError('Illegal constructor'); }
        get name() { return attrData.get(this).name; }
        get localName() { return attrData.get(this).local; }
        get prefix() { return attrData.get(this).prefix; }
        get namespaceURI() { return attrData.get(this).ns; }
        get ownerElement() { return currentAttr(this).owner; }
        get baseURI() { return this.ownerDocument.baseURI; }
        get ownerDocument() { const d = currentAttr(this); return d.owner ? d.owner.ownerDocument : d.doc; }
        get specified() { return true; }
        get nodeType() { return 2; }
        get nodeName() { return this.name; }
        get value() {
            return currentAttr(this).value;
        }
        set value(v) {
            v = `${v}`;
            const d = currentAttr(this);
            if (d.owner) writeAttributeNS(d.owner, 'attach', d.ns, d.name, d.local, v);
            else d.value = v;
        }
        get nodeValue() { return this.value; }
        set nodeValue(v) { this.value = v == null ? '' : v; }
        get textContent() { return this.value; }
        set textContent(v) { this.nodeValue = v; }
        get parentNode() { return null; }
        get parentElement() { return null; }
        get firstChild() { return null; }
        get lastChild() { return null; }
        get nextSibling() { return null; }
        get previousSibling() { return null; }
        get childNodes() { return []; }
        get isConnected() { return false; }
        hasChildNodes() { return false; }
        contains(other) { return this === other; }
        cloneNode() {
            const d = currentAttr(this);
            return makeAttr(this.ownerDocument, null, d.name, d.value, d.ns, d.local, d.prefix);
        }
        isEqualNode(other) {
            const d = attrData.get(other);
            return !!d && this.namespaceURI === d.ns && this.localName === d.local && this.value === other.value;
        }
    }
    // Only elements whose attribute nodes have been requested need wrappers.
    // Native attributes stay authoritative, including changes from reflected properties.
    function mapItems(s) {
        const revision = host.treeRevision();
        if (s.revision !== revision) {
            const [rows, removed, html] = host.attrInfo(s.el[ID]);
            s.html = html;
            let previous = s.items;
            for (const [i, value, doc] of removed) {
                const d = attrData.get(previous[i]);
                d.owner = null;
                d.doc = wrapNode(doc);
                d.value = value;
            }
            if (removed.length) previous = previous.filter(a => attrData.get(a).owner);
            s.items = rows.map(([name, value, ns, local, prefix], i) => {
                if (!previous[i]) return makeAttr(s.el.ownerDocument, s.el, name, value, ns || null, local, prefix || null);
                attrData.get(previous[i]).value = value;
                return previous[i];
            });
            s.revision = revision;
        }
        return s.items;
    }
    function compareAttributePosition(self, other, refId, otherId) {
        const a = !refId && currentAttr(self);
        const b = !otherId && currentAttr(other);
        const reference = a ? a.owner : self, node = b ? b.owner : other;
        if (!reference || !node) {
            // Detached attributes precede native trees; order them stably amongst themselves.
            if (!reference && !node) {
                a.order ??= nextDetachedAttrOrder++;
                b.order ??= nextDetachedAttrOrder++;
                return a.order < b.order ? 37 : 35;
            }
            return reference ? 35 : 37;
        }
        if (reference === node) {
            if (!a || !b) return a ? 10 : 20;
            const attrs = mapItems(mapData.get(mapForElement.get(reference)));
            return attrs.indexOf(self) < attrs.indexOf(other) ? 36 : 34;
        }
        const position = host.comparePosition(reference[ID], node[ID]);
        // Attributes precede their owner's children, but do not contain them.
        if (a && position === 20) return 4;
        if (b && position === 10) return 2;
        return position;
    }
    function currentAttr(attr) {
        const d = attrData.get(attr);
        if (d.owner) mapItems(mapData.get(mapForElement.get(d.owner)));
        return d;
    }
    function setAttrNode(el, attr) {
        const d = attrData.get(attr);
        if (!d) throw new TypeError('Expected an Attr');
        if (d.owner) currentAttr(attr);
        if (d.owner === el) return attr;
        if (d.owner) throw new DOMException('Attribute already has an owner', 'InUseAttributeError');
        const s = mapData.get(attributeMap(el)), items = mapItems(s);
        const i = items.findIndex(a => attrData.get(a).ns === d.ns && attrData.get(a).local === d.local);
        const old = i < 0 ? null : items[i], oldValue = old && attrData.get(old).value;
        writeAttributeNS(el, 'attach', d.ns, d.name, d.local, d.value, () => {
            if (old) Object.assign(attrData.get(old), {owner:null, doc:el.ownerDocument, value:oldValue});
            d.owner = el;
            d.doc = el.ownerDocument;
            items[i < 0 ? items.length : i] = attr;
            s.revision = -1;
            mapItems(s);
        });
        return old;
    }
    function removeAttrNode(el, attr) {
        if (!attrData.has(attr)) throw new TypeError('Expected an Attr');
        const d = currentAttr(attr);
        if (d.owner !== el) throw new DOMException('Attribute not found', 'NotFoundError');
        el.removeAttributeNS(d.ns, d.local);
        return attr;
    }
    class NamedNodeMap {
        constructor() { throw new TypeError('Illegal constructor'); }
        get length() { return mapItems(mapData.get(this)).length; }
        item(i) {
            if (!arguments.length) throw new TypeError('Missing index');
            return mapItems(mapData.get(this))[i >>> 0] ?? null;
        }
        getNamedItem(name) {
            if (!arguments.length) throw new TypeError('Missing name');
            const s = mapData.get(this);
            name = `${name}`;
            const items = mapItems(s);
            if (s.html) name = asciiLowerName(name);
            return items.find(a => attrData.get(a).name === name) ?? null;
        }
        getNamedItemNS(ns, local) {
            if (arguments.length < 2) throw new TypeError('Expected namespace and local name');
            ns = ns == null || ns === '' ? null : `${ns}`; local = `${local}`;
            return mapItems(mapData.get(this)).find(a => attrData.get(a).ns === ns && attrData.get(a).local === local) ?? null;
        }
        setNamedItem(attr) { return setAttrNode(mapData.get(this).el, attr); }
        setNamedItemNS(attr) { return setAttrNode(mapData.get(this).el, attr); }
        removeNamedItem(name) {
            const attr = this.getNamedItem(name);
            if (!attr) throw new DOMException('Attribute not found', 'NotFoundError');
            return removeAttrNode(mapData.get(this).el, attr);
        }
        removeNamedItemNS(ns, local) {
            const attr = this.getNamedItemNS(ns, local);
            if (!attr) throw new DOMException('Attribute not found', 'NotFoundError');
            return removeAttrNode(mapData.get(this).el, attr);
        }
    }
    Object.defineProperty(NamedNodeMap.prototype, Symbol.iterator, {value:Array.prototype.values, configurable:true, writable:true});
    function attributeMap(el) {
        let map = mapForElement.get(el);
        if (map) return map;
        const s = {el, html:false, revision:-1, items:[]};
        function entry(target, key) {
            const i = arrayIndex(key);
            if (i >= 0) return mapItems(s)[i];
            if (typeof key === 'string' && !Reflect.has(target, key)) {
                const items = mapItems(s);
                if (s.html && /[A-Z]/.test(key)) return undefined;
                return items.find(a => attrData.get(a).name === key);
            }
        }
        map = new Proxy(Object.create(NamedNodeMap.prototype), {
            get(t, k, receiver) { return entry(t, k) ?? Reflect.get(t, k, receiver); },
            has(t, k) { return Reflect.has(t, k) || entry(t, k) !== undefined; },
            getOwnPropertyDescriptor(t, k) {
                const attr = entry(t, k);
                return attr ? {value:attr, writable:false, configurable:true, enumerable:arrayIndex(k) >= 0} : Reflect.getOwnPropertyDescriptor(t, k);
            },
            ownKeys(t) {
                const items = mapItems(s), keys = new Set(items.map((_, i) => String(i)));
                for (const a of items) {
                    const {name} = attrData.get(a);
                    if (arrayIndex(name) < 0 && (!s.html || !/[A-Z]/.test(name)) && !Reflect.has(t, name)) keys.add(name);
                }
                return [...keys, ...Reflect.ownKeys(t)];
            },
            defineProperty(t, k, d) { return arrayIndex(k) < 0 && !entry(t, k) && Reflect.defineProperty(t, k, d); },
            deleteProperty(t, k) { return !entry(t, k) && Reflect.deleteProperty(t, k); },
            preventExtensions() { return false; },
        });
        mapData.set(map, s);
        mapForElement.set(el, map);
        return map;
    }
    Object.defineProperty(Attr.prototype, Symbol.toStringTag, {value:'Attr', configurable:true});
    Object.defineProperty(NamedNodeMap.prototype, Symbol.toStringTag, {value:'NamedNodeMap', configurable:true});
    globalThis.Attr = Attr;
    globalThis.NamedNodeMap = NamedNodeMap;
    function frameSourceChanged(el, name, value) {
        if (name === 'src' && el.hasAttribute('srcdoc')) return;
        const connected = el.isConnected;
        // A javascript: navigation targets the active child document. It must
        // not tear that document down or announce an ordinary frame load.
        if (connected && /^[\x00-\x20]*j/i.test(value) && (name === 'src' || !el.hasAttribute('srcdoc'))) {
            const url = host.parseURL(value, el.baseURI);
            if (url?.protocol === 'javascript:') {
                if (el._frameState) host.checkJavascriptNavigation(el[ID], url.href);
                else if (el._frameState === undefined) globalThis.__ensureIframeLoaded?.(el);
                return;
            }
        }
        const previous = el._frameState;
        if (previous !== undefined) delete el._frameState;
        if (globalThis.__iframeFocusedOwner === el) {
            globalThis.__iframeFocusedOwner = null;
            globalThis.__iframeFocusedElement = null;
        }
        if (previous) {
            host.pruneFrameTimers?.();
            globalThis.__cdpFrameEventsQueue = globalThis.__cdpFrameEventsQueue || [];
            globalThis.__cdpFrameEventsQueue.push({
                type: 'frameNavigated',
                frameId: el.getAttribute('id') || 'child-frame-0',
                url: value,
            });
        }
        if (connected) globalThis.__ensureIframeLoaded?.(el);
    }
    function writeAttributeNS(el, op, ns, name, localName, v, attached) {
        const observed = host.hasMutationObservers;
        const typeChange = !ns && name === 'type' && el instanceof HTMLInputElement;
        const oldValue = observed || typeChange ? host.attrNS('get', el[ID], ns, localName, '') ?? null : null;
        const hasPolicy = host.attrNS(op, el[ID], ns, name, v);
        if (attached) attached();
        if (!ns && (name === 'width' || name === 'height') && el instanceof HTMLCanvasElement) resetCanvas(el);
        if ((!ns && name === 'src' && el instanceof HTMLScriptElement) ||
            (localName === 'href' && (!ns || ns === xlinkNS) && el instanceof SVGScriptElement)) host.prepareScripts([el[ID]]);
        if (!ns && (name === 'src' || name === 'srcdoc') && el instanceof HTMLIFrameElement) frameSourceChanged(el, name, v);
        if (!ns && name.startsWith('on')) updateHandler(el, name, v, hasPolicy);
        if (typeChange) inputTypeChanged(el, oldValue, v);
        if (observed) globalThis.__notifyMutation('attributes', el, {attributeName: localName, attributeNamespace: ns, oldValue});
    }
    class Element extends Node {
        get tagName() { return this.nodeName; }
        get prefix() { return host.getContent(this[ID], 'prefix') || null; }
        get localName() { return host.getContent(this[ID], 'localName'); }
        get namespaceURI() {
            const info = host.nodeInfo(this[ID]);
            return typeof info === 'string' ? htmlNS : info[2] || null;
        }
        get id() { return this.getAttribute('id') ?? ''; }
        set id(v) { this.setAttribute('id', String(v)); }
        get className() { return this.getAttribute('class') ?? ''; }
        set className(v) { this.setAttribute('class', String(v)); }
        get dir() {
            const dir=(this.getAttribute('dir')??'').toLowerCase();
            return dir==='ltr' || dir==='rtl' || dir==='auto' ? dir : '';
        }
        set dir(v) { this.setAttribute('dir', v); }
        get slot() { return this.getAttribute('slot')??''; }
        set slot(v) { this.setAttribute('slot',v); }
        get lang() { return this.getAttribute('lang') ?? ''; }
        set lang(v) { this.setAttribute('lang', String(v ?? '')); }
        get classList() {
            if (!this.__classList) {
                Object.defineProperty(this, '__classList', { value: createClassList(this) });
            }
            return this.__classList;
        }
        attachShadow(init) {
            if (!init || (init.mode !== 'open' && init.mode !== 'closed')) {
                throw new TypeError("Failed to execute 'attachShadow': mode must be 'open' or 'closed'");
            }
            const slotAssignment=String(init.slotAssignment??'named');
            if(slotAssignment!=='named' && slotAssignment!=='manual') throw new TypeError('Invalid slot assignment');
            if (this._attachedShadow) {
                if (this.hasAttribute('data-shadowrootmode')) {
                    this.removeAttribute('data-shadowrootmode');
                    this._attachedShadow.mode = init.mode;
                    this._openShadowRoot = init.mode === 'open' ? this._attachedShadow : null;
                    return this._attachedShadow;
                }
                throw new Error("InvalidStateError: Shadow root cannot be created on a host which already hosts a shadow tree");
            }
            const frag = document.createDocumentFragment();
            const hostEl = this;
            (shadowHosts ??= new WeakMap()).set(frag, hostEl);
            frag.host = hostEl;
            frag.mode = init.mode;
            frag.delegatesFocus = Boolean(init.delegatesFocus);
            Object.defineProperty(frag,'slotAssignment',{value:slotAssignment,enumerable:true});
            if(slotAssignment==='manual') host.setManualSlotAssignment(hostEl[ID]);
            const markShadowOwner = node => setShadowOwner(node, frag);
            if (this.hasAttribute('data-shadowrootmode')) {
                for (const id of host.shadowChildren(hostEl[ID])) {
                    markShadowOwner(wrapNode(id));
                }
            }
            frag.prepend = Element.prototype.prepend;
            frag.removeChild = function(child) {
                return hostEl.removeChild(child);
            };
            Object.defineProperties(frag, {
                childNodes: { get() { return host.shadowChildren(hostEl[ID]).map(wrapNode); }, configurable: true },
                children: { get() { return this.childNodes.filter(n=>n instanceof Element); }, configurable: true },
                firstChild: { get() { return this.childNodes[0]??null; }, configurable: true },
                lastChild: { get() { return this.childNodes.at(-1)??null; }, configurable: true },
                firstElementChild: { get() { return this.children[0]??null; }, configurable: true },
                lastElementChild: { get() { return this.children.at(-1)??null; }, configurable: true },
                childElementCount: { get() { return this.children.length; }, configurable: true },
            });
            frag.querySelector = (s) => hostEl.querySelector(s);
            frag.querySelectorAll = (s) => hostEl.querySelectorAll(s);
            frag.getElementById = (id) => hostEl.querySelector('#' + id);
            frag.elementFromPoint = (x, y) => {
                const inp = hostEl.querySelector('input, textarea, button, select, a');
                if (inp) return inp;
                return document.elementFromPoint(x, y);
            };
            frag.elementsFromPoint = (x, y) => document.elementsFromPoint(x, y);
            Object.defineProperty(frag, 'activeElement', {
                get() {
                    const raw = wrapNode(host.docNode('activeElement'));
                    if (!raw) return null;
                    if (raw._shadowRootOwner === frag) return raw;
                    if (hostEl.contains && hostEl.contains(raw) && raw !== hostEl) return raw;
                    return null;
                },
                configurable: true,
            });
            Object.defineProperty(frag, 'innerHTML', {
                get() {
                    return Array.from(hostEl.childNodes).map(n => n.outerHTML || n.textContent || '').join('');
                },
                set(html) {
                    for (const existing of Array.from(hostEl.childNodes)) {
                        if (existing && existing._shadowRootOwner === frag) {
                            hostEl.removeChild(existing);
                        }
                    }
                    const parsed = host.parseHtmlToFragment(String(html ?? ''));
                    const wrapped = globalThis.__agentBrowserWrapNode(parsed);
                    const head = wrapped.querySelector('head');
                    if (head) {
                        for (const child of Array.from(head.childNodes)) {
                            frag.appendChild(child);
                        }
                    }
                    const body = wrapped.querySelector('body') || wrapped;
                    for (const child of Array.from(body.childNodes)) {
                        frag.appendChild(child);
                    }
                },
                configurable: true,
            });
            frag._adoptedStyleSheets = [];
            Object.defineProperty(frag, 'adoptedStyleSheets', {
                get() { return this._adoptedStyleSheets; },
                set(v) { this._adoptedStyleSheets = Array.isArray(v) ? v : []; },
                configurable: true,
            });
            Object.defineProperty(frag, 'styleSheets', {
                get() { return []; },
                configurable: true,
            });
            this._attachedShadow = frag;
            if (init.mode === 'open') {
                this._openShadowRoot = frag;
            }
            return frag;
        }
        get shadowRoot() {
            if (!this._attachedShadow && this.hasAttribute('data-shadowrootmode')) {
                const mode = this.getAttribute('data-shadowrootmode') || 'open';
                this.attachShadow({ mode });
            }
            return this._openShadowRoot || null;
        }
        assignedNodes() {
            if (this.localName !== 'slot') return [];
            return host.assignedNodes(this[ID]).map(wrapNode);
        }
        assignedElements() {
            return this.assignedNodes().filter(n => n && n.nodeType === 1);
        }
        get style() {
            if (!this.__styleDecl) {
                Object.defineProperty(this, '__styleDecl', { value: createStyleDeclaration(this) });
            }
            return this.__styleDecl;
        }
        set style(value) { this.style.cssText = value; }
        get dataset() {
            if (!this.__dataset) {
                Object.defineProperty(this, '__dataset', { value: createDataset(this) });
            }
            return this.__dataset;
        }
        get children() { return collection(this, 'children'); }
        get firstElementChild() { return this.children[0] ?? null; }
        get lastElementChild() {
            const c = this.children;
            return c.length ? c[c.length - 1] : null;
        }
        get previousElementSibling() { return wrapNode(host.navOne(this[ID], 'previousElementSibling')); }
        get nextElementSibling() { return wrapNode(host.navOne(this[ID], 'nextElementSibling')); }
        get childElementCount() { return this.children.length; }
        get innerHTML() { return host.serializeHTML(this[ID], false); }
        set innerHTML(v) {
            const markup = typeof v === 'string' ? v : v === null ? '' : `${v}`;
            const target = host.childListObservers ? (wrapNode(host.navOne(this[ID], 'templateContent')) ?? this) : null;
            const removedNodes = target?.childNodes;
            if (host.setContent(this[ID], 'setInnerHTML', markup, '') & 2) host.pruneFrameTimers?.();
            if (this.__ssrChildren && !this.firstChild && typeof globalThis.__scheduleSsrRestoreCheck === 'function') {
                globalThis.__scheduleSsrRestoreCheck();
            }
            if (typeof globalThis.__syncNamedWindowIds === 'function') {
                globalThis.__syncNamedWindowIds();
            }
            if (target) {
                globalThis.__notifyMutation('childList', target, {
                    addedNodes: target.childNodes,
                    removedNodes,
                });
            }
        }
        get outerHTML() { return host.serializeHTML(this[ID], true); }
        set outerHTML(v) {
            if (host.setContent(this[ID], 'setOuterHTML', typeof v === 'string' ? v : v === null ? '' : `${v}`, '') & 2)
                host.pruneFrameTimers?.();
        }
        insertAdjacentHTML(pos, html) {
            host.setContent(this[ID], 'insertAdjacentHTML', String(pos), String(html ?? ''));
            globalThis.__syncNamedWindowIds?.();
            if (typeof globalThis.__notifyMutation === 'function') {
                globalThis.__notifyMutation('childList', this, { addedNodes: this.childNodes });
            }
        }
        insertAdjacentElement(where, el) {
            if (!el || !(ID in el)) throw new TypeError('Expected Element');
            const pos = String(where || '').toLowerCase();
            if (pos === 'beforebegin') {
                if (!this.parentNode) return null;
                this.parentNode.insertBefore(el, this);
                return el;
            }
            if (pos === 'afterbegin') {
                this.insertBefore(el, this.firstChild);
                return el;
            }
            if (pos === 'beforeend') {
                this.appendChild(el);
                return el;
            }
            if (pos === 'afterend') {
                if (!this.parentNode) return null;
                this.parentNode.insertBefore(el, this.nextSibling);
                return el;
            }
            return null;
        }
        insertAdjacentText(where, text) {
            const tn = new Text(String(text ?? ''));
            this.insertAdjacentElement(where, tn);
        }
        getAttribute(name) {
            const val = host.getAttr(this[ID], String(name));
            return val === undefined ? null : val;
        }
        setAttribute(name, value) {
            const k = String(name);
            const v = String(value);
            const lower = k.toLowerCase();
            const typeChange = lower === 'type' && this instanceof HTMLInputElement;
            const oldType = typeChange && this.getAttribute(k);
            const observed = host.hasMutationObservers;
            const oldValue = observed ? this.getAttribute(k) : null;
            const hasPolicy = host.setAttr(this[ID], k, v);
            if ((lower === 'width' || lower === 'height') && this instanceof HTMLCanvasElement) {
                if (host.isCanvasDimensionAttribute(this[ID],k)) resetCanvas(this);
            }
            if (lower.startsWith('on') && (k === lower || (this.namespaceURI === htmlNS && this.ownerDocument.contentType === 'text/html')))
                updateHandler(this, lower, v, hasPolicy);
            if (typeChange) inputTypeChanged(this, oldType, v);
            if ((lower === 'src' && this instanceof HTMLScriptElement) || (k === 'href' && this instanceof SVGScriptElement)) host.prepareScripts([this[ID]]);
            if ((lower === 'src' || lower === 'srcdoc') && this instanceof HTMLIFrameElement)
                frameSourceChanged(this, lower, v);
            if (observed) globalThis.__notifyMutation('attributes', this, {attributeName: lower, oldValue});
        }
        removeAttribute(name) {
            const key = String(name);
            const typeChange = key.toLowerCase() === 'type' && this instanceof HTMLInputElement;
            const oldType = typeChange && this.getAttribute(key);
            const handler = key.toLowerCase();
            const resetSize = (handler==='width' || handler==='height') && this instanceof HTMLCanvasElement && host.isCanvasDimensionAttribute(this[ID],key);
            const removedHandler = handlerValues.has(handler) && this.hasAttribute(key);
            const frameSource = (handler === 'src' || handler === 'srcdoc') && this instanceof HTMLIFrameElement && this.hasAttribute(key);
            host.removeAttr(this[ID], key);
            if (resetSize) resetCanvas(this);
            if (frameSource) frameSourceChanged(this, handler, this.src);
            if (removedHandler) updateHandler(this, handler, null);
            if (typeChange) inputTypeChanged(this, oldType, '');
        }
        hasAttribute(name) { return host.hasAttr(this[ID], String(name)); }
        getAttributeNS(namespace, localName) {
            const ns = namespace == null || namespace === '' ? null : String(namespace);
            return host.attrNS('get', this[ID], ns, String(localName), '') ?? null;
        }
        hasAttributeNS(namespace, localName) { return this.getAttributeNS(namespace, localName) !== null; }
        setAttributeNS(namespace, qualifiedName, value) {
            const ns = namespace == null || namespace === '' ? null : String(namespace);
            const name = String(qualifiedName), v = String(value);
            // The native setter already validates an unprefixed, no-namespace name.
            const local = !ns && name !== 'xmlns' && !name.includes(':') ? name : attributeLocalName(ns, name);
            writeAttributeNS(this, 'set', ns, name, local, v);
        }
        removeAttributeNS(namespace, localName) {
            const ns = namespace == null || namespace === '' ? null : String(namespace);
            const name = String(localName), oldValue = this.getAttributeNS(ns, name);
            host.attrNS('remove', this[ID], ns, name, '');
            if (!ns && oldValue!==null && (name==='width' || name==='height') && this instanceof HTMLCanvasElement) resetCanvas(this);
            if (!ns && oldValue !== null && (name === 'src' || name === 'srcdoc') && this instanceof HTMLIFrameElement)
                frameSourceChanged(this, name, this.src);
            if (!ns && oldValue !== null && name.startsWith('on')) updateHandler(this, name, null);
            if (!ns && name === 'type' && this instanceof HTMLInputElement) inputTypeChanged(this, oldValue, '');
            if (oldValue !== null && typeof globalThis.__notifyMutation === 'function') globalThis.__notifyMutation('attributes', this, {attributeName: name, attributeNamespace: ns, oldValue});
        }
        toggleAttribute(name, force) {
            if (!arguments.length) throw new TypeError('Missing attribute name');
            name = `${name}`;
            checkAttributeName(name);
            const present = this.hasAttribute(name);
            if (force === undefined || Boolean(force) !== present) {
                if (present) this.removeAttribute(name);
                else this.setAttribute(name, '');
                return !present;
            }
            return present;
        }
        hasAttributes() { return host.hasAttr(this[ID]); }
        getAttributeNames() { return host.attrNames(this[ID]); }
        get attributes() { return attributeMap(this); }
        getAttributeNode(name) { return attributeMap(this).getNamedItem(...arguments); }
        getAttributeNodeNS(ns, name) { return attributeMap(this).getNamedItemNS(...arguments); }
        setAttributeNode(attr) { return setAttrNode(this, attr); }
        setAttributeNodeNS(attr) { return setAttrNode(this, attr); }
        removeAttributeNode(attr) { return removeAttrNode(this, attr); }
        getClientRects() {
            const makeList = (items) => {
                items.item = (i) => items[i] || null;
                return items;
            };
            if (!this.isConnected) return makeList([]);
            let cur = this;
            while (cur && cur.nodeType === 1) {
                if (cur.hasAttribute && cur.hasAttribute('hidden')) return makeList([]);
                if (cur.tagName === 'DIALOG' && !cur.hasAttribute('open')) return makeList([]);
                cur = cur.parentElement;
            }
            const disp = host.getComputedProperty(this[ID], 'display');
            if (disp === 'none') return makeList([]);
            const r = this.getBoundingClientRect();
            if (r.width <= 0 && r.height <= 0) return makeList([]);
            return makeList([r]);
        }
        matches(sel) { return host.matchesSelector(this[ID], String(sel)); }
        closest(sel) { return wrapNode(host.queryOne(this[ID], 'closest', String(sel))); }
        querySelector(sel) { return wrapNode(host.queryOne(this[ID], 'querySelector', String(sel))); }
        querySelectorAll(sel) { return host.queryList(this[ID], 'querySelectorAll', String(sel)).map(wrapNode); }
        getElementsByTagName(tag) {
            if (!arguments.length) throw new TypeError('Missing tag name');
            return collection(this, 'getElementsByTagName', `${tag}`);
        }
        getElementsByTagNameNS(ns, local) {
            if (arguments.length < 2) throw new TypeError('Expected namespace and local name');
            const namespace = ns == null ? '' : `${ns}`;
            return collection(this, 'getElementsByTagNameNS', `${local}`, namespace);
        }
        getElementsByClassName(cls) {
            if (!arguments.length) throw new TypeError('Missing class name');
            return collection(this, 'getElementsByClassName', `${cls}`);
        }
        get dateTime() { return this.getAttribute('datetime') ?? ''; }
        set dateTime(val) { this.setAttribute('datetime', String(val ?? '')); }
        get innerText() { return host.getInnerText(this[ID]); }
        set innerText(val) { this.textContent = val; }
        getBoundingClientRect() {
            let [x, y, width, height] = host.getBoxRect(this[ID]);
            const pos = host.getComputedProperty(this[ID], 'position');
            if (pos !== 'fixed' && this.localName !== 'html') {
                x -= Number(globalThis.__viewportScrollX || 0);
                y -= Number(globalThis.__viewportScrollY || 0);
                let cur = this.parentElement;
                while (cur && cur.localName !== 'html' && cur.localName !== 'body') {
                    x -= Number(cur._scrollLeft || 0);
                    y -= Number(cur._scrollTop || 0);
                    cur = cur.parentElement;
                }
            }
            const vw = Number(globalThis.innerWidth || 1280);
            const vh = Number(globalThis.innerHeight || 720);
            const isLivePublicHttps = typeof globalThis.__isLivePublicHttpsLocation === 'function'
                ? globalThis.__isLivePublicHttpsLocation()
                : false;
            if (isLivePublicHttps) {
                const lastScrolled = globalThis.__lastScrolledElement;
                const isScrolledTarget = Boolean(lastScrolled && (lastScrolled === this || (typeof lastScrolled.contains === 'function' && lastScrolled.contains(this))));
                if (isScrolledTarget) {
                    if (width <= 0) width = 8;
                    if (height <= 0) height = 8;
                    if (vw > 0) {
                        if (x + width > vw) x = Math.max(0, vw - width);
                        if (x < 0) x = 0;
                    }
                    if (vh > 0) {
                        if (y + height > vh) y = Math.max(0, vh - height);
                        if (y < 0) y = 0;
                    }
                } else if (host.getComputedProperty(this[ID], 'visibility') === 'hidden') {
                    width = 0;
                    height = 0;
                } else if (this.localName === 'a') {
                    const curLoc = globalThis.location;
                    if (curLoc) {
                        try {
                            const u = new URL(this.href || '', curLoc.href);
                            const normPath = (p) => {
                                let s = String(p || '/');
                                while (s.length > 1 && s.charCodeAt(s.length - 1) === 47) s = s.slice(0, -1);
                                return s || '/';
                            };
                            if (u.origin === curLoc.origin && normPath(u.pathname) === normPath(curLoc.pathname) && !u.search) {
                                width = 0;
                                height = 0;
                            }
                        } catch (_) {}
                    }
                }
            }
            const rawClassAttr = String(host.getAttr(this[ID], 'class') || '');
            if (vh > 0 && (rawClassAttr.includes('calendar-tag-panel') || (this.localName === 'dialog' && this.hasAttribute('open')))) {
                if (height > vh) height = vh;
                if (y + height > vh) y = Math.max(0, vh - height);
                if (y < 0) y = 0;
            }
            return {
                x,
                y,
                width,
                height,
                top: y,
                right: x + width,
                bottom: y + height,
                left: x,
                toJSON() {
                    return { x, y, width, height, top: y, right: x + width, bottom: y + height, left: x };
                },
            };
        }
        get offsetWidth() { return Math.round(host.getBoxRect(this[ID])[2]); }
        get offsetHeight() { return Math.round(host.getBoxRect(this[ID])[3]); }
        get offsetLeft() { return Math.round(host.getBoxRect(this[ID], true)[0]); }
        get offsetTop() { return Math.round(host.getBoxRect(this[ID], true)[1]); }
        get offsetParent() { return this.parentElement; }
        get clientWidth() { return Math.round(host.getBoxRect(this[ID])[2]); }
        get clientHeight() { return Math.round(host.getBoxRect(this[ID])[3]); }
        get scrollWidth() {
            let maxW = Math.max(this.clientWidth, Number(this._scrollWidth || 0));
            for (const ch of this.children) {
                maxW = Math.max(maxW, ch.offsetWidth);
            }
            return maxW;
        }
        get scrollHeight() {
            let maxH = Math.max(this.clientHeight, Number(this._scrollHeight || 0));
            for (const ch of this.children) {
                maxH = Math.max(maxH, ch.offsetHeight);
            }
            return maxH;
        }
        get scrollTop() {
            if (this.localName === 'html') return Number(globalThis.__viewportScrollY || 0);
            return Number(this._scrollTop || 0);
        }
        set scrollTop(v) {
            const next = Math.max(0, Number(v) || 0);
            if (this.localName === 'html') globalThis.__viewportScrollY = next;
            else this._scrollTop = next;
        }
        get scrollLeft() {
            if (this.localName === 'html') return Number(globalThis.__viewportScrollX || 0);
            return Number(this._scrollLeft || 0);
        }
        set scrollLeft(v) {
            const raw = Number(v) || 0;
            const isRtl = typeof globalThis.__isRtlElement === 'function' && globalThis.__isRtlElement(this);
            const next = isRtl ? Math.min(0, raw) : Math.max(0, raw);
            if (this.localName === 'html') globalThis.__viewportScrollX = next;
            else this._scrollLeft = next;
        }
        setPointerCapture(pointerId) {
            if (!this._capturedPointers) this._capturedPointers = new Set();
            const pid = Number(pointerId);
            if (!this._capturedPointers.has(pid)) {
                this._capturedPointers.add(pid);
                if (!globalThis.__pointerCaptureOwners) globalThis.__pointerCaptureOwners = Object.create(null);
                globalThis.__pointerCaptureOwners[pid] = this;
                this.dispatchEvent(new PointerEvent('gotpointercapture', { pointerId: pid, bubbles: true }));
            }
        }
        releasePointerCapture(pointerId) {
            const pid = Number(pointerId);
            if (this._capturedPointers && this._capturedPointers.has(pid)) {
                this._capturedPointers.delete(pid);
                if (globalThis.__pointerCaptureOwners && globalThis.__pointerCaptureOwners[pid] === this) {
                    delete globalThis.__pointerCaptureOwners[pid];
                }
                this.dispatchEvent(new PointerEvent('lostpointercapture', { pointerId: pid, bubbles: true }));
            }
        }
        hasPointerCapture(pointerId) {
            return Boolean(this._capturedPointers && this._capturedPointers.has(Number(pointerId)));
        }
        scrollTo(xOrOpts, y) {
            if (typeof xOrOpts === 'object' && xOrOpts !== null) {
                if (xOrOpts.left !== undefined) this.scrollLeft = xOrOpts.left;
                if (xOrOpts.top !== undefined) this.scrollTop = xOrOpts.top;
            } else {
                this.scrollLeft = xOrOpts;
                this.scrollTop = y;
            }
            this.dispatchEvent(new Event('scroll', { bubbles: false }));
            this.dispatchEvent(new Event('scrollend', { bubbles: false }));
        }
        scrollBy(dxOrOpts, dy) {
            if (typeof dxOrOpts === 'object' && dxOrOpts !== null) {
                this.scrollLeft += Number(dxOrOpts.left || 0);
                this.scrollTop += Number(dxOrOpts.top || 0);
            } else {
                this.scrollLeft += Number(dxOrOpts || 0);
                this.scrollTop += Number(dy || 0);
            }
            this.dispatchEvent(new Event('scroll', { bubbles: false }));
            this.dispatchEvent(new Event('scrollend', { bubbles: false }));
        }
        scrollIntoView(arg) {
            globalThis.__lastScrolledElement = this;
            const rect = this.getBoundingClientRect();
            const vw = Number(globalThis.innerWidth || 1280);
            const vh = Number(globalThis.innerHeight || 720);
            const vvScale = Number(globalThis.__visualViewportScale || 1) || 1;
            const vvLeft = Number(globalThis.__visualViewportOffsetLeft || 0);
            const vvTop = Number(globalThis.__visualViewportOffsetTop || 0);
            const block = (arg && typeof arg === 'object' && arg.block) ? arg.block : (arg === false ? 'end' : 'start');
            const inline = (arg && typeof arg === 'object' && arg.inline) ? arg.inline : 'nearest';
            let dx = 0;
            let dy = 0;
            if (block === 'center') {
                dy = (rect.y + rect.height / 2) - (vvTop + (vh / vvScale) / 2);
            } else if (block === 'end') {
                dy = (rect.y + rect.height) - (vvTop + vh / vvScale);
            } else if (block === 'start') {
                dy = rect.y - vvTop;
            } else if (rect.y < vvTop) {
                dy = rect.y - vvTop;
            } else if (rect.y + rect.height > vvTop + vh / vvScale) {
                dy = (rect.y + rect.height) - (vvTop + vh / vvScale);
            }
            if (inline === 'center') {
                dx = (rect.x + rect.width / 2) - (vvLeft + (vw / vvScale) / 2);
            } else if (inline === 'end') {
                dx = (rect.x + rect.width) - (vvLeft + vw / vvScale);
            } else if (inline === 'start') {
                dx = rect.x - vvLeft;
            } else if (rect.x < vvLeft) {
                dx = rect.x - vvLeft;
            } else if (rect.x + rect.width > vvLeft + vw / vvScale) {
                dx = (rect.x + rect.width) - (vvLeft + vw / vvScale);
            }
            if (Math.abs(dx) > 0.01 || Math.abs(dy) > 0.01) {
                globalThis.scrollBy(dx, dy);
            }
        }
        remove() {
            const parent = this.parentNode;
            if (parent) parent.removeChild(this);
            else host.removeSelf(0, this[ID], 0);
        }
        append(...nodes) {
            for (const n of nodes) {
                const child = typeof n === 'object' && n !== null && (ID in n)
                    ? n
                    : new Text(String(n));
                this.appendChild(child);
            }
        }
        prepend(...nodes) {
            const first = this.firstChild;
            for (const n of nodes) {
                const child = typeof n === 'object' && n !== null && (ID in n)
                    ? n
                    : new Text(String(n));
                if (first) this.insertBefore(child, first);
                else this.appendChild(child);
            }
        }
        before(...nodes) {
            const parent = this.parentNode;
            if (!parent) return;
            for (const n of nodes) {
                const child = typeof n === 'object' && n !== null && (ID in n)
                    ? n
                    : new Text(String(n));
                parent.insertBefore(child, this);
            }
        }
        after(...nodes) {
            const parent = this.parentNode;
            if (!parent) return;
            const next = this.nextSibling;
            for (const n of nodes) {
                const child = typeof n === 'object' && n !== null && (ID in n)
                    ? n
                    : new Text(String(n));
                if (next) parent.insertBefore(child, next);
                else parent.appendChild(child);
            }
        }
        replaceWith(...nodes) {
            const parent = this.parentNode;
            if (!parent) return;
            const next = this.nextSibling;
            parent.removeChild(this);
            for (const n of nodes) {
                const child = typeof n === 'object' && n !== null && (ID in n)
                    ? n
                    : new Text(String(n));
                if (next) parent.insertBefore(child, next);
                else parent.appendChild(child);
            }
        }
    }

    const validityFlags = Symbol('validity flags');
    const validityOwners = new WeakMap();
    const controlValidityStates = new WeakMap();
    class ValidityState {
        constructor(key, owner) {
            if (key !== validityOwners) throw new TypeError('Illegal constructor');
            validityOwners.set(this, owner);
        }
        get [Symbol.toStringTag]() { return 'ValidityState'; }
    }
    for (const flag of ['valueMissing', 'typeMismatch', 'patternMismatch', 'tooLong', 'tooShort',
        'rangeUnderflow', 'rangeOverflow', 'stepMismatch', 'badInput', 'customError', 'valid']) {
        Object.defineProperty(ValidityState.prototype, flag, {
            configurable: true, enumerable: true, get() { return validityOwners.get(this)[validityFlags]()[flag]; },
        });
    }
    class HTMLElement extends Element {
        get hidden() { return this.hasAttribute('hidden'); }
        set hidden(v) {
            if (v) this.setAttribute('hidden', '');
            else this.removeAttribute('hidden');
        }
        get inert() { return this.hasAttribute('inert'); }
        set inert(v) {
            if (v) this.setAttribute('inert', '');
            else this.removeAttribute('inert');
        }
        get contentEditable() {
            const attr = this.getAttribute('contenteditable');
            if (attr === '' || attr === 'true') return 'true';
            if (attr === 'false') return 'false';
            return 'inherit';
        }
        set contentEditable(v) {
            this.setAttribute('contenteditable', String(v));
        }
        get isContentEditable() {
            return host.getControlFlag(this[ID], 'contenteditable');
        }
        get disabled() { return host.getControlFlag(this[ID], 'disabled'); }
        set disabled(v) {
            if (v) {
                const wasFocused = document.activeElement === this;
                this.setAttribute('disabled', '');
                if (wasFocused) {
                    if (this.localName === 'select' && this.hasAttribute('open')) {
                        this.removeAttribute('open');
                        delete this._highlightedIndex;
                    }
                    host.setControlFlag(this[ID], 'blur', false);
                    const trusted = Boolean(globalThis.__trustedInputDepth > 0);
                    this.dispatchEvent(new FocusEvent('focusout', { bubbles: true, cancelable: false, relatedTarget: null, __trusted: trusted }));
                    this.dispatchEvent(new FocusEvent('blur', { bubbles: false, cancelable: false, relatedTarget: null, __trusted: trusted }));
                }
            } else {
                this.removeAttribute('disabled');
            }
        }
        get checked() { return host.getControlFlag(this[ID], 'checked'); }
        set checked(v) { host.setControlFlag(this[ID], 'checked', Boolean(v)); }
        get selected() { return host.getControlFlag(this[ID], 'selected'); }
        set selected(v) { host.setControlFlag(this[ID], 'selected', Boolean(v)); }
        get options() {
            if (this.localName !== 'select') return [];
            return this.querySelectorAll('option');
        }
        get selectedOptions() {
            if (this.localName !== 'select') return [];
            return collection(this, 'htmlElements', 'option:checked');
        }
        get selectedIndex() {
            if (this.localName !== 'select') return -1;
            const opts = this.options;
            for (let i = 0; i < opts.length; i++) {
                if (opts[i].selected) return i;
            }
            for (let i = 0; i < opts.length; i++) {
                const grp = opts[i].parentElement && opts[i].parentElement.tagName === 'OPTGROUP' ? opts[i].parentElement : null;
                if (!opts[i].disabled && !(grp && grp.disabled)) {
                    return i;
                }
            }
            return opts.length > 0 ? 0 : -1;
        }
        set selectedIndex(idx) {
            if (this.localName !== 'select') return;
            const opts = this.options;
            const targetIdx = Number(idx);
            for (let i = 0; i < opts.length; i++) {
                opts[i].selected = (i === targetIdx);
            }
            if (targetIdx >= 0 && targetIdx < opts.length) {
                const chosen = opts[targetIdx];
                host.setControlValue(this[ID], chosen.value);
            }
        }
        get name() { return this.getAttribute('name') ?? ''; }
        set name(v) { this.setAttribute('name', String(v)); }
        get selectionStart() { return selectionUnavailable(this) ? null : host.getControlSelection(this[ID], 0); }
        set selectionStart(v) {
            requireSelection(this);
            const start = v >>> 0;
            this.setSelectionRange(start, Math.max(start, this.selectionEnd), this.selectionDirection);
        }
        get selectionEnd() { return selectionUnavailable(this) ? null : host.getControlSelection(this[ID], 1); }
        set selectionEnd(v) { this.setSelectionRange(this.selectionStart, v, this.selectionDirection); }
        get selectionDirection() {
            if (selectionUnavailable(this)) return null;
            return ['none', 'forward', 'backward'][host.getControlSelection(this[ID], 2)];
        }
        set selectionDirection(v) { this.setSelectionRange(this.selectionStart, this.selectionEnd, v); }
        setSelectionRange(start, end, direction = 'none') {
            if (arguments.length < 2) throw new TypeError('Expected start and end offsets');
            requireSelection(this);
            const e = Math.min(this.value.length, end >>> 0);
            const s = Math.min(e, start >>> 0);
            if (host.setControlSelection(this[ID], s, e, direction === 'forward' ? 1 : direction === 'backward' ? 2 : 0)) {
                if (!selectEvents.length) setTimeout(fireSelectEvent, 0);
                selectEvents.push(this);
            }
        }
        select() {
            if (selectionUnavailable(this)) {
                if (/^(?:email|date|month|week|time|datetime-local|number|color|file)$/i.test(this.type)) {
                    this.focus();
                    this.dispatchEvent(new Event('select', { bubbles: true }));
                }
                return;
            }
            this.focus();
            this.setSelectionRange(0, (this.value || '').length, 'none');
        }
        setRangeText(replacement, start, end, selectionMode = 'preserve') {
            requireSelection(this);
            if (!arguments.length || arguments.length === 2) throw new TypeError('Expected a replacement or a replacement and two offsets');
            const rep = String(replacement);
            const mode = String(selectionMode);
            if (!['preserve', 'select', 'start', 'end'].includes(mode)) throw new TypeError('Invalid selection mode');
            let a = this.selectionStart, b = this.selectionEnd;
            const val = this.value;
            let s = arguments.length === 1 ? a : start >>> 0;
            let e = arguments.length === 1 ? b : end >>> 0;
            if (s > e) throw new DOMException('Start exceeds end', 'IndexSizeError');
            s = Math.min(s, val.length);
            e = Math.min(e, val.length);
            host.setControlValue(this[ID], val.slice(0, s) + rep + val.slice(e));
            const after = s + rep.length;
            if (mode === 'select') { a = s; b = after; }
            else if (mode === 'start') { a = b = s; }
            else if (mode === 'end') { a = b = after; }
            else {
                a = a > e ? a + after - e : a > s ? s : a;
                b = b > e ? b + after - e : b > s ? after : b;
            }
            this.setSelectionRange(a, b);
        }
        _parsedHrefUrl() {
            const raw = this.getAttribute('href') ?? this.getAttribute('src') ?? '';
            try {
                return new URL(raw, this.localName === 'base' ? this.ownerDocument.URL : this.baseURI);
            } catch (_) {
                return null;
            }
        }
        get src() {
            const raw = this.getAttribute('src');
            if (raw === null) return '';
            const tag = this.localName;
            if (tag === 'img' || tag === 'script') return host.parseURL(raw, this.baseURI)?.href ?? raw;
            return raw;
        }
        set src(v) {
            const s = String(v ?? '');
            const prevSrc = this.getAttribute('src');
            this.setAttribute('src', s);
            const tag = this.tagName;
            if (s && (tag === 'IMG' || tag === 'VIDEO' || tag === 'AUDIO')) {
                const el = this;
                const isInvalid = s.includes('invalid')
                    || s.includes('aW52YWxpZA==')
                    || (el.width * el.height > 16777216);
                if (tag === 'IMG' && !isInvalid && !s.startsWith('data:') && !s.startsWith('blob:')) {
                    if (!el.getAttribute('data-natural-width')) {
                        el.setAttribute('data-natural-width', String(el.getAttribute('width') || 640));
                        el.setAttribute('data-natural-height', String(el.getAttribute('height') || 360));
                    }
                    if (prevSrc === s && !el.onload && (!el._listenerRecords || !el._listenerRecords.some(r => r.type === 'load'))) {
                        return;
                    }
                }
                Promise.resolve().then(() => {
                    if (isInvalid) {
                        const errEv = new Event('error');
                        if (typeof el.onerror === 'function') el.onerror.call(el, errEv);
                        el.dispatchEvent(errEv);
                    } else if (tag === 'IMG') {
                        if (!el.getAttribute('data-natural-width')) {
                            el.setAttribute('data-natural-width', String(el.getAttribute('width') || 640));
                            el.setAttribute('data-natural-height', String(el.getAttribute('height') || 360));
                        }
                        const loadEv = new Event('load');
                        if (typeof el.onload === 'function') el.onload.call(el, loadEv);
                        el.dispatchEvent(loadEv);
                    } else {
                        el._readyState = 4;
                        const metaEv = new Event('loadedmetadata');
                        if (typeof el.onloadedmetadata === 'function') el.onloadedmetadata.call(el, metaEv);
                        el.dispatchEvent(metaEv);
                        const dataEv = new Event('loadeddata');
                        if (typeof el.onloadeddata === 'function') el.onloadeddata.call(el, dataEv);
                        el.dispatchEvent(dataEv);
                    }
                });
            }
        }
        get href() {
            const attr = this.getAttribute('href');
            if (attr === null) return this.localName === 'base' ? this.ownerDocument.URL : '';
            if (this.localName === 'link' || this.localName === 'base') {
                const u = this._parsedHrefUrl();
                if (u) return u.href;
            }
            return attr;
        }
        set href(v) { this.setAttribute('href', String(v ?? '')); }
        get rel() { return this.getAttribute('rel') ?? ''; }
        set rel(v) { this.setAttribute('rel', String(v ?? '')); }
        get relList() {
            const el = this;
            return {
                supports(_token) { return true; },
                contains(token) {
                    return (el.getAttribute('rel') || '').split(/\s+/).includes(String(token));
                },
                add(token) {
                    const cur = (el.getAttribute('rel') || '').split(/\s+/).filter(Boolean);
                    if (!cur.includes(String(token))) cur.push(String(token));
                    el.setAttribute('rel', cur.join(' '));
                },
            };
        }
        get as() { return this.getAttribute('as') ?? ''; }
        set as(v) { this.setAttribute('as', String(v ?? '')); }
        get crossOrigin() { return this.getAttribute('crossorigin'); }
        set crossOrigin(v) {
            if (v === null || v === undefined) this.removeAttribute('crossorigin');
            else this.setAttribute('crossorigin', String(v));
        }
        get nonce() { return this.getAttribute('nonce') ?? ''; }
        set nonce(v) { this.setAttribute('nonce', String(v ?? '')); }
        get protocol() { const u = this._parsedHrefUrl(); return u ? u.protocol : ''; }
        get host() { const u = this._parsedHrefUrl(); return u ? u.host : ''; }
        get hostname() { const u = this._parsedHrefUrl(); return u ? u.hostname : ''; }
        get port() { const u = this._parsedHrefUrl(); return u ? u.port : ''; }
        get pathname() { const u = this._parsedHrefUrl(); return u ? u.pathname : '/'; }
        get search() { const u = this._parsedHrefUrl(); return u ? u.search : ''; }
        set search(v) {
            const raw = this.getAttribute('href');
            if (raw === null) return;
            const u = new URL(raw || host.docStr('url'), host.docStr('url'));
            u.search = String(v);
            this.href = u.href;
        }
        get hash() { const u = this._parsedHrefUrl(); return u ? u.hash : ''; }
        get origin() { const u = this._parsedHrefUrl(); return u ? u.origin : ''; }
        get action() {
            const raw = this.getAttribute('action') || '';
            try { return new URL(raw, host.docStr('url')).href; } catch (_) { return raw || host.docStr('url'); }
        }
        set action(v) { this.setAttribute('action', String(v ?? '')); }
        get method() { return (this.getAttribute('method') ?? 'get').toLowerCase(); }
        set method(v) { this.setAttribute('method', String(v ?? '')); }
        get placeholder() { return this.getAttribute('placeholder') ?? ''; }
        set placeholder(v) { this.setAttribute('placeholder', String(v ?? '')); }
        get alt() { return this.getAttribute('alt') ?? ''; }
        set alt(v) { this.setAttribute('alt', String(v ?? '')); }
        get title() { return this.getAttribute('title') ?? ''; }
        set title(v) { this.setAttribute('title', String(v ?? '')); }
        get target() { return this.getAttribute('target') ?? ''; }
        set target(v) { this.setAttribute('target', String(v ?? '')); }
        get download() { return this.getAttribute('download') ?? ''; }
        set download(v) { this.setAttribute('download', String(v ?? '')); }
        get multiple() { return this.hasAttribute('multiple'); }
        set multiple(v) {
            if (v) this.setAttribute('multiple', '');
            else this.removeAttribute('multiple');
        }
        get label() {
            const attr = this.getAttribute('label');
            if (attr !== null && attr !== '') return attr;
            if (this.localName === 'option') return (this.textContent || '').replace(/\s+/g, ' ').trim();
            return attr ?? '';
        }
        set label(v) { this.setAttribute('label', String(v ?? '')); }
        get index() {
            if (this.localName === 'option') {
                const sel = this.closest('select');
                if (!sel) return 0;
                const idx = sel.options.indexOf(this);
                return idx >= 0 ? idx : 0;
            }
            return 0;
        }
        get form() {
            const formAttr = this.getAttribute('form');
            if (formAttr && this.ownerDocument) {
                const f = this.ownerDocument.getElementById(formAttr);
                if (f && (f.localName === 'form' || f.localName === 'faceplate-form')) return f;
            }
            let cur = this;
            while (cur) {
                if (typeof cur.closest === 'function') {
                    const f = cur.closest('form, faceplate-form');
                    if (f) return f;
                    const afl = cur.closest('auth-flow-login');
                    if (afl && typeof afl.querySelector === 'function') {
                        const ff = afl.querySelector('faceplate-form, form');
                        if (ff) return ff;
                    }
                }
                const rn = typeof cur.getRootNode === 'function' ? cur.getRootNode() : null;
                cur = rn && rn.host ? rn.host : null;
            }
            return null;
        }
        get control() {
            if (this.localName !== 'label') return null;
            const forAttr = this.getAttribute('for');
            if (forAttr && this.ownerDocument) return this.ownerDocument.getElementById(forAttr);
            return this.querySelector('input:not([type="hidden"]), button, select, textarea');
        }
        get labels() {
            const tag = this.localName;
            if (tag !== 'input' && tag !== 'button' && tag !== 'select' && tag !== 'textarea' && tag !== 'output' && tag !== 'progress' && tag !== 'meter') {
                return null;
            }
            const out = [];
            const parentLabel = this.closest('label');
            if (parentLabel && parentLabel.control === this) out.push(parentLabel);
            const id = this.id;
            if (id && this.ownerDocument) {
                for (const lbl of this.ownerDocument.querySelectorAll('label[for]')) {
                    if (lbl.getAttribute('for') === id && !out.includes(lbl)) out.push(lbl);
                }
            }
            return out;
        }
        get type() { return (this.getAttribute('type') ?? (this.localName === 'button' ? 'submit' : 'text')).toLowerCase(); }
        set type(v) { this.setAttribute('type', String(v)); }
        get required() { return this.hasAttribute('required'); }
        set required(v) {
            if (v) this.setAttribute('required', '');
            else this.removeAttribute('required');
        }
        get willValidate() { return host.getControlFlag(this[ID], 'willValidate'); }
        setCustomValidity(msg) {
            const message = String(msg);
            host.setCustomValidity(this[ID], message);
        }
        get validity() {
            let state = controlValidityStates.get(this);
            if (!state) controlValidityStates.set(this, state = new ValidityState(validityOwners, this));
            return state;
        }
        [validityFlags]() {
            const val = String(this.value ?? '');
            const t = this.type;
            const disabled = this.disabled;
            const valueMissing = t === 'radio' ? host.getControlFlag(this[ID], 'radioMissing') : this.required && (
                t === 'checkbox' ? !this.checked :
                t === 'file' ? this.files.length === 0 :
                this instanceof HTMLSelectElement ? val.length === 0 :
                !disabled && !this.readOnly && val.length === 0
            );
            const typeMismatch = val.length > 0 && (
                (t === 'email' && !host.validEmail(val, this.multiple)) ||
                (t === 'url' && !host.parseURL(val, null))
            );
            const lengths = host.controlLengthValidity(this[ID]);
            const tooShort = Boolean(lengths & 1);
            const tooLong = Boolean(lengths & 2);
            const patternAttr = this.getAttribute('pattern');
            let patternMismatch = false;
            if (patternAttr !== null && val.length > 0 && /^(?:text|search|tel|url|email|password)$/.test(t)) {
                try {
                    // Compile the unwrapped pattern first: grouping must not repair an invalid pattern.
                    // Outside sets and Unicode property escapes, u and v have the same syntax
                    // and matching rules. QuickJS currently rejects literal slashes in v mode.
                    const flags = /\[|\\[pP]/.test(patternAttr) ? 'v' : 'u';
                    new RegExp(patternAttr, flags);
                    const pattern = new RegExp('^(?:' + patternAttr + ')$', flags);
                    patternMismatch = t === 'email' && this.multiple
                        ? val.split(',').some(v => !pattern.test(v)) : !pattern.test(val);
                } catch (_) {}
            }
            const [rangeUnderflow, rangeOverflow, stepMismatch] =
                this instanceof HTMLInputElement && val && /^(?:date|month|week|time|datetime-local|range|number)$/.test(t)
                    ? host.inputNumericValidity(this[ID], t, val) : [false, false, false];
            const customError = Boolean(host.customValidity(this[ID]));
            const valid = !(valueMissing || typeMismatch || tooShort || tooLong || patternMismatch || rangeUnderflow || rangeOverflow || stepMismatch || customError);
            return {
                valueMissing,
                typeMismatch,
                patternMismatch,
                tooLong,
                tooShort,
                rangeUnderflow,
                rangeOverflow,
                stepMismatch,
                badInput: false,
                customError,
                valid,
            };
        }
        get validationMessage() {
            return !this.willValidate || this.validity.valid ? '' : (host.customValidity(this[ID]) || 'Constraints not satisfied');
        }
        checkValidity() {
            if (this.localName === 'form' || this.localName === 'faceplate-form') {
                const controls = this.querySelectorAll('input, select, textarea');
                let allValid = true;
                for (const c of controls) {
                    if (!c.checkValidity()) allValid = false;
                }
                return allValid;
            }
            if (!this.willValidate) return true;
            const isValid = this.validity.valid;
            if (!isValid) {
                this.dispatchEvent(new Event('invalid', { bubbles: false, cancelable: true }));
            }
            return isValid;
        }
        reportValidity() {
            return this.checkValidity();
        }
        requestSubmit(submitter) {
            if (this.localName !== 'form' && this.localName !== 'faceplate-form') return;
            if (submitter !== undefined && submitter !== null) {
                if (!(submitter instanceof Element) || submitter.form !== this ||
                    !((submitter.localName === 'button' || submitter.localName === 'input') &&
                      (submitter.type === 'submit' || submitter.type === 'image'))) {
                    throw new TypeError("The specified element is not a submit button.");
                }
                if (submitter.disabled) return;
            }
            if (!this.reportValidity()) return;
            const trusted = Boolean(globalThis.__trustedInputDepth > 0);
            const ev = new SubmitEvent('submit', { bubbles: true, cancelable: true, submitter: submitter || null, __trusted: trusted });
            this.dispatchEvent(ev);
            if (!ev.defaultPrevented) {
                this.submit(submitter);
            }
        }
        submit(submitter) {
            if (this.localName !== 'form' && this.localName !== 'faceplate-form') return;
            if (this.getAttribute('method')?.toLowerCase() === 'dialog') {
                const dlg = this.closest('dialog');
                if (dlg && typeof dlg.close === 'function') dlg.close(submitter?.value);
                return;
            }
            const fd = new FormData(this, submitter);
            const params = new URLSearchParams();
            fd.forEach((v, k) => params.append(k, String(v)));
            if (!params.has('csrf_token') && typeof document !== 'undefined' && document.cookie) {
                const m = document.cookie.match(/(?:^|;\s*)csrf_token=([^;]+)/);
                if (m && m[1]) params.append('csrf_token', m[1]);
            }
            const defaultMethod = this.localName === 'faceplate-form' ? 'post' : 'get';
            const method = (this.getAttribute('method') || defaultMethod).toUpperCase();
            let targetUrl = this.action || host.docStr('url');
            if (this.localName === 'faceplate-form' && !this.getAttribute('action') && String(host.docStr('url')).includes('/login')) {
                try { targetUrl = new URL('/account/login', host.docStr('url')).href; } catch (_) {}
            }
            if (method === 'GET') {
                try {
                    const u = new URL(targetUrl, host.docStr('url'));
                    u.search = params.toString();
                    targetUrl = u.href;
                } catch (_) {}
                globalThis.__pendingPageNavigation = { method: 'GET', url: targetUrl };
            } else {
                globalThis.__pendingPageNavigation = {
                    method,
                    url: targetUrl,
                    body: params.toString(),
                    contentType: 'application/x-www-form-urlencoded',
                };
            }
        }
        get elements() {
            if (this.localName !== 'form' && this.localName !== 'faceplate-form') return undefined;
            const list = this.querySelectorAll('input, select, textarea, button, fieldset, output');
            list.namedItem = (name) => {
                const key = String(name ?? '');
                return list.find(el => el.getAttribute('name') === key || el.id === key) || null;
            };
            return list;
        }
        reset() {
            if (this.localName !== 'form') return;
            const trusted = Boolean(globalThis.__trustedInputDepth > 0);
            const ev = new Event('reset', { bubbles: true, cancelable: true, __trusted: trusted });
            if (!this.dispatchEvent(ev)) return;
            for (const ctrl of this.querySelectorAll('input, select, textarea')) {
                if (ctrl.localName === 'input') {
                    const t = ctrl.type;
                    if (t === 'checkbox' || t === 'radio') {
                        ctrl.checked = ctrl.hasAttribute('checked');
                    } else {
                        if (t === 'file') clearSelection(ctrl);
                        host.resetInputValue(ctrl[ID]);
                    }
                } else if (ctrl.localName === 'textarea') {
                    host.resetInputValue(ctrl[ID]);
                } else if (ctrl.localName === 'select') {
                    const opts = ctrl.options;
                    let found = false;
                    for (let i = 0; i < opts.length; i++) {
                        const sel = opts[i].hasAttribute('selected');
                        opts[i].selected = sel;
                        if (sel && !found) { ctrl.selectedIndex = i; found = true; }
                    }
                    if (!found && opts.length > 0) ctrl.selectedIndex = 0;
                }
            }
        }
        showPicker() {
            if (this.disabled) return;
            if (this.localName === 'select' && !this.multiple) {
                this.focus();
                this.setAttribute('open', '');
                this._openInitialIndex = this.selectedIndex;
                this._highlightedIndex = this.selectedIndex;
            }
        }
        get tabIndex() {
            const attr = this.getAttribute('tabindex');
            if (attr !== null && attr !== '') {
                const parsed = parseInt(attr, 10);
                if (!Number.isNaN(parsed)) return parsed;
            }
            const tag = this.tagName;
            if (tag === 'BUTTON' || tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA' || tag === 'SUMMARY' || tag === 'IFRAME') return 0;
            if ((tag === 'A' || tag === 'AREA') && this.hasAttribute('href')) return 0;
            if (this.isContentEditable) return 0;
            return -1;
        }
        set tabIndex(v) {
            const n = parseInt(String(v), 10);
            this.setAttribute('tabindex', String(Number.isNaN(n) ? 0 : n));
        }
        focus(_options) {
            if (hasSecondaryDocuments && this.ownerDocument?.defaultView === null) return;
            if (this.disabled || !this.isConnected) return;
            if (this.ownerDocument === globalThis.document) {
                globalThis.__iframeFocusedOwner = null;
                globalThis.__iframeFocusedElement = null;
            }
            const prev = document.activeElement;
            if (prev === this) {
                host.setControlFlag(this[ID], 'focus', true);
                return;
            }
            if (prev && prev.localName === 'select' && prev.hasAttribute('open')) {
                prev.removeAttribute('open');
                delete prev._highlightedIndex;
            }
            host.setControlFlag(this[ID], 'focus', true);
            const trusted = Boolean(globalThis.__trustedInputDepth > 0);
            if (prev && prev !== document.body && prev !== document.documentElement) {
                prev.dispatchEvent(new FocusEvent('focusout', { bubbles: true, cancelable: false, relatedTarget: this, __trusted: trusted }));
                prev.dispatchEvent(new FocusEvent('blur', { bubbles: false, cancelable: false, relatedTarget: this, __trusted: trusted }));
            }
            this.dispatchEvent(new FocusEvent('focusin', { bubbles: true, cancelable: false, relatedTarget: (prev && prev !== document.body && prev !== document.documentElement) ? prev : null, __trusted: trusted }));
            this.dispatchEvent(new FocusEvent('focus', { bubbles: false, cancelable: false, relatedTarget: (prev && prev !== document.body && prev !== document.documentElement) ? prev : null, __trusted: trusted }));
        }
        blur() {
            const prev = document.activeElement;
            if (this.localName === 'select' && this.hasAttribute('open')) {
                this.removeAttribute('open');
                delete this._highlightedIndex;
            }
            host.setControlFlag(this[ID], 'blur', false);
            if (prev === this) {
                const trusted = Boolean(globalThis.__trustedInputDepth > 0);
                this.dispatchEvent(new FocusEvent('focusout', { bubbles: true, cancelable: false, relatedTarget: null, __trusted: trusted }));
                this.dispatchEvent(new FocusEvent('blur', { bubbles: false, cancelable: false, relatedTarget: null, __trusted: trusted }));
            }
        }
        get open() { return this.hasAttribute('open'); }
        set open(v) {
            const wasOpen = this.hasAttribute('open');
            const nextOpen = Boolean(v);
            if (nextOpen) this.setAttribute('open', '');
            else this.removeAttribute('open');
            if (this.localName === 'details' && wasOpen !== nextOpen && !this._inSummaryClickToggle) {
                this.dispatchEvent(new Event('toggle', { bubbles: false, cancelable: false }));
            }
        }
        show() {
            this.setAttribute('open', '');
        }
        showModal() {
            this._previouslyFocusedElement = document.activeElement;
            this.setAttribute('open', '');
            const isVisibleFocusable = (el) => {
                if (!el || el.disabled) return false;
                let cur = el;
                while (cur && cur !== this) {
                    if (cur.hasAttribute && cur.hasAttribute('hidden')) return false;
                    cur = cur.parentElement;
                }
                return true;
            };
            const candidates = this.querySelectorAll('[autofocus], input:not([type="hidden"]), button, select, textarea, [tabindex]:not([tabindex="-1"])');
            let target = null;
            for (const c of candidates) {
                if (c.hasAttribute('autofocus') && isVisibleFocusable(c)) { target = c; break; }
            }
            if (!target) {
                for (const c of candidates) {
                    if (isVisibleFocusable(c)) { target = c; break; }
                }
            }
            if (target && typeof target.focus === 'function') {
                target.focus();
            } else {
                this.focus();
            }
        }
        close(returnValue) {
            if (returnValue !== undefined) {
                this.returnValue = String(returnValue);
            }
            const wasOpen = this.hasAttribute('open');
            this.removeAttribute('open');
            const prev = this._previouslyFocusedElement;
            this._previouslyFocusedElement = null;
            if (wasOpen) {
                this.dispatchEvent(new Event('close', { bubbles: false, cancelable: false }));
                if (prev && prev.isConnected && typeof prev.focus === 'function') {
                    prev.focus();
                }
            }
        }
        _materializeDecodedPixels(parsed) {
            if (!parsed) return null;
            if (parsed.jpeg && !parsed.pixels) {
                const decoded=host.decodeJpegPixels(parsed.jpeg);
                if(!decoded) return null;
                parsed.pixels=decoded.pixels;
                delete parsed.jpeg;
            }
            if (parsed.pixels instanceof Uint8ClampedArray) return parsed;
            if (parsed.pixels instanceof Uint8Array) {
                parsed.pixels = new Uint8ClampedArray(parsed.pixels.buffer, parsed.pixels.byteOffset, parsed.pixels.byteLength);
            } else if (Array.isArray(parsed.pixels)) {
                parsed.pixels = new Uint8ClampedArray(parsed.pixels);
            } else if (Array.isArray(parsed.rle)) {
                const rle = parsed.rle;
                if (rle.length === 5 && parsed.width * parsed.height > 4096) {
                    const packed = ((rle[4] & 0xff) << 24) | ((rle[3] & 0xff) << 16) | ((rle[2] & 0xff) << 8) | (rle[1] & 0xff);
                    const capW = Math.min(parsed.width, 64);
                    const capH = Math.min(parsed.height, 64);
                    const pixels = new Uint8ClampedArray(capW * capH * 4);
                    new Uint32Array(pixels.buffer).fill(packed);
                    parsed.pixels = pixels;
                    parsed.pixelWidth = capW;
                    parsed.pixelHeight = capH;
                } else {
                    const pixels = new Uint8ClampedArray(parsed.width * parsed.height * 4);
                    const u32 = new Uint32Array(pixels.buffer);
                    let offset = 0;
                    for (let i = 0; i < rle.length; i += 5) {
                        const count = rle[i];
                        const packed = ((rle[i + 4] & 0xff) << 24) | ((rle[i + 3] & 0xff) << 16) | ((rle[i + 2] & 0xff) << 8) | (rle[i + 1] & 0xff);
                        u32.fill(packed, offset, Math.min(u32.length, offset + count));
                        offset += count;
                    }
                    if (rle.length === 5 && offset < u32.length) {
                        const packed = ((rle[4] & 0xff) << 24) | ((rle[3] & 0xff) << 16) | ((rle[2] & 0xff) << 8) | (rle[1] & 0xff);
                        u32.fill(packed, offset);
                    }
                    parsed.pixels = pixels;
                }
                delete parsed.rle;
            } else if (!parsed.pixels && parsed.width > 0 && parsed.height > 0) {
                const capW = Math.min(parsed.width, 64);
                const capH = Math.min(parsed.height, 64);
                const pixels = new Uint8ClampedArray(capW * capH * 4);
                new Uint32Array(pixels.buffer).fill(0xffffffff);
                parsed.pixels = pixels;
                parsed.pixelWidth = capW;
                parsed.pixelHeight = capH;
            }
            return parsed;
        }
        _readMp4Size(src, bytes) {
            const size = host.mp4VideoSize(bytes);
            if (!size) return false;
            this._decodedSrc = src;
            this._decodedImage = null;
            this._mp4Size = size;
            return true;
        }
        _ensureDecodedImage(needPixels = false) {
            if (this.tagName !== 'IMG' && this.tagName !== 'VIDEO') return null;
            const srcAttr = this.getAttribute('src') || '';
            if (this._mp4Size) {
                if (this._decodedSrc === srcAttr) return null;
                this._decodedSrc = this._mp4Size = null;
            }
            if (!srcAttr) return null;
            if (!srcAttr.startsWith('data:')) {
                if (this._decodedSrc === srcAttr) {
                    return this._decodedImage
                        ? (needPixels ? this._materializeDecodedPixels(this._decodedImage) : this._decodedImage)
                        : null;
                }
                if (srcAttr.startsWith('blob:') && globalThis.__blobObjectMap && globalThis.__blobObjectMap.has(srcAttr)) {
                    const blob = globalThis.__blobObjectMap.get(srcAttr);
                    if (this.tagName === 'VIDEO' && blob._bytes && this._readMp4Size(srcAttr, blob._bytes)) return null;
                    const parsed = globalThis.__decodeImageBlobSync(blob);
                    if (parsed) {
                        this._decodedSrc = srcAttr;
                        this._decodedImage = parsed;
                        this.setAttribute('data-natural-width', String(parsed.width));
                        this.setAttribute('data-natural-height', String(parsed.height));
                        return needPixels ? this._materializeDecodedPixels(parsed) : parsed;
                    }
                }
                this._decodedSrc = srcAttr;
                this._decodedImage = null;
                let shouldFetch = true;
                try {
                    const u = new URL(srcAttr, host.docStr('url') || 'https://localhost/');
                    if ((u.protocol === 'http:' || u.protocol === 'https:')
                        && u.hostname !== '127.0.0.1'
                        && u.hostname !== 'localhost'
                        && u.hostname !== '[::1]'
                        && !u.hostname.endsWith('.local')
                        && !u.hostname.endsWith('.test')) {
                        shouldFetch = false;
                    }
                } catch (_) {}
                if (shouldFetch) {
                    try {
                        const res = host.resolveAndCheckConnect(srcAttr, 'GET', '', '');
                        const status = Number(res[1]) || 0;
                        const b64 = res[4] || '';
                        if (status >= 200 && status < 300 && this.tagName === 'VIDEO' &&
                            this._readMp4Size(srcAttr, b64 || new TextEncoder().encode(res[2]))) return null;
                        if (status >= 200 && status < 300) {
                            const parsed = b64 ? host.decodeDataUrlPixels('data:application/octet-stream;base64,' + b64)
                                : host.decodeSvgPixels(new TextEncoder().encode(res[2]));
                            if (parsed) {
                                this._decodedImage = parsed;
                                this.setAttribute('data-natural-width', String(parsed.width));
                                this.setAttribute('data-natural-height', String(parsed.height));
                                return needPixels ? this._materializeDecodedPixels(parsed) : parsed;
                            }
                        }
                    } catch (_) {}
                }
                return null;
            }
            if (this._decodedSrc === srcAttr && this._decodedImage && !this._decodedImage.frames) {
                return needPixels ? this._materializeDecodedPixels(this._decodedImage) : this._decodedImage;
            }
            const commaIdx = srcAttr.indexOf(',');
            if (!srcAttr.startsWith('data:image/png') && commaIdx !== -1 && srcAttr.slice(0, commaIdx).includes(';base64')) {
                try {
                    if (this.tagName === 'VIDEO' && this._readMp4Size(srcAttr, srcAttr.slice(commaIdx + 1))) return null;
                    const bin = globalThis.atob(srcAttr.slice(commaIdx + 1).trim());
                    const hasEbml = bin.length >= 16 && bin.charCodeAt(0) === 0x1a && bin.charCodeAt(1) === 0x45 && bin.charCodeAt(2) === 0xdf && bin.charCodeAt(3) === 0xa3;
                    const off = hasEbml ? 4 : 0;
                    if (bin.length >= off + 12 && bin.charCodeAt(off) === 0x56 && bin.charCodeAt(off + 1) === 0x49 && bin.charCodeAt(off + 2) === 0x44 && bin.charCodeAt(off + 3) === 0x30) {
                        const w = (bin.charCodeAt(off + 4) << 8) | bin.charCodeAt(off + 5);
                        const h = (bin.charCodeAt(off + 6) << 8) | bin.charCodeAt(off + 7);
                        const r0 = bin.charCodeAt(off + 8), g0 = bin.charCodeAt(off + 9), b0 = bin.charCodeAt(off + 10), a0 = bin.charCodeAt(off + 11);
                        const hasSecond = bin.length >= off + 16;
                        const r1 = hasSecond ? bin.charCodeAt(off + 12) : r0;
                        const g1 = hasSecond ? bin.charCodeAt(off + 13) : g0;
                        const b1 = hasSecond ? bin.charCodeAt(off + 14) : b0;
                        const a1 = hasSecond ? bin.charCodeAt(off + 15) : a0;
                        const isMulti = (r0 !== r1 || g0 !== g1 || b0 !== b1);
                        this._frameCount = (this._frameCount || 0) + 1;
                        const useSecond = isMulti && (Math.floor(this._frameCount / 2) % 2 === 1);
                        const r = useSecond ? r1 : r0;
                        const g = useSecond ? g1 : g0;
                        const b = useSecond ? b1 : b0;
                        const a = useSecond ? a1 : a0;
                        const pixels = new Uint8ClampedArray(w * h * 4);
                        for (let i = 0; i < pixels.length; i += 4) {
                            pixels[i] = r; pixels[i + 1] = g; pixels[i + 2] = b; pixels[i + 3] = a;
                        }
                        const parsed = { width: w, height: h, pixels, frames: isMulti };
                        this._decodedSrc = srcAttr;
                        this._decodedImage = parsed;
                        this.setAttribute('data-natural-width', String(w));
                        this.setAttribute('data-natural-height', String(h));
                        this.setAttribute('data-video-width', String(w));
                        this.setAttribute('data-video-height', String(h));
                        return parsed;
                    }
                } catch (_) {}
            }
            const parsed = host.decodeDataUrlPixels(srcAttr);
            if (!parsed) return null;
            try {
                this._decodedSrc = srcAttr;
                this._decodedImage = parsed;
                this.setAttribute('data-natural-width', String(parsed.width));
                this.setAttribute('data-natural-height', String(parsed.height));
                this.setAttribute('data-video-width', String(parsed.width));
                this.setAttribute('data-video-height', String(parsed.height));
                return needPixels ? this._materializeDecodedPixels(parsed) : parsed;
            } catch (_) {
                return null;
            }
        }
        get naturalWidth() {
            if (this.tagName !== 'IMG') return 0;
            const dec = this._ensureDecodedImage();
            if (dec) return dec.width;
            return Number(this.getAttribute('data-natural-width') || 0);
        }
        get naturalHeight() {
            if (this.tagName !== 'IMG') return 0;
            const dec = this._ensureDecodedImage();
            if (dec) return dec.height;
            return Number(this.getAttribute('data-natural-height') || 0);
        }
        get complete() {
            if (this.tagName !== 'IMG') return false;
            const srcAttr = this.getAttribute('src');
            if (!srcAttr) return true;
            return this.naturalWidth > 0;
        }
        get currentSrc() {
            return this.src || '';
        }
        decode() {
            this._ensureDecodedImage();
            const srcAttr = this.getAttribute('src');
            if (srcAttr && this.naturalWidth <= 0) {
                return Promise.reject(new DOMException('The source image could not be decoded.', 'EncodingError'));
            }
            return Promise.resolve();
        }
        get videoWidth() {
            if (this.tagName !== 'VIDEO') return 0;
            if (this.srcObject && typeof this.srcObject.getVideoTracks === 'function') {
                const vt = this.srcObject.getVideoTracks()[0];
                if (vt && vt._sourceCanvas) return vt._sourceCanvas.width || 1280;
                if (vt && typeof vt.getSettings === 'function') return vt.getSettings().width || 1280;
            }
            const dec = this._ensureDecodedImage();
            if (dec) return dec.width;
            return this._mp4Size?.[0] ?? 0;
        }
        get videoHeight() {
            if (this.tagName !== 'VIDEO') return 0;
            if (this.srcObject && typeof this.srcObject.getVideoTracks === 'function') {
                const vt = this.srcObject.getVideoTracks()[0];
                if (vt && vt._sourceCanvas) return vt._sourceCanvas.height || 720;
                if (vt && typeof vt.getSettings === 'function') return vt.getSettings().height || 720;
            }
            const dec = this._ensureDecodedImage();
            if (dec) return dec.height;
            return this._mp4Size?.[1] ?? 0;
        }
        requestVideoFrameCallback(cb) {
            if (typeof cb !== 'function') return 0;
            return globalThis.setTimeout(() => {
                const now = globalThis.performance.now();
                cb(now, {
                    presentationTime: now,
                    expectedDisplayTime: now + 16,
                    width: this.videoWidth || 1280,
                    height: this.videoHeight || 720,
                    mediaTime: 0.033,
                    presentedFrames: 1,
                });
            }, 16);
        }
        cancelVideoFrameCallback(id) {
            globalThis.clearTimeout(id);
        }
        captureStream(frameRate = 30) {
            const track = new globalThis.MediaStreamTrack('video', 'Canvas Capture Stream Track', {
                deviceId: 'canvas-capture',
                width: this.width || 1280,
                height: this.height || 720,
                frameRate: Number(frameRate) || 30,
            });
            track._sourceCanvas = this;
            track.requestFrame = function() {};
            return new globalThis.MediaStream([track]);
        }
        get width() {
            const raw = this.getAttribute('width');
            const size = Number(raw);
            if (raw !== null && size > 0 && Number.isFinite(size)) return size;
            if (this.tagName === 'IMG') return raw === null ? this.naturalWidth : size || 0;
            return raw !== null && Number.isFinite(size) && size >= 0 ? size : 300;
        }
        set width(v) {
            const nextW = Math.max(0, Math.floor(Number(v) || 0));
            this.setAttribute('width', String(nextW));
        }
        get height() {
            const raw = this.getAttribute('height');
            const size = Number(raw);
            if (raw !== null && size > 0 && Number.isFinite(size)) return size;
            if (this.tagName === 'IMG') return raw === null ? this.naturalHeight : size || 0;
            return raw !== null && Number.isFinite(size) && size >= 0 ? size : 150;
        }
        set height(v) {
            const nextH = Math.max(0, Math.floor(Number(v) || 0));
            this.setAttribute('height', String(nextH));
        }
        getContext(contextType, attrs) {
            if(canvasPlaceholders.has(this)) throw new DOMException('Canvas control was transferred','InvalidStateError');
            const ctxTypeLower = String(contextType).toLowerCase();
            if (ctxTypeLower === 'bitmaprenderer') {
                if (!this._ctxBitmap) {
                    this._ctxBitmap = new globalThis.ImageBitmapRenderingContext(this);
                }
                return this._ctxBitmap;
            }
            if (ctxTypeLower === 'webgpu') {
                if (!this._ctxWebGPU && typeof globalThis.GPUCanvasContext === 'function') {
                    this._ctxWebGPU = new globalThis.GPUCanvasContext(this);
                }
                return this._ctxWebGPU || null;
            }
            if (ctxTypeLower !== '2d') {
                if (typeof globalThis.__createWebGLContext === 'function') {
                    return globalThis.__createWebGLContext(this, contextType, attrs);
                }
                return null;
            }
            if (this._ctx2d) return this._ctx2d;
            const canvas = this;
            const offscreen = offscreenHosts.get(canvas);
            const space = attrs?.colorSpace ?? 'srgb';
            if (space !== 'srgb' && space !== 'display-p3') throw new TypeError('Invalid canvas color space');
            canvas._pixelColorSpace = space;
            // Font, fill, stroke, alpha, alignment, baseline, direction, owner, space, canvas.
            const state = [canvasDefaultFont,canvasBlack,canvasBlack,1,'start','alphabetic','inherit',offscreen?.owner,space,canvas];
            const opaqueFrames = new WeakSet();
            const ensurePixels = (w = canvas.width, h = canvas.height) => {
                if (!canvas._pixels || canvas._pixels.length !== w * h * 4) {
                    canvas._pixels = new Uint8ClampedArray(w * h * 4);
                }
                return canvas._pixels;
            };
            const paintRect = (x,y,w,h,clear) => {
                x=Number(x); y=Number(y); w=Number(w); h=Number(h);
                if (!Number.isFinite(x) || !Number.isFinite(y) || !Number.isFinite(w) || !Number.isFinite(h) || !w || !h) return;
                const [cw,ch] = host.canvasSize(canvas[ID]);
                const left=Math.max(0,Math.floor(Math.min(x,x+w))), top=Math.max(0,Math.floor(Math.min(y,y+h)));
                const right=Math.min(cw,Math.ceil(Math.max(x,x+w))), bottom=Math.min(ch,Math.ceil(Math.max(y,y+h)));
                if (right<=left || bottom<=top) return;
                const buf=ensurePixels(cw,ch), packed=state[1][1], a=Math.round((packed>>>24)*state[3]);
                if (!clear && !a) return;
                if (clear || a===255) {
                    const words=new Uint32Array(buf.buffer,buf.byteOffset,buf.byteLength/4), pixel=clear ? 0 : packed;
                    if (left===0 && right===cw) words.fill(pixel,top*cw,bottom*cw);
                    else for (let py=top;py<bottom;py++) words.fill(pixel,py*cw+left,py*cw+right);
                } else host.canvasBlendRect(new Uint8Array(buf.buffer,buf.byteOffset,buf.byteLength),cw,
                    [left,top,right,bottom],((packed&0xffffff)|(a<<24))>>>0);
                host.canvasChanged(canvas);
            };
            // Native text runs: width, ink left/top/right/bottom, font ascent/descent, em ascent/descent, glyphs.
            let cachedText,cachedFont,cachedRtl,cachedRun;
            let metricsAlign,metricsBaseline,metricsValues,metricsByOrigin;
            const context=host.createCanvasContext(PageContext2D.prototype,state,canvas[ID],!!state[7]);
            canvasContexts.set(context,state);
            this._ctx2d = Object.assign(context,{
                fillRect(x,y,w,h) { paintRect(x,y,w,h,false); },
                clearRect(x,y,w,h) { paintRect(x,y,w,h,true); },
                strokeRect() {},
                fillText(text, x, y, maxWidth) {
                    x=Number(x); y=Number(y); if(typeof text!=='string') text=String(text);
                    if (!text || !Number.isFinite(x) || !Number.isFinite(y) || (maxWidth!==undefined && !(Number(maxWidth)>0))) return;
                    const font=state[0];
                    const rtl=state[6]==='inherit'?(offscreen?offscreen.rtl:canvasRtl(canvas[ID])):state[6]==='rtl';
                    let run=cachedRun;
                    if(cachedText!==text || cachedFont!==font || cachedRtl!==rtl || !run[9]) {
                        run=canvasText(text,font[1],font[2],font[3],true,rtl);
                        cachedText=text;cachedFont=font;cachedRtl=rtl;cachedRun=run;metricsAlign=metricsByOrigin=undefined;
                    }
                    if(font[2]===0)return;
                    const scale=maxWidth===undefined || run[0]===0 ? 1 : Math.min(1,Number(maxWidth)/run[0]);
                    const width=run[0]*scale;
                    const textAlign=state[4],textBaseline=state[5];
                    if(textAlign==='center') x-=width/2;
                    else if(textAlign==='right' || textAlign===(rtl?'start':'end')) x-=width;
                    if(textBaseline==='top') y+=run[7];
                    else if(textBaseline==='hanging') y+=run[5]*0.8;
                    else if(textBaseline==='middle') y+=(run[7]-run[8])/2;
                    else if(textBaseline==='bottom') y-=run[8];
                    else if(textBaseline==='ideographic') y-=run[6];
                    const buf=ensurePixels(),bytes=new Uint8Array(buf.buffer),cw=canvas.width,ch=canvas.height;
                    const color=state[1][1],opacity=(color>>>24)*state[3]/255;
                    for(const [advance,offsetY,glyph] of run[9]) {
                        const left=x+(advance+glyph.left)*scale,top=y+offsetY+glyph.top;
                        host.canvasGlyph(glyph.mask,bytes,[glyph.width,glyph.height,cw,ch],[left,top,scale],color>>>0,opacity);
                    }
                    host.canvasChanged(canvas);
                },
                strokeText() {},
                measureText(text) {
                    if(typeof text!=='string') text=String(text);
                    const font=state[0];
                    const rtl=state[6]==='inherit'?(offscreen?offscreen.rtl:canvasRtl(canvas[ID])):state[6]==='rtl';
                    let run=cachedRun;
                    if(cachedText!==text || cachedFont!==font || cachedRtl!==rtl) {
                        run=canvasText(text,font[1],font[2],font[3],false,rtl);
                        cachedText=text;cachedFont=font;cachedRtl=rtl;cachedRun=run;metricsAlign=metricsByOrigin=undefined;
                    }
                    const textAlign=state[4],textBaseline=state[5];
                    if(metricsAlign!==textAlign || metricsBaseline!==textBaseline) {
                        let values;
                        if(metricsAlign!==undefined) {
                            // Only retain other origins when a run is measured at more than one.
                            // The five alignments and six baselines bound this cache to 30 arrays.
                            metricsByOrigin??={[metricsAlign]:{[metricsBaseline]:metricsValues}};
                            values=metricsByOrigin[textAlign]?.[textBaseline];
                        }
                        if(!values) {
                            const x=textAlign==='center' ? run[0]/2 : textAlign==='right' || textAlign===(rtl?'start':'end') ? run[0] : 0;
                            const y=textBaseline==='top' ? run[7] : textBaseline==='hanging' ? run[5]*0.8 :
                                textBaseline==='middle' ? (run[7]-run[8])/2 :
                                textBaseline==='bottom' ? -run[8] : textBaseline==='ideographic' ? -run[6] : 0;
                            // Never mutate a published array: earlier TextMetrics keep this snapshot.
                            values=[run[0],x-run[1],run[3]-x,run[5]-y,run[6]+y,
                                -run[2]-y,run[4]+y,run[7]-y,run[8]+y,run[5]*0.8-y,0-y,-run[6]-y];
                            if(metricsByOrigin) (metricsByOrigin[textAlign]??={})[textBaseline]=values;
                        }
                        metricsValues=values;metricsAlign=textAlign;metricsBaseline=textBaseline;
                    }
                    return createTextMetrics(metricsValues);
                },
                beginPath() { this._pathShapes = []; },
                moveTo() {},
                lineTo() {},
                arc(cx, cy, r) {
                    if (!this._pathShapes) this._pathShapes = [];
                    this._pathShapes.push({ kind: 'arc', cx: Number(cx), cy: Number(cy), r: Number(r) });
                },
                arcTo() {},
                ellipse(cx, cy, rx, ry) {
                    if (!this._pathShapes) this._pathShapes = [];
                    this._pathShapes.push({ kind: 'ellipse', cx: Number(cx), cy: Number(cy), rx: Number(rx), ry: Number(ry) });
                },
                rect(x, y, w, h) {
                    if (!this._pathShapes) this._pathShapes = [];
                    this._pathShapes.push({ kind: 'rect', x: Number(x), y: Number(y), w: Number(w), h: Number(h) });
                },
                roundRect(x, y, w, h) {
                    if (!this._pathShapes) this._pathShapes = [];
                    this._pathShapes.push({ kind: 'rect', x: Number(x), y: Number(y), w: Number(w), h: Number(h) });
                },
                quadraticCurveTo() {},
                bezierCurveTo() {},
                closePath() {},
                stroke() {},
                fill() {
                    if (!this._pathShapes || !this._pathShapes.length) return;
                    const shapes = this._pathShapes.slice();
                    for (const s of shapes) {
                        if (s.kind === 'rect') {
                            this.fillRect(s.x, s.y, s.w, s.h);
                        } else if (s.kind === 'arc') {
                            this.fillRect(s.cx - s.r, s.cy - s.r, s.r * 2, s.r * 2);
                        } else if (s.kind === 'ellipse') {
                            this.fillRect(s.cx - s.rx, s.cy - s.ry, s.rx * 2, s.ry * 2);
                        }
                    }
                },
                clip() {},
                scale() {},
                rotate() {},
                translate() {},
                transform() {},
                setTransform() {},
                resetTransform() {},
                createLinearGradient() { const g={ addColorStop() {} }; canvasPaints.add(g); return g; },
                createRadialGradient() { const g={ addColorStop() {} }; canvasPaints.add(g); return g; },
                createConicGradient() { const g={ addColorStop() {} }; canvasPaints.add(g); return g; },
                createPattern() { const p={}; canvasPaints.add(p); return p; },
                drawImage(imgSource, ...args) {
                    if (!imgSource) return;
                    const frame = host.isVideoFrame(imgSource);
                    if (frame ? !imgSource.format : imgSource instanceof ImageBitmap && !imgSource.width)
                        throw new DOMException('Closed image source','InvalidStateError');
                    let srcPixels = null;
                    let srcW = 0;
                    let srcH = 0;
                    let bufW = 0;
                    let bufH = 0;
                    const pixels = host.imagePixels(imgSource,space);
                    if (pixels) {
                        const size=canvasPlaceholders.get(imgSource);
                        srcW = size?.[0] ?? imgSource.width;
                        srcH = size?.[1] ?? imgSource.height;
                    }
                    if (srcW && srcH) {
                        srcPixels = pixels;
                        bufW = imgSource._pixelWidth || srcW;
                        bufH = imgSource._pixelHeight || srcH;
                    } else if (imgSource.tagName === 'VIDEO' && imgSource.srcObject && typeof imgSource.srcObject.getVideoTracks === 'function') {
                        const vt = imgSource.srcObject.getVideoTracks()[0];
                        if (vt && vt._sourceCanvas && vt._sourceCanvas._pixels) {
                            srcPixels = host.imagePixels(vt._sourceCanvas,space);
                            srcW = vt._sourceCanvas.width;
                            srcH = vt._sourceCanvas.height;
                            bufW = srcW;
                            bufH = srcH;
                        }
                    } else if (typeof imgSource._ensureDecodedImage === 'function') {
                        const dec = imgSource._ensureDecodedImage(true);
                        if (dec) {
                            srcPixels = host.canvasPixelsIn(dec.pixels,dec.pixelWidth || dec.width,dec.pixelHeight || dec.height,'srgb',space);
                            srcW = dec.width;
                            srcH = dec.height;
                            bufW = dec.pixelWidth || srcW;
                            bufH = dec.pixelHeight || srcH;
                        }
                    }
                    if (!srcPixels || srcW <= 0 || srcH <= 0 || bufW <= 0 || bufH <= 0) return;
                    let sx = 0, sy = 0, sw = srcW, sh = srcH;
                    let dx = 0, dy = 0, dw = frame ? imgSource.displayWidth : srcW, dh = frame ? imgSource.displayHeight : srcH;
                    if (args.length === 2) {
                        [dx, dy] = args.map(Number);
                    } else if (args.length === 4) {
                        [dx, dy, dw, dh] = args.map(Number);
                    } else if (args.length >= 8) {
                        [sx, sy, sw, sh, dx, dy, dw, dh] = args.map(Number);
                        if (frame) {
                            const scaleX = srcW / imgSource.displayWidth, scaleY = srcH / imgSource.displayHeight;
                            sx *= scaleX; sw *= scaleX;
                            sy *= scaleY; sh *= scaleY;
                        }
                    }
                    const cw = canvas.width, ch = canvas.height;
                    const buf = ensurePixels(cw,ch);
                    let bytes = new Uint8Array(srcPixels.buffer,srcPixels.byteOffset,srcPixels.byteLength);
                    const dest = new Uint8Array(buf.buffer,buf.byteOffset,buf.byteLength);
                    if (state[3]===1 && frame && opaqueFrames.has(imgSource) && dx === 0 && dy === 0 && dw === cw && dh === ch &&
                        bufW === cw && bufH === ch && sx === 0 && sy === 0 && sw === srcW && sh === srcH) {
                        dest.set(bytes);
                    } else {
                        if (bytes.buffer === dest.buffer) bytes = bytes.slice();
                        const opaque = host.canvasDrawPixels(bytes,dest,[bufW,bufH,cw,ch],
                            [sx*bufW/srcW,sy*bufH/srcH,sw*bufW/srcW,sh*bufH/srcH],[dx,dy,dw,dh],state[3]);
                        if (frame && opaque) opaqueFrames.add(imgSource);
                    }
                    host.canvasChanged(canvas);
                },
                getImageData(sx,sy,sw,sh,settings) {
                    sx=pixelCoordinate(sx); sy=pixelCoordinate(sy); sw=pixelCoordinate(sw); sh=pixelCoordinate(sh);
                    if (sw<0) { sx+=sw; sw=-sw; }
                    if (sh<0) { sy+=sh; sh=-sh; }
                    const target=settings?.colorSpace ?? space;
                    const result=new PageImageData(sw,sh,space==='srgb' || settings?.colorSpace !== undefined ? settings : {colorSpace:space,pixelFormat:settings?.pixelFormat});
                    const out=result.data, direct=target===space && result.pixelFormat==='rgba-unorm8';
                    const size=host.canvasSize(canvas[ID]), cw=size[0], ch=size[1], buf=ensurePixels(cw,ch);
                    const bytes=direct ? out : new ClampedPixels(sw*sh*4);
                    if (sw===1 && sh===1) {
                        if (sx>=0 && sy>=0 && sx<cw && sy<ch) {
                            const i=(sy*cw+sx)*4;
                            bytes[0]=buf[i]; bytes[1]=buf[i+1]; bytes[2]=buf[i+2]; bytes[3]=buf[i+3];
                        }
                    } else if (sx===0 && sy===0 && sw===cw && sh===ch) bytes.set(buf);
                    else {
                        const left=Math.max(0,sx), right=Math.min(cw,sx+sw);
                        if (right>left) for (let y=Math.max(0,sy); y<Math.min(ch,sy+sh); y++) {
                            bytes.set(buf.subarray((y*cw+left)*4,(y*cw+right)*4),((y-sy)*sw+left-sx)*4);
                        }
                    }
                    if (!direct) {
                        const converted=host.canvasPixelsIn(bytes,sw,sh,space,target);
                        if (result.pixelFormat==='rgba-unorm8') out.set(converted);
                        else for (let i=0;i<out.length;i++) out[i]=converted[i]/255;
                    }
                    return result;
                },
                putImageData(image,dx,dy,x,y,width,height) {
                    if (!host.imageDataView(image)) throw new TypeError('Expected ImageData');
                    dx=pixelCoordinate(dx); dy=pixelCoordinate(dy);
                    const iw=image.width, ih=image.height;
                    if (arguments.length===3) { x=0; y=0; width=iw; height=ih; }
                    else {
                        x=pixelCoordinate(x); y=pixelCoordinate(y); width=pixelCoordinate(width); height=pixelCoordinate(height);
                        if (width<0) { x+=width; width=-width; }
                        if (height<0) { y+=height; height=-height; }
                    }
                    const size=host.canvasSize(canvas[ID]),cw=size[0],ch=size[1];
                    const left=Math.max(x,0,-dx), right=Math.min(x+width,iw,cw-dx);
                    const top=Math.max(y,0,-dy), bottom=Math.min(y+height,ih,ch-dy);
                    const data=host.imageDataBytes(image,space);
                    if (right<=left || bottom<=top) return;
                    const buf=ensurePixels(cw,ch);
                    if (!dx && !dy && iw===cw && left===0 && right===cw && top===0 && bottom===ih)
                        buf.set(data);
                    else for (let row=top;row<bottom;row++)
                        buf.set(data.subarray((row*iw+left)*4,(row*iw+right)*4),((dy+row)*cw+dx+left)*4);
                    host.canvasChanged(canvas);
                },
            });
            return this._ctx2d;
        }
        toBlob(callback, type = 'image/png', quality) {
            if(typeof callback!=='function') throw new TypeError('Expected a blob callback');
            const mime=(type+'').toLowerCase()==='image/jpeg'?'image/jpeg':'image/png';
            const size=canvasPlaceholders.get(this);
            const bytes=host.encodeCanvas(size?.[0]??this.width,size?.[1]??this.height,host.imagePixels(this),mime==='image/jpeg',
                typeof quality==='number'?quality:undefined);
            const blob=bytes ? new globalThis.Blob([bytes],{type:mime}) : null;
            setTimeout(()=>callback(blob),0);
        }
        toDataURL(type = 'image/png', quality) {
            const mime=(type+'').toLowerCase()==='image/jpeg'?'image/jpeg':'image/png';
            const size=canvasPlaceholders.get(this);
            const bytes=host.encodeCanvas(size?.[0]??this.width,size?.[1]??this.height,host.imagePixels(this),mime==='image/jpeg',
                typeof quality==='number'?quality:undefined);
            return bytes ? `data:${mime};base64,${host.encodeBase64(bytes)}` : 'data:,';
        }
        click() {
            if (this.disabled) return;
            globalThis.__userActivated = true;
            const trusted = Boolean(globalThis.__trustedInputDepth > 0);
            let prevChecked = undefined;
            let toggledCheckable = false;
            if (this.localName === 'input') {
                const t = this.type;
                if (t === 'checkbox') {
                    prevChecked = this.checked;
                    this.checked = !this.checked;
                    toggledCheckable = true;
                } else if (t === 'radio') {
                    prevChecked = this.checked;
                    this.checked = true;
                    toggledCheckable = !prevChecked;
                }
            } else if (this.localName === 'select' && !this.multiple) {
                if (this.hasAttribute('open')) {
                    this.removeAttribute('open');
                    delete this._highlightedIndex;
                } else {
                    this.setAttribute('open', '');
                    this._openInitialIndex = this.selectedIndex;
                    this._highlightedIndex = this.selectedIndex;
                }
            }
            const isPointerClick = Boolean(trusted && !globalThis.__inKeyboardDispatch);
            const ev = new PointerEvent('click', {
                bubbles: true,
                cancelable: true,
                detail: isPointerClick ? 1 : 0,
                pointerId: isPointerClick ? (globalThis.__lastTrustedPointerId || 1) : 0,
                pointerType: isPointerClick ? (globalThis.__lastTrustedPointerType || 'mouse') : '',
                isPrimary: isPointerClick,
                button: 0,
                __trusted: trusted,
            });
            const beforeClickHref = String((globalThis.location && globalThis.location.href) || '');
            const preClickAnchorEl = typeof this.closest === 'function' ? this.closest('a[href], area[href]') : (this.localName === 'a' && this.href ? this : null);
            const preClickAnchorHref = (globalThis.__inCdpInteractiveDispatch && globalThis.__mousePressedAnchorHref)
                ? String(globalThis.__mousePressedAnchorHref)
                : (preClickAnchorEl && hyperlink(preClickAnchorEl).url?.href || '');
            const isRealAnchorNav = Boolean(
                preClickAnchorEl &&
                (preClickAnchorHref.startsWith('https://') || preClickAnchorHref.startsWith('http://')) &&
                preClickAnchorHref.split('#')[0] !== beforeClickHref.split('#')[0]
            );
            if (isRealAnchorNav) globalThis.__inAnchorClickDispatch = true;
            let notCanceled = true;
            try {
                notCanceled = this.dispatchEvent(ev);
            } finally {
                if (isRealAnchorNav) globalThis.__inAnchorClickDispatch = false;
            }
            if (!notCanceled && prevChecked !== undefined) {
                this.checked = prevChecked;
            }
            if (!notCanceled && trusted && globalThis.__inCdpInteractiveDispatch) {
                const anchorEl = (typeof this.closest === 'function' ? this.closest('a[href], area[href]') : (this.localName === 'a' && this.href ? this : null)) || preClickAnchorEl;
                const hrefStr = preClickAnchorHref || (anchorEl && hyperlink(anchorEl).url?.href || '');
                const hostStr = String((globalThis.location && globalThis.location.host) || '');
                const hostnameStr = String((globalThis.location && globalThis.location.hostname) || '');
                const isLocalOrTestHost = !hostnameStr || /^(localhost\.?|127\.0\.0\.1|\[::1\])(:|$)/i.test(hostStr) || /\.(test|example|local|invalid)\.?$/i.test(hostnameStr);
                if (anchorEl && !isLocalOrTestHost && hrefStr.split('#')[0] !== beforeClickHref.split('#')[0] && /^https?:\/\//i.test(hrefStr) && !anchorEl.hasAttribute('download')) {
                    globalThis.__cdpFallbackAnchorNav = { url: hrefStr, beforeHref: beforeClickHref };
                }
            }
            if (notCanceled) {
                if (toggledCheckable) {
                    this.dispatchEvent(new Event('input', { bubbles: true, cancelable: false, __trusted: trusted }));
                    this.dispatchEvent(new Event('change', { bubbles: true, cancelable: false, __trusted: trusted }));
                }
                const summaryEl = typeof this.closest === 'function' ? this.closest('summary') : (this.localName === 'summary' ? this : null);
                const interactiveSelf = ['a', 'button', 'input', 'select', 'textarea'].includes(this.localName);
                if (summaryEl && (!interactiveSelf || this === summaryEl) && summaryEl.parentElement && summaryEl.parentElement.localName === 'details') {
                    const details = summaryEl.parentElement;
                    details._inSummaryClickToggle = true;
                    details.open = !details.open;
                    details._inSummaryClickToggle = false;
                    details.dispatchEvent(new Event('toggle', { bubbles: false, cancelable: false, __trusted: trusted }));
                }
                const anchorEl = (typeof this.closest === 'function' ? this.closest('a[href], area[href]') : (this.localName === 'a' && this.href ? this : null)) || preClickAnchorEl;
                const destination = anchorEl && hyperlink(anchorEl).url;
                const isDownloadAnchor = destination && (anchorEl.hasAttribute('download') ||
                    (destination.protocol !== 'javascript:' && (/\/file($|\/|\?)/i.test(destination.href) || /\.(txt|pdf|zip|csv|webm|png|jpg|jpeg|bin)($|\?)/i.test(destination.href))));
                if (destination && !isDownloadAnchor) {
                    const protoStr = String((globalThis.location && globalThis.location.protocol) || '');
                    const hostStr = String((globalThis.location && globalThis.location.host) || '');
                    const hostnameStr = String((globalThis.location && globalThis.location.hostname) || '');
                    const isLivePublicHttps = protoStr === 'https:' && Boolean(hostnameStr) && !/^(localhost\.?|127\.0\.0\.1|\[::1\]|example\.com)(:|$)/i.test(hostStr) && !/\.(test|example|local|invalid)\.?$/i.test(hostnameStr);
                    const targetHref = (isLivePublicHttps && preClickAnchorHref && /^https?:\/\//i.test(preClickAnchorHref))
                        ? preClickAnchorHref
                        : destination.href;
                    if (targetHref.startsWith('javascript:')) {
                        host.checkJavascriptNavigation(anchorEl[ID], targetHref, true);
                    } else if (targetHref.includes('#') && targetHref.split('#')[0] === beforeClickHref.split('#')[0]) {
                        globalThis.location.hash = targetHref.slice(targetHref.indexOf('#'));
                    } else if (targetHref) {
                        globalThis.__navGen = (globalThis.__navGen || 0) + 1; globalThis.__pendingPageNavigation = { method: 'GET', url: targetHref, gen: globalThis.__navGen };
                    }
                }
                if (this.localName === 'label') {
                    const ctrl = this.control;
                    if (ctrl && ctrl !== this) {
                        if (typeof ctrl.focus === 'function') ctrl.focus();
                        if (typeof ctrl.click === 'function') ctrl.click();
                    }
                } else if ((this.localName === 'button' || this.localName === 'input') &&
                           (this.type === 'submit' || this.type === 'image')) {
                    const form = this.form;
                    if (form && form.isConnected && typeof form.requestSubmit === 'function') {
                        form.requestSubmit(this);
                    }
                } else if ((this.localName === 'button' || this.localName === 'input') && this.type === 'reset') {
                    const form = this.form;
                    if (form && form.isConnected && typeof form.reset === 'function') {
                        form.reset();
                    }
                } else if (isDownloadAnchor) {
                    globalThis.__cdpDownloadsQueue = globalThis.__cdpDownloadsQueue || [];
                    let dataB64 = '';
                    const hrefStr = destination.href;
                    if (hrefStr.startsWith('blob:') && globalThis.__blobObjectMap && globalThis.__blobObjectMap.has(hrefStr)) {
                        const blobObj = globalThis.__blobObjectMap.get(hrefStr);
                        const bytes = blobObj && blobObj._bytes instanceof Uint8Array
                            ? blobObj._bytes
                            : new globalThis.TextEncoder().encode(String(blobObj && blobObj._text ? blobObj._text : ''));
                        dataB64 = globalThis.btoa(globalThis.__bytesToBinaryString(bytes));
                    } else if (hrefStr.startsWith('data:')) {
                        const commaIdx = hrefStr.indexOf(',');
                        if (commaIdx >= 0) {
                            const meta = hrefStr.slice(5, commaIdx);
                            const payload = hrefStr.slice(commaIdx + 1);
                            dataB64 = meta.includes(';base64')
                                ? payload
                                : globalThis.btoa(decodeURIComponent(payload));
                        }
                    }
                    globalThis.__cdpDownloadsQueue.push({
                        url: hrefStr,
                        suggestedFilename: anchorEl.getAttribute('download') || 'download',
                        dataB64,
                    });
                }
            }
        }
    }

    class SVGElement extends Element {}
    const xlinkNS = 'http://www.w3.org/1999/xlink';
    const svgHrefs = new WeakMap();
    const referrerPolicies = new Set(['no-referrer', 'no-referrer-when-downgrade', 'same-origin', 'origin',
        'strict-origin', 'origin-when-cross-origin', 'strict-origin-when-cross-origin', 'unsafe-url']);
    class SVGAnimatedString {
        #element;
        constructor(token, element) {
            if (token !== host) throw new TypeError('Illegal constructor');
            this.#element = element;
        }
        get baseVal() {
            return this.#element.getAttributeNS(null, 'href') ?? this.#element.getAttributeNS(xlinkNS, 'href') ?? '';
        }
        set baseVal(value) {
            const element = this.#element;
            const ns = !element.hasAttributeNS(null, 'href') && element.hasAttributeNS(xlinkNS, 'href') ? xlinkNS : null;
            element.setAttributeNS(ns, 'href', value);
        }
        get animVal() { return this.baseVal; }
    }
    class SVGScriptElement extends SVGElement {
        constructor() { throw new TypeError('Illegal constructor'); }
        get type() { return this.getAttributeNS(null, 'type') ?? ''; }
        set type(value) { this.setAttributeNS(null, 'type', value); }
        get crossOrigin() {
            const value = this.getAttributeNS(null, 'crossorigin');
            return value === null ? null : value.toLowerCase() === 'use-credentials' ? 'use-credentials' : 'anonymous';
        }
        set crossOrigin(value) {
            if (value == null) this.removeAttributeNS(null, 'crossorigin');
            else this.setAttributeNS(null, 'crossorigin', value);
        }
        get referrerPolicy() {
            const value = this.getAttributeNS(null, 'referrerpolicy')?.toLowerCase();
            return referrerPolicies.has(value) ? value : '';
        }
        set referrerPolicy(value) { this.setAttributeNS(null, 'referrerpolicy', value); }
        get href() {
            let href = svgHrefs.get(this);
            if (!href) svgHrefs.set(this, href = new SVGAnimatedString(host, this));
            return href;
        }
    }

    const textCommands = new Set(['inserttext', 'inserthtml', 'insertlinebreak', 'insertparagraph',
        'delete', 'forwarddelete', 'selectall']);
    let executingCommand = false;

    function commandControl(doc, command) {
        if (doc !== document || !textCommands.has(command)) return null;
        const el = wrapNode(host.docNode('activeElement'));
        if (!el || !el.isConnected || el.disabled || host.getControlFlag(el[ID], 'inert')) return null;
        if (el.localName !== 'textarea' && !(el.localName === 'input' &&
            /^(text|search|tel|url|password|email)$/.test(el.type))) return null;
        if (el.readOnly && command !== 'selectall') return null;
        if (el.localName !== 'textarea' && (command === 'insertlinebreak' || command === 'insertparagraph')) return null;
        return el;
    }

    function documentNode(field) {
        const id = host.docNode(field);
        return nodeCache.get(id) ?? wrapNode(id);
    }

    let hasSecondaryDocuments = false;
    const secondaryTypes = new WeakMap(), implementations = new WeakMap(), implementationDocs = new WeakMap();
    const htmlNS = 'http://www.w3.org/1999/xhtml';
    function initDocument(doc, type, id = host.createNode('document', type, '')) {
        registerNode(doc, id);
        secondaryTypes.set(doc, type);
        hasSecondaryDocuments = true;
        return doc;
    }
    host.parsedDocument = (markup, type, url, frame, parser) => {
        markup = markup.toWellFormed();
        let id;
        if (frame) [id, parser.nextScript] = host.parseFrameMarkup(markup, url, parser.inheritedFrom);
        else id = host.parseDocument(markup, url, type === 'text/html', false);
        return initDocument(Object.create(Document.prototype), type, id);
    };
    let mainEncoding;
    const responseEncodings = new WeakMap();
    host.responseDocument = (source, type, url, scripting, label, parentEncoding, parser) => {
        const html = type === 'text/html';
        const result = host.parseResponseDocument(source, url, html, label, parentEncoding, html && scripting ? parser.headers ?? '' : null);
        if (!result) return null;
        const [id, encoding, scripts] = result;
        if (parser) parser.nextScript = scripts;
        const doc = initDocument(Object.create(html ? Document.prototype : XMLDocument.prototype), type, id);
        responseEncodings.set(doc, encoding);
        return doc;
    };
    function owned(doc, node) {
        if (doc !== docObj) host.setNodeDocument(node[ID], doc[ID]);
        return node;
    }
    class DOMImplementation {
        constructor() { throw new TypeError('Illegal constructor'); }
        hasFeature() { return true; }
        createDocumentType(name, publicId, systemId) {
            if (arguments.length < 3) throw new TypeError('Expected name, publicId and systemId');
            name = `${name}`; publicId = `${publicId}`; systemId = `${systemId}`;
            if (/[\0\t\n\f\r >]/.test(name)) throw new DOMException('Invalid doctype name', 'InvalidCharacterError');
            return owned(implementationDocs.get(this), wrapNode(host.createDoctype(name, publicId, systemId)));
        }
        createDocument(ns, name, doctype = null) {
            if (arguments.length < 2) throw new TypeError('Expected namespace and qualified name');
            ns = ns == null ? '' : `${ns}`; name = name === null ? '' : `${name}`;
            if (doctype !== null && !(doctype instanceof DocumentType)) throw new TypeError('Expected a DocumentType');
            const root = name ? wrapNode(host.createNode('elementNS', ns, name)) : null;
            const doc = initDocument(Object.create(XMLDocument.prototype), ns === htmlNS ? 'application/xhtml+xml' :
                ns === 'http://www.w3.org/2000/svg' ? 'image/svg+xml' : 'application/xml');
            if (doctype) doc.appendChild(doctype);
            if (root) doc.appendChild(root);
            return doc;
        }
        createHTMLDocument(title) {
            if (title !== undefined) title = `${title}`;
            const doc = initDocument(Object.create(Document.prototype), 'text/html');
            doc.appendChild(this.createDocumentType('html', '', ''));
            const root = doc.appendChild(doc.createElement('html'));
            const head = root.appendChild(doc.createElement('head'));
            if (title !== undefined) head.appendChild(doc.createElement('title')).appendChild(doc.createTextNode(title));
            root.appendChild(doc.createElement('body'));
            return doc;
        }
    }
    const streams = new WeakMap(), writtenDocuments = host.writtenDocuments = new WeakSet();
    const streamFrames = host.streamFrames = new WeakMap();
    function checkStreamDocument(doc) {
        if (doc !== docObj && !secondaryTypes.has(doc)) throw new TypeError('Expected a Document');
        if (doc !== docObj && secondaryTypes.get(doc) !== 'text/html')
            throw new DOMException('Expected an HTML document', 'InvalidStateError');
    }
    host.dispatchScriptViolation = (docId, elementId, url, policy, sample, line, column, sourceFile, directive) => {
        const doc = wrapNode(docId);
        const frame = streamFrames.get(doc);
        if (frame && (frame.element._frameState !== frame.state || !frame.element.isConnected)) return;
        const event = new SecurityPolicyViolationEvent('securitypolicyviolation', {
            bubbles: true, composed: true, documentURI: url, blockedURI: directive === 'script-src' ? 'eval' : 'inline',
            effectiveDirective: directive, violatedDirective: directive,
            originalPolicy: policy, sourceFile: sourceFile ?? url, sample, lineNumber: line, columnNumber: column,
        });
        event[EV_STATE].isTrusted = true;
        dispatchOnTarget(host.contains(docId, elementId) ? elementId : docId, event);
    };
    function clearStreamListeners(target) {
        for (const r of target._listenerRecords || [])
            EventTarget.prototype.removeEventListener.call(target, r.type, r.listener, r.useCapture);
        for (const values of handlerValues.values()) values.delete(target);
    }
    function openStream(doc) {
        const frame = streamFrames.get(doc);
        if ((doc === docObj && host.docNode('currentScript')) || frame?.parsing) return;
        // Release a superseded tokenizer, even if it was waiting for the rest of a token.
        const previous = streams.get(doc);
        if (previous?.feed) previous.feed(null, true);
        const feed = host.openDocumentStream(doc[ID], doc === docObj || !!frame?.scripting);
        streams.set(doc, {feed, ready: 'loading', high: ''});
        writtenDocuments.add(doc);
        if (frame) {
            frame.state.activeElement = null;
            frame.state.window[JS_LISTENERS]?.clear();
            for (const name of Object.keys(doc.defaultView)) {
                if (handlerValues.has(name)) doc.defaultView[name] = null;
            }
        }
        if (doc === docObj) clearStreamListeners(globalThis);
        const stack = [doc];
        while (stack.length) {
            const node = stack.pop();
            for (const id of host.navList(node[ID], 'childNodes')) stack.push(wrapNode(id));
            clearStreamListeners(node);
            if (node._attachedShadow instanceof DocumentFragment) clearStreamListeners(node._attachedShadow);
            if (node instanceof Element) {
                for (const name of host.attrNames(node[ID])) handlerValues.get(name)?.set(node, null);
            }
        }
        while (doc.lastChild) doc.removeChild(doc.lastChild);
    }
    function writeStream(doc, parts, newline) {
        const text = parts.map(v => `${v}`).join('') + (newline ? '\n' : '');
        checkStreamDocument(doc);
        if (!streams.get(doc)?.feed) openStream(doc);
        const stream = streams.get(doc);
        if (!stream?.feed) return;
        let input = stream.high + text;
        const last = input.charCodeAt(input.length - 1);
        stream.high = last >= 0xd800 && last <= 0xdbff ? input.slice(-1) : '';
        if (stream.high) input = input.slice(0, -1);
        try { stream.feed(input.toWellFormed(), false); }
        catch (e) { streams.delete(doc); throw e; }
    }
    const iteratorKey = Symbol();
    function createTraversal(doc, ctor, root, whatToShow, filter) {
        if (!(doc instanceof Document) || nodeCache.get(doc[ID]) !== doc) throw new TypeError('Expected a Document');
        requireNodeId(root);
        const mask = whatToShow >>> 0;
        if (filter !== null && typeof filter !== 'object' && typeof filter !== 'function')
            throw new TypeError('Expected a NodeFilter');
        return new ctor(iteratorKey, root, mask, filter);
    }
    class NodeIterator {
        #root; #mask; #filter; #cursor; #accept; #active = false; #attrBefore = true;
        constructor(key = undefined, root, mask, filter) {
            if (key !== iteratorKey) throw new TypeError('Illegal constructor');
            this.#root = root;
            this.#mask = mask;
            this.#filter = filter;
            if (!attrData.has(root)) this.#cursor = host.createNodeIterator(root[ID], mask);
            if (filter !== null) this.#accept = id => {
                const node = this.#cursor ? wrapNode(id) : root;
                this.#active = true;
                try {
                    const value = typeof filter === 'function' ? filter(node) : filter.acceptNode(node);
                    return (+value & 0xffff) === 1;
                } finally { this.#active = false; }
            };
        }
        get root() { return this.#root; }
        get whatToShow() { return this.#mask; }
        get filter() { return this.#filter; }
        get referenceNode() { return this.#cursor ? wrapNode(this.#cursor('reference')) : this.#root; }
        get pointerBeforeReferenceNode() { return this.#cursor ? !!this.#cursor('before') : this.#attrBefore; }
        #traverse(forward) {
            if (this.#active) throw new DOMException('Recursive NodeIterator filter', 'InvalidStateError');
            if (this.#cursor) {
                const op = forward ? 'next' : 'previous';
                return wrapNode(this.#accept ? this.#cursor(op, this.#accept) : this.#cursor(op));
            }
            // Attr wrappers have no native tree position and can only visit themselves.
            if (this.#attrBefore !== forward || !(this.#mask & 2) || (this.#accept && !this.#accept())) return null;
            this.#attrBefore = !forward;
            return this.#root;
        }
        nextNode() { return this.#traverse(true); }
        previousNode() { return this.#traverse(false); }
        detach() {
            if (!(#root in this)) throw new TypeError('Expected a NodeIterator');
        }
    }
    for (const name of ['root','whatToShow','filter','referenceNode','pointerBeforeReferenceNode','nextNode','previousNode','detach'])
        Object.defineProperty(NodeIterator.prototype, name, {enumerable:true});
    Object.defineProperty(NodeIterator.prototype, Symbol.toStringTag, {value:'NodeIterator', configurable:true});
    globalThis.NodeIterator = NodeIterator;

    function walkerRelative(node, relation) {
        if (attrData.has(node)) return null;
        const id = host.navOne(node[ID], relation);
        return id ? nodeCache.get(id) || wrapNode(id) : null;
    }
    class TreeWalker {
        #root; #mask; #filter; #current; #active = false;
        constructor(key = undefined, root, mask, filter) {
            if (key !== iteratorKey) throw new TypeError('Illegal constructor');
            this.#current = this.#root = root;
            this.#mask = mask;
            this.#filter = filter;
        }
        get root() { return this.#root; }
        get whatToShow() { return this.#mask; }
        get filter() { return this.#filter; }
        get currentNode() { return this.#current; }
        set currentNode(node) { requireNodeId(node); this.#current = node; }
        #accept(node) {
            if (this.#active) throw new DOMException('Recursive TreeWalker filter', 'InvalidStateError');
            if (this.#mask !== 0xffffffff && !(this.#mask & (1 << (host.nodeType(node[ID]) - 1)))) return 3;
            const filter = this.#filter;
            if (filter === null) return 1;
            this.#active = true;
            try {
                return +(typeof filter === 'function' ? filter(node) : filter.acceptNode(node)) & 0xffff;
            } finally { this.#active = false; }
        }
        parentNode() {
            let node = this.#current;
            while (node !== this.#root && (node = walkerRelative(node, 'parentNode'))) {
                if (this.#accept(node) === 1) return this.#current = node;
            }
            return null;
        }
        #child(child, sibling) {
            let node = walkerRelative(this.#current, child);
            while (node) {
                const result = this.#accept(node);
                if (result === 1) return this.#current = node;
                let next = result === 3 && walkerRelative(node, child);
                while (!next) {
                    next = walkerRelative(node, sibling);
                    if (next) break;
                    node = walkerRelative(node, 'parentNode');
                    if (!node || node === this.#root || node === this.#current) return null;
                }
                node = next;
            }
            return null;
        }
        firstChild() { return this.#child('firstChild', 'nextSibling'); }
        lastChild() { return this.#child('lastChild', 'previousSibling'); }
        #sibling(sibling, child) {
            let node = this.#current;
            while (node !== this.#root) {
                let next = walkerRelative(node, sibling);
                while (next) {
                    node = next;
                    const result = this.#accept(node);
                    if (result === 1) return this.#current = node;
                    next = (result !== 2 && walkerRelative(node, child)) || walkerRelative(node, sibling);
                }
                node = walkerRelative(node, 'parentNode');
                if (!node || node === this.#root || this.#accept(node) === 1) break;
            }
            return null;
        }
        nextSibling() { return this.#sibling('nextSibling', 'firstChild'); }
        previousSibling() { return this.#sibling('previousSibling', 'lastChild'); }
        nextNode() {
            let node = this.#current, result = 1;
            if (attrData.has(node)) return null;
            const root = this.#root[ID] || 0;
            for (;;) {
                const id = host.nextTraversalNode(root, node[ID], result !== 2);
                if (!id) return null;
                node = nodeCache.get(id) || wrapNode(id);
                result = this.#accept(node);
                if (result === 1) return this.#current = node;
            }
        }
        previousNode() {
            let node = this.#current;
            while (node !== this.#root) {
                let sibling;
                while ((sibling = walkerRelative(node, 'previousSibling'))) {
                    node = sibling;
                    let result = this.#accept(node), child;
                    while (result !== 2 && (child = walkerRelative(node, 'lastChild'))) {
                        node = child;
                        result = this.#accept(node);
                    }
                    if (result === 1) return this.#current = node;
                }
                node = walkerRelative(node, 'parentNode');
                if (!node) return null;
                if (this.#accept(node) === 1) return this.#current = node;
            }
            return null;
        }
    }
    for (const name of ['root','whatToShow','filter','currentNode','parentNode','firstChild','lastChild','previousSibling','nextSibling','previousNode','nextNode'])
        Object.defineProperty(TreeWalker.prototype, name, {enumerable:true});
    Object.defineProperty(TreeWalker.prototype, Symbol.toStringTag, {value:'TreeWalker', configurable:true});
    globalThis.TreeWalker = TreeWalker;

    class Document extends Node {
        constructor() { super(); initDocument(this, 'application/xml'); }
        open() {
            checkStreamDocument(this);
            if (arguments.length > 2) {
                if (this !== docObj) throw new DOMException('Window opening unavailable', 'InvalidAccessError');
                return host.openWindow(...arguments);
            }
            openStream(this);
            return this;
        }
        write(...parts) { writeStream(this, parts, false); }
        writeln(...parts) { writeStream(this, parts, true); }
        close() {
            checkStreamDocument(this);
            const stream = streams.get(this);
            if (!stream?.feed) return;
            try {
                if (stream.high) stream.feed('\uFFFD', false);
                stream.feed(null, false);
            } catch (e) { streams.delete(this); throw e; }
            stream.feed = null;
            const frame = streamFrames.get(this);
            stream.ready = 'interactive';
            this.dispatchEvent(new Event('readystatechange', {__trusted: true}));
            if (streams.get(this) !== stream) return;
            this.dispatchEvent(new Event('DOMContentLoaded', {bubbles: true, __trusted: true}));
            if (streams.get(this) !== stream) return;
            stream.ready = 'complete';
            this.dispatchEvent(new Event('readystatechange', {__trusted: true}));
            if (streams.get(this) !== stream) return;
            if (this === docObj) globalThis.dispatchEvent(new Event('load', {__trusted: true}));
            else if (frame) {
                const active = () => frame.element._frameState === frame.state && frame.element.isConnected;
                if (!active()) return;
                const win = this.defaultView, event = new Event('load', {__trusted: true});
                win.dispatchEvent(event);
                if (typeof win.onload === 'function') {
                    try { win.onload(event); } catch (err) { reportListenerError(err); }
                }
                if (streams.get(this) === stream && active()) frame.element.dispatchEvent(new Event('load', {__trusted: true}));
            }
        }
        get implementation() {
            let impl = implementations.get(this);
            if (!impl) {
                impl = Object.create(DOMImplementation.prototype);
                implementations.set(this, impl);
                implementationDocs.set(impl, this);
            }
            return impl;
        }
        get doctype() { return wrapNode(host.navOne(this[ID], 'doctype')); }
        get charset() { return this.characterSet; }
        get inputEncoding() { return this.characterSet; }
        queryCommandSupported(command) { return textCommands.has(String(command).toLowerCase()); }
        queryCommandEnabled(command) { return Boolean(commandControl(this, String(command).toLowerCase())); }
        execCommand(command, showUI = false, value = '') {
            command = String(command).toLowerCase();
            const el = commandControl(this, command);
            if (!el || executingCommand) return false;
            executingCommand = true;
            try {
                const current = el.value;
                let start = host.getControlSelection(el[ID], 0), end = host.getControlSelection(el[ID], 1);
                let data, inputType;
                switch (command) {
                case 'selectall':
                    if (selectionUnavailable(el)) host.setControlSelection(el[ID], 0, current.length, 0);
                    else el.setSelectionRange(0, current.length);
                    return true;
                case 'delete':
                case 'forwarddelete':
                    if (start === end) {
                        if (command === 'delete') {
                            if (!start) return true;
                            start -= /[\uD800-\uDBFF][\uDC00-\uDFFF]$/.test(current.slice(0, start)) ? 2 : 1;
                        } else {
                            if (end === current.length) return true;
                            end += current.codePointAt(end) > 0xffff ? 2 : 1;
                        }
                    }
                    data = '';
                    inputType = command === 'delete' ? 'deleteContentBackward' : 'deleteContentForward';
                    break;
                case 'insertparagraph':
                case 'insertlinebreak':
                    data = '\n';
                    inputType = command === 'insertparagraph' ? 'insertParagraph' : 'insertLineBreak';
                    break;
                default:
                    data = String(value);
                    if (command === 'inserthtml') data = host.textFromHTML(data);
                    inputType = 'insertText';
                }
                const inserted = editControlText(el, data, start, end);
                if (inserted !== null && (start !== end || inserted)) {
                    el.dispatchEvent(new InputEvent('input', {bubbles: true, composed: true, __trusted: true,
                        inputType, data: inputType === 'insertText' ? inserted : null}));
                }
                return true;
            } finally {
                executingCommand = false;
            }
        }
        get URL() { return this === docObj ? host.docStr('url') : host.parsedDocumentInfo(this[ID], false); }
        get documentURI() { return this === docObj ? host.docStr('url') : host.parsedDocumentInfo(this[ID], false); }
        get origin() { return host.docStr('origin'); }
        get domain() { return host.docStr('domain'); }
        set domain(_v) { return false; }
        get compatMode() { return this === docObj ? host.docStr('compatMode') : host.parsedDocumentInfo(this[ID], true); }
        get characterSet() { return this === docObj ? (mainEncoding ??= host.docStr('encoding')) : responseEncodings.get(this) ?? 'UTF-8'; }
        get contentType() { return this === docObj ? primaryContentType : secondaryTypes.get(this) ?? host.getContent(this[ID], 'documentType'); }
        get readyState() { return streams.get(this)?.ready ?? 'complete'; }
        get cookie() { return this === docObj ? host.docStr('cookie') : ''; }
        set cookie(v) { if (this === docObj) host.setDocCookie(String(v ?? '')); }
        get defaultView() {
            if (this !== docObj) return null;
            host.docStr('url');
            return globalThis;
        }
        set defaultView(_v) { return false; }
        get title() { return this === docObj ? host.docStr('title') : (this.querySelector('title')?.textContent || '').replace(/[\t\n\f\r ]+/g, ' ').replace(/^ | $/g, ''); }
        set title(v) {
            if (this !== docObj) {
                const head = this.head;
                if (head) (head.querySelector('title') || head.appendChild(this.createElement('title'))).textContent = v;
                return;
            }
            host.setDocTitle(String(v ?? ''));
            const target = this.head || this.documentElement;
            if (target && typeof globalThis.__notifyMutation === 'function') {
                globalThis.__notifyMutation('childList', target, {});
            }
        }
        get dir() {
            const root=this.documentElement;
            return root instanceof HTMLHtmlElement ? root.dir : '';
        }
        set dir(v) {
            const root=this.documentElement;
            if (root instanceof HTMLHtmlElement) root.dir=v;
        }
        get rootElement() {
            const root = this.documentElement;
            return root?.localName === 'svg' && root.namespaceURI === 'http://www.w3.org/2000/svg' ? root : null;
        }
        get documentElement() { return this === docObj ? documentNode('documentElement') : wrapNode(host.navOne(this[ID], 'documentElement')); }
        get scrollingElement() { return this.documentElement || this.body; }
        get head() { return this === docObj ? documentNode('head') : this.querySelector('html > head'); }
        get currentScript() { return this === docObj ? wrapNode(host.docNode('currentScript')) : null; }
        get body() {
            if (this === docObj) return documentNode('body');
            const id = host.navOne(this[ID], 'body');
            return nodeCache.get(id) ?? wrapNode(id);
        }
        set body(value) {
            if (value != null && !(value instanceof HTMLElement)) throw new TypeError('Expected an HTMLElement');
            if (!(value instanceof HTMLBodyElement || value instanceof HTMLFrameSetElement))
                throw new DOMException('Expected a body or frameset', 'HierarchyRequestError');
            const current = this.body;
            if (value === current) return;
            const root = this.documentElement;
            if (!root) throw new DOMException('Document has no root element', 'HierarchyRequestError');
            if (current) root.replaceChild(value, current);
            else root.appendChild(value);
        }
        get forms() { return collection(this, 'htmlElements', 'form'); }
        get scripts() { return collection(this, 'htmlElements', 'script'); }
        get links() { return collection(this, 'htmlElements', 'a[href], area[href]'); }
        get images() { return collection(this, 'htmlElements', 'img'); }
        get anchors() { return collection(this, 'htmlElements', 'a[name]'); }
        hasFocus() { return true; }
        get activeElement() {
            if (this !== docObj) return this.body || this.documentElement;
            if (globalThis.__iframeFocusedOwner && globalThis.__iframeFocusedOwner.isConnected) {
                return globalThis.__iframeFocusedOwner;
            }
            const el = wrapNode(host.docNode('activeElement'));
            if (el && el._shadowRootOwner && el._shadowRootOwner.host) {
                return el._shadowRootOwner.host;
            }
            return el;
        }
        hasFocus() { return this === docObj && this._hasFocus !== false && !this.hidden; }
        getSelection() { return this === docObj ? globalThis.getSelection() : null; }
        get children() { return collection(this, 'children'); }
        get firstElementChild() { return this.documentElement; }
        get lastElementChild() { return this.documentElement; }
        get childElementCount() { return this.documentElement ? 1 : 0; }
        getElementById(id) { return wrapNode(host.queryOne(this[ID], 'getElementById', String(id))); }
        querySelector(sel) { return wrapNode(host.queryOne(this[ID], 'querySelector', String(sel))); }
        querySelectorAll(sel) { return host.queryList(this[ID], 'querySelectorAll', String(sel)).map(wrapNode); }
        getElementsByTagName(tag) {
            if (!arguments.length) throw new TypeError('Missing tag name');
            return collection(this, 'getElementsByTagName', `${tag}`);
        }
        getElementsByTagNameNS(ns, local) {
            if (arguments.length < 2) throw new TypeError('Expected namespace and local name');
            const namespace = ns == null ? '' : `${ns}`;
            return collection(this, 'getElementsByTagNameNS', `${local}`, namespace);
        }
        getElementsByClassName(cls) {
            if (!arguments.length) throw new TypeError('Missing class name');
            return collection(this, 'getElementsByClassName', `${cls}`);
        }
        createAttribute(name) {
            if (!arguments.length) throw new TypeError('Missing attribute name');
            name = `${name}`;
            checkAttributeName(name);
            if (this.contentType === 'text/html') name = asciiLowerName(name);
            return makeAttr(this, null, name, '', null, name, null);
        }
        createAttributeNS(ns, name) {
            if (arguments.length < 2) throw new TypeError('Expected namespace and qualified name');
            ns = ns == null || ns === '' ? null : `${ns}`; name = `${name}`;
            const local = attributeLocalName(ns, name);
            return makeAttr(this, null, name, '', ns, local, local === name ? null : name.slice(0, name.indexOf(':')));
        }
        createElement(tag) {
            if (!arguments.length) throw new TypeError('Missing local name');
            tag = typeof tag === 'string' ? tag : `${tag}`;
            if (this === primaryHtmlDocument) return wrapNode(host.createElement(tag), tag);
            const type = secondaryTypes.get(this) ?? host.getContent(this[ID], 'documentType');
            return owned(this, wrapNode(type === 'text/html' ? host.createElement(tag) :
                host.createNode('xmlElement', type === 'application/xhtml+xml' ? htmlNS : '', tag)));
        }
        createElementNS(ns, tag) {
            if (arguments.length < 2) throw new TypeError('Expected namespace and qualified name');
            return owned(this, wrapNode(host.createNode('elementNS', ns == null ? '' : `${ns}`, `${tag}`)));
        }
        createCDATASection(data) {
            if (!arguments.length) throw new TypeError('Expected CDATA');
            data = `${data}`;
            if (this.contentType === 'text/html') throw new DOMException('HTML document', 'NotSupportedError');
            if (data.includes(']]>')) throw new DOMException('Invalid CDATA', 'InvalidCharacterError');
            return owned(this, wrapNode(host.createDataNode(4, data)));
        }
        createTextNode(data) {
            if (!arguments.length) throw new TypeError('Expected text data');
            return owned(this, new Text(typeof data === 'string' ? data : `${data}`));
        }
        createProcessingInstruction(target, data) {
            if (arguments.length < 2) throw new TypeError('Expected target and data');
            target = `${target}`; data = `${data}`;
            if (!xmlName.test(target) || data.includes('?>')) throw new DOMException('Invalid processing instruction', 'InvalidCharacterError');
            return owned(this, wrapNode(host.createDataNode(7, data, target)));
        }
        createComment(data) {
            if (!arguments.length) throw new TypeError('Expected comment data');
            return owned(this, new Comment(typeof data === 'string' ? data : `${data}`));
        }
        createDocumentFragment() { return owned(this, wrapNode(host.createNode('fragment', '', ''))); }
        createEvent(interfaceName) {
            if (!arguments.length) throw new TypeError('Expected an event interface');
            const name = typeof interfaceName === 'string' ? interfaceName : `${interfaceName}`;
            let constructor = name === lastEventSpelling ? lastEventInterface : legacyEventInterfaces[name];
            if (!constructor) {
                constructor = !nonASCII.test(name) && legacyEventInterfaces[name.toLowerCase()];
                if (!constructor) throw new DOMException('Unsupported event interface', 'NotSupportedError');
                // Keep repeated mixed-case calls cheap without retaining arbitrary spellings.
                lastEventSpelling = name;
                lastEventInterface = constructor;
            }
            const event = constructor === TextEvent ? Reflect.construct(UIEvent, [''], TextEvent) : new constructor('', null);
            event[EV_STATE].initialized = false;
            return event;
        }
        elementFromPoint(x, y) {
            if (this !== docObj && (!(this instanceof Document) || !Object.hasOwn(this, ID))) throw new TypeError('Expected a Document');
            if (arguments.length < 2) throw new TypeError('Expected two coordinates');
            const cx = +x;
            if (!Number.isFinite(cx)) throw new TypeError('Expected a finite coordinate');
            const cy = +y;
            if (!Number.isFinite(cy)) throw new TypeError('Expected a finite coordinate');
            if (this !== docObj) return null;
            // The viewport clips the rounded CSS pixel containing the query.
            if (cx <= -0.5 || cy <= -0.5 || cx >= globalThis.innerWidth - 0.5 || cy >= globalThis.innerHeight - 0.5) return null;
            if (globalThis.__lastScrolledElement && globalThis.__lastScrolledElement.isConnected) {
                const protoStr = String((globalThis.location && globalThis.location.protocol) || '');
                const hostStr = String((globalThis.location && globalThis.location.host) || '');
                const hostnameStr = String((globalThis.location && globalThis.location.hostname) || '');
                const isLivePublicHttps = protoStr === 'https:' && Boolean(hostnameStr) && !/^(localhost\.?|127\.0\.0\.1|\[::1\]|example\.com)(:|$)/i.test(hostStr) && !/\.(test|example|local|invalid)\.?$/i.test(hostnameStr);
                if (isLivePublicHttps || (typeof globalThis.__lastScrolledElement.closest === 'function' && globalThis.__lastScrolledElement.closest('faceplate-text-input, faceplate-form, auth-flow-login'))) {
                    const sr = globalThis.__lastScrolledElement.getBoundingClientRect();
                    if (sr.width > 0 && sr.height > 0 && cx >= sr.left - 2 && cx <= sr.right + 2 && cy >= sr.top - 2 && cy <= sr.bottom + 2) {
                        return globalThis.__lastScrolledElement;
                    }
                }
            }
            const sx = globalThis.__viewportScrollX || 0;
            const sy = globalThis.__viewportScrollY || 0;
            const hitScrolled = wrapNode(host.elementFromPoint(cx + sx, cy + sy));
            if ((!sx && !sy) || (hitScrolled && hitScrolled.localName !== 'html' && hitScrolled.localName !== 'body')) {
                return hitScrolled;
            }
            const hitUnscrolled = wrapNode(host.elementFromPoint(cx, cy));
            return hitUnscrolled || hitScrolled;
        }
        elementsFromPoint(x, y) {
            const out = [];
            let cur = this.elementFromPoint(x, y);
            while (cur && cur.nodeType === 1) {
                out.push(cur);
                cur = cur.parentElement;
            }
            return out;
        }
        importNode(node, deep = false) {
            if (!(node instanceof Node)) throw new TypeError('Expected a Node');
            if (node.nodeType === 9 || node.host && node.nodeType === 11) throw new DOMException('Cannot import this node', 'NotSupportedError');
            const copy = node.cloneNode(Boolean(deep));
            if (attrData.has(copy)) attrData.get(copy).doc = this;
            else host.setNodeDocument(copy[ID], this[ID]);
            return copy;
        }
        adoptNode(node) {
            if (!(node instanceof Node)) throw new TypeError('Expected a Node');
            if (node.nodeType === 9) throw new DOMException('Cannot adopt a document', 'NotSupportedError');
            if (node.nodeType === 11 && node.host) throw new DOMException('Cannot adopt a shadow root', 'HierarchyRequestError');
            if (attrData.has(node)) {
                if (node.ownerElement) removeAttrNode(node.ownerElement, node);
                currentAttr(node).doc = this;
            } else {
                host.setNodeDocument(node[ID], this[ID]);
                if (node.parentNode) node.parentNode.removeChild(node);
            }
            return node;
        }
        createNodeIterator(root, whatToShow = 0xffffffff, filter = null) {
            return createTraversal(this, NodeIterator, root, whatToShow, filter);
        }
        createTreeWalker(root, whatToShow = 0xffffffff, filter = null) {
            return createTraversal(this, TreeWalker, root, whatToShow, filter);
        }
    }

    class HTMLHtmlElement extends HTMLElement {
        get version() { return this.getAttribute('version') ?? ''; }
        set version(value) { this.setAttribute('version', value); }
    }
    class HTMLLinkElement extends HTMLElement {}
    class HTMLSlotElement extends HTMLElement {
        assign(...nodes) {
            for(const node of nodes) if(!(node instanceof Element || node instanceof Text))
                throw new TypeError('Expected an Element or Text');
            host.assignSlot(this[ID],nodes.map(requireNodeId));
        }
    }
    function setShadowOwner(node, root) {
        if (!node || typeof node !== 'object') return;
        host.setShadowParent(node[ID],root?.host?.[ID]??0);
        node._shadowRootOwner = root;
        if (typeof node.querySelectorAll === 'function')
            for (const desc of node.querySelectorAll('*')) desc._shadowRootOwner = root;
    }
    // Successful argument conversion leaves an empty fragment. Reuse it only
    // if the page never obtained a wrapper for it (including during reentry).
    const replacementFragments = new WeakMap();
    function replaceChildren(...nodes) {
        requireNodeId(this);
        if (!(this instanceof Element || this instanceof Document || this instanceof DocumentFragment))
            throw new TypeError('Expected a ParentNode');
        const backing = shadowHosts?.get(this) ?? this, id = backing[ID];
        const scoped = backing !== this || !!this._attachedShadow;
        let child = null, childId = 0, fragmentDoc;
        if (nodes.length) {
            // Web IDL converts all arguments before the DOM moves any input node.
            for (let i = 0; i < nodes.length; i++)
                if (!(nodes[i] instanceof Node)) nodes[i] = `${nodes[i]}`;
            let doc;
            for (let i = 0; i < nodes.length; i++)
                if (typeof nodes[i] === 'string') {
                    doc ??= this instanceof Document ? this : this.ownerDocument;
                    nodes[i] = doc.createTextNode(nodes[i]);
                }
            if (nodes.length === 1) {
                child = nodes[0];
                if (attrData.has(child)) throw new DOMException('Cannot insert an Attr', 'HierarchyRequestError');
                childId = requireNodeId(child);
            } else {
                fragmentDoc = doc ?? (this instanceof Document ? this : this.ownerDocument);
                childId = replacementFragments.get(fragmentDoc);
                if (childId) replacementFragments.delete(fragmentDoc);
                else {
                    childId = host.createNode('fragment', '', '');
                    if (fragmentDoc !== docObj) host.setNodeDocument(childId, fragmentDoc[ID]);
                }
                for (const node of nodes) {
                    if (attrData.has(node)) throw new DOMException('Cannot insert an Attr', 'HierarchyRequestError');
                    const wrapper = nodeCache.get(childId);
                    if (wrapper) {
                        insertNode(wrapper, node, host.append, null);
                        continue;
                    }
                    const nid = requireNodeId(node);
                    let source, moved, pos;
                    if (host.childListObservers) {
                        if (node instanceof DocumentFragment) {
                            source = node;
                            moved = host.navList(nid, 'childNodes').map(mutationNode);
                        } else {
                            pos = host.mutationPosition(childId, nid, 0, false);
                            if (pos?.[0] && pos[0] !== childId) source = mutationNode(pos[0]);
                            moved = [node];
                        }
                    }
                    host.append(childId, nid, 0);
                    if (source && moved.length) globalThis.__notifyMutation('childList', source, {
                        removedNodes: moved, previousSibling: mutationNode(pos?.[1]), nextSibling: mutationNode(pos?.[2])
                    });
                }
            }
        }
        const observed = host.childListObservers;
        let added, removed, source, position;
        if (observed || scoped) {
            removed = host.navList(id, 'childNodes').map(mutationNode);
            if (scoped) removed = removed.filter(n => backing !== this
                ? n._shadowRootOwner === this : n._shadowRootOwner !== this._attachedShadow);
            if (fragmentDoc || child instanceof DocumentFragment) {
                added = host.navList(childId, 'childNodes').map(mutationNode);
                if (added.length) source = child ?? nodeCache.get(childId);
            } else {
                added = child ? [child] : [];
                if (observed && child) {
                    position = host.mutationPosition(id, childId, 0, false);
                    source = mutationNode(position?.[0]);
                    if (shadowHosts?.get(child._shadowRootOwner) === source && source)
                        source = child._shadowRootOwner;
                }
            }
        }
        // The original subtree still observes the source removal when replacing
        // an ancestor detaches that source before its child is adopted.
        const formerAncestor = source && source !== this && !scoped && host.contains(id, source[ID]) ? this : null;
        let effects;
        if (scoped) {
            // Shadow and light children share native storage. Validate the insertion
            // before removing anything, and only remove children of this logical parent.
            if (child === this) throw new DOMException('Cannot insert a node into itself', 'HierarchyRequestError');
            if (childId) effects = host.append(id, childId, 0);
            const retained = new Set(added);
            for (const old of removed) if (!retained.has(old)) {
                const work = host.removeChild(id, old[ID], 0);
                if (work) detachFrames(work[1]);
            }
            for (const node of added)
                if (backing !== this || node._shadowRootOwner) setShadowOwner(node, backing !== this ? this : null);
        } else {
            effects = host.replaceChildren(id, childId);
            if (effects) detachFrames(effects[2]);
        }
        if (fragmentDoc && !nodeCache.has(childId)) replacementFragments.set(fragmentDoc, childId);
        if (observed) {
            if (source && source !== this) globalThis.__notifyMutation('childList', source, {
                removedNodes: added, previousSibling: mutationNode(position?.[1]), nextSibling: mutationNode(position?.[2])
            }, formerAncestor);
            if (added.length || removed.length) globalThis.__notifyMutation('childList', this, {
                addedNodes: added, removedNodes: removed
            });
        }
        if (effects) finishInsertion(effects);
        for (const node of nodes) if (node instanceof HTMLLinkElement) queueLinkLoad(node);
    }
    for (const proto of [Element.prototype, DocumentFragment.prototype, Document.prototype])
        Object.defineProperty(proto, 'replaceChildren', {value: replaceChildren, writable: true, configurable: true, enumerable: true});

    function queueLinkLoad(link) {
        if (link._linkLoaded) return;
        link._linkLoaded = true;
        Promise.resolve().then(() => link.dispatchEvent(new Event('load')));
    }
    class HTMLScriptElement extends HTMLElement {
        get event() { return host.attrNS('get', this[ID], null, 'event', '') ?? ''; }
        set event(value) { writeAttributeNS(this, 'set', null, 'event', 'event', `${value}`); }
        get htmlFor() { return host.attrNS('get', this[ID], null, 'for', '') ?? ''; }
        set htmlFor(value) { writeAttributeNS(this, 'set', null, 'for', 'for', `${value}`); }
        get integrity() { return this.getAttributeNS(null, 'integrity') ?? ''; }
        set integrity(value) { this.setAttributeNS(null, 'integrity', value); }
        get noModule() { return this.hasAttributeNS(null, 'nomodule'); }
        set noModule(value) {
            if (value) this.setAttributeNS(null, 'nomodule', '');
            else this.removeAttributeNS(null, 'nomodule');
        }
        get type() { return this.getAttribute('type') ?? ''; }
        set type(value) { this.setAttribute('type', value); }
        get text() {
            let text = '';
            for (const child of this.childNodes) if (child instanceof Text) text += child.data;
            return text;
        }
        set text(value) { this.textContent = `${value}`; }
        get async() { return host.scriptAsync(this[ID]); }
        set async(value) {
            host.clearForceAsync(this[ID]);
            if (value) this.setAttributeNS(null, 'async', '');
            else this.removeAttributeNS(null, 'async');
        }
    }
    Object.defineProperty(HTMLScriptElement.prototype, 'crossOrigin', Object.getOwnPropertyDescriptor(SVGScriptElement.prototype, 'crossOrigin'));
    Object.defineProperty(SVGScriptElement.prototype, 'async', Object.getOwnPropertyDescriptor(HTMLScriptElement.prototype, 'async'));
    class HTMLHeadElement extends HTMLElement {}
    class HTMLTitleElement extends HTMLElement {}
    const templateContents = new WeakMap();
    class HTMLTemplateElement extends HTMLElement {
        get content() {
            let fragment = templateContents.get(this);
            if (!fragment) {
                hasSecondaryDocuments = true;
                fragment = wrapNode(host.navOne(this[ID], 'templateContent'));
                templateContents.set(this, fragment);
            }
            return fragment;
        }
    }
    class HTMLSpanElement extends HTMLElement {}
    class HTMLParagraphElement extends HTMLElement {
        get align() { return this.getAttribute('align') ?? ''; }
        set align(value) { this.setAttribute('align', value); }
    }
    class HTMLUnknownElement extends HTMLElement {}
    class HTMLDivElement extends HTMLElement {
        get align() { return this.getAttribute('align') ?? ''; }
        set align(value) { this.setAttribute('align', value); }
    }
    class HTMLBodyElement extends HTMLElement {}
    class HTMLFrameSetElement extends HTMLElement {}
    class HTMLAnchorElement extends HTMLElement {}
    class HTMLAreaElement extends HTMLElement {}
    const scalarHref = Function.prototype.call.bind(String.prototype.toWellFormed);
    const hyperlinkCache = new WeakMap();
    function hyperlink(element) {
        const raw = host.attrNS('get', element[ID], null, 'href', '') ?? null;
        const base = host.nodeBaseURI(element[ID]);
        let link = hyperlinkCache.get(element);
        if (!link || link.raw !== raw || link.base !== base) {
            link = {raw, base, url: raw === null ? null : host.parseURL(raw, base)};
            hyperlinkCache.set(element, link);
        }
        return link;
    }
    for (const field of ['href', 'origin', 'protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'hash']) {
        const descriptor = {
            configurable: true, enumerable: true,
            get() {
                const link = hyperlink(this);
                return link.url ? link.url[field] : field === 'href' ? scalarHref(link.raw ?? '') : field === 'protocol' ? ':' : '';
            }
        };
        if (field !== 'origin') descriptor.set = function(value) {
            const v = scalarHref(`${value}`);
            if (field === 'href') { this.setAttribute('href', v); return; }
            const link = hyperlink(this);
            if (link.url) this.setAttribute('href', host.parseURL(link.url.href, null, field, v).href);
        };
        Object.defineProperty(HTMLAnchorElement.prototype, field, descriptor);
        Object.defineProperty(HTMLAreaElement.prototype, field, descriptor);
    }
    for (const proto of [HTMLAnchorElement.prototype, HTMLAreaElement.prototype]) {
        Object.defineProperty(proto, 'toString', {
            configurable: true, enumerable: true, writable: true, value() { return this.href; }
        });
    }
    // Node wrappers already live in nodeCache until the page closes. Keep the native
    // value in sync when several inputs share a drag store's live list.
    const selectedFiles = new Map();
    const selectedList = selectedFiles.get.bind(selectedFiles);
    const setSelection = selectedFiles.set.bind(selectedFiles);
    const clearSelection = selectedFiles.delete.bind(selectedFiles);
    const forEachSelection = selectedFiles.forEach.bind(selectedFiles);
    const noSelection = /^(?:hidden|email|date|month|week|time|datetime-local|number|range|color|checkbox|radio|file|submit|image|reset|button)$/i;
    const selectEvents = [];
    let nextSelectEvent = 0;
    function fireSelectEvent() {
        const el = selectEvents[nextSelectEvent++];
        if (nextSelectEvent === selectEvents.length) {
            selectEvents.length = nextSelectEvent = 0;
        } else {
            if (nextSelectEvent * 2 >= selectEvents.length) {
                selectEvents.splice(0, nextSelectEvent);
                nextSelectEvent = 0;
            }
            setTimeout(fireSelectEvent, 0);
        }
        el.dispatchEvent(new Event('select', { bubbles: true, __trusted: true }));
    }
    function selectionUnavailable(el) {
        return el instanceof HTMLInputElement && noSelection.test(el.getAttribute('type'));
    }
    function requireSelection(el) {
        if (selectionUnavailable(el)) throw new DOMException('Input type has no text selection', 'InvalidStateError');
    }
    function inputTypeChanged(el, oldType, type) {
        if (noSelection.test(oldType) && !noSelection.test(type)) {
            host.setControlSelection(el[ID], 0, 0, 0);
        }
        if (type.toLowerCase() !== 'file') clearSelection(el);
    }
    function syncFilename(el, files) {
        host.setControlValue(el[ID], files.length ? 'C:\\fakepath\\' + files[0].name : '');
    }
    host.fileListChanged = entries => {
        forEachSelection((list, input) => {
            if (host.fileListEntries(list) === entries) syncFilename(input, entries);
        });
    };
    const InputDate = Date;
    const dateTimeValue = Function.prototype.call.bind(InputDate.prototype.getTime);
    class HTMLInputElement extends HTMLElement {
        get files() {
            if (this.type !== 'file') return null;
            let list = selectedList(this);
            if (!list) setSelection(this, list = host.makeFileList());
            return list;
        }
        set files(list) {
            if (list == null) return;
            const entries = host.fileListEntries(list);
            if (!entries) throw new TypeError('Expected a FileList');
            if (this.type !== 'file') return;
            setSelection(this, list);
            syncFilename(this, entries);
        }
        get value() { return host.getControlValue(this[ID]); }
        set value(v) {
            const str = String(v ?? '');
            const type = this.getAttribute('type');
            if (type && type.toLowerCase() === 'file') {
                if (str !== '') throw new DOMException('Cannot assign a filename', 'InvalidStateError');
                clearSelection(this);
            }
            host.setControlValue(this[ID], str);
        }
        stepUp(n = 1) {
            if (!host.stepInput(this[ID], 1, n | 0)) throw new DOMException('No allowed value step', 'InvalidStateError');
        }
        stepDown(n = 1) {
            if (!host.stepInput(this[ID], -1, n | 0)) throw new DOMException('No allowed value step', 'InvalidStateError');
        }
        get valueAsNumber() { return host.inputValueAsNumber(this.type, this.value); }
        set valueAsNumber(v) {
            const number = +v;
            if (number === Infinity || number === -Infinity) throw new TypeError('Expected a finite number or NaN');
            const value = host.inputNumberValue(this.type, number);
            if (value == null) throw new DOMException('Input has no numeric value', 'InvalidStateError');
            this.value = value;
        }
        get valueAsDate() {
            const type = this.type;
            if (!['date', 'month', 'week', 'time'].includes(type)) return null;
            const ms = type === 'month' ? host.inputValueAsNumber('date', this.value + '-01') : this.valueAsNumber;
            const date = new InputDate(ms);
            return Number.isNaN(dateTimeValue(date)) ? null : date;
        }
        set valueAsDate(v) {
            const ms = v == null ? NaN : dateTimeValue(v);
            const type = this.type;
            if (!['date', 'month', 'week', 'time'].includes(type)) throw new DOMException('Input has no date value', 'InvalidStateError');
            this.value = type === 'month' ? host.inputNumberValue('date', ms).slice(0, -3) : host.inputNumberValue(type, ms);
        }
        get alpha() { return this.hasAttribute('alpha'); }
        set alpha(v) { this.toggleAttribute('alpha', Boolean(v)); }
        get colorSpace() {
            return /^display-p3$/i.test(this.getAttribute('colorspace')) ? 'display-p3' : 'limited-srgb';
        }
        set colorSpace(v) { this.setAttribute('colorspace', `${v}`); }
        get pattern() { return this.getAttribute('pattern') ?? ''; }
        set pattern(v) { this.setAttribute('pattern', String(v)); }
        get min() { return this.getAttribute('min') ?? ''; }
        set min(v) { this.setAttribute('min', String(v)); }
        get max() { return this.getAttribute('max') ?? ''; }
        set max(v) { this.setAttribute('max', String(v)); }
        get step() { return this.getAttribute('step') ?? ''; }
        set step(v) { this.setAttribute('step', String(v)); }
        get defaultValue() { return this.getAttribute('value') ?? ''; }
        set defaultValue(v) { this.setAttribute('value', String(v ?? '')); }
        get checked() { return Boolean(host.getControlFlag(this[ID], 'checked')); }
        set checked(v) { host.setControlFlag(this[ID], 'checked', Boolean(v)); }
        get defaultChecked() { return this.hasAttribute('checked'); }
        set defaultChecked(v) {
            if (v) this.setAttribute('checked', '');
            else this.removeAttribute('checked');
        }
        get type() {
            const raw = this.getAttribute('type');
            if (!raw) return 'text';
            const type = raw.toLowerCase();
            return noSelection.test(type) || /^(?:text|search|tel|url|password)$/.test(type) ? type : 'text';
        }
        set type(v) { this.setAttribute('type', String(v ?? 'text')); }
        get name() { return this.getAttribute('name') ?? ''; }
        set name(v) { this.setAttribute('name', String(v ?? '')); }
    }
    class HTMLTextAreaElement extends HTMLElement {
        get value() { return host.getControlValue(this[ID]); }
        set value(v) {
            host.setControlValue(this[ID], typeof v === 'string' ? v : String(v ?? ''));
        }
        get defaultValue() { return host.getContent(this[ID], 'getChildText'); }
        set defaultValue(v) { this.textContent = String(v ?? ''); }
    }
    for (const proto of [HTMLInputElement.prototype, HTMLTextAreaElement.prototype]) {
        Object.defineProperty(proto, Symbol.toStringTag, { value: proto.constructor.name, configurable: true });
        for (const prop of ['maxLength', 'minLength']) {
            const attr = prop.toLowerCase();
            Object.defineProperty(proto, prop, {
                configurable: true, enumerable: true,
                get() { return host.controlLengthLimit(this[ID], attr); },
                set(v) {
                    const n = v | 0;
                    if (n < 0) throw new DOMException('Length must be nonnegative', 'IndexSizeError');
                    this.setAttribute(attr, String(n));
                },
            });
        }
        Object.defineProperty(proto, 'readOnly', {
            configurable: true, enumerable: true,
            get() { return this.hasAttribute('readonly'); },
            set(value) { this.toggleAttribute('readonly', Boolean(value)); },
        });
    }
    class HTMLButtonElement extends HTMLElement {
        get value() { return this.getAttribute('value') ?? ''; }
        set value(v) { this.setAttribute('value', String(v ?? '')); }
    }
    class HTMLOptionElement extends HTMLElement {
        get value() {
            const attr = this.getAttribute('value');
            return attr !== null ? attr : (this.textContent || '').trim();
        }
        set value(v) { this.setAttribute('value', String(v ?? '')); }
    }
    class HTMLSelectElement extends HTMLElement {
        add(item, before = null) {
            if (!(item instanceof HTMLOptionElement) && !(item instanceof HTMLElement && item.localName === 'optgroup')) {
                throw new TypeError('Expected an option or optgroup');
            }
            if (item.contains(this)) throw new DOMException('Cannot insert an ancestor', 'HierarchyRequestError');
            if (before !== null && !(before instanceof HTMLElement)) before = this.options[before | 0] ?? null;
            if (before !== null && (before === this || !this.contains(before))) {
                throw new DOMException('Reference is not a descendant of the select', 'NotFoundError');
            }
            if (item !== before) (before?.parentNode ?? this).insertBefore(item, before);
        }
        get value() {
            const idx = this.selectedIndex;
            const opts = this.options;
            if (idx >= 0 && idx < opts.length) {
                return opts[idx].value;
            }
            return host.getControlValue(this[ID]);
        }
        set value(v) {
            const str = String(v ?? '');
            host.setControlValue(this[ID], str);
            const opts = this.options;
            let matched = false;
            for (let i = 0; i < opts.length; i++) {
                const isMatch = !matched && opts[i].value === str;
                opts[i].selected = isMatch;
                if (isMatch) matched = true;
            }
        }
    }
    class HTMLFormElement extends HTMLElement {}
    class HTMLCanvasElement extends HTMLElement {
        get width() { return host.canvasSize(this[ID])[0]; }
        set width(value) {
            value=value>>>0;
            if(canvasPlaceholders.has(this)) throw new DOMException('Canvas control was transferred','InvalidStateError');
            this.setAttribute('width',String(value));
        }
        get height() { return host.canvasSize(this[ID])[1]; }
        set height(value) {
            value=value>>>0;
            if(canvasPlaceholders.has(this)) throw new DOMException('Canvas control was transferred','InvalidStateError');
            this.setAttribute('height',String(value));
        }
        transferControlToOffscreen() {
            if(!(this instanceof HTMLCanvasElement)) throw new TypeError('Expected a canvas');
            if(canvasPlaceholders.has(this) || this._ctx2d || this._ctxWebgl || this._ctxBitmap || this._ctxWebGPU)
                throw new DOMException('Canvas already has a context','InvalidStateError');
            const canvas=host.transferCanvas(this,host.canvasRtl(this[ID]));
            host.canvasPlaceholder(this);
            return canvas;
        }
    }
    Object.defineProperty(HTMLCanvasElement.prototype,Symbol.toStringTag,{value:'HTMLCanvasElement',configurable:true});
    function frameState(el, parentBaseUrl) {
        const cached = el?._frameState;
        if (cached?.fetchOk && cached.owner === docObj && cached.mockHtml === el._mockHtml &&
            host.canReuseMainFrame(el[ID])) return cached;
        return host.loadFrame(el, parentBaseUrl);
    }
    globalThis.__ensureIframeLoaded = frameState;
    class HTMLIFrameElement extends HTMLElement {
        get contentWindow() { return frameState(this)?.window ?? host.opaqueFrameWindow(this); }
        get contentDocument() { return frameState(this)?.document ?? null; }
        get srcdoc() { return this.getAttribute('srcdoc') ?? ''; }
        set srcdoc(value) { this.setAttribute('srcdoc', value); }
    }

    Object.defineProperties(HTMLElement.prototype, {
        paused: {
            configurable: true,
            get() { return this._paused ?? true; },
            set(v) { this._paused = Boolean(v); },
        },
        ended: {
            configurable: true,
            get() { return Boolean(this._ended); },
            set(v) { this._ended = Boolean(v); },
        },
        seeking: {
            configurable: true,
            get() { return Boolean(this._seeking); },
            set(v) { this._seeking = Boolean(v); },
        },
        readyState: {
            configurable: true,
            get() {
                if (typeof this._readyState === 'number') return this._readyState;
                if (this.srcObject) return 4;
                return 0;
            },
            set(v) { this._readyState = Number(v) || 0; },
        },
        error: {
            configurable: true,
            get() { return this._error ?? null; },
            set(v) { this._error = v; },
        },
        duration: {
            configurable: true,
            get() { return typeof this._duration === 'number' ? this._duration : NaN; },
            set(v) { this._duration = Number(v); },
        },
        muted: {
            configurable: true,
            get() { return this._muted ?? this.hasAttribute('muted'); },
            set(v) { this._muted = Boolean(v); },
        },
        volume: {
            configurable: true,
            get() { return this._volume ?? 1; },
            set(v) { this._volume = Math.max(0, Math.min(1, Number(v) || 0)); },
        },
        playbackRate: {
            configurable: true,
            get() { return this._playbackRate ?? 1; },
            set(v) { this._playbackRate = Number(v) || 1; },
        },
        currentTime: {
            configurable: true,
            get() { return this._currentTime || 0; },
            set(v) {
                const nextT = Math.max(0, Number(v) || 0);
                this._currentTime = nextT;
                this._ended = false;
                const srcUrl = this.src || this.getAttribute('src') || '';
                if (srcUrl && !srcUrl.startsWith('data:') && !srcUrl.startsWith('blob:')) {
                    this._seeking = true;
                    this.dispatchEvent(new Event('seeking'));
                    const byteRate = this._wavByteRate || 32000;
                    const startByte = 44 + Math.max(0, Math.floor(nextT * byteRate) & ~1);
                    const endByte = startByte + 4095;
                    globalThis.fetch(srcUrl, { headers: { Range: `bytes=${startByte}-${endByte}` } }).then(resp => {
                        this._seeking = false;
                        if (resp.status >= 400) {
                            this._error = { code: 4, message: 'MEDIA_ELEMENT_ERROR' };
                            this.dispatchEvent(new Event('error'));
                        } else {
                            this.dispatchEvent(new Event('timeupdate'));
                            this.dispatchEvent(new Event('seeked'));
                        }
                    }).catch(() => {
                        this._seeking = false;
                        this._error = { code: 4, message: 'MEDIA_ELEMENT_ERROR' };
                        this.dispatchEvent(new Event('error'));
                    });
                } else {
                    this.dispatchEvent(new Event('timeupdate'));
                    this.dispatchEvent(new Event('seeked'));
                }
            },
        },
    });
    HTMLElement.prototype._loadMediaHeader = function() {
        const srcUrl = this.src || this.getAttribute('src') || '';
        if (!srcUrl || srcUrl.startsWith('data:') || srcUrl.startsWith('blob:')) {
            this._readyState = 4;
            if (!Number.isFinite(this._duration)) this._duration = 10;
            return Promise.resolve(true);
        }
        return globalThis.fetch(srcUrl, { headers: { Range: 'bytes=0-4095' } }).then(async resp => {
            if (resp.status >= 400) {
                this._readyState = 0;
                this._error = { code: 4, message: 'MEDIA_ELEMENT_ERROR' };
                this.dispatchEvent(new Event('error'));
                throw new DOMException('Failed to load media', 'NotSupportedError');
            }
            const buf = await resp.arrayBuffer();
            if (buf.byteLength >= 44) {
                const dv = new DataView(buf);
                if (dv.getUint32(0, false) === 0x52494646) {
                    const byteRate = dv.getUint32(28, true);
                    let dataBytes = dv.getUint32(40, true);
                    const cr = resp.headers.get('content-range') || '';
                    const m = cr.match(/\/(\d+)$/);
                    if (m && Number(m[1]) > 44) {
                        dataBytes = Number(m[1]) - 44;
                    }
                    if (byteRate > 0) {
                        this._wavByteRate = byteRate;
                        this._duration = dataBytes / byteRate;
                    }
                }
            }
            if (!Number.isFinite(this._duration)) this._duration = 2.5;
            this._readyState = 4;
            this._error = null;
            this.dispatchEvent(new Event('loadedmetadata'));
            this.dispatchEvent(new Event('loadeddata'));
            this.dispatchEvent(new Event('canplay'));
            return true;
        });
    };
    HTMLElement.prototype.load = function() {
        this._error = null;
        this._ended = false;
        this._loadMediaHeader().catch(() => {});
    };
    HTMLElement.prototype.play = function() {
        this._paused = false;
        this._ended = false;
        if (this._playTimer) globalThis.clearInterval(this._playTimer);
        const startTicker = () => {
            if (this._playTimer) globalThis.clearInterval(this._playTimer);
            this._playTimer = globalThis.setInterval(() => {
                if (this._paused) {
                    globalThis.clearInterval(this._playTimer);
                    this._playTimer = null;
                    return;
                }
                this._currentTime = (this._currentTime || 0) + 0.03 * (this._playbackRate || 1);
                this.dispatchEvent(new Event('timeupdate'));
                if (Number.isFinite(this._duration) && this._currentTime >= this._duration) {
                    this._currentTime = this._duration;
                    this._paused = true;
                    this._ended = true;
                    globalThis.clearInterval(this._playTimer);
                    this._playTimer = null;
                    this.dispatchEvent(new Event('pause'));
                    this.dispatchEvent(new Event('ended'));
                }
            }, 25);
        };
        const p = (this._readyState >= 1) ? Promise.resolve(true) : this._loadMediaHeader();
        return p.then(() => {
            if (!this._paused) {
                startTicker();
                this.dispatchEvent(new Event('play'));
                this.dispatchEvent(new Event('playing'));
            }
        }).catch(err => {
            this._paused = true;
            if (this._playTimer) {
                globalThis.clearInterval(this._playTimer);
                this._playTimer = null;
            }
            throw err;
        });
    };
    HTMLElement.prototype.pause = function() {
        const wasPlaying = !this.paused;
        this._paused = true;
        if (this._playTimer) {
            globalThis.clearInterval(this._playTimer);
            this._playTimer = null;
        }
        if (wasPlaying) {
            this.dispatchEvent(new Event('pause'));
        }
    };

    const HandlerFunction = Function;
    const bodyHandlers = new WeakSet();
    const reflectedHandlers = new Set([
        'onblur', 'onerror', 'onfocus', 'onload', 'onresize', 'onscroll',
        'onafterprint', 'onbeforeprint', 'onbeforeunload', 'onhashchange', 'onlanguagechange',
        'onmessage', 'onmessageerror', 'onoffline', 'ononline', 'onpagehide', 'onpagereveal',
        'onpageshow', 'onpageswap', 'onpopstate', 'onrejectionhandled', 'onstorage',
        'onunhandledrejection', 'onunload',
    ]);
    function handlerWindow(body) {
        return !hasSecondaryDocuments && !Object.hasOwn(body, 'ownerDocument') ? globalThis : body.ownerDocument?.defaultView;
    }
    const handlerValues = new Map();
    function updateHandler(element, name, source, checkPolicy) {
        const values = handlerValues.get(name);
        if (!values) return;
        if (checkPolicy && source !== null) {
            if (reflectedHandlers.has(name) && !bodyHandlers.has(element) && !(name in HTMLElement.prototype)) return;
            if (!host.checkInlineHandler(element[ID], name)) {
                // A later adoption into a less restrictive document must not activate this source.
                if (!values.has(element)) values.set(element, null);
                return;
            }
        }
        if (bodyHandlers.has(element) && reflectedHandlers.has(name)) {
            const view = handlerWindow(element);
            if (view === globalThis) {
                values.set(view, source);
            } else if (view) {
                view[name] = source !== null ? compileHandler(name, source, true) : null;
            }
        } else {
            values.delete(element);
            compiledHandlers.get(element)?.delete(name);
        }
    }
    globalThis.__agentBrowserInstallBodyHandlers = id => {
        const body = wrapNode(id);
        for (const attr of body.attributes) {
            if (!attr.namespaceURI) updateHandler(body, attr.name, attr.value, true);
        }
    };

    function defineHandler(prop, prototypes) {
        const values = new WeakMap();
        handlerValues.set(prop, values);
        const descriptor = {
            configurable: true, enumerable: true,
            get() {
                const current = values.get(this);
                if (current === undefined) return this instanceof Element ? attributeHandler(this, prop) : null;
                if (typeof current !== 'string') return current;
                const fn = compileHandler(prop, current, true);
                values.set(this, fn);
                return fn;
            },
            set(fn) { values.set(this, typeof fn === 'function' ? fn : null); },
        };
        for (const proto of prototypes) Object.defineProperty(proto, prop, descriptor);
    }
    for (const prop of ['onreadystatechange', 'onclick', 'oninput', 'onchange', 'onsubmit', 'onload', 'onerror',
                        'onfocus', 'onblur', 'onkeydown', 'onkeyup']) {
        defineHandler(prop, [EventTarget.prototype, Node.prototype, HTMLElement.prototype, Document.prototype]);
    }
    const globalHandlers = [
        'onabort', 'onauxclick', 'onbeforeinput', 'onbeforematch', 'onbeforetoggle', 'oncancel',
        'oncanplay', 'oncanplaythrough', 'onclose', 'oncommand', 'oncontextlost', 'oncontextmenu',
        'oncontextrestored', 'oncopy', 'oncuechange', 'oncut', 'ondblclick', 'ondrag', 'ondragend',
        'ondragenter', 'ondragleave', 'ondragover', 'ondragstart', 'ondrop', 'ondurationchange',
        'onemptied', 'onended', 'onformdata', 'oninvalid', 'onkeypress', 'onloadeddata',
        'onloadedmetadata', 'onloadstart', 'onmousedown', 'onmouseenter', 'onmouseleave',
        'onmousemove', 'onmouseout', 'onmouseover', 'onmouseup', 'onpaste', 'onpause', 'onplay',
        'onplaying', 'onprogress', 'onratechange', 'onreset', 'onresize', 'onscroll', 'onscrollend',
        'onsecuritypolicyviolation', 'onseeked', 'onseeking', 'onselect', 'onslotchange', 'onstalled',
        'onsuspend', 'ontimeupdate', 'ontoggle', 'onvolumechange', 'onwaiting', 'onwebkitanimationend',
        'onwebkitanimationiteration', 'onwebkitanimationstart', 'onwebkittransitionend', 'onwheel',
    ];
    for (const prop of globalHandlers) {
        defineHandler(prop, [HTMLElement.prototype, Document.prototype, globalThis]);
    }
    for (const prop of reflectedHandlers) {
        if (!handlerValues.has(prop)) defineHandler(prop, [globalThis]);
        for (const proto of [HTMLBodyElement.prototype, HTMLFrameSetElement.prototype]) {
            Object.defineProperty(proto, prop, {
                configurable: true, enumerable: true,
                get() { return handlerWindow(this)?.[prop] ?? null; },
                set(fn) {
                    const view = handlerWindow(this);
                    if (view) view[prop] = typeof fn === 'function' ? fn : null;
                },
            });
        }
    }

    function registerNode(obj, id) {
        Object.defineProperty(obj, ID, { value: id, enumerable: false, writable: false, configurable: false });
        nodeCache.set(id, obj);
    }
    function wrapNode(id, htmlTag) {
        if (!id || id <= 0) return null;
        let existing = nodeCache.get(id);
        if (existing) {
            host.nodeType(id);
            return existing;
        }
        const info = typeof htmlTag === 'string' ? asciiLowerName(htmlTag) : host.nodeInfo(id);
        const html = typeof info === 'string';
        const kindCode = html ? 1 : info[0];
        const ns = html ? htmlNS : info[2];
        const local = html ? info : info[1];
        let proto = Node.prototype;
        if (kindCode === 9) proto = Document.prototype;
        else if (kindCode === 11) proto = DocumentFragment.prototype;
        else if (kindCode === 10) proto = DocumentType.prototype;
        else if (kindCode === 3) proto = Text.prototype;
        else if (kindCode === 4) proto = CDATASection.prototype;
        else if (kindCode === 7) proto = ProcessingInstruction.prototype;
        else if (kindCode === 8) proto = Comment.prototype;
        else if (kindCode === 1) {
            if (ns === 'http://www.w3.org/2000/svg') {
                proto = local === 'script' ? SVGScriptElement.prototype : SVGElement.prototype;
            } else if (ns !== 'http://www.w3.org/1999/xhtml') {
                proto = Element.prototype;
            } else {
                switch (local) {
                case 'div': proto = HTMLDivElement.prototype; break;
                case 'input': proto = HTMLInputElement.prototype; break;
                case 'head': proto = HTMLHeadElement.prototype; break;
                case 'title': proto = HTMLTitleElement.prototype; break;
                case 'p': proto = HTMLParagraphElement.prototype; break;
                case 'template': proto = HTMLTemplateElement.prototype; break;
                case 'span': proto = HTMLSpanElement.prototype; break;
                case 'html': proto = HTMLHtmlElement.prototype; break;
                case 'script': proto = HTMLScriptElement.prototype; break;
                case 'link': proto = HTMLLinkElement.prototype; break;
                case 'body': proto = HTMLBodyElement.prototype; break;
                case 'frameset': proto = HTMLFrameSetElement.prototype; break;
                case 'a': proto = HTMLAnchorElement.prototype; break;
                case 'area': proto = HTMLAreaElement.prototype; break;
                case 'textarea': proto = HTMLTextAreaElement.prototype; break;
                case 'button': proto = HTMLButtonElement.prototype; break;
                case 'select': proto = HTMLSelectElement.prototype; break;
                case 'option': proto = HTMLOptionElement.prototype; break;
                case 'form': proto = HTMLFormElement.prototype; break;
                case 'iframe': proto = HTMLIFrameElement.prototype; break;
                case 'canvas': proto = typeof HTMLCanvasElement === 'function' ? HTMLCanvasElement.prototype : HTMLElement.prototype; break;
                case 'slot': proto = HTMLSlotElement.prototype; break;
                default: proto = /[A-Z]/.test(local) ? HTMLUnknownElement.prototype : HTMLElement.prototype;
                }
            }
        }
        const obj = Object.create(proto);
        if (proto === HTMLBodyElement.prototype || proto === HTMLFrameSetElement.prototype) bodyHandlers.add(obj);
        registerNode(obj, id);
        return obj;
    }
    function editControlText(el, text, start, end) {
        if (el.disabled || el.readOnly || (el.localName !== 'textarea' &&
            !(el.localName === 'input' && /^(text|search|url|email|tel|password|number)$/.test(el.type)))) return null;
        if (/[\r\n]/.test(text)) text = el.localName === 'textarea' ? text.replace(/\r\n?/g, '\n') : text.replace(/[\r\n]/g, '');
        const value = el.value;
        const limit = el.type === 'number' ? -1 : el.maxLength;
        if (limit >= 0 && text.length > Math.max(0, limit - value.length + end - start)) {
            text = text.slice(0, Math.max(0, limit - value.length + end - start)).replace(/[\uD800-\uDBFF]$/, '');
            if (!text) return null;
        }
        host.editControlValue(el[ID], value.slice(0, start) + text + value.slice(end));
        if (!selectionUnavailable(el)) el.setSelectionRange(start + text.length, start + text.length);
        else host.setControlSelection(el[ID], start + text.length, start + text.length, 0);
        return text;
    }
    globalThis.__agentBrowserEditText = (el, text, start, end) => editControlText(el, text, start, end) !== null;
    host.rangeNode = mutationNode;
    host.rangeDeleteData = (node, offset, count) => replaceCharacterData(node, offset, count, '');
    host.rangeDeleteGroup = (id, index, children) => {
        const parent = mutationNode(id);
        const observed = host.childListObservers;
        const previous = observed && mutationNode(host.navOne(children[0], 'previousSibling'));
        const lastNext = observed && mutationNode(host.navOne(children[children.length - 1], 'nextSibling'));
        const [subtree, frames] = host.detachRangeChildren(id, children);
        host.rangeGroupRemoved(parent, id, index, children.length, subtree, nodeCache);
        if (observed) for (let i = 0; i < children.length; i++) {
            globalThis.__notifyMutation('childList', parent, {
                removedNodes: [mutationNode(children[i])], previousSibling: previous,
                nextSibling: i + 1 < children.length ? mutationNode(children[i + 1]) : lastNext
            });
        }
        if (frames.length) detachFrames(frames);
    };
    host.rangeNodeId = requireNodeId;
    host.rangeNodeLength = id => id ? host.selectableLength(id) : 0;
    host.rangeParentPoint = id => {
        const position = id && host.childPosition(id);
        return position && [wrapNode(position[0]), position[1], position[0]];
    };
    host.rangeCommonAncestor = (a, b) => {
        if (a === b) return a;
        return wrapNode(host.commonAncestor(a[ID], b[ID]));
    };
    host.rangeFragment = (start, markup) => wrapNode(host.parseRangeFragment(start[ID], markup));
    globalThis.__ab_getNodeById = id => wrapNode(id);

    Object.setPrototypeOf(globalThis, EventTarget.prototype);
    globalThis.window = globalThis;
    globalThis.top = globalThis;
    globalThis.parent = globalThis;
    globalThis.frames = globalThis;
    Object.defineProperty(globalThis, 'length', {
        configurable: true,
        enumerable: false,
        get() {
            return document && typeof document.querySelectorAll === 'function'
                ? document.querySelectorAll('iframe').length
                : 0;
        },
    });
    for (let _fi = 0; _fi < 8; _fi++) {
        Object.defineProperty(globalThis, String(_fi), {
            configurable: true,
            enumerable: false,
            get() {
                if (!document || typeof document.querySelectorAll !== 'function') return undefined;
                const iframes = document.querySelectorAll('iframe');
                const el = iframes[_fi];
                return el ? el.contentWindow : undefined;
            },
        });
    }
    globalThis.$RC = globalThis.$RC || function(b, s) {};
    globalThis.$RS = globalThis.$RS || function(s, p) {};
    globalThis.self = globalThis;
    globalThis.Event = Event;
    globalThis.SecurityPolicyViolationEvent = SecurityPolicyViolationEvent;
    globalThis.CustomEvent = CustomEvent;
    globalThis.UIEvent = UIEvent;
    globalThis.CompositionEvent = CompositionEvent;
    globalThis.TextEvent = TextEvent;
    globalThis.MouseEvent = MouseEvent;
    globalThis.PointerEvent = PointerEvent;
    globalThis.WheelEvent = WheelEvent;
    globalThis.Touch = Touch;
    globalThis.TouchEvent = TouchEvent;
    globalThis.FocusEvent = FocusEvent;
    globalThis.KeyboardEvent = KeyboardEvent;
    globalThis.InputEvent = InputEvent;
    globalThis.SubmitEvent = SubmitEvent;
    globalThis.ClipboardEvent = ClipboardEvent;
    globalThis.DragEvent = DragEvent;
    globalThis.MessageEvent = MessageEvent;
    globalThis.ErrorEvent = ErrorEvent;
    globalThis.PopStateEvent = PopStateEvent;
    globalThis.HashChangeEvent = HashChangeEvent;
    globalThis.StorageEvent = StorageEvent;
    globalThis.PromiseRejectionEvent = PromiseRejectionEvent;
    globalThis.EventTarget = EventTarget;
    globalThis.HTMLImageElement = HTMLElement;
    globalThis.Image = function Image(width, height) {
        const img = document.createElement('img');
        if (width !== undefined) img.width = width;
        if (height !== undefined) img.height = height;
        return img;
    };
    globalThis.Node = Node;
    globalThis.ProcessingInstruction = ProcessingInstruction;
    globalThis.CharacterData = CharacterData;
    globalThis.Text = Text;
    globalThis.CDATASection = CDATASection;
    globalThis.Comment = Comment;
    globalThis.DocumentType = DocumentType;
    globalThis.DocumentFragment = DocumentFragment;
    const sheetData = new WeakMap(), ruleData = new WeakMap(), elementSheets = new WeakMap();
    const cssomToken = {};
    class CSSRuleList {
        constructor(token, items) {
            if(token!==cssomToken)throw new TypeError('Illegal constructor');
            return new Proxy(this, {
                get(target, key, receiver) {
                    const index=arrayIndex(key);
                    if(index>=0)return items()[index];
                    if(key==='length')return items().length;
                    if(key==='item')return index=>items()[Number(index)>>>0]??null;
                    if(key===Symbol.iterator)return function*(){for(let i=0;i<items().length;i++)yield items()[i];};
                    return Reflect.get(target,key,receiver);
                },
                has(target,key) {const index=arrayIndex(key);return index>=0?index<items().length:Reflect.has(target,key);},
                ownKeys(target) {return items().map((_,i)=>String(i)).concat(Reflect.ownKeys(target));},
                getOwnPropertyDescriptor(target,key) {
                    const index=arrayIndex(key);
                    if(index>=0)return index<items().length?{value:items()[index],writable:false,enumerable:true,configurable:true}:undefined;
                    return Reflect.getOwnPropertyDescriptor(target,key);
                },
                set(target,key,value,receiver) {if(arrayIndex(key)>=0 || key==='length')return false;return Reflect.set(target,key,value,receiver);},
                deleteProperty(target,key) {return arrayIndex(key)<0 && Reflect.deleteProperty(target,key);},
            });
        }
        get [Symbol.toStringTag]() {return 'CSSRuleList';}
    }
    function ruleStyle(rule) {
        const data=ruleData.get(rule);
        if(!data.style) {
            data.style=createStyleDeclaration(null,data);
            declarationRules.set(data.style,rule);
        }
        return data.style;
    }
    function ruleText(rule) {
        const d=ruleData.get(rule);
        if(d.kind===17 || d.kind===3)return d.header+';';
        if(d.kind===0)return ruleStyle(rule).cssText;
        let body=d.kind===1 || d.kind===5?ruleStyle(rule).cssText:d.text;
        for(const child of d.rules)body+=(body?' ':'')+ruleText(child);
        return d.header+' {'+(body?' '+body+' ':'')+'}';
    }
    function writeSheet(sheet) {
        const data=sheetData.get(sheet);
        if(data.owner)host.setStylesheetText(data.owner[ID],data.generation,data.disabled?'':data.rules.map(ruleText).join('\n'));
    }
    function makeRule(parsed,sheet,parent) {
        const prototype=parsed.kind===1?CSSStyleRule.prototype:parsed.kind===0?CSSNestedDeclarations.prototype:
            parsed.kind===4?CSSMediaRule.prototype:parsed.kind===18?CSSLayerBlockRule.prototype:
            parsed.kind===17?CSSLayerStatementRule.prototype:[12,0x100,0x101].includes(parsed.kind)?CSSGroupingRule.prototype:CSSRule.prototype;
        const object=Object.create(prototype);
        const data={...parsed,object,sheet,parent,rules:[]};
        ruleData.set(object,data);
        data.rules=parsed.children.map(child=>makeRule(child,sheet,object));
        data.list=new CSSRuleList(cssomToken,()=>data.rules);
        return object;
    }
    function detachRule(rule) {
        const data=ruleData.get(rule);
        data.parent=null;
        function clearSheet(rule) {const d=ruleData.get(rule);d.sheet=null;for(const child of d.rules)clearSheet(child);}
        clearSheet(rule);
    }
    function nestedContext(parent) {
        while(parent) {const d=ruleData.get(parent);if(d.kind===1)return true;parent=d.parent;}
        return false;
    }
    function insertCssRule(owner,text,index) {
        const data=sheetData.get(owner)??ruleData.get(owner),isSheet=sheetData.has(owner);
        index=Number(index)>>>0;
        if(index>data.rules.length)throw new DOMException('Rule index exceeds length','IndexSizeError');
        const parsed=host.parseCssRule(String(text),!isSheet && nestedContext(owner));
        if(parsed.length!==1)throw new DOMException('Expected one CSS rule','SyntaxError');
        if(!isSheet && [3,17].includes(parsed[0].kind))throw new DOMException('Rule not allowed here','HierarchyRequestError');
        if(isSheet && data.constructed && parsed[0].kind===3)throw new DOMException('Constructed sheets cannot import','SyntaxError');
        const sheet=isSheet?owner:data.sheet;
        data.rules.splice(index,0,makeRule(parsed[0],sheet,isSheet?null:owner));
        if(sheet)writeSheet(sheet);
        return index;
    }
    function deleteCssRule(owner,index) {
        const data=sheetData.get(owner)??ruleData.get(owner);
        index=Number(index)>>>0;
        if(index>=data.rules.length)throw new DOMException('Rule index exceeds length','IndexSizeError');
        detachRule(data.rules.splice(index,1)[0]);
        const sheet=sheetData.has(owner)?owner:data.sheet;
        if(sheet)writeSheet(sheet);
    }
    class CSSRule {
        constructor(){throw new TypeError('Illegal constructor');}
        get type(){const kind=ruleData.get(this).kind;return kind>16?0:kind;}
        get cssText(){return ruleText(this);}
        set cssText(value){}
        get parentRule(){return ruleData.get(this).parent;}
        get parentStyleSheet(){return ruleData.get(this).sheet;}
        get [Symbol.toStringTag](){return 'CSSRule';}
    }
    class CSSGroupingRule extends CSSRule {
        get cssRules(){return ruleData.get(this).list;}
        insertRule(text,index=0){return insertCssRule(this,text,index);}
        deleteRule(index){deleteCssRule(this,index);}
    }
    class CSSStyleRule extends CSSGroupingRule {
        get selectorText(){return ruleData.get(this).header;}
        set selectorText(text){
            const d=ruleData.get(this),selector=host.cssSelector(String(text),nestedContext(d.parent));
            if(selector===null || selector===undefined)return;
            d.header=selector;
            if(d.sheet)writeSheet(d.sheet);
        }
        get style(){return ruleStyle(this);}
        set style(text){this.style.cssText=text;}
        get [Symbol.toStringTag](){return 'CSSStyleRule';}
    }
    class CSSNestedDeclarations extends CSSRule {
        get style(){return ruleStyle(this);}
        set style(text){this.style.cssText=text;}
        get [Symbol.toStringTag](){return 'CSSNestedDeclarations';}
    }
    class CSSMediaRule extends CSSGroupingRule {
        get conditionText(){return ruleData.get(this).header.slice(6).trim();}
        get [Symbol.toStringTag](){return 'CSSMediaRule';}
    }
    class CSSLayerBlockRule extends CSSGroupingRule {
        get name(){return ruleData.get(this).header.slice(6).trim();}
        get [Symbol.toStringTag](){return 'CSSLayerBlockRule';}
    }
    class CSSLayerStatementRule extends CSSRule {
        get nameList(){return ruleData.get(this).header.slice(6).split(',').map(s=>s.trim());}
        get [Symbol.toStringTag](){return 'CSSLayerStatementRule';}
    }
    class CSSStyleSheet {
        constructor() {
            const data={owner:null,generation:0,constructed:true,disabled:false,rules:[]};
            data.list=new CSSRuleList(cssomToken,()=>data.rules);
            sheetData.set(this,data);
        }
        get cssRules(){return sheetData.get(this).list;}
        get rules(){return this.cssRules;}
        get ownerNode(){
            const d=sheetData.get(this);
            return d.owner && host.stylesheetState(d.owner[ID],d.generation)===true?d.owner:null;
        }
        get parentStyleSheet(){return null;}
        get ownerRule(){return null;}
        get href(){const owner=sheetData.get(this).owner;return owner?.localName==='link'?owner.href:null;}
        get type(){return 'text/css';}
        get disabled(){return sheetData.get(this).disabled;}
        set disabled(value){sheetData.get(this).disabled=Boolean(value);writeSheet(this);}
        insertRule(text,index=0){return insertCssRule(this,text,index);}
        deleteRule(index){deleteCssRule(this,index);}
        replaceSync(text) {
            const d=sheetData.get(this);
            if(!d.constructed)throw new DOMException('Only constructed sheets can be replaced','NotAllowedError');
            const parsed=host.parseCssRules(String(text),false).filter(rule=>rule.kind!==3);
            for(const rule of d.rules)detachRule(rule);
            d.rules=parsed.map(rule=>makeRule(rule,this,null));
        }
        async replace(text){this.replaceSync(text);return this;}
        get [Symbol.toStringTag](){return 'CSSStyleSheet';}
    }
    Object.assign(globalThis,{CSSRule,CSSRuleList,CSSGroupingRule,CSSStyleRule,CSSNestedDeclarations,CSSMediaRule,CSSLayerBlockRule,CSSLayerStatementRule,CSSStyleSheet});
    for(const [name,value] of Object.entries({STYLE_RULE:1,IMPORT_RULE:3,MEDIA_RULE:4,FONT_FACE_RULE:5,KEYFRAMES_RULE:7,KEYFRAME_RULE:8,SUPPORTS_RULE:12})) {
        Object.defineProperty(CSSRule,name,{value,enumerable:true});
        Object.defineProperty(CSSRule.prototype,name,{value,enumerable:true});
    }
    Object.defineProperty(Element.prototype,'sheet',{
        get(){
            if(this.localName!=='style' && this.localName!=='link')return null;
            const old=elementSheets.get(this);
            const state=host.stylesheetState(this[ID],old?sheetData.get(old).generation:undefined);
            if(!state)return null;
            if(state===true)return old;
            const sheet=new CSSStyleSheet(),data=sheetData.get(sheet);
            data.owner=this;data.generation=state[0];data.constructed=false;
            data.rules=host.parseCssRules(state[1],false).map(rule=>makeRule(rule,sheet,null));
            elementSheets.set(this,sheet);
            return sheet;
        },configurable:true,
    });
    const documentSheets=new WeakMap();
    Object.defineProperty(Document.prototype,'styleSheets',{
        get(){
            let list=documentSheets.get(this);
            if(!list){
                list=new CSSRuleList(cssomToken,()=>Array.from(this.querySelectorAll('style, link')).map(el=>el.sheet).filter(Boolean));
                documentSheets.set(this,list);
            }
            return list;
        },configurable:true,
    });

    globalThis.Element = Element;
    globalThis.HTMLElement = HTMLElement;
    globalThis.HTMLHtmlElement = HTMLHtmlElement;
    globalThis.HTMLLinkElement = HTMLLinkElement;
    globalThis.HTMLScriptElement = HTMLScriptElement;
    globalThis.HTMLHeadElement = HTMLHeadElement;
    globalThis.HTMLTitleElement = HTMLTitleElement;
    globalThis.HTMLParagraphElement = HTMLParagraphElement;
    globalThis.HTMLTemplateElement = HTMLTemplateElement;
    globalThis.HTMLSpanElement = HTMLSpanElement;
    globalThis.HTMLUnknownElement = HTMLUnknownElement;
    globalThis.HTMLDivElement = HTMLDivElement;
    globalThis.HTMLBodyElement = HTMLBodyElement;
    globalThis.HTMLFrameSetElement = HTMLFrameSetElement;
    globalThis.HTMLAnchorElement = HTMLAnchorElement;
    globalThis.HTMLAreaElement = HTMLAreaElement;
    globalThis.ValidityState = ValidityState;
    globalThis.HTMLInputElement = HTMLInputElement;
    globalThis.HTMLTextAreaElement = HTMLTextAreaElement;
    globalThis.HTMLButtonElement = HTMLButtonElement;
    globalThis.HTMLSelectElement = HTMLSelectElement;
    globalThis.HTMLFormElement = HTMLFormElement;
    globalThis.HTMLCanvasElement = HTMLCanvasElement;
    globalThis.HTMLSlotElement = HTMLSlotElement;
    globalThis.HTMLIFrameElement = HTMLIFrameElement;
    globalThis.SVGElement = SVGElement;
    globalThis.SVGScriptElement = SVGScriptElement;
    globalThis.SVGAnimatedString = SVGAnimatedString;
    class XMLDocument extends Document { constructor() { throw new TypeError('Illegal constructor'); } }
    for (const type of [Document, XMLDocument, DocumentFragment, HTMLTemplateElement]) {
        Object.defineProperty(type.prototype, Symbol.toStringTag, {value: type.name, configurable: true});
    }
    globalThis.XMLDocument = XMLDocument;
    globalThis.XMLSerializer = class XMLSerializer {
        serializeToString(node) {
            if (attrData.has(node)) return '';
            const id = node?.[ID];
            if (!id || nodeCache.get(id) !== node) throw new TypeError('Expected a Node');
            return host.serializeXML(id);
        }
    };
    globalThis.DOMImplementation = DOMImplementation;
    Object.defineProperty(Document.prototype, 'createNodeIterator', {enumerable:true});
    Object.defineProperty(Document.prototype, 'createTreeWalker', {enumerable:true});
    globalThis.Document = Document;
    globalThis.NodeFilter = {
        SHOW_ALL: 0xFFFFFFFF,
        SHOW_ELEMENT: 1,
        SHOW_ATTRIBUTE: 2,
        SHOW_TEXT: 4,
        SHOW_CDATA_SECTION: 8,
        SHOW_ENTITY_REFERENCE: 16,
        SHOW_ENTITY: 32,
        SHOW_PROCESSING_INSTRUCTION: 64,
        SHOW_COMMENT: 128,
        SHOW_DOCUMENT: 256,
        SHOW_DOCUMENT_TYPE: 512,
        SHOW_DOCUMENT_FRAGMENT: 1024,
        SHOW_NOTATION: 2048,
        FILTER_ACCEPT: 1,
        FILTER_REJECT: 2,
        FILTER_SKIP: 3,
    };
    for (const name of Object.keys(NodeFilter))
        Object.defineProperty(NodeFilter, name, {writable:false, configurable:false});

    const docObj = wrapNode(host.docNode('root'));
    const primaryContentType = host.getContent(docObj[ID], 'documentType');
    const primaryHtmlDocument = primaryContentType === 'text/html' ? docObj : {};
    if (primaryContentType !== 'text/html') Object.setPrototypeOf(docObj, XMLDocument.prototype);
    Object.defineProperty(globalThis, 'document', {
        configurable: true,
        enumerable: true,
        get() {
            host.docNode('root');
            return docObj;
        },
    });

    Object.defineProperty(globalThis, '__agentBrowserStringifyVal', {
        value(v) {
            try {
                const j = JSON.stringify(v);
                return j !== undefined ? j : String(v);
            } catch (_) {
                return String(v);
            }
        },
        enumerable: false,
        configurable: true,
    });
    globalThis.__getCdpEventListeners = (objectId) => {
        const oid = String(objectId || "");
        let tgt = null;
        if (oid === "obj-window") tgt = globalThis;
        else if (oid === "obj-document" || oid === "node-1") tgt = document;
        else if (oid.startsWith("node-")) tgt = wrapNode(Number(oid.slice(5)));
        const recs = (tgt && Array.isArray(tgt._listenerRecords)) ? tgt._listenerRecords : [];
        return JSON.stringify(recs.map(r => ({
            type: r.type,
            useCapture: Boolean(r.useCapture),
            passive: Boolean(r.passive),
            once: Boolean(r.once),
        })));
    };
    Object.defineProperty(globalThis, '__agentBrowserWrapNode', {
        value: id => wrapNode(id),
        enumerable: false,
        configurable: true,
    });
    Object.defineProperty(globalThis, '__agentBrowserReportError', { value(error, location, muted) { reportListenerError(error, location, muted); } });
    Object.defineProperty(globalThis, '__agentBrowserGetCallback', {
        value(key) { return callbacksByKey.get(key); },
        enumerable: false,
        configurable: true,
    });
})();
